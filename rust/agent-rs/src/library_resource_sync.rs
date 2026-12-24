//! `POST /v1/library/resources/:selector/sync`, `/pull` and `/version` (`handleSync`,
//! `handlePull` and `handleVersion` in `src/agent/parity-handlers/resource-mutate.ts`).

use emit_rs::js::trim;
use js_json_rs::JsonValue;
use models_rs::resource::{
    ConflictPolicy, ResolveMode, Resource, ResourceLookup, list_linked_resources,
    list_plugin_resources_by_origin_ref, resolve_resource,
};
use plugin_model_rs::composition::format_plugin_ref;
use serde_json::{Value, json};

use crate::boot::{model, open_library};
use crate::host_plugin_source::{Host, VersionError};
use crate::library_plugins::library_unavailable;
use crate::library_resource_edit::{error, is_forced, missing, object_or_empty};
use crate::library_resource_files::{
    decode_uri_component, invalid_selector, match_entry, parse_untracked_selector,
};
use crate::resource_sync::{Options, Synced, switch_version, sync_linked, sync_plugin};
use crate::{Ctx, Request, Response, Target};

/// The raw selector and the action of the paths above.
pub(crate) fn action(pathname: &str) -> Option<(&str, &str)> {
    let rest = pathname.strip_prefix("/v1/library/resources/")?;
    rest.split_once('/').filter(|(selector, action)| {
        !selector.is_empty() && matches!(*action, "sync" | "pull" | "version")
    })
}

pub(crate) fn handle_library_resource_sync(
    request: &Request,
    target: &Target,
    ctx: &Ctx,
) -> Response {
    let (raw, action) = action(&target.pathname).unwrap_or_default();
    let selector = decode_uri_component(raw).unwrap_or_else(|| raw.to_owned());
    let trimmed = trim(&selector);
    if trimmed.is_empty() {
        return invalid_selector();
    }
    if parse_untracked_selector(trimmed).is_some() {
        return missing(trimmed);
    }
    let body = match object_or_empty(request) {
        Ok(body) => body,
        Err(answer) => return answer,
    };
    match action {
        "sync" => sync(trimmed, &body, target, ctx),
        "pull" => plugin_action(trimmed, None, ctx),
        _ => match body.get("version") {
            Some(JsonValue::String(version)) if !trim(version).is_empty() => {
                plugin_action(trimmed, Some(trim(version)), ctx)
            }
            _ => error(400, "invalid_version", "version is required"),
        },
    }
}

fn ambiguous(trimmed: &str, matches: &[Resource]) -> Response {
    let matches: Vec<Value> = matches.iter().map(match_entry).collect();
    Response::json(
        409,
        &json!({
            "error": "ambiguous",
            "message": format!("Ambiguous resource name: {trimmed}"),
            "matches": matches,
        }),
    )
}

fn summary(synced: &Synced) -> Value {
    let list = |rows: &[Resource]| rows.iter().map(match_entry).collect::<Vec<Value>>();
    let stale = synced.stale.iter();
    json!({
        "checked": synced.checked,
        "updated": list(&synced.updated),
        "unchanged": list(&synced.unchanged),
        "skipped": list(&synced.skipped),
        "stale": stale
            .map(|(row, reason)| json!({"resource": match_entry(row), "reason": reason}))
            .collect::<Vec<Value>>(),
    })
}

/// The answer to a sync that failed; `code` for what has no code of its own.
fn sync_error(message: &str, code: &str) -> Response {
    if message.ends_with(" is an authored plugin; there is no upstream to sync from") {
        return error(400, "sync_not_allowed", message);
    }
    if message.starts_with("Resource conflict:") {
        return error(409, "resource_conflict", message);
    }
    error(500, code, message)
}

