//! `POST /v1/migrate/detect-import-scope` (`handleMigrateDetectImportScope` in
//! `src/agent/migrate-handlers.ts`, with `detectImportScopeFromFile` in
//! `src/services/migrate-scope.ts`): what an import file holds, read from its path alone.
//!
//! Answered: every body check in the original's order, a path that does not exist, and the
//! scope or the error `detectImportScopeFromFile` throws, with `clientErrorStatus`'s status.
//! Held (`None`, the original answers): a path that is not absolute once trimmed (it resolves
//! against the sidecar's working folder), and a path holding U+FFFD (it may come from a lone
//! surrogate the original keeps) or NUL. Nothing is written either way.

use std::path::Path;

use apm_bundle_rs::{
    BundleError, is_ap_envelope_path, is_legacy_toml_transport_path, is_zip_bundle_path,
    legacy_toml_transport_rejection,
};
use emit_rs::js::trim;
use js_json_rs::JsonValue;
use serde_json::{Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::{Ctx, Request, Response};

/// `clientErrorStatus`: the regex is tested on the whole message, the path included. Its `i`
/// flag without `u` folds ASCII letters only.
fn client_error_status(message: &str) -> u16 {
    const CLIENT: [&str; 11] = [
        "required",
        "unknown",
        "not found",
        "cannot detect",
        "cannot tell",
        "unsupported",
        "choose only one",
        "looks like",
        "provide at least",
        "no longer",
        "toml transport",
    ];
    let lower = message.to_ascii_lowercase();
    if CLIENT.iter().any(|word| lower.contains(word)) {
        400
    } else {
        500
    }
}

/// `detectImportScopeFromFile(resolved)` for a path that exists.
fn detect_import_scope(resolved: &str) -> Result<&'static str, String> {
    if Path::new(resolved).is_dir() {
        if !Path::new(resolved).join("plugin.json").exists() {
            return Err(format!(
                "{resolved} is a directory but has no plugin.json: expected an Agent Plugins package."
            ));
        }
        return Ok("plugin");
    }
    if resolved.to_lowercase().ends_with(".tar.gz") {
        return Ok("workspace");
    }
    if is_ap_envelope_path(resolved) || is_zip_bundle_path(resolved) {
        return Ok("plugin");
    }
    if is_legacy_toml_transport_path(resolved) {
        return Err(legacy_toml_transport_rejection(resolved));
    }
    Err(format!(
        "Cannot tell what {resolved} is. Pass an Agent Plugins package directory, \
         an .ap.json envelope, or a .tar.gz workspace archive."
    ))
}

pub(crate) fn handle_migrate_detect_import_scope(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let Some(body) = request_json(request) else {
        return Some(Response::json(400, &json!({ "error": "invalid_json" })));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return Some(Response::json(400, &json!({ "error": "invalid_body" })));
    }
    let path = match body.get("path") {
        Some(JsonValue::String(path)) if !trim(path).is_empty() => trim(path),
        _ => {
            return Some(Response::json(
                400,
                &json!({ "error": "path_required", "message": "path is required" }),
            ));
        }
    };
    if !path.starts_with('/') || path.contains(['\u{FFFD}', '\0']) {
        return None;
    }
    let resolved = db_rs::paths::posix_resolve("/", path);
    if !Path::new(&resolved).exists() {
        return Some(Response::json(
            400,
            &json!({ "error": "path_not_found", "message": format!("Path not found: {resolved}") }),
        ));
    }
    Some(match detect_import_scope(&resolved) {
        Ok(scope) => Response::json(200, &json!({ "scope": scope })),
        Err(message) => Response::json(
            client_error_status(&message),
            &json!({ "error": "detect_failed", "message": message }),
        ),
    })
}

