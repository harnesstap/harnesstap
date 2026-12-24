//! `POST /v1/recovery/run` (`handleConstraintRecoveryRun` in
//! `src/agent/constraint-recovery-handlers.ts`, `runConstraintRecovery` in
//! `src/services/constraint-recovery.ts`): runs one recovery action a constraint error offered.
//!
//! Answered: the token check, every body refusal, `Plugin not found` for the root, and as
//! `recovery_failed` or `{ ok: true }`: `detach-dependency` (`removeDependency`, a frozen root
//! included), `create-plugin`, `tag-as-profile`, `clear-override` when the name has no override
//! (nothing is written), and every `sync-install` that throws before it reaches the network (a
//! local or missing source kind, no or several catalog matches, no marketplace or git pin).
//! Only library rows change; neither the original nor this takes the apply lock.
//!
//! Held (`None`, the original answers): `override-version`, `override-resource` and a
//! `clear-override` that removes an override (the overrides writes are not ported), a
//! `sync-install` that installs (one catalog match, marketplace or git pins: the network), a
//! root or `pluginName` holding U+FFFD (maybe a lone surrogate the original echoes) or NUL,
//! an overrides cell the port does not read as the original does, and a library that cannot be
//! read or written. Every hold comes before the first write, but for a library error between
//! `removeDependency`'s dirty mark and its detach (the original's own two steps, idempotent when
//! it runs again).

use emit_rs::js::trim;
use js_json_rs::JsonValue;
use serde_json::json;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::open_path::unechoable;
use crate::{Ctx, Request, Response};

/// `DEPENDENCY_SOURCE_KINDS`.
const DEPENDENCY_SOURCE_KINDS: [&str; 4] = ["local", "marketplace", "git", "catalog"];

/// The names `in` finds on every plain object (`Object.prototype`).
const OBJECT_PROTOTYPE_KEYS: [&str; 12] = [
    "constructor",
    "__defineGetter__",
    "__defineSetter__",
    "hasOwnProperty",
    "__lookupGetter__",
    "__lookupSetter__",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toString",
    "valueOf",
    "__proto__",
    "toLocaleString",
];

fn bad_request(error: &str, message: &str) -> Option<Response> {
    Some(Response::json(
        400,
        &json!({ "error": error, "message": message }),
    ))
}

fn failed(message: String) -> Option<Response> {
    bad_request("recovery_failed", &message)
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
    source_kind: Option<&'a str>,
}

/// `parseRecoveryAction`: the action, or its refusal.
fn parse_action(value: Option<&JsonValue>) -> Result<Action<'_>, Option<Response>> {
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
        source_kind,
    })
}

