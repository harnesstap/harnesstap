//! `POST /v1/recovery/run` (`handleConstraintRecoveryRun` in
//! `src/agent/constraint-recovery-handlers.ts`, `runConstraintRecovery` in
//! `src/services/constraint-recovery.ts`): runs one recovery action a constraint error offered.
//!
//! Only library rows and HarnessTap's package cache change. A catalog or git dependency is not
//! fetched from here: the answer names the way to get it.

use emit_rs::js::trim;
use js_json_rs::JsonValue;
use plugin_model_rs::dependency::{DependencyView, list_dependencies};
use plugin_model_rs::resolve::{set_plugin_resource_override, set_plugin_version_override};
use serde_json::json;
use std::collections::{HashSet, VecDeque};

use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::host_plugin_source::Host;
use crate::library_plugins::library_unavailable;
use crate::open_path::unechoable;
use crate::{Ctx, Request, Response};

/// `DEPENDENCY_SOURCE_KINDS`.
const DEPENDENCY_SOURCE_KINDS: [&str; 4] = ["local", "marketplace", "git", "catalog"];

fn bad_request(error: &str, message: &str) -> Response {
    Response::json(400, &json!({ "error": error, "message": message }))
}

/// A non-blank string, trimmed.
fn required<'a>(value: &'a JsonValue, key: &str) -> Option<&'a str> {
    match value.get(key) {
        Some(JsonValue::String(s)) if !trim(s).is_empty() => Some(trim(s)),
        _ => None,
    }
}

/// The parsed action: its id and trimmed `pluginName` (empty for `override-resource`), and
/// `sourceKind` for `sync-install`.
struct Action<'a> {
    id: &'a str,
    plugin_name: &'a str,
    /// `key` and the winner of `override-resource`, empty for the others.
    key: &'a str,
    winner: &'a str,
    source_kind: Option<&'a str>,
}

/// `parseRecoveryAction`: the action, or its refusal.
fn parse_action(value: Option<&JsonValue>) -> Result<Action<'_>, Response> {
    let invalid = |message: &str| Err(bad_request("invalid_action", message));
    let Some(value @ JsonValue::Object(_)) = value else {
        return invalid("action must be an object");
    };
    let Some(JsonValue::String(id)) = value.get("id") else {
        return invalid("action.id is required");
    };
    if required(value, "label").is_none() {
        return invalid("action.label is required");
    }
    // The fields each id requires, in the order the original checks them.
    let fields: &[&str] = match id.as_str() {
        "sync-install" | "create-plugin" | "tag-as-profile" => &["pluginName"],
        "override-version" | "detach-dependency" | "clear-override" => &["pluginName", "rootName"],
        "override-resource" => &["rootName", "key", "winnerPluginName"],
        _ => {
            return invalid(
                "action.id must be one of sync-install, create-plugin, override-version, override-resource, detach-dependency, clear-override, tag-as-profile",
            );
        }
    };
    for field in fields {
        if required(value, field).is_none() {
            let message = format!("action.{field} is required for {id}");
            return invalid(&message);
        }
    }
    let mut source_kind = None;
    match id.as_str() {
        "sync-install" => match value.get("sourceKind") {
            None => {}
            Some(JsonValue::String(kind)) if DEPENDENCY_SOURCE_KINDS.contains(&kind.as_str()) => {
                source_kind = Some(kind.as_str());
            }
            Some(_) => {
                return invalid("action.sourceKind must be a valid dependency source kind");
            }
        },
        "override-version" => {
            let ok = matches!(value.get("versions"), Some(JsonValue::Array(versions))
                if !versions.is_empty() && versions.iter().all(|v| matches!(v, JsonValue::String(_))));
            if !ok {
                return invalid("action.versions must be a non-empty string array");
            }
        }
        _ => {}
    }
    Ok(Action {
        id,
        plugin_name: required(value, "pluginName").unwrap_or(""),
        key: required(value, "key").unwrap_or(""),
        winner: required(value, "winnerResourceId")
            .or_else(|| required(value, "winnerPluginName"))
            .unwrap_or(""),
        source_kind,
    })
}

