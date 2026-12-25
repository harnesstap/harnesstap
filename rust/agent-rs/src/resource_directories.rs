//! `GET`, `POST` and `DELETE /v1/library/resource-directories` and
//! `POST /v1/library/resource-directories/rescan` (`src/agent/resource-tracked-directories-handlers.ts`
//! and `src/services/resource-tracked-directories.ts`, on
//! `serializers_rs::resource_tracked_directories` and the ported scanner).
//!
//! Held (`None`, the original answers), decided before anything is written: a custom directory
//! or a request path that is not absolute (the original resolves it against its own working
//! folder), a `null` body (the handler reads `.path` of it and throws), a scan or library write
//! that fails or holds (rolled back), and a tracked-directories file that cannot be written.

use std::path::Path;

use js_json_rs::JsonValue;
use models_rs::resource::{ConflictPolicy, ListFilters, list_resources};
use serde_json::{Value, json};
use serializers_rs::resource_tracked_directories::{
    custom_directories, custom_directory_entry, list_resource_tracked_directories,
    write_custom_directories,
};
use serializers_rs::scan_persist::{
    PersistScanOptions, persist_scan_results, reconcile_local_snapshot_scan,
};
use serializers_rs::scanner::{ScanResult, scan_home_defaults, scan_project};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::health::resolve_home_root_in;
use crate::{Ctx, Request, Response};

pub(crate) fn handle_resource_directories_list(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let harnesstap_dir = db_rs::paths::harnesstap_dir(ctx.env);
    if custom_directories(&harnesstap_dir)?
        .iter()
        .any(|d| !os_rs::is_absolute(d))
    {
        return None;
    }
    // `ensureDbReady`.
    let db = open_library(ctx.env).ok()?;
    let home_root = resolve_home_root_in(ctx.env);
    let directories: Vec<Value> =
        list_resource_tracked_directories(&model(&db, ctx.env), "/", &home_root, &harnesstap_dir)?
            .iter()
            .map(|t| t.json())
            .collect();
    Some(Response::json(200, &json!({ "directories": directories })))
}

fn error(message: impl Into<String>) -> Response {
    Response::json(
        400,
        &json!({ "error": "tracked_directory_failed", "message": message.into() }),
    )
}

/// What every write route reads: the home root and the custom directories, both absolute, or
/// `None` (held).
struct Tracked {
    home: String,
    harnesstap_dir: String,
    custom: Vec<String>,
}

fn tracked(ctx: &Ctx) -> Option<Tracked> {
    let home = resolve_home_root_in(ctx.env);
    let harnesstap_dir = db_rs::paths::harnesstap_dir(ctx.env);
    let custom = custom_directories(&harnesstap_dir)?;
    if !os_rs::is_absolute(&home) || custom.iter().any(|d| !os_rs::is_absolute(d)) {
        return None;
    }
    Some(Tracked {
        home: db_rs::paths::posix_resolve("/", &home),
        harnesstap_dir,
        custom,
    })
}

/// The handlers' body checks: `Ok(path)` as sent (untrimmed), or the 400 answer. `None`: a
/// `null` body (held).
fn body_path(request: &Request) -> Option<Result<String, Response>> {
    let bad = |error: &str, message: &str| {
        Err(Response::json(
            400,
            &json!({ "error": error, "message": message }),
        ))
    };
    let Some(body) = request_json(request) else {
        return Some(bad("invalid_json", "Request body must be JSON"));
    };
    if body == JsonValue::Null {
        return None;
    }
    Some(match body.get("path") {
        Some(JsonValue::String(path)) if !emit_rs::js::trim(path).is_empty() => Ok(path.clone()),
        _ => bad("invalid_path", "path is required"),
    })
}

/// `scanAndPersist(root, undefined, { conflictPolicy: "skip", originRef: root, namespace:
/// "project" })`: the resolved resources.
fn scan_and_persist(
    model: &models_rs::Ctx,
    root: &str,
) -> Result<Vec<models_rs::resource::Resource>, String> {
    let results = scan_project(model, root, None)?;
    let persisted = persist_scan_results(
        model,
        &results,
        PersistScanOptions {
            conflict_policy: Some(ConflictPolicy::Skip),
            namespace: Some("project"),
            origin_ref: Some(root),
        },
    )?;
    reconcile_local_snapshot_scan(model, root, &results, "project")?;
    Ok(persisted.resolved)
}

