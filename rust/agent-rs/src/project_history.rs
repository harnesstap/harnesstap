//! `GET /v1/project/history`, `POST /v1/project/revert` and `POST /v1/revert`
//! (`src/agent/parity-handlers/project-history.ts`): the history of a project, and
//! what the two revert routes refuse. As in the original, the history needs no
//! token.
//!
//! Held (`None`, nothing written): a project path that is not absolute and normalized, a
//! project to move from its path to its git origin (`migratePathProjectToOrigin`), a snapshot whose
//! files are not objects, an id holding U+FFFD, every revert that would run, a revert while
//! `profile-apply.lock` exists (a switch may be running, and the original then answers 409),
//! and a library that cannot be read.
//!
//! The switch registry lives in the original sidecar's memory (#846): without that lock, the
//! reverts answer as if no switch were in progress, a wave 4 cutover gate.

use emit_rs::js::trim;
use fs_layer_rs::snapshot_revert::{ResolvedRevert, resolve_revert_plan};
use harness_rs::project_identity::{find_project_for_root, resolve_project_identity};
use js_json_rs::JsonValue;
use models_rs::project::{Project, get_project};
use models_rs::snapshot::{get_snapshot, list_snapshots};
use serde_json::{Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::{Ctx, Request, Response, Target};

fn refused(status: u16, error: &str, message: &str) -> Response {
    Response::json(status, &json!({ "error": error, "message": message }))
}

/// `findProjectForRoot`. `None` holds.
fn find_project(mctx: &models_rs::Ctx, path: &str) -> Option<Option<Project>> {
    if !crate::is_normalized(path) || path.contains('\u{fffd}') {
        return None;
    }
    find_project_for_root(mctx, &resolve_project_identity("/", path))?.ok()
}

/// `flattenPlatformFiles(..).length`. `None` holds.
fn file_count(state: &Value) -> Option<usize> {
    state
        .get("platform_files")?
        .as_object()?
        .values()
        .map(|files| files.as_object().map(serde_json::Map::len))
        .sum()
}

/// `handleHistoryGet`.
pub(crate) fn handle_history(target: &Target, ctx: &Ctx) -> Option<Response> {
    let path = target.param("projectPath").unwrap_or_default();
    let path = trim(&path);
    if path.is_empty() {
        return Some(refused(
            400,
            "project_path_required",
            "projectPath is required",
        ));
    }
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let Some(project) = find_project(&mctx, path)? else {
        return Some(Response::json(
            200,
            &json!({ "snapshots": [], "project_linked": false }),
        ));
    };
    let snapshots = list_snapshots(&mctx, &project.id)
        .ok()?
        .iter()
        .map(|s| {
            Some(json!({
                "id": s.id,
                "created_at": s.created_at,
                "label": s.label,
                "file_count": file_count(&s.state)?,
            }))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Response::json(
        200,
        &json!({ "snapshots": snapshots, "project_linked": true }),
    ))
}

/// The checks both reverts start with: the body, or the refusal. `None` holds.
fn revert_body(request: &Request, ctx: &Ctx) -> Option<Result<JsonValue, Response>> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(Err(denied));
    }
    if crate::apply_lock_held(ctx) {
        return None;
    }
    Some(
        request_json(request)
            .ok_or_else(|| Response::json(400, &json!({ "error": "invalid_json" }))),
    )
}

/// The trimmed string under `key`, or `""`.
fn field<'a>(body: &'a JsonValue, key: &str) -> &'a str {
    match body {
        JsonValue::Object(_) => match body.get(key) {
            Some(JsonValue::String(s)) => trim(s),
            _ => "",
        },
        _ => "",
    }
}

/// `handleRevertPost`, up to the revert.
pub(crate) fn handle_project_revert(request: &Request, ctx: &Ctx) -> Option<Response> {
    let body = match revert_body(request, ctx)? {
        Ok(body) => body,
        Err(response) => return Some(response),
    };
    let (id, path) = (field(&body, "snapshotId"), field(&body, "projectPath"));
    if id.is_empty() || path.is_empty() {
        return Some(refused(
            400,
            "invalid_body",
            "snapshotId and projectPath are required",
        ));
    }
    if id.contains('\u{fffd}') {
        return None;
    }
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let Some(snapshot) = get_snapshot(&mctx, id).ok()? else {
        let message = format!("Snapshot not found: {id}");
        return Some(refused(404, "snapshot_not_found", &message));
    };
    if get_project(&mctx, &snapshot.project_id).ok()?.is_none() {
        return Some(refused(
            404,
            "snapshot_project_not_found",
            "Snapshot project not found.",
        ));
    }
    match find_project(&mctx, path)? {
        // The revert itself is the original's.
        Some(project) if project.id == snapshot.project_id => None,
        _ => Some(refused(
            409,
            "snapshot_project_mismatch",
            "Snapshot does not belong to this project.",
        )),
    }
}

