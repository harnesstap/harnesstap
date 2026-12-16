//! `POST /v1/harness/sync` (`src/agent/harness-sync-handlers.ts`, with
//! `syncConfiguredHarnesses` from `src/services/harness-union-sync.ts`): the body checks, the
//! two refusals (`no_registered_harnesses`, `need_two_harnesses`), the dry run
//! (`serializers_rs::harness_union_sync::dry_run`), which writes nothing, and the sync (`sync`),
//! which writes through the apply's ownership checks, for the home or a project folder (the
//! project's own harness set and Cursor skill mode when it has one; the project registered and
//! a snapshot saved before the writes). An error once its writes have started is the original's
//! `500 harness_sync_failed`.
//!
//! Held (`None`, the original answers): a sync that would remove files, or replace anything
//! with an instruction link, a plugin skill folder or a translation marker (see
//! `serializers_rs::harness_sync_material`), a sync any step of which holds or throws before
//! it writes, a project path that is not absolute (the original resolves it against its own
//! working folder), a project folder with a git `origin` (the original may move path-keyed
//! rows), and a library that cannot be read.

use harness_rs::project_identity::{Identity, find_project_for_root, resolve_project_identity};
use models_rs::harness::{get_harness_preference, get_project_harness_config};
use models_rs::js_trim;
use serde_json::json;
use serializers_rs::base::SerializerTarget;
use serializers_rs::harness_union_sync::SyncScope;

use crate::auth::require_agent_bearer_auth;
use crate::boot::{model, open_library};
use crate::{Ctx, Request, Response};

fn error(status: u16, code: &str, message: &str) -> Response {
    Response::json(status, &json!({ "error": code, "message": message }))
}

/// `uniqueHarnessTargets`: no empties, first occurrence wins.
fn unique_harness_targets(harnesses: &[String]) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    for harness in harnesses {
        if !harness.is_empty() && !out.contains(&harness.as_str()) {
            out.push(harness);
        }
    }
    out
}

/// What the handler reads from the body.
#[derive(Debug, Default, PartialEq)]
struct Body {
    project: Option<String>,
    dry_run: bool,
    plugin_resource_mode: Option<String>,
}

/// The parsed body, or the `400` the handler answers.
fn parse_body(request: &Request) -> Result<Body, Response> {
    let text = String::from_utf8_lossy(&request.body);
    // `request.text()` drops one leading byte order mark.
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    if js_trim(text).is_empty() {
        return Ok(Body::default());
    }
    let Ok(body) = js_json_rs::parse(text) else {
        return Err(error(400, "invalid_json", "Request body must be JSON"));
    };
    match &body {
        js_json_rs::JsonValue::Null
        | js_json_rs::JsonValue::Object(_)
        | js_json_rs::JsonValue::Array(_) => {}
        _ => return Err(error(400, "invalid_body", "Request body must be an object")),
    }
    let project = match body.get("project") {
        Some(js_json_rs::JsonValue::String(s)) if !js_trim(s).is_empty() => {
            Some(js_trim(s).to_owned())
        }
        _ => None,
    };
    let plugin_resource_mode = match body.get("plugin_resource_mode") {
        Some(js_json_rs::JsonValue::String(s))
            if settings_rs::is_plugin_resource_mode(&json!(s)) =>
        {
            Some(s.clone())
        }
        _ => None,
    };
    Ok(Body {
        project,
        dry_run: matches!(body.get("dry_run"), Some(js_json_rs::JsonValue::Bool(true))),
        plugin_resource_mode,
    })
}