/// `POST /v1/library/resource-directories` (`addResourceTrackedDirectory`).
pub(crate) fn handle_resource_directory_add(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let db = open_library(ctx.env).ok()?;
    let input = match body_path(request)? {
        Ok(path) => path,
        Err(response) => return Some(response),
    };
    let input = emit_rs::js::trim(&input);
    let state = tracked(ctx).filter(|_| os_rs::is_absolute(input))?;
    let resolved = db_rs::paths::posix_resolve("/", input);
    if !Path::new(&resolved).exists() {
        return Some(error(format!("Directory not found: {resolved}")));
    }
    if resolved == state.home {
        return Some(error(
            "Home directory is already tracked as harness defaults.",
        ));
    }
    if state
        .custom
        .iter()
        .any(|d| db_rs::paths::posix_resolve("/", d) == resolved)
    {
        return Some(error(format!("Directory already tracked: {resolved}")));
    }
    let model = model(&db, ctx.env);
    // The original writes the file, then scans; here the scan runs first in a transaction
    // rolled back when dropped (a hold, an error or a write that fails), then the file.
    let tx = db.conn.unchecked_transaction().ok()?;
    let imported = scan_and_persist(&model, &resolved).ok()?;
    let directory = custom_directory_entry(&model, &resolved)?;
    let mut custom = state.custom;
    custom.push(resolved);
    write_custom_directories(&state.harnesstap_dir, "/", &custom).ok()?;
    tx.commit().ok()?;
    Some(Response::json(
        200,
        &json!({ "directory": directory.json(), "imported_count": imported.len() }),
    ))
}

/// `DELETE /v1/library/resource-directories` (`removeResourceTrackedDirectory`).
pub(crate) fn handle_resource_directory_remove(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    open_library(ctx.env).ok()?;
    let input = match body_path(request)? {
        Ok(path) => path,
        Err(response) => return Some(response),
    };
    let input = emit_rs::js::trim(&input);
    let state = tracked(ctx).filter(|_| os_rs::is_absolute(input))?;
    let resolved = db_rs::paths::posix_resolve("/", input);
    if resolved == state.home {
        return Some(error("Cannot remove home harness defaults."));
    }
    let next: Vec<String> = state
        .custom
        .iter()
        .filter(|d| db_rs::paths::posix_resolve("/", d) != resolved)
        .cloned()
        .collect();
    if next.len() == state.custom.len() {
        return Some(error(format!("Directory not tracked: {resolved}")));
    }
    write_custom_directories(&state.harnesstap_dir, "/", &next).ok()?;
    Some(Response::json(
        200,
        &json!({ "removed": true, "path": input }),
    ))
}