pub(crate) fn handle_recovery_run(request: &Request, ctx: &Ctx) -> Response {
    let Some(body) = request_json(request) else {
        return Response::json(400, &json!({ "error": "invalid_json" }));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return Response::json(400, &json!({ "error": "invalid_body" }));
    }
    let Some(root) = required(&body, "root") else {
        return bad_request("invalid_root", "root is required");
    };
    let action = match parse_action(body.get("action")) {
        Ok(action) => action,
        Err(refusal) => return refusal,
    };
    let chosen_version = match body.get("chosenVersion") {
        None => None,
        Some(JsonValue::String(s)) => Some(s.as_str()),
        Some(_) => {
            return bad_request("invalid_chosen_version", "chosenVersion must be a string");
        }
    };
    if action.id == "override-version" && chosen_version.is_none_or(|v| trim(v).is_empty()) {
        return bad_request(
            "chosen_version_required",
            "chosenVersion is required for override-version actions",
        );
    }
    if !matches!(body.get("projectPath"), None | Some(JsonValue::String(_))) {
        return bad_request("invalid_project_path", "projectPath must be a string");
    }

    let Ok(db) = open_library(ctx.env) else {
        return library_unavailable();
    };
    let mctx = model(&db, ctx.env);
    match run(ctx, &mctx, root, &action, chosen_version) {
        Ok(()) => Response::json(200, &json!({ "ok": true })),
        Err(message) => bad_request("recovery_failed", &message),
    }
}

fn run(
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    root: &str,
    action: &Action,
    chosen_version: Option<&str>,
) -> Result<(), String> {
    let name = action.plugin_name;
    if [
        root,
        name,
        action.key,
        action.winner,
        chosen_version.unwrap_or(""),
    ]
    .into_iter()
    .any(unechoable)
    {
        return Err("The action holds characters HarnessTap cannot store.".to_owned());
    }
    let id = plugin_model_rs::resolve_plugin_selector(mctx, root)?
        .ok_or_else(|| format!("Plugin not found: {root}"))?
        .id;
    match action.id {
        "detach-dependency" => plugin_model_rs::transaction(mctx, || {
            // Detach is the recovery for a plugin the library does not hold. An installed plugin
            // of the same name stays on the profile.
            if plugin_model_rs::get_plugin_by_name(mctx, name, None)?.is_some() {
                return Err(format!(
                    "{name} is in the library, so it was not detached from {root}"
                ));
            }
            if !plugin_model_rs::dependency::remove_dependency(mctx, &id, name)? {
                return Err(format!("Dependency {name} not found on {root}"));
            }
            // The same name from another marketplace is the same missing plugin.
            while plugin_model_rs::dependency::remove_dependency(mctx, &id, name)? {}
            Ok(())
        }),
        "clear-override" => set_plugin_version_override(mctx, &id, name, None),
        "override-version" => set_plugin_version_override(mctx, &id, name, chosen_version),
        "override-resource" => set_plugin_resource_override(mctx, &id, action.key, action.winner),
        "create-plugin" => {
            if plugin_model_rs::get_plugin_by_name(mctx, name, None)?.is_none() {
                let input = plugin_model_rs::CreatePluginInput {
                    name: name.to_owned(),
                    description: Some(format!("Created to satisfy {root}")),
                    ..Default::default()
                };
                plugin_model_rs::create_plugin(mctx, &input)?;
            }
            Ok(())
        }
        "tag-as-profile" => crate::profile_tag::tag_profile_command(mctx, name)
            .unwrap_or_else(|| Err("The library cannot be read or changed.".to_owned()))
            .map(|_| ()),
        _ => sync_install(ctx, mctx, &id, root, action),
    }
}