pub(crate) fn handle_harness_sync(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let body = match parse_body(request) {
        Ok(body) => body,
        Err(response) => return Some(response),
    };
    let identity = match &body.project {
        Some(path) if !path.starts_with('/') => return None,
        Some(path) => match resolve_project_identity("/", path) {
            identity @ Identity::Path { .. } => Some(identity),
            Identity::Origin { .. } => return None,
        },
        None => None,
    };
    let db = open_library(ctx.env).ok()?;
    let model = model(&db, ctx.env);
    // `resolveConfiguredSelection`: the project's own set when it has one.
    let mut registered = Vec::new();
    let mut skill_cursor_mode = None;
    if let Some(identity) = &identity
        && let Some(project) = find_project_for_root(&model, identity)?.ok()?
        && let Some(config) = get_project_harness_config(&model, &project.id).ok()?
        && !unique_harness_targets(&config.registered_harnesses).is_empty()
    {
        registered = config.registered_harnesses;
        skill_cursor_mode = config.cursor_skill_mode;
    }
    if registered.is_empty() {
        registered = get_harness_preference(&model)
            .ok()?
            .map(|p| p.registered_harnesses)
            .unwrap_or_default();
    }
    let platforms = unique_harness_targets(&registered);
    if platforms.is_empty() {
        return Some(error(
            400,
            "no_registered_harnesses",
            "No harnesses configured. Run ht harness set --harnesses <slugs>.",
        ));
    }
    if platforms.len() < 2 {
        return Some(error(
            400,
            "need_two_harnesses",
            "Add another harness to sync.",
        ));
    }
    let platforms: Vec<String> = platforms.into_iter().map(str::to_owned).collect();
    let mode = body.plugin_resource_mode.unwrap_or_else(|| {
        settings_rs::load_settings(&db_rs::paths::harnesstap_dir(ctx.env)).plugin_resources
    });
    let home_root = plugin_model_rs::claude_pins::resolve_home_root(ctx.env);
    let cwd = std::env::current_dir().ok()?.to_string_lossy().into_owned();
    let project_root = match &identity {
        Some(Identity::Path { root, .. }) => Some(root.clone()),
        _ => None,
    };
    let scope = match &project_root {
        Some(root) => SyncScope {
            target: SerializerTarget::Project,
            root_path: root,
            home_root: &home_root,
            skill_cursor_mode: skill_cursor_mode.as_deref(),
        },
        None => SyncScope::global(&home_root),
    };
    if body.dry_run {
        let payload =
            serializers_rs::harness_union_sync::dry_run(&model, &platforms, scope, &mode, &cwd)
                .ok()?;
        return Some(Response::json(200, &payload));
    }
    match serializers_rs::harness_union_sync::sync(&model, &platforms, scope, &mode, &cwd) {
        Ok(payload) => Some(Response::json(200, &payload)),
        Err(e) if e.starts_with(serializers_rs::HELD_PREFIX) => None,
        // `error.message`: the thrown error's text without its `Error: ` name.
        Err(e) => Some(error(
            500,
            "harness_sync_failed",
            e.strip_prefix("Error: ").unwrap_or(&e),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_drop_empties_and_repeats() {
        let list = ["a", "", "b", "a"].map(String::from);
        assert_eq!(unique_harness_targets(&list), ["a", "b"]);
    }

    #[test]
    fn bodies_parse_as_the_handler_reads_them() {
        let parse = |body: &str| {
            parse_body(&Request {
                body: body.as_bytes().to_vec(),
                ..Request::default()
            })
        };
        let project = |body: &str| parse(body).unwrap().project;
        assert_eq!(parse(" \n").unwrap(), Body::default());
        assert_eq!(parse("null").unwrap(), Body::default());
        assert_eq!(parse("[]").unwrap(), Body::default());
        assert_eq!(project(r#"{"project":"  /p  "}"#).as_deref(), Some("/p"));
        assert_eq!(project(r#"{"project":" "}"#), None);
        assert_eq!(project(r#"{"project":1}"#), None);
        assert_eq!(
            parse(r#"{"dry_run":true,"plugin_resource_mode":"copy"}"#).unwrap(),
            Body {
                project: None,
                dry_run: true,
                plugin_resource_mode: Some("copy".into()),
            }
        );
        assert_eq!(
            parse(r#"{"dry_run":"true","plugin_resource_mode":"hardlink"}"#).unwrap(),
            Body::default()
        );
        assert_eq!(parse(r#"{"dry_run":1}"#).unwrap(), Body::default());
        assert_eq!(parse("1").unwrap_err().status, 400);
        assert_eq!(parse("{").unwrap_err().status, 400);
    }

    #[test]
    fn syncs_are_answered_and_removals_held() {
        let root = std::env::temp_dir().join(format!("agent-rs-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home").to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home.clone());
        let ctx = Ctx {
            token: "t",
            port: 7474,
            version: "0.0.0",
            first_run: false,
            env: &env,
        };
        crate::boot::boot(&env).unwrap();
        let sync = |body: &str| {
            handle_harness_sync(
                &Request {
                    method: "POST".into(),
                    target: "/v1/harness/sync".into(),
                    headers: vec![("Authorization".into(), "Bearer t".into())],
                    body: body.as_bytes().to_vec(),
                },
                &ctx,
            )
            .map(|r| r.status)
        };
        let set = |harnesses: &[&str]| {
            let db = open_library(&env).unwrap();
            models_rs::harness::set_harness_preference(&model(&db, &env), harnesses).unwrap();
        };
        set(&["claude-code"]);
        assert_eq!(sync("{}"), Some(400));
        assert_eq!(sync(r#"{"project":"relative/p1"}"#), None);
        set(&["claude-code", "cursor"]);
        // An empty home: the sync writes nothing and answers.
        assert_eq!(sync("{}"), Some(200));
        let project = root.join("p2").to_string_lossy().into_owned();
        std::fs::create_dir_all(&project).unwrap();
        // A project: registered, a snapshot saved, then the (empty) sync answered.
        assert_eq!(sync(&format!(r#"{{"project":"{project}"}}"#)), Some(200));
        let db = open_library(&env).unwrap();
        let labels: Vec<String> = db
            .conn
            .prepare("SELECT label FROM snapshots")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(labels, ["Before harness sync (claude-code, cursor)"]);
        drop(db);
        assert_eq!(
            sync(&format!(r#"{{"project":"{project}","dry_run":true}}"#)),
            Some(200)
        );

        // A legacy Roo emit the repair would forget (its file is gone): held, as removals are.
        let write = |path: &str, content: &str| {
            let full = std::path::Path::new(&home).join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, content).unwrap();
        };
        let legacy = |sql: &str| {
            let db = open_library(&env).unwrap();
            db.conn.execute_batch(sql).unwrap();
        };
        legacy(&format!(
            "INSERT INTO resources (id, type, name, created_at, updated_at) VALUES ('r-roo', 'rule', 'roo', 'x', 'x'); \
             INSERT INTO resource_materializations (id, resource_id, scope, project_id, root_path, platform_id, path, action, ownership_key, generated_hash, managed_container, created_at, updated_at) \
             VALUES ('m-roo', 'r-roo', 'global', NULL, '{home}', 'roo', '.roomodes', 'edit-file', 'rule:roo', 'sha256:00', 0, 'x', 'x');"
        ));
        assert_eq!(sync("{}"), None);
        legacy("DELETE FROM resource_materializations WHERE id = 'm-roo';");
        assert_eq!(sync("{}"), Some(200));

        // A write that fails once the writes have started: the original's 500.
        write(
            ".claude/agents/helper.md",
            "---\nname: helper\ndescription: A helper agent\n---\n\nHelp.\n",
        );
        let cursor = std::path::Path::new(&home).join(".cursor");
        std::fs::create_dir_all(&cursor).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&cursor, std::fs::Permissions::from_mode(0o555)).unwrap();
        // Root writes through the mode: nothing fails there.
        let enforced = std::fs::write(cursor.join(".probe"), "").is_err();
        let failed = sync("{}");
        std::fs::set_permissions(&cursor, std::fs::Permissions::from_mode(0o755)).unwrap();
        if enforced {
            assert_eq!(failed, Some(500));
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
}