/// `handleSnapshotRevertPost`, up to the revert.
pub(crate) fn handle_revert(request: &Request, ctx: &Ctx) -> Option<Response> {
    let body = match revert_body(request, ctx)? {
        Ok(body) => body,
        Err(response) => return Some(response),
    };
    let id = field(&body, "snapshotId");
    if id.is_empty() {
        return Some(refused(400, "invalid_body", "snapshotId is required"));
    }
    if id.contains('\u{fffd}') {
        return None;
    }
    let db = open_library(ctx.env).ok()?;
    match resolve_revert_plan(&model(&db, ctx.env), id).ok()? {
        // The revert itself is the original's.
        ResolvedRevert::Plan(_) => None,
        ResolvedRevert::Error(_) => {
            let message = format!("Snapshot not found: {id}");
            Some(refused(404, "snapshot_not_found", &message))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Home;

    #[test]
    fn counts_files_across_platforms() {
        let state = json!({ "platform_files": { "a": { "x": "1", "y": "2" }, "b": {}, "c": { "x": "3" } } });
        assert_eq!(file_count(&state), Some(3));
        assert_eq!(
            file_count(&json!({ "platform_files": { "a": "text" } })),
            None
        );
        assert_eq!(file_count(&json!({})), None);
    }

    #[test]
    fn holds_touch_nothing() {
        let home = Home::new("project-history");
        let project = home.dot().join("project");
        std::fs::create_dir(&project).unwrap();
        let dir = project.to_string_lossy().into_owned();
        for path in ["project", "~/project", &format!("{dir}/..")] {
            let target = format!("/v1/project/history?projectPath={path}");
            assert_eq!(home.call("GET", &target, ""), None, "{path}");
        }
        for path in ["/v1/revert", "/v1/project/revert"] {
            let body = r#"{"snapshotId":"a\ud800","projectPath":"/x"}"#;
            assert_eq!(home.held("POST", path, body), None, "{path}");
            assert_eq!(home.held("post", path, "{"), Some(404), "{path}");
        }
        home.sql(&format!(
            r#"INSERT INTO projects (id, local_id, name, local_path, created_at)
               VALUES ('p1', '{}', 'project', '{dir}', '2026-01-01');
               INSERT INTO snapshots (id, project_id, label, state, created_at)
               VALUES ('snapshot-1', 'p1', 'l', '{{"platform_files":{{}}}}', '2026-01-01'),
                      ('snapshot-2', 'p1', 'l', '{{"platform_files":{{"a":"b"}}}}', '2026-01-01');"#,
            local_id(&dir)
        ));
        let target = format!("/v1/project/history?projectPath={dir}");
        assert_eq!(home.held("GET", &target, ""), None);
        // A revert that would run.
        let body = format!(r#"{{"snapshotId":"snapshot-1","projectPath":"{dir}"}}"#);
        for path in ["/v1/revert", "/v1/project/revert"] {
            assert_eq!(home.held("POST", path, &body), None, "{path}");
        }
        let lock = home.dot().join("profile-apply.lock");
        std::fs::write(&lock, "1\n").unwrap();
        for path in ["/v1/revert", "/v1/project/revert"] {
            assert_eq!(home.held("POST", path, "{"), None, "{path}");
        }
    }

    /// A folder with a git remote is read by its origin, unless a path-keyed project is to be
    /// moved to it.
    #[test]
    fn origin_projects_answer_until_one_is_to_be_moved() {
        let home = Home::new("project-history-origin");
        let project = home.dot().join("repo");
        std::fs::create_dir(&project).unwrap();
        let dir = project.to_string_lossy().into_owned();
        let path_id = local_id(&dir);
        for args in [
            vec!["init", "-q"],
            vec![
                "remote",
                "add",
                "origin",
                "https://example.com/org/repo.git",
            ],
        ] {
            let git = std::process::Command::new("git")
                .args(args)
                .current_dir(&project)
                .status();
            assert!(git.unwrap().success());
        }
        home.sql(
            r#"INSERT INTO projects (id, git_origin, name, local_path, created_at)
               VALUES ('p1', 'https://example.com/org/repo', 'org/repo', '/old', '2026-01-01');
               INSERT INTO snapshots (id, project_id, label, state, created_at)
               VALUES ('snapshot-1', 'p1', 'l', '{"platform_files":{}}', '2026-01-01');"#,
        );
        let history = format!("/v1/project/history?projectPath={dir}");
        assert_eq!(home.held("GET", &history, ""), Some(200));
        // Found, so the revert would run; another project's folder is refused.
        let revert = |path: &str| {
            let body = format!(r#"{{"snapshotId":"snapshot-1","projectPath":"{path}"}}"#);
            home.held("POST", "/v1/project/revert", &body)
        };
        assert_eq!(revert(&dir), None);
        assert_eq!(revert("/no-such-folder"), Some(409));
        home.sql(&format!(
            "INSERT INTO projects (id, local_id, name, local_path, created_at)
             VALUES ('p2', '{path_id}', 'repo', '{dir}', '2026-01-01');"
        ));
        assert_eq!(home.held("GET", &history, ""), None);
    }

    fn local_id(dir: &str) -> String {
        match resolve_project_identity("/", dir) {
            harness_rs::project_identity::Identity::Path { local_id, .. } => local_id,
            other => panic!("{other:?}"),
        }
    }
}