/// `POST /v1/migrate/export` (`handleMigrateExport`): every body check, the refusals of
/// `resolveExportScope`, "Plugin not found" for a plugin export, and the workspace export of a
/// library with no plugins and no environments (`apm_bundle_rs::migrate_export`). The boot
/// seeds a profile and an environment, so a real library's workspace export still hands back.
/// Held (`None`): a path that is not absolute once trimmed, or holds U+FFFD or NUL; a plugin the
/// library holds, an empty first plugin name, and a resource export (their writers are not
/// ported); a workspace export `migrate_export` holds; and a write that fails (what it made is
/// removed first).
pub(crate) fn handle_migrate_export(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let Some(body) = request_json(request) else {
        return Some(Response::json(400, &json!({ "error": "invalid_json" })));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return Some(Response::json(400, &json!({ "error": "invalid_body" })));
    }
    let text = |key: &str| match body.get(key) {
        Some(JsonValue::String(s)) => Some(s.as_str()),
        _ => None,
    };
    let flag = |key: &str| body.get(key) == Some(&JsonValue::Bool(true));
    let bad = |error: &str, message: &str| {
        Some(Response::json(
            400,
            &json!({ "error": error, "message": message }),
        ))
    };
    if text("environment").is_some_and(|e| !trim(e).is_empty()) {
        return bad(
            "invalid_scope",
            "Environments are no longer exported on their own: they are machine-local \
             secret references. Use workspace to back them up with everything else.",
        );
    }
    let scope = match text("scope") {
        Some(s @ ("workspace" | "plugin" | "resource")) => s,
        _ => {
            return bad(
                "invalid_scope",
                "scope must be workspace, plugin, or resource",
            );
        }
    };
    let path = match text("path").map(trim) {
        Some(path) if !path.is_empty() => path,
        _ => return bad("path_required", "path is required"),
    };
    let plugin = text("plugin");
    match scope {
        "plugin" if plugin.is_none_or(|p| trim(p).is_empty()) => {
            return bad("plugin_required", "plugin is required for plugin export");
        }
        "resource" if text("resource").is_none_or(|r| trim(r).is_empty()) => {
            return bad(
                "resource_required",
                "resource is required for resource export",
            );
        }
        _ => {}
    }
    if !path.starts_with('/') || path.contains(['\u{FFFD}', '\0']) {
        return None;
    }
    let output = db_rs::paths::posix_resolve("/", path);
    // `resolveExportScope`.
    let archive = flag("archive") || output.to_lowercase().ends_with(".zip");
    let refusal = if flag("single_file") && archive {
        Some("Choose a package directory, a .zip, or a .ap.json envelope.".to_owned())
    } else if scope == "resource" && archive {
        Some("Resource export writes a directory or a .ap.json envelope.".to_owned())
    } else {
        None
    };
    let env = ctx.env;
    let refusal = match (refusal, scope) {
        (Some(message), _) => message,
        (None, "plugin") => {
            // `resolvePluginOrThrow`: the first comma-separated name.
            let first = trim(plugin?.split(',').next()?);
            // U+FFFD may be a lone surrogate the original echoes as is.
            if first.is_empty() || first.contains('\u{FFFD}') {
                return None;
            }
            let db = open_library(env).ok()?;
            if plugin_model_rs::get_plugin(&model(&db, env), first)
                .ok()?
                .is_some()
            {
                return None;
            }
            format!("Plugin not found: {first}")
        }
        (None, "workspace") => {
            let dir = db_rs::paths::harnesstap_dir(env);
            let tmp = apm_bundle_rs::migrate_export::node_tmpdir(&|k| env.var(k));
            let prepared = apm_bundle_rs::migrate_export::prepare(&output, &tmp, &dir)?;
            let db = open_library(env).ok()?;
            let export = prepared.plan(&model(&db, env), &dir, flag("include_plugins"))?;
            export.write()?;
            let mut result = export.manifest.as_object()?.clone();
            result.insert("output".into(), json!(output));
            result.insert("scope".into(), json!("workspace"));
            return Some(Response::json(200, &Value::Object(result)));
        }
        _ => return None,
    };
    Some(Response::json(
        client_error_status(&refusal),
        &json!({ "error": "export_failed", "message": refusal }),
    ))
}