fn sync(trimmed: &str, body: &JsonValue, target: &Target, ctx: &Ctx) -> Response {
    let asked = match body.get("on_conflict") {
        Some(JsonValue::Null) => None,
        Some(JsonValue::String(text)) => Some(text.clone()),
        Some(_) => Some("?".to_owned()),
        None => target.param("on_conflict"),
    };
    let policy = match asked.as_deref() {
        None | Some("" | "fail") => ConflictPolicy::Fail,
        Some("overwrite") => ConflictPolicy::Overwrite,
        Some("ignore") => ConflictPolicy::Skip,
        Some(_) => {
            return error(
                400,
                "invalid_on_conflict",
                "on_conflict must be overwrite, ignore, or fail",
            );
        }
    };
    let options = Options {
        policy,
        dry_run: is_forced(body.get("dry_run")),
        force: is_forced(body.get("force")),
    };
    let Ok(db) = open_library(ctx.env) else {
        return library_unavailable();
    };
    let mctx = model(&db, ctx.env);
    let plugin = match resolve_resource(&mctx, trimmed, ResolveMode::Compose) {
        Err(_) => return library_unavailable(),
        Ok(ResourceLookup::Ambiguous { matches }) => return ambiguous(trimmed, &matches),
        Ok(ResourceLookup::Found { resource }) if resource.resource_type == "plugin" => {
            Some(resource)
        }
        Ok(_) => match list_linked_resources(&mctx, Some(trimmed)) {
            Ok(linked) if linked.is_empty() => return missing(trimmed),
            Ok(_) => None,
            Err(_) => return library_unavailable(),
        },
    };
    let host = Host::of(ctx);
    let done = match &plugin {
        Some(pin) => sync_plugin(&mctx, &host, pin, None, &options),
        None => sync_linked(&mctx, &host, Some(trimmed), &options),
    };
    match done {
        Ok(synced) => {
            let mut answer = json!({"dry_run": options.dry_run});
            if let (Some(answer), Value::Object(rows)) = (answer.as_object_mut(), summary(&synced))
            {
                answer.extend(rows);
            }
            Response::js(&answer)
        }
        Err(message) => sync_error(&message, "sync_failed"),
    }
}