/// `POST /v1/library/resource-directories/rescan` (`rescanResourceTrackedDirectories`). A scan
/// the original would report as skipped with its error is held.
pub(crate) fn handle_resource_directories_rescan(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let db = open_library(ctx.env).ok()?;
    let state = tracked(ctx)?;
    let model = model(&db, ctx.env);
    // Rolled back when dropped: on a hold or an error.
    let tx = db.conn.unchecked_transaction().ok()?;
    // `scanAndPersistHomeDefaults(undefined, homeRoot)`.
    let (results, _warnings) = scan_home_defaults(&model, None, &state.home).ok()?;
    let scanned: Vec<ScanResult> = results
        .into_iter()
        .map(|r| ScanResult {
            platform_id: r.platform_id,
            resources: r.resources,
        })
        .collect();
    let home_imported = persist_scan_results(
        &model,
        &scanned,
        PersistScanOptions {
            conflict_policy: Some(ConflictPolicy::Skip),
            namespace: None,
            origin_ref: Some(&state.home),
        },
    )
    .ok()?
    .resources
    .len();
    reconcile_local_snapshot_scan(&model, &state.home, &scanned, "").ok()?;
    let mut imported_count = home_imported;
    let mut rescanned = vec![json!({
        "path": state.home,
        "kind": "home_default",
        "imported_count": home_imported,
        "skipped": false,
    })];
    for directory in &state.custom {
        let resolved = db_rs::paths::posix_resolve("/", directory);
        if resolved == state.home {
            continue;
        }
        if !Path::new(&resolved).exists() {
            rescanned.push(json!({
                "path": resolved,
                "kind": "custom",
                "imported_count": 0,
                "skipped": true,
                "error": format!("Directory not found: {resolved}"),
            }));
            continue;
        }
        let before: Vec<String> = list_resources(&model, &ListFilters::default())
            .ok()?
            .into_iter()
            .map(|r| r.id)
            .collect();
        let imported = scan_and_persist(&model, &resolved)
            .ok()?
            .iter()
            .filter(|r| !before.contains(&r.id))
            .count();
        imported_count += imported;
        rescanned.push(json!({
            "path": resolved,
            "kind": "custom",
            "imported_count": imported,
            "skipped": false,
        }));
    }
    let directories: Vec<Value> =
        list_resource_tracked_directories(&model, "/", &state.home, &state.harnesstap_dir)?
            .iter()
            .map(|t| t.json())
            .collect();
    tx.commit().ok()?;
    Some(Response::json(
        200,
        &json!({
            "directories": directories,
            "rescanned": rescanned,
            "imported_count": imported_count,
        }),
    ))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relative_custom_directory_is_held() {
        let home = std::env::temp_dir().join(format!("agent-rs-resdirs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        crate::boot::boot(&env).unwrap();
        let ctx = Ctx {
            token: "t",
            port: 7474,
            version: "0.0.0",
            first_run: false,
            state: &Default::default(),
            env: &env,
        };
        let request = Request {
            method: "GET".into(),
            target: "/v1/library/resource-directories".into(),
            headers: vec![("Authorization".into(), "Bearer t".into())],
            body: Vec::new(),
        };
        let file = home.join(".harnesstap/resource-tracked-directories.json");
        std::fs::write(&file, r#"{"directories":["/abs","rel/dir"]}"#).unwrap();
        assert!(handle_resource_directories_list(&request, &ctx).is_none());
        std::fs::write(&file, r#"{"directories":["/abs"]}"#).unwrap();
        assert_eq!(
            handle_resource_directories_list(&request, &ctx)
                .unwrap()
                .status,
            200
        );
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// The home folder branches (a recorded request cannot name the sandbox HOME) and the
    /// holds for relative paths.
    #[test]
    fn home_and_relative_paths() {
        let home = std::env::temp_dir().join(format!("agent-rs-resdirs-w-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        crate::boot::boot(&env).unwrap();
        let ctx = Ctx {
            token: "t",
            port: 7474,
            version: "0.0.0",
            first_run: false,
            state: &Default::default(),
            env: &env,
        };
        let send = |method: &str, path: &str| {
            let body = serde_json::to_vec(&json!({ "path": path })).unwrap();
            let request = Request {
                method: method.into(),
                target: "/v1/library/resource-directories".into(),
                headers: vec![("Authorization".into(), "Bearer t".into())],
                body,
            };
            let response = if method == "POST" {
                handle_resource_directory_add(&request, &ctx)
            } else {
                handle_resource_directory_remove(&request, &ctx)
            }?;
            Some(String::from_utf8(response.body).unwrap())
        };
        let padded = format!(" {home_str}/ ");
        assert_eq!(
            send("POST", &padded).unwrap(),
            r#"{"error":"tracked_directory_failed","message":"Home directory is already tracked as harness defaults."}"#
        );
        assert_eq!(
            send("DELETE", &padded).unwrap(),
            r#"{"error":"tracked_directory_failed","message":"Cannot remove home harness defaults."}"#
        );
        for relative in ["rel/dir", "~/x", "."] {
            assert!(send("POST", relative).is_none());
            assert!(send("DELETE", relative).is_none());
        }
        let null = Request {
            method: "POST".into(),
            target: "/v1/library/resource-directories".into(),
            headers: vec![("Authorization".into(), "Bearer t".into())],
            body: b"null".to_vec(),
        };
        assert!(handle_resource_directory_add(&null, &ctx).is_none());
        let file = home.join(".harnesstap/resource-tracked-directories.json");
        std::fs::write(&file, r#"{"directories":["rel"]}"#).unwrap();
        assert!(send("DELETE", "/abs").is_none());
        assert!(handle_resource_directories_rescan(&null, &ctx).is_none());
        std::fs::remove_dir_all(&home).unwrap();
    }
}
