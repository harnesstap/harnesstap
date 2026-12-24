//! `GET /v1/project/history`, `POST /v1/project/revert` and `POST /v1/revert`
//! (`src/agent/parity-handlers/project-history.ts`): the history of a project, and going back to
//! one of its snapshots or of the home's.
//!
//! A revert stays inside its root (ADR-024) and takes the apply lock, so no switch runs meanwhile.

use db_rs::paths::posix_resolve;
use emit_rs::js::trim;
use fs_layer_rs::profile_apply_lock::{LockRefused, ProfileApplyLock};
use fs_layer_rs::safe_removal::SkipReason;
use fs_layer_rs::snapshot_revert::{
    ResolvedRevert, RevertOptions, RevertPlan, RevertResult, execute_revert, resolve_revert_plan,
    revert_leaves_root,
};
use js_json_rs::JsonValue;
use models_rs::project::{Project, get_project};
use models_rs::snapshot::{get_snapshot, list_snapshots};
use serde_json::{Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::profile_expected::project_for_root;
use crate::{Ctx, Request, Response, Target, switch};

fn refused(status: u16, error: &str, message: &str) -> Response {
    Response::json(status, &json!({ "error": error, "message": message }))
}

fn failed(error: &str, message: impl std::fmt::Display) -> Response {
    refused(500, error, &message.to_string())
}

/// The project of a folder. A relative one would depend on where the sidecar was started.
fn find_project(mctx: &models_rs::Ctx, path: &str) -> Result<Option<Project>, Response> {
    if !path.starts_with('/') {
        return Err(refused(
            400,
            "invalid_project_path",
            "projectPath must be an absolute path",
        ));
    }
    project_for_root(mctx, &posix_resolve("/", path)).map_err(|e| failed("library_unreadable", e))
}

/// `flattenPlatformFiles(..).length`; a state that holds no such files counts none.
fn file_count(state: &Value) -> usize {
    let platforms = state["platform_files"].as_object();
    platforms
        .into_iter()
        .flat_map(|platforms| platforms.values())
        .filter_map(|files| files.as_object().map(serde_json::Map::len))
        .sum()
}

/// `handleHistoryGet`.
pub(crate) fn handle_history(target: &Target, ctx: &Ctx) -> Response {
    let path = target.param("projectPath").unwrap_or_default();
    history(trim(&path), ctx).unwrap_or_else(|refusal| refusal)
}

fn history(path: &str, ctx: &Ctx) -> Result<Response, Response> {
    if path.is_empty() {
        return Err(refused(
            400,
            "project_path_required",
            "projectPath is required",
        ));
    }
    let unreadable = |e: String| failed("library_unreadable", e);
    let db = open_library(ctx.env).map_err(|e| unreadable(e.to_string()))?;
    let mctx = model(&db, ctx.env);
    let Some(project) = find_project(&mctx, path)? else {
        return Ok(Response::json(
            200,
            &json!({ "snapshots": [], "project_linked": false }),
        ));
    };
    let snapshots: Vec<Value> = list_snapshots(&mctx, &project.id)
        .map_err(|e| unreadable(e.to_string()))?
        .iter()
        .map(|s| {
            json!({
                "id": s.id,
                "created_at": s.created_at,
                "label": s.label,
                "file_count": file_count(&s.state),
            })
        })
        .collect();
    Ok(Response::json(
        200,
        &json!({ "snapshots": snapshots, "project_linked": true }),
    ))
}

/// The checks both reverts start with: the body, or the refusal.
fn revert_body(request: &Request, ctx: &Ctx) -> Result<JsonValue, Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Err(denied);
    }
    if switch::in_progress(ctx) {
        return Err(switch::busy());
    }
    request_json(request).ok_or_else(|| Response::json(400, &json!({ "error": "invalid_json" })))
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

/// `resolveRevertPlan`. A stored state that cannot be read, or whose paths lead out of the
/// folder, is refused: nothing of it is put back.
fn plan(mctx: &models_rs::Ctx, id: &str) -> Result<Option<RevertPlan>, Response> {
    let refusal = |why: &str| refused(422, "revert_refused", &format!("Cannot revert {id}: {why}"));
    match resolve_revert_plan(mctx, id) {
        Err(_) => Err(refusal("its stored state cannot be read.")),
        Ok(ResolvedRevert::Error(_)) => Ok(None),
        Ok(ResolvedRevert::Plan(plan)) if !plan.root_path.starts_with('/') => {
            Err(refusal("its folder is not an absolute path."))
        }
        Ok(ResolvedRevert::Plan(plan)) if revert_leaves_root(&plan) => {
            Err(refusal("a path in it leads out of its folder."))
        }
        Ok(ResolvedRevert::Plan(plan)) => Ok(Some(*plan)),
    }
}