/// `sync-install`: a marketplace pin is installed into the library, as an apply would.
fn sync_install(
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    root_id: &str,
    root: &str,
    action: &Action,
) -> Result<(), String> {
    let name = action.plugin_name;
    let Some(kind @ ("catalog" | "marketplace" | "git")) = action.source_kind else {
        return Err(format!(
            "Automated sync-install is only supported for marketplace, catalog and git dependencies. Create or import {name} first (ht plugin create {name})."
        ));
    };
    let dependencies = graph_dependencies(mctx, root_id)?;
    let matches: Vec<_> = dependencies
        .iter()
        .filter(|(_, d)| {
            let reference = if kind == "git" {
                let r = d.reference.strip_suffix(".git").unwrap_or(&d.reference);
                r.trim_end_matches('/')
            } else {
                d.reference.as_str()
            };
            d.source_kind == kind
                && (d.name == name || reference == name || reference.ends_with(&format!("/{name}")))
        })
        .collect();
    // Only the pins of the nearest plugin that declares the name, the root first: another
    // plugin's pin never stands in for them.
    let nearest = matches.first().map(|(holder, _)| holder);
    let matches: Vec<_> = matches
        .iter()
        .filter(|(holder, _)| Some(holder) == nearest)
        .map(|(_, dependency)| dependency)
        .collect();
    match (kind, matches.as_slice()) {
        ("catalog", []) => Err(format!(
            "Cannot pull {name} from catalog: no catalog dependency on {root}. Use a fully qualified selector (org/catalog/{name})."
        )),
        ("catalog", [one]) => Err(format!(
            "{name} is not in the library yet. Get it with ht plugin pull {}, then try again.",
            one.reference
        )),
        ("catalog", _) => Err(format!(
            "Cannot pull {name}: multiple catalog dependencies match. Use ht plugin pull with org/catalog/{name}."
        )),
        ("marketplace", []) => Err(format!("No marketplace pin for {name} on {root}")),
        ("marketplace", pins) => {
            // Profiles keep one plugin per name: one pin that installs is enough.
            let host = Host::of(ctx);
            let mut failed = Vec::new();
            for pin in pins {
                let constraint = pin.version_constraint.as_str().unwrap_or("");
                match crate::host_pins::install(ctx, mctx, &host, &pin.reference, constraint, false)
                {
                    Ok(_) => return Ok(()),
                    Err(message) => failed.push(message),
                }
            }
            Err(failed.join(" "))
        }
        (_, []) => Err(format!("No git dependency on {name} in {root}")),
        _ => Err(format!(
            "{name} is not in the library yet. Import it from its git repository, then try again."
        )),
    }
}

