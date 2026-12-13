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
    is_ap_envelope_path, is_legacy_toml_transport_path, is_zip_bundle_path,
    legacy_toml_transport_rejection,
};
use emit_rs::js::trim;
use js_json_rs::JsonValue;
use serde_json::json;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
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
}