/// `executeRevert`: files that are not HarnessTap's or were changed are left as they are. What it
/// cannot do is found by the dry run, before the first write.
fn run(ctx: &Ctx, mctx: &models_rs::Ctx, plan: &RevertPlan) -> Result<RevertResult, Response> {
    let _lock = ProfileApplyLock::acquire(ctx.env).map_err(|e| match e {
        LockRefused::Busy(_) => switch::busy(),
        LockRefused::Io(e) => failed("revert_failed", e),
    })?;
    let go = |dry_run| {
        let options = RevertOptions {
            dry_run,
            force_remove: false,
            apply_id: None,
        };
        execute_revert(mctx, plan, &options).map_err(|e| {
            let what = e
                .strip_prefix("Held: ")
                .map(|e| format!("HarnessTap cannot do this yet: {e}"));
            failed("revert_failed", what.unwrap_or(e))
        })
    };
    go(true)?;
    go(false)
}

/// `handleRevertPost`.
pub(crate) fn handle_project_revert(request: &Request, ctx: &Ctx) -> Response {
    project_revert(request, ctx).unwrap_or_else(|refusal| refusal)
}

fn project_revert(request: &Request, ctx: &Ctx) -> Result<Response, Response> {
    let body = revert_body(request, ctx)?;
    let (id, path) = (field(&body, "snapshotId"), field(&body, "projectPath"));
    if id.is_empty() || path.is_empty() {
        return Err(refused(
            400,
            "invalid_body",
            "snapshotId and projectPath are required",
        ));
    }
    let unreadable = |e: String| failed("library_unreadable", e);
    let db = open_library(ctx.env).map_err(|e| unreadable(e.to_string()))?;
    let mctx = model(&db, ctx.env);
    let not_found = || {
        let message = format!("Snapshot not found: {id}");
        refused(404, "snapshot_not_found", &message)
    };
    let snapshot = get_snapshot(&mctx, id)
        .map_err(|e| unreadable(e.to_string()))?
        .ok_or_else(not_found)?;
    if get_project(&mctx, &snapshot.project_id)
        .map_err(|e| unreadable(e.to_string()))?
        .is_none()
    {
        return Err(refused(
            404,
            "snapshot_project_not_found",
            "Snapshot project not found.",
        ));
    }
    if find_project(&mctx, path)?.is_none_or(|project| project.id != snapshot.project_id) {
        return Err(refused(
            409,
            "snapshot_project_mismatch",
            "Snapshot does not belong to this project.",
        ));
    }
    let plan = plan(&mctx, &snapshot.id)?.ok_or_else(not_found)?;
    let result = run(ctx, &mctx, &plan)?;
    let skipped: Vec<Value> = result.skipped.iter().map(|s| s.to_value()).collect();
    Ok(Response::json(
        200,
        &json!({
            "restored_file_count": result.restored.len(),
            "removed_file_count": result.removed.len(),
            "skipped": skipped,
            "snapshot": {
                "id": snapshot.id,
                "created_at": snapshot.created_at,
                "label": snapshot.label,
            },
        }),
    ))
}

/// `handleSnapshotRevertPost`.
pub(crate) fn handle_revert(request: &Request, ctx: &Ctx) -> Response {
    revert(request, ctx).unwrap_or_else(|refusal| refusal)
}