pub(crate) fn handle_recovery_run(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let Some(body) = request_json(request) else {
        return Some(Response::json(400, &json!({ "error": "invalid_json" })));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return Some(Response::json(400, &json!({ "error": "invalid_body" })));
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

    if unechoable(root) || unechoable(action.plugin_name) {
        return None;
    }
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let Some(root_plugin) = plugin_model_rs::resolve_plugin_selector(&mctx, root).ok()? else {
        return failed(format!("Plugin not found: {root}"));
    };
    let ok = || Some(Response::json(200, &json!({ "ok": true })));
    let plugin_name = action.plugin_name;
    match action.id {
        "detach-dependency" => {
            match plugin_model_rs::dependency::remove_dependency(
                &mctx,
                &root_plugin.id,
                plugin_name,
            ) {
                Ok(true) => ok(),
                Ok(false) => failed(format!("Dependency {plugin_name} not found on {root}")),
                // `markPluginDirty` refuses before the first write.
                Err(e) if e.ends_with(" is frozen and cannot be marked dirty") => failed(e),
                Err(_) => None,
            }
        }
        "clear-override" => {
            let raw: Option<String> = db
                .conn
                .query_row(
                    "SELECT overrides FROM plugins WHERE id = ?",
                    [&root_plugin.id],
                    |row| row.get(0),
                )
                .ok()?;
            if OBJECT_PROTOTYPE_KEYS.contains(&plugin_name) {
                return None;
            }
            // `getPluginOverrides`, then `name in versions`: only a missing name is answered.
            let has_override = match raw.as_deref() {
                None | Some("" | "{}") => false,
                Some(text) => match js_json_rs::parse_bounded(text)?.ok()? {
                    overrides @ JsonValue::Object(_) => match overrides.get("versions") {
                        None | Some(JsonValue::Null) => false,
                        Some(versions @ JsonValue::Object(_)) => {
                            versions.get(plugin_name).is_some()
                        }
                        Some(_) => return None,
                    },
                    _ => return None,
                },
            };
            if has_override {
                return None;
            }
            ok()
        }
        "create-plugin" => {
            let existing = plugin_model_rs::get_plugin_by_name(&mctx, plugin_name, None).ok()?;
            if existing.is_none() {
                plugin_model_rs::create_plugin(
                    &mctx,
                    &plugin_model_rs::CreatePluginInput {
                        name: plugin_name.to_owned(),
                        description: Some(format!("Created to satisfy {root}")),
                        ..Default::default()
                    },
                )
                .ok()?;
            }
            ok()
        }
        "tag-as-profile" => match crate::profile_tag::tag_profile_command(&mctx, plugin_name)? {
            Ok(_) => ok(),
            Err(message) => failed(message),
        },
        "sync-install" => sync_install_refusal(&mctx, &root_plugin.id, root, &action),
        // `override-version`, `override-resource`: the overrides writes are not ported.
        _ => None,
    }
}

/// The `sync-install` throws that come before any install, else `None` (hold).
fn sync_install_refusal(
    mctx: &models_rs::Ctx,
    root_id: &str,
    root: &str,
    action: &Action,
) -> Option<Response> {
    let name = action.plugin_name;
    let Some(kind @ ("catalog" | "marketplace" | "git")) = action.source_kind else {
        return failed(format!(
            "Automated sync-install is only supported for marketplace, catalog and git dependencies. Create or import {name} first (ht plugin create {name})."
        ));
    };
    let dependencies = plugin_model_rs::dependency::list_dependencies(mctx, root_id).ok()?;
    let matches = dependencies
        .iter()
        .filter(|d| {
            let reference = if kind == "git" {
                let r = d.reference.strip_suffix(".git").unwrap_or(&d.reference);
                r.trim_end_matches('/')
            } else {
                d.reference.as_str()
            };
            d.source_kind == kind
                && (d.name == name || reference == name || reference.ends_with(&format!("/{name}")))
        })
        .count();
    match (kind, matches) {
        ("catalog", 0) => failed(format!(
            "Cannot pull {name} from catalog: no catalog dependency on {root}. Use a fully qualified selector (org/catalog/{name})."
        )),
        ("catalog", 2..) => failed(format!(
            "Cannot pull {name}: multiple catalog dependencies match. Use ht plugin pull with org/catalog/{name}."
        )),
        ("marketplace", 0) => failed(format!("No marketplace pin for {name} on {root}")),
        ("git", 0) => failed(format!("No git dependency on {name} in {root}")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// The overrides writes, the installs and the strings the port cannot echo hold before
    /// any write.
    #[test]
    fn hand_backs_write_nothing() {
        let home = std::env::temp_dir().join(format!("agent-rs-recovery-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        let ctx = Ctx {
            token: "t",
            port: 0,
            version: "0",
            first_run: false,
            state: &Default::default(),
            env: &env,
        };
        let db = open_library(&env).unwrap();
        db.conn
            .execute_batch(include_str!("../cases/recovery-run/setup/seed.sql"))
            .unwrap();
        let before = rows(&db.conn);
        let action = |id: &str, extra: &str| {
            format!(
                r#"{{"root":"app","chosenVersion":"1.0.0","action":{{"id":"{id}","label":"l","rootName":"app","versions":["1.0.0"]{extra}}}}}"#
            )
        };
        for body in [
            action("override-version", r#","pluginName":"kid""#),
            action("override-resource", r#","key":"k","winnerPluginName":"w""#),
            action("clear-override", r#","pluginName":"toString""#),
            action("sync-install", r#","pluginName":"cat","sourceKind":"catalog""#),
            action("sync-install", r#","pluginName":"mk","sourceKind":"marketplace""#),
            action("sync-install", r#","pluginName":"gt","sourceKind":"git""#),
            action("create-plugin", r#","pluginName":"x\ud800""#),
            action("create-plugin", r#","pluginName":"x\u0000""#),
            r#"{"root":"ov","action":{"id":"clear-override","label":"l","rootName":"ov","pluginName":"kid"}}"#.into(),
            r#"{"root":"app\ud800","action":{"id":"create-plugin","label":"l","pluginName":"x"}}"#.into(),
        ] {
            let request = Request {
                method: "POST".into(),
                target: "/v1/recovery/run".into(),
                headers: vec![("Authorization".into(), "Bearer t".into())],
                body: body.as_bytes().to_vec(),
            };
            assert_eq!(crate::handle(&request, &ctx), None, "{body}");
        }
        assert_eq!(rows(&db.conn), before);
        std::fs::remove_dir_all(&home).unwrap();
    }
}