/// `/pull`, or `/version` with the version to switch to.
fn plugin_action(trimmed: &str, version: Option<&str>, ctx: &Ctx) -> Response {
    let Ok(db) = open_library(ctx.env) else {
        return library_unavailable();
    };
    let mctx = model(&db, ctx.env);
    let resource = match resolve_resource(&mctx, trimmed, ResolveMode::Compose) {
        Err(_) => return library_unavailable(),
        Ok(ResourceLookup::Found { resource }) => *resource,
        Ok(ResourceLookup::Ambiguous { matches }) => return ambiguous(trimmed, &matches),
        Ok(ResourceLookup::NotFound) => {
            let reference = ["plugin:", "plugin_pin:"]
                .iter()
                .find_map(|prefix| trimmed.strip_prefix(prefix))
                .unwrap_or(trimmed);
            match list_plugin_resources_by_origin_ref(&mctx, reference) {
                Err(_) => return library_unavailable(),
                Ok(mut rows) if rows.len() == 1 => rows.swap_remove(0),
                Ok(rows) if rows.is_empty() => return missing(trimmed),
                Ok(rows) => return ambiguous(trimmed, &rows),
            }
        }
    };
    if resource.resource_type != "plugin" {
        let message = format!("Resource {} is not a plugin", resource.name);
        return error(400, "not_plugin", &message);
    }
    let host = Host::of(ctx);
    let done = match version {
        None => host
            .pull(
                &crate::resource_sync::now(&mctx),
                &format_plugin_ref(&resource),
            )
            .map(|info| {
                json!({
                    "current_version": info.current_version,
                    "advertised_version": info.advertised_version,
                    "available_versions": info.available_versions,
                })
            }),
        Some(version) => switch_version(&mctx, &host, &resource, version).map(|(path, synced)| {
            json!({
                "version": version,
                "install_path": path,
                "sync": summary(&synced),
            })
        }),
    };
    match done {
        Ok(answer) => Response::js(&answer),
        Err(VersionError { code, message }) => match code {
            "version_not_found" => error(404, code, &message),
            "version_switch_failed" => sync_error(&message, code),
            _ => error(400, code, &message),
        },
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use serde_json::json;

    use crate::git::tests::{commit, repository, run};
    use crate::test_support::Home;

    fn manifest(version: &str) -> String {
        json!({"name": "tool", "version": version}).to_string()
    }

    /// The marketplace `market`, a repository of the home with the plugin `tool` 1.0.0, tagged,
    /// registered with HarnessTap.
    pub(crate) fn marketplace(home: &Home) {
        let list = json!({"name": "market", "owner": {"name": "o"}, "plugins": [
            {"name": "tool", "source": "./plugins/tool", "version": "1.0.0"}
        ]});
        let dir = home.at("market-repo");
        repository(
            &dir,
            &[
                (".claude-plugin/marketplace.json", &list.to_string()),
                (
                    "plugins/tool/.claude-plugin/plugin.json",
                    &manifest("1.0.0"),
                ),
                (
                    "plugins/tool/skills/one/SKILL.md",
                    "---\nname: one\ndescription: First\n---\nOne\n",
                ),
            ],
        );
        run(&dir, &["tag", "v1.0.0"]);
        home.write(
            ".harnesstap/config.jsonc",
            &json!({"plugins": {"marketplaces": [
                {"name": "market", "url": dir.to_str().unwrap(), "platforms": ["claude-code"]}
            ]}})
            .to_string(),
        );
    }

    /// The pin of `tool@market`.
    fn pin(home: &Home) {
        home.sql(
            "INSERT INTO resources (id, type, name, namespace, origin_kind, origin_ref, metadata, content, created_at, updated_at) VALUES
               ('01ARZ3NDEKTSV4RRFFQ69G5FAV', 'plugin', 'tool', 'market', 'marketplace_link', 'tool@market', '{\"source_kind\":\"marketplace\"}', '', 't', 't')",
        );
    }

    fn second_version(home: &Home) {
        let dir = home.at("market-repo");
        commit(
            &dir,
            &[
                (
                    "plugins/tool/.claude-plugin/plugin.json",
                    &manifest("2.0.0"),
                ),
                (
                    "plugins/tool/skills/one/SKILL.md",
                    "---\nname: one\ndescription: First\n---\nTwo\n",
                ),
            ],
        );
        run(&dir, &["tag", "v2.0.0"]);
    }

    const PIN: &str = "/v1/library/resources/plugin:tool@market";

    #[test]
    fn versions_are_pulled_switched_and_synced() {
        let home = Home::new("resource-sync");
        marketplace(&home);
        second_version(&home);
        pin(&home);
        let (status, answer) = home.json("POST", &format!("{PIN}/pull"), "");
        assert_eq!(status, 200, "{answer}");
        assert_eq!(answer["advertised_version"], "2.0.0", "{answer}");
        assert_eq!(answer["available_versions"][1]["git_ref"], "v1.0.0");

        let version = |v: &str| json!({ "version": v }).to_string();
        let to = format!("{PIN}/version");
        let (status, answer) = home.json("POST", &to, &version("1.0.0"));
        assert_eq!(status, 200, "{answer}");
        assert_eq!(answer["sync"]["updated"][0]["name"], "one", "{answer}");
        let skill = ".claude/plugins/cache/market/tool/1.0.0/skills/one/SKILL.md";
        assert!(home.read(skill).unwrap().ends_with("One\n"));
        let installed = home.read(".claude/plugins/installed_plugins.json").unwrap();
        assert!(installed.contains("cache/market/tool/1.0.0"), "{installed}");

        let (status, answer) = home.json("POST", &to, &version("2.0.0"));
        assert_eq!(status, 200, "{answer}");
        let stored = "SELECT COUNT(*) FROM resources WHERE name = 'one' AND content LIKE '%Two%'";
        assert_eq!(home.count(stored), 1);
        assert_eq!(
            home.count("SELECT COUNT(*) FROM plugins WHERE name = 'tool'"),
            2
        );

        let (status, answer) = home.json("POST", &format!("{PIN}/sync"), "");
        assert_eq!(status, 200, "{answer}");
        assert_eq!(answer["unchanged"].as_array().unwrap().len(), 1, "{answer}");

        let (status, answer) = home.json("POST", &to, &version("9.9.9"));
        assert_eq!(
            (status, &answer["error"]),
            (404, &json!("version_not_found"))
        );
        let (status, answer) = home.json("POST", &to, &version("../../x"));
        assert_eq!(status, 404, "{answer}");
        assert!(!home.at(".claude/plugins/x").exists());
    }

    #[test]
    fn a_sync_refuses_a_tree_that_leads_out_and_keeps_another_origin() {
        let home = Home::new("resource-sync-refused");
        pin(&home);
        let root = ".claude/plugins/cache/market/tool/1.0.0";
        home.write(
            &format!("{root}/.claude-plugin/plugin.json"),
            &manifest("1.0.0"),
        );
        home.write(
            &format!("{root}/skills/one/SKILL.md"),
            "---\nname: one\ndescription: First\n---\nOne\n",
        );
        home.sql(
            "INSERT INTO resources (id, type, name, namespace, content, created_at, updated_at)
               VALUES ('mine', 'skill', 'one', 'tool', 'Mine', 't', 't')",
        );
        let to = format!("{PIN}/sync");
        let (status, answer) = home.json("POST", &to, r#"{"dry_run":true,"on_conflict":"ignore"}"#);
        assert_eq!(status, 200, "{answer}");
        assert_eq!(answer["skipped"][0]["id"], "mine");
        for policy in ["overwrite", "fail"] {
            let body = json!({ "on_conflict": policy }).to_string();
            let (status, answer) = home.json("POST", &to, &body);
            assert_eq!(
                (status, &answer["error"]),
                (409, &json!("resource_conflict")),
                "{answer}"
            );
        }
        assert_eq!(
            home.count("SELECT COUNT(*) FROM resources WHERE content = 'Mine'"),
            1
        );
        assert_eq!(
            home.count("SELECT COUNT(*) FROM plugins WHERE name = 'tool'"),
            0
        );

        home.write("secret/SKILL.md", "---\nname: s\ndescription: S\n---\nS\n");
        std::os::unix::fs::symlink(home.at("secret"), home.at(&format!("{root}/skills/two")))
            .unwrap();
        let (status, answer) =
            home.json("POST", &to, r#"{"force":true,"on_conflict":"overwrite"}"#);
        assert_eq!(status, 500, "{answer}");
        assert_eq!(home.count("SELECT COUNT(*) FROM resources"), 2);
        assert!(!home.at(".harnesstap/cache/packages").exists());
    }

    #[test]
    fn requests_that_are_refused() {
        let home = Home::new("resource-sync-requests");
        home.sql(
            "INSERT INTO resources (id, type, name, content, created_at, updated_at)
               VALUES ('r', 'rule', 'style', 'S', 't', 't')",
        );
        for (path, body, status, code) in [
            ("none/sync", "", 404, "not_found"),
            ("untracked:rule:x/sync", "", 404, "not_found"),
            ("%20/pull", "", 400, "invalid_selector"),
            ("rule:style/sync", "[]", 400, "invalid_json"),
            (
                "rule:style/sync",
                r#"{"on_conflict":"x"}"#,
                400,
                "invalid_on_conflict",
            ),
            ("rule:style/pull", "", 400, "not_plugin"),
            ("rule:style/version", "{}", 400, "invalid_version"),
            (
                "rule:style/version",
                r#"{"version":"1.0.0"}"#,
                400,
                "not_plugin",
            ),
        ] {
            let target = format!("/v1/library/resources/{path}");
            let (got, answer) = home.json("POST", &target, body);
            assert_eq!(
                (got, &answer["error"]),
                (status, &json!(code)),
                "{path} {body}"
            );
        }
    }
}