/// `POST /v1/migrate/import` (`handleMigrateImport`, `resolveImportScope`,
/// `importScopedMigration`): every body check in the original's order, then what
/// `statSync`, `detectImportScopeFromFile`, the forced scope check and, for a plugin package,
/// `loadVerifiedPackageFiles` throw before anything is written. Rust writes nothing.
/// Held (`None`): a path that is not absolute once trimmed, or holds U+FFFD or NUL; a `stat`
/// error other than a missing file; a workspace archive (`importMigrationState` is not
/// ported); a package that loads (`importApPackageFiles` is not ported); a load error the
/// port does not word like the original (held bundles, YAML, an envelope that is not valid
/// JSON, which Bun words differently, an errno `node_error` does not list); and a message
/// holding U+FFFD (a lone surrogate the original echoes).
pub(crate) fn handle_migrate_import(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let Some(body) = request_json(request) else {
        return Some(Response::json(400, &json!({ "error": "invalid_json" })));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return Some(Response::json(400, &json!({ "error": "invalid_body" })));
    }
    let bad = |error: &str, message: &str| {
        Some(Response::json(
            400,
            &json!({ "error": error, "message": message }),
        ))
    };
    let path = match body.get("path") {
        Some(JsonValue::String(path)) if !trim(path).is_empty() => trim(path),
        _ => return bad("path_required", "path is required"),
    };
    let forced = match body.get("scope") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::String(s)) if s == "environment" => {
            return bad(
                "invalid_scope",
                "Environments are no longer imported on their own: they are machine-local \
                 secret references. Use workspace to restore them with everything else.",
            );
        }
        Some(JsonValue::String(s)) if matches!(s.as_str(), "workspace" | "plugin" | "resource") => {
            Some(s.as_str())
        }
        Some(_) => {
            return bad(
                "invalid_scope",
                "scope must be workspace, plugin, or resource",
            );
        }
    };
    if !path.starts_with('/') || path.contains(['\u{FFFD}', '\0']) {
        return None;
    }
    let resolved = db_rs::paths::posix_resolve("/", path);
    let message = match std::fs::metadata(&resolved) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs_layer_rs::node_error(&e, "stat", &resolved)
        }
        Err(_) => return None,
        Ok(_) => match detect_import_scope(&resolved) {
            Err(message) => message,
            Ok(detected) if forced.is_some_and(|f| f != detected) => format!(
                "Import file looks like {detected} data but --{} was specified.",
                forced?
            ),
            Ok("plugin") => match apm_bundle_rs::load_verified_package_files(&resolved) {
                Err(
                    e @ (BundleError::Error(_)
                    | BundleError::PathEscape(_)
                    | BundleError::Symlink(_)
                    | BundleError::Integrity(_)
                    | BundleError::Zip(_)),
                ) => e.message(),
                _ => return None,
            },
            Ok(_) => return None,
        },
    };
    if message.contains('\u{FFFD}')
        || message.contains(" is not valid JSON: ")
        || message.starts_with("EIO: ")
    {
        return None;
    }
    Some(Response::json(
        client_error_status(&message),
        &json!({ "error": "import_failed", "message": message }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_folds_ascii_only() {
        assert_eq!(client_error_status("/a/NOT FOUND/x is a directory"), 400);
        assert_eq!(client_error_status("/a/b is a directory"), 500);
        // U+212A KELVIN SIGN: `/unknown/i` does not match it without the `u` flag.
        assert_eq!(client_error_status("/a/un\u{212A}nown is a directory"), 500);
    }

    /// Relative paths, U+FFFD (a lone surrogate) and NUL hold.
    #[test]
    fn unanswerable_paths_hold() {
        let env = |_: &str| None;
        let ctx = Ctx {
            token: "t",
            port: 0,
            version: "0",
            first_run: false,
            state: &Default::default(),
            env: &env,
        };
        for body in [
            r#"{"path":"rel/x.tar.gz"}"#,
            r#"{"path":" ./x.zip "}"#,
            r#"{"path":"/tmp/\ud800.zip"}"#,
            "{\"path\":\"/tmp/\u{FFFD}.zip\"}",
            r#"{"path":"/tmp/a\u0000.zip"}"#,
        ] {
            let request = Request {
                method: "POST".into(),
                target: "/v1/migrate/detect-import-scope".into(),
                headers: vec![("Authorization".into(), "Bearer t".into())],
                body: body.as_bytes().to_vec(),
            };
            assert_eq!(crate::handle(&request, &ctx), None, "{body}");
        }
    }

    /// Import hand-backs write nothing: no HOME, no temp folder, no change under the inputs.
    #[test]
    fn import_holds_write_nothing() {
        let base = std::env::temp_dir().join(format!("agent-rs-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (home, tmp, files) = (base.join("home"), base.join("tmp"), base.join("files"));
        std::fs::create_dir_all(files.join("pkg")).unwrap();
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(files.join("pkg/plugin.json"), r#"{"name":"pkg"}"#).unwrap();
        std::fs::create_dir_all(files.join("yaml")).unwrap();
        std::fs::write(files.join("yaml/plugin.json"), "{}").unwrap();
        std::fs::write(files.join("yaml/apm.lock.yaml"), "a: [").unwrap();
        std::fs::write(files.join("w.tar.gz"), "x").unwrap();
        std::fs::write(files.join("file.txt"), "x").unwrap();
        std::fs::write(files.join("bad.ap.json"), "{").unwrap();
        std::fs::write(files.join("deep.ap.json"), "[".repeat(100_000)).unwrap();
        std::fs::write(
            files.join("surrogate.ap.json"),
            r#"{"schema":"\ud800","files":{}}"#,
        )
        .unwrap();
        let listing = || {
            let mut out = Vec::new();
            let mut stack = vec![base.clone()];
            while let Some(dir) = stack.pop() {
                for entry in std::fs::read_dir(&dir).unwrap() {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        stack.push(path.clone());
                    }
                    out.push(path);
                }
            }
            out.sort();
            out
        };
        let before = listing();
        let (home_str, tmp_str) = (
            home.to_string_lossy().into_owned(),
            tmp.to_string_lossy().into_owned(),
        );
        let env = |name: &str| match name {
            "HOME" => Some(home_str.clone()),
            "TMPDIR" => Some(tmp_str.clone()),
            _ => None,
        };
        let ctx = Ctx {
            token: "t",
            port: 0,
            version: "0",
            first_run: false,
            state: &Default::default(),
            env: &env,
        };
        let at = |p: &str| files.join(p).to_string_lossy().into_owned();
        for (path, scope) in [
            ("rel/x.zip".to_owned(), None),
            (at("a\u{FFFD}.zip"), None),
            (at("a\0.zip"), None),
            (at("file.txt/x.zip"), None),
            (at("w.tar.gz"), None),
            (at("w.tar.gz"), Some("workspace")),
            (at("pkg"), None),
            (at("pkg"), Some("plugin")),
            (at("yaml"), None),
            (at("bad.ap.json"), None),
            (at("deep.ap.json"), None),
            (at("surrogate.ap.json"), None),
        ] {
            let request = Request {
                method: "POST".into(),
                target: "/v1/migrate/import".into(),
                headers: vec![("Authorization".into(), "Bearer t".into())],
                body: serde_json::to_vec(&json!({ "path": path, "scope": scope })).unwrap(),
            };
            assert_eq!(crate::handle(&request, &ctx), None, "{path:?}");
        }
        assert_eq!(listing(), before);
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// The workspace export's holds leave nothing behind (no output, no output folder, no temp
    /// folder); a library with no plugins exports to a tar of the original's members.
    #[test]
    fn export_holds_write_nothing() {
        let base = std::env::temp_dir().join(format!("agent-rs-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (home, tmp) = (base.join("home"), base.join("tmp"));
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(base.join("file.txt"), "x").unwrap();
        // A link at the output path is never followed.
        std::os::unix::fs::symlink(base.join("file.txt"), base.join("link.tar.gz")).unwrap();
        let (home_str, tmp_str) = (
            home.to_string_lossy().into_owned(),
            tmp.to_string_lossy().into_owned(),
        );
        let relative_tmp = std::cell::Cell::new(false);
        let env = |name: &str| match name {
            "HOME" => Some(home_str.clone()),
            "TMPDIR" if relative_tmp.get() => Some("rel-tmp".to_owned()),
            "TMPDIR" => Some(tmp_str.clone()),
            _ => None,
        };
        crate::boot::boot(&env).unwrap();
        let ctx = Ctx {
            token: "t",
            port: 0,
            version: "0",
            first_run: false,
            state: &Default::default(),
            env: &env,
        };
        let send = |body: Value| {
            let request = Request {
                method: "POST".into(),
                target: "/v1/migrate/export".into(),
                headers: vec![("Authorization".into(), "Bearer t".into())],
                body: serde_json::to_vec(&body).unwrap(),
            };
            crate::handle(&request, &ctx)
        };
        let at = |p: &str| base.join(p).to_string_lossy().into_owned();
        // The boot's `global default` profile and `default` environment: a plugin export, and a
        // workspace with plugins and environments.
        let plugin = json!({ "scope": "plugin", "path": at("p"), "plugin": "global default" });
        assert_eq!(send(plugin), None);
        let workspace = |path: String| json!({ "scope": "workspace", "path": path });
        assert_eq!(send(workspace(at("out/w.tar.gz"))), None);
        let resource = json!({ "scope": "resource", "path": at("r"), "resource": "skill:x" });
        assert_eq!(send(resource), None);
        rusqlite::Connection::open(home.join(".harnesstap/harnesstap.db"))
            .unwrap()
            .execute_batch("DELETE FROM plugins; DELETE FROM environments;")
            .unwrap();
        for path in [
            "rel/w.tar.gz".to_owned(),
            "/ht-export-root.tar.gz".to_owned(),
            at("file.txt"),
            at("file.txt/sub/w.tar.gz"),
            at("out/$x/w.tar.gz"),
            at("out/a\"b.tar.gz"),
            at("out/a`b.tar.gz"),
            at("out/a\\b.tar.gz"),
            at("out/\u{FFFD}.tar.gz"),
            at("out/a\0.tar.gz"),
            at("link.tar.gz"),
        ] {
            assert_eq!(send(workspace(path.clone())), None, "{path:?} is held");
        }
        // An empty first plugin name, and one holding U+FFFD (a lone surrogate in the body).
        for name in [" , x", "a\u{FFFD}, x"] {
            let plugin = json!({ "scope": "plugin", "path": at("p"), "plugin": name });
            assert_eq!(send(plugin), None, "{name:?}");
        }
        let request = Request {
            method: "POST".into(),
            target: "/v1/migrate/export".into(),
            headers: vec![("Authorization".into(), "Bearer t".into())],
            body: br#"{"scope":"plugin","path":"/tmp/p","plugin":"\ud800"}"#.to_vec(),
        };
        assert_eq!(crate::handle(&request, &ctx), None);
        // A temp folder that is not absolute.
        relative_tmp.set(true);
        assert_eq!(send(workspace(at("out/w.tar.gz"))), None);
        relative_tmp.set(false);
        // An `active-profile.json` that is a folder, or (for a `.json` output) not JSON.
        let pointer = home.join(".harnesstap/active-profile.json");
        let saved = std::fs::read(&pointer).unwrap();
        std::fs::remove_file(&pointer).unwrap();
        std::fs::create_dir(&pointer).unwrap();
        assert_eq!(send(workspace(at("out/w.tar.gz"))), None);
        std::fs::remove_dir(&pointer).unwrap();
        // Not JSON, a lone surrogate escape, or U+FFFD: held for a `.json` output.
        for text in ["{", r#"{"name":"\uD83D"}"#, "{\"name\":\"\u{FFFD}\"}"] {
            std::fs::write(&pointer, text).unwrap();
            assert_eq!(send(workspace(at("out/s.json"))), None, "{text:?}");
        }
        std::fs::write(&pointer, &saved).unwrap();
        assert!(!base.join("out").exists());
        assert_eq!(std::fs::read_to_string(base.join("file.txt")).unwrap(), "x");
        assert_eq!(std::fs::read_dir(&tmp).unwrap().count(), 0);

        let response = send(workspace(at("out/w.tar.gz"))).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(std::fs::read_dir(&tmp).unwrap().count(), 0);
        // A plain gzip stream, with no padding after it.
        let gzip = std::process::Command::new("gzip")
            .args(["-t", &at("out/w.tar.gz")])
            .output()
            .unwrap();
        assert!(gzip.status.success() && gzip.stderr.is_empty(), "{gzip:?}");
        let listing = std::process::Command::new("tar")
            .args(["-tzf", &at("out/w.tar.gz")])
            .output()
            .unwrap();
        let mut members: Vec<&str> = std::str::from_utf8(&listing.stdout)
            .unwrap()
            .lines()
            .collect();
        members.sort_unstable();
        assert_eq!(
            members,
            [
                "./",
                "./active-profile.json",
                "./config.json",
                "./environments/",
                "./manifest.json",
                "./plugins/"
            ]
        );
        std::fs::remove_dir_all(&base).unwrap();
    }
}