fn revert(request: &Request, ctx: &Ctx) -> Result<Response, Response> {
    let body = revert_body(request, ctx)?;
    let id = field(&body, "snapshotId");
    if id.is_empty() {
        return Err(refused(400, "invalid_body", "snapshotId is required"));
    }
    let db = open_library(ctx.env).map_err(|e| failed("library_unreadable", e))?;
    let mctx = model(&db, ctx.env);
    let plan = plan(&mctx, id)?.ok_or_else(|| {
        let message = format!("Snapshot not found: {id}");
        refused(404, "snapshot_not_found", &message)
    })?;
    let result = run(ctx, &mctx, &plan)?;
    let skipped = result
        .skipped
        .iter()
        .filter(|s| s.reason != SkipReason::Missing)
        .count();
    Ok(Response::json(
        200,
        &json!({
            "kind": plan.kind.as_str(),
            "restored_file_count": result.restored.len(),
            "removed_file_count": result.removed.len(),
            "skipped_file_count": skipped,
            "snapshot": {
                "id": plan.id,
                "created_at": plan.created_at,
                "label": plan.label,
            },
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Home;
    use harness_rs::project_identity::path_project_id;

    #[test]
    fn counts_files_across_platforms() {
        let state = json!({ "platform_files": { "a": { "x": "1", "y": "2" }, "b": {}, "c": { "x": "3" } } });
        assert_eq!(file_count(&state), 3);
        assert_eq!(file_count(&json!({ "platform_files": { "a": "text" } })), 0);
        assert_eq!(file_count(&json!({})), 0);
    }

    /// A home whose library knows `.harnesstap/project`, with the snapshot `snapshot-1`.
    fn with_snapshot(name: &str, state: Value) -> (Home, String) {
        let home = Home::new(name);
        let project = home.dot().join("project");
        std::fs::create_dir(&project).unwrap();
        let dir = project.to_string_lossy().into_owned();
        home.sql(&format!(
            r#"INSERT INTO projects (id, local_id, name, local_path, created_at)
               VALUES ('p1', '{}', 'project', '{dir}', '2026-01-01');
               INSERT INTO snapshots (id, project_id, label, state, created_at)
               VALUES ('snapshot-1', 'p1', 'l', '{state}', '2026-01-01');"#,
            path_project_id("/", &dir)
        ));
        (home, dir)
    }

    fn body(dir: &str) -> String {
        json!({ "snapshotId": "snapshot-1", "projectPath": dir }).to_string()
    }

    #[test]
    fn a_revert_puts_the_missing_files_back_and_leaves_the_users_own() {
        let state = json!({ "platform_files": { "cursor": { "a.md": "a", "b.md": "b" } } });
        for (name, route) in [("one", "/v1/project/revert"), ("two", "/v1/revert")] {
            let (home, dir) = with_snapshot(&format!("revert-{name}"), state.clone());
            std::fs::write(format!("{dir}/b.md"), "mine").unwrap();
            let (status, answer) = home.json("POST", route, &body(&dir));
            assert_eq!(status, 200, "{answer}");
            assert_eq!(answer["restored_file_count"], 1, "{answer}");
            assert_eq!(answer["snapshot"]["label"], "l");
            let read = |file: &str| std::fs::read_to_string(format!("{dir}/{file}")).unwrap();
            assert_eq!((read("a.md"), read("b.md")), ("a".into(), "mine".into()));
            let history = format!("/v1/project/history?projectPath={dir}/");
            assert_eq!(
                home.json("GET", &history, "").1["snapshots"][0]["file_count"],
                2
            );
        }
    }

    #[test]
    fn a_revert_is_refused_before_it_writes() {
        let state = json!({ "platform_files": { "cursor": { "a.md": "a", "../../out.md": "x" } } });
        let (home, dir) = with_snapshot("revert-refused", state);
        for route in ["/v1/revert", "/v1/project/revert"] {
            let (status, answer) = home.json("POST", route, &body(&dir));
            assert_eq!(status, 422, "{answer}");
        }
        assert!(!std::path::Path::new(&dir).join("a.md").exists());
        assert!(!home.at("out.md").exists());
        let status = |path: &str| home.json("POST", "/v1/project/revert", &body(path)).0;
        assert_eq!(status("/no-such-folder"), 409);
        assert_eq!(status("project"), 400);
        assert_eq!(
            home.json("GET", "/v1/project/history?projectPath=project", "")
                .0,
            400
        );
    }

    #[test]
    fn a_revert_waits_for_no_switch() {
        let state = json!({ "platform_files": { "cursor": { "a.md": "a" } } });
        let (home, dir) = with_snapshot("revert-busy", state);
        let lock = home.with(&Default::default(), |ctx| {
            ProfileApplyLock::acquire(ctx.env).ok().unwrap()
        });
        assert_eq!(home.json("POST", "/v1/revert", &body(&dir)).0, 409);
        assert!(!std::path::Path::new(&dir).join("a.md").exists());
        drop(lock);
        assert_eq!(home.json("POST", "/v1/revert", &body(&dir)).0, 200);
    }
}