/// The dependencies of the plugin `root` and of every plugin it depends on that the library holds,
/// each with the id of the plugin that declares it, nearest to the root first.
fn graph_dependencies(
    mctx: &models_rs::Ctx,
    root: &str,
) -> Result<Vec<(String, DependencyView)>, String> {
    let mut queue = VecDeque::from([root.to_owned()]);
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    while let Some(id) = queue.pop_front() {
        if !seen.insert(id.clone()) {
            continue;
        }
        for dependency in list_dependencies(mctx, &id)? {
            let plugin = plugin_model_rs::get_plugin_by_name(mctx, &dependency.name, None)?;
            queue.extend(plugin.map(|plugin| plugin.id));
            found.push((id.clone(), dependency));
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::test_support::Home;

    /// Every row of every table, as text.
    fn rows(db: &rusqlite::Connection) -> Vec<String> {
        let mut out = Vec::new();
        let mut tables = db
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .unwrap();
        let names: Vec<String> = tables
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        for table in names {
            let mut stmt = db.prepare(&format!("SELECT * FROM \"{table}\"")).unwrap();
            let n = stmt.column_count();
            let mut q = stmt.query([]).unwrap();
            while let Some(row) = q.next().unwrap() {
                let cells: Vec<String> = (0..n)
                    .map(|i| format!("{:?}", row.get_ref(i).unwrap()))
                    .collect();
                out.push(format!("{table}: {}", cells.join("|")));
            }
        }
        out
    }

    /// Overrides are written and cleared; what cannot be done changes nothing.
    #[test]
    fn overrides_are_saved_and_refusals_write_nothing() {
        let home = Home::new("recovery-run");
        let library = || rusqlite::Connection::open(home.library()).unwrap();
        let env = |name: &str| (name == "HOME").then(|| home.path().to_string_lossy().into_owned());
        open_library(&env).unwrap();
        library()
            .execute_batch(include_str!("../cases/recovery-run/setup/seed.sql"))
            .unwrap();
        let state = Default::default();
        let run = |root: &str, id: &str, extra: Value| {
            let mut action =
                json!({ "id": id, "label": "l", "rootName": root, "versions": ["1.0.0"] });
            for (key, value) in extra.as_object().unwrap() {
                action[key] = value.clone();
            }
            let body = json!({ "root": root, "chosenVersion": "1.0.0", "action": action });
            home.send(&state, "POST", "/v1/recovery/run", &body)
        };
        let overrides = || {
            library()
                .query_row(
                    "SELECT overrides FROM plugins WHERE name = 'app'",
                    [],
                    |r| r.get::<_, String>(0),
                )
                .unwrap()
        };
        let kid = json!({ "pluginName": "kid" });
        assert_eq!(run("app", "override-version", kid.clone()).0, 200);
        let winner = json!({ "key": "k", "winnerPluginName": "w" });
        assert_eq!(run("app", "override-resource", winner).0, 200);
        assert_eq!(
            overrides(),
            r#"{"versions":{"kid":"1.0.0"},"resources":{"k":"w"}}"#
        );
        assert_eq!(run("app", "clear-override", kid).0, 200);
        assert_eq!(overrides(), r#"{"versions":{},"resources":{"k":"w"}}"#);

        let before = rows(&library());
        for (id, extra) in [
            (
                "sync-install",
                json!({ "pluginName": "cat", "sourceKind": "catalog" }),
            ),
            (
                "sync-install",
                json!({ "pluginName": "mk", "sourceKind": "marketplace" }),
            ),
            (
                "sync-install",
                json!({ "pluginName": "gt", "sourceKind": "git" }),
            ),
            ("create-plugin", json!({ "pluginName": "x\u{0}y" })),
        ] {
            let (status, body) = run("app", id, extra);
            assert_eq!((status, &body["error"]), (400, &json!("recovery_failed")));
        }
        assert_eq!(rows(&library()), before);
    }

    /// A profile that lists installed plugins the library does not have: the preview names them
    /// all, one install puts one in the library, and a detach takes a name from every
    /// marketplace.
    #[test]
    fn install_does_not_fall_back_to_a_pin_of_another_plugin() {
        let home = Home::new("recovery-run-nearest");
        home.with(&Default::default(), |ctx| {
            let db = open_library(ctx.env).unwrap();
            let mctx = model(&db, ctx.env);
            let create = |name: &str| {
                let input = plugin_model_rs::CreatePluginInput {
                    name: name.into(),
                    ..Default::default()
                };
                plugin_model_rs::create_plugin(&mctx, &input).unwrap().id
            };
            let (profile, child) = (create("p"), create("child"));
            for (plugin, reference) in [
                (&profile, "gone@m1"),
                (&profile, "child"),
                (&child, "gone@m2"),
            ] {
                let options = plugin_model_rs::dependency::AddDependencyOptions {
                    version_constraint: None,
                    embed_on_export: false,
                    mark_dirty: None,
                };
                plugin_model_rs::dependency::add_dependency(&mctx, plugin, reference, &options)
                    .unwrap();
            }
        });
        let action = json!({"id": "sync-install", "label": "i", "pluginName": "gone",
            "rootName": "p", "sourceKind": "marketplace"});
        let body = json!({"root": "p", "action": action});
        let (status, failed) = home.json("POST", "/v1/recovery/run", &body.to_string());
        assert_eq!(status, 400, "{failed}");
        let failed = failed.to_string();
        assert!(failed.contains("m1") && !failed.contains("m2"), "{failed}");
    }

    #[test]
    fn install_takes_the_pin_of_the_shallowest_plugin() {
        let home = Home::new("recovery-run-shallowest");
        home.with(&Default::default(), |ctx| {
            let db = open_library(ctx.env).unwrap();
            let mctx = model(&db, ctx.env);
            let create = |name: &str| {
                let input = plugin_model_rs::CreatePluginInput {
                    name: name.into(),
                    ..Default::default()
                };
                plugin_model_rs::create_plugin(&mctx, &input).unwrap().id
            };
            let (root, a, b, c) = (create("p"), create("a"), create("b"), create("c"));
            for (plugin, reference) in [
                (&root, "a"),
                (&root, "b"),
                (&a, "gone@m1"),
                (&b, "c"),
                (&c, "gone@m2"),
            ] {
                let options = plugin_model_rs::dependency::AddDependencyOptions {
                    version_constraint: None,
                    embed_on_export: false,
                    mark_dirty: None,
                };
                plugin_model_rs::dependency::add_dependency(&mctx, plugin, reference, &options)
                    .unwrap();
            }
        });
        let action = json!({"id": "sync-install", "label": "i", "pluginName": "gone",
            "rootName": "p", "sourceKind": "marketplace"});
        let body = json!({"root": "p", "action": action});
        let (status, failed) = home.json("POST", "/v1/recovery/run", &body.to_string());
        assert_eq!(status, 400, "{failed}");
        let failed = failed.to_string();
        assert!(failed.contains("m1") && !failed.contains("m2"), "{failed}");
    }

    #[test]
    fn missing_plugins_are_listed_installed_and_detached() {
        let home = Home::new("recovery-run-missing");
        let dir = ".claude/plugins/cache/mk/alpha/1.0.0";
        home.write(
            &format!("{dir}/.claude-plugin/plugin.json"),
            r#"{"name":"alpha"}"#,
        );
        home.write(
            &format!("{dir}/skills/a/SKILL.md"),
            "---\nname: a\ndescription: d\n---\nDo it\n",
        );
        let installed = json!({"version": 2, "plugins": {"alpha@mk": [
            {"scope": "user", "installPath": home.at(dir), "version": "1.0.0"}
        ]}});
        home.write(
            ".claude/plugins/installed_plugins.json",
            &installed.to_string(),
        );
        home.with(&Default::default(), |ctx| {
            let db = open_library(ctx.env).unwrap();
            let mctx = model(&db, ctx.env);
            let input = plugin_model_rs::CreatePluginInput {
                name: "p".into(),
                tags: Some(vec!["profile".into()]),
                ..Default::default()
            };
            let profile = plugin_model_rs::create_plugin(&mctx, &input).unwrap();
            for reference in ["alpha@mk", "gone@m1", "gone@m2"] {
                let options = plugin_model_rs::dependency::AddDependencyOptions {
                    version_constraint: None,
                    embed_on_export: false,
                    mark_dirty: None,
                };
                plugin_model_rs::dependency::add_dependency(
                    &mctx,
                    &profile.id,
                    reference,
                    &options,
                )
                .unwrap();
            }
        });
        let missing = || {
            let body = r#"{"profile":"p","scope":"home"}"#;
            let (status, preview) = home.json("POST", "/v1/profiles/apply-preview", body);
            assert_eq!(status, 200, "{preview}");
            preview["missing_plugins"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|p| p["pluginName"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        let run = |id: &str, name: &str| {
            let action = json!({"id": id, "label": id, "pluginName": name,
                "rootName": "p", "sourceKind": "marketplace"});
            let body = json!({"root": "p", "action": action});
            home.json("POST", "/v1/recovery/run", &body.to_string())
        };
        assert_eq!(missing(), ["alpha", "gone"]);
        let (status, failed) = run("sync-install", "gone");
        assert_eq!(status, 400, "{failed}");
        let (status, done) = run("sync-install", "alpha");
        assert_eq!(status, 200, "{done}");
        assert_eq!(missing(), ["gone"]);
        let (status, done) = run("detach-dependency", "gone");
        assert_eq!(status, 200, "{done}");
        assert_eq!(missing(), Vec::<String>::new());
    }

    /// Detach removes a missing name and leaves an installed plugin that shares nothing with it.
    /// An installed name is refused and stays on the profile.
    #[test]
    fn detach_leaves_an_installed_plugin_of_the_same_name() {
        let home = Home::new("recovery-run-detach-installed");
        home.with(&Default::default(), |ctx| {
            let db = open_library(ctx.env).unwrap();
            let mctx = model(&db, ctx.env);
            let create = |name: &str, tags: Option<Vec<String>>| {
                let input = plugin_model_rs::CreatePluginInput {
                    name: name.into(),
                    tags,
                    ..Default::default()
                };
                plugin_model_rs::create_plugin(&mctx, &input).unwrap().id
            };
            let profile = create("p", Some(vec!["profile".into()]));
            create("keep", None);
            let options = plugin_model_rs::dependency::AddDependencyOptions {
                version_constraint: None,
                embed_on_export: false,
                mark_dirty: None,
            };
            for reference in ["keep", "gone@m1", "gone@m2"] {
                plugin_model_rs::dependency::add_dependency(&mctx, &profile, reference, &options)
                    .unwrap();
            }
        });
        let names = || {
            home.with(&Default::default(), |ctx| {
                let db = open_library(ctx.env).unwrap();
                let mctx = model(&db, ctx.env);
                let profile = plugin_model_rs::get_plugin_by_name(&mctx, "p", None)
                    .unwrap()
                    .unwrap();
                let mut names: Vec<String> =
                    plugin_model_rs::dependency::list_dependencies(&mctx, &profile.id)
                        .unwrap()
                        .into_iter()
                        .map(|d| d.reference)
                        .collect();
                names.sort();
                names
            })
        };
        let run = |name: &str| {
            let action = json!({"id": "detach-dependency", "label": "d", "pluginName": name,
                "rootName": "p"});
            let body = json!({"root": "p", "action": action});
            home.json("POST", "/v1/recovery/run", &body.to_string())
        };
        assert_eq!(names(), ["gone@m1", "gone@m2", "keep"]);
        let (status, refused) = run("keep");
        assert_eq!(status, 400, "{refused}");
        assert!(
            refused["message"]
                .as_str()
                .is_some_and(|m| m.contains("keep") && m.contains("library")),
            "{refused}"
        );
        assert_eq!(names(), ["gone@m1", "gone@m2", "keep"]);
        let (status, done) = run("gone");
        assert_eq!(status, 200, "{done}");
        assert_eq!(names(), ["keep"]);
    }
}
