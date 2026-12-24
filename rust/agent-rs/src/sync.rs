//! `POST /v1/harness/sync` (`src/agent/harness-sync-handlers.ts`, with
//! `syncConfiguredHarnesses` from `src/services/harness-union-sync.ts`): the body checks, the
//! two refusals (`no_registered_harnesses`, `need_two_harnesses`), the dry run, which writes
//! nothing, and the sync (`serializers_rs::harness_union_sync::sync_configured`), which writes
//! through the apply's ownership checks, for the home or a project folder (the project's own
//! harness set and Cursor skill mode when it has one; the project registered and a snapshot
//! saved before the writes). An error once its writes have started is the original's
//! `500 harness_sync_failed`.
//!
//! Held (`None`, the original answers): a sync any step of which holds or throws before it
//! writes (what holds is in `serializers_rs::harness_sync_material` and `materialize`), a
//! project path that is not absolute (the original resolves it against its own working folder),
//! a project folder with a git `origin` (the original may move path-keyed rows), and a library
//! that cannot be read.

use harness_rs::project_identity::{Identity, resolve_project_identity};
use models_rs::js_trim;
use serde_json::json;
use serializers_rs::harness_union_sync::{SyncError, SyncRequest, sync_configured};

use crate::auth::require_agent_bearer_auth;
use crate::boot::{model, open_library};
use crate::{Ctx, Request, Response};

fn error(status: u16, code: &str, message: &str) -> Response {
    Response::json(status, &json!({ "error": code, "message": message }))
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
    let cwd = std::env::current_dir().ok()?.to_string_lossy().into_owned();
    let mut stderr = Vec::new();
    let answer = sync_configured(
        &model,
        &SyncRequest {
            project: identity.as_ref(),
            dry_run: body.dry_run,
            plugin_resource_mode: body.plugin_resource_mode.as_deref(),
            cwd: &cwd,
        },
        &mut stderr,
    );
    for line in stderr {
        eprintln!("{line}");
    }
    let refused = match answer {
        Ok(payload) => return Some(Response::json(200, &payload)),
        Err(refused) => refused,
    };
    let (status, code) = match &refused {
        SyncError::NoHarnesses => (400, "no_registered_harnesses"),
        SyncError::NeedTwoHarnesses => (400, "need_two_harnesses"),
        SyncError::Failed(_) => (500, "harness_sync_failed"),
        SyncError::Held => return None,
    };
    Some(error(status, code, refused.message()))
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn syncs_and_removals_are_answered() {
        let root = std::env::temp_dir().join(format!("agent-rs-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home").to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home.clone());
        let ctx = Ctx {
            token: "t",
            port: 7474,
            version: "0.0.0",
            first_run: false,
            state: &Default::default(),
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

        // A legacy Roo emit whose file is gone: the repair forgets its row.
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
        assert_eq!(sync("{}"), Some(200));
        let left: i64 = open_library(&env)
            .unwrap()
            .conn
            .query_row(
                "SELECT count(*) FROM resource_materializations WHERE id = 'm-roo'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 0);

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
