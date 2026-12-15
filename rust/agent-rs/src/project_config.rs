//! `GET /v1/config`, `GET /v1/config/raw` and `PUT /v1/config/raw`
//! (`src/agent/parity-handlers/project-config.ts`), on `apm_rs::project_config`.
//!
//! Held (`None`, nothing written): a project path that is not absolute and normalized, YAML,
//! TOML and file system errors (worded differently here), contents holding U+FFFD in a `PUT`
//! (it may be a lone surrogate), and a `PUT` while `profile-apply.lock` exists (a switch or an
//! apply may be running, and the original then answers 409).
//!
//! The switch registry and the apply flag live in the original sidecar's memory (#846): without
//! that lock, `PUT` answers as if neither were running, a wave 4 cutover gate.

use std::path::{Path, PathBuf};

use apm_rs::manifest::ManifestError;
use apm_rs::project_config::{
    ProjectConfigValidation, faithful, find_project_config, find_project_config_with,
    locate_project_manifest, parse_project_config_contents, summary_json, validate_project_config,
};
use emit_rs::js::trim;
use js_json_rs::JsonValue;
use serde_json::{Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::{Ctx, Request, Response, Target};

const MISSING_PROJECT_CONFIG_MESSAGE: &str =
    "No project config found. Run `ht config init` to create `apm.yml`.";

fn refused(status: u16, error: &str, message: &str) -> Response {
    Response::json(status, &json!({ "error": error, "message": message }))
}

fn missing_project_path() -> Response {
    Response::json(400, &json!({ "error": "projectPath_required" }))
}

fn config_not_found() -> Response {
    refused(404, "config_not_found", MISSING_PROJECT_CONFIG_MESSAGE)
}

fn validation_json(validation: &ProjectConfigValidation) -> Value {
    json!({ "valid": validation.valid, "errors": validation.errors })
}

/// The message of an error this port words as the original does. `None` holds.
fn message(error: ManifestError) -> Option<String> {
    faithful(&error).then_some(error.message)
}

/// `readProjectPathFromQuery`, or the refusal. `None` holds.
fn query_path(request: &Request, target: &Target, ctx: &Ctx) -> Option<Result<String, Response>> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(Err(denied));
    }
    let path = target
        .param("projectPath")
        .or_else(|| target.param("project"))
        .unwrap_or_default();
    let path = trim(&path);
    if path.is_empty() {
        return Some(Err(missing_project_path()));
    }
    crate::is_normalized(path).then(|| Ok(path.to_owned()))
}

/// `evaluateProjectConfigContents`: the validation when it is valid, else the error texts.
/// `None` holds.
fn evaluate(
    contents: &str,
    (root, config_path): &(PathBuf, PathBuf),
) -> Option<Result<ProjectConfigValidation, Vec<String>>> {
    let label = config_path.to_string_lossy();
    Some(
        match parse_project_config_contents(contents, &label, Some(root)) {
            Ok(config) => {
                let validation = validate_project_config(&config);
                if validation.valid {
                    Ok(validation)
                } else {
                    Err(validation.errors)
                }
            }
            Err(error) => Err(vec![message(error)?]),
        },
    )
}

/// `handleInspectGet`.
pub(crate) fn handle_inspect(request: &Request, target: &Target, ctx: &Ctx) -> Option<Response> {
    let path = match query_path(request, target, ctx)? {
        Ok(path) => path,
        Err(response) => return Some(response),
    };
    let config = match find_project_config(Path::new(&path)) {
        Ok(Some(config)) => config,
        Ok(None) => return Some(config_not_found()),
        Err(error) => return Some(refused(400, "invalid_config", &message(error)?)),
    };
    Some(Response::js(&json!({
        "config": summary_json(&config),
        "validation": validation_json(&validate_project_config(&config.config)),
    })))
}

/// `handleRawGet`.
pub(crate) fn handle_raw_get(request: &Request, target: &Target, ctx: &Ctx) -> Option<Response> {
    let path = match query_path(request, target, ctx)? {
        Ok(path) => path,
        Err(response) => return Some(response),
    };
    let Some(located) = locate_project_manifest(Path::new(&path)) else {
        return Some(config_not_found());
    };
    let contents = std::fs::read(&located.1).ok()?;
    let contents = String::from_utf8_lossy(&contents);
    let validation = match evaluate(&contents, &located)? {
        Ok(validation) => validation_json(&validation),
        Err(errors) => json!({ "valid": false, "errors": errors }),
    };
    Some(Response::js(&json!({
        "path": located.1.to_string_lossy(),
        "contents": contents,
        "validation": validation,
    })))
}

/// `handleRawPut`.
pub(crate) fn handle_raw_put(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    if crate::apply_lock_held(ctx) {
        return None;
    }
    let Some(body) = request_json(request) else {
        return Some(Response::json(400, &json!({ "error": "invalid_json" })));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return Some(refused(400, "invalid_body", "Body must be a JSON object"));
    }
    let project = match body.get("projectPath") {
        Some(JsonValue::String(s)) if !trim(s).is_empty() => trim(s),
        _ => return Some(missing_project_path()),
    };
    let Some(JsonValue::String(contents)) = body.get("contents") else {
        return Some(refused(400, "invalid_body", "contents must be a string"));
    };
    if !crate::is_normalized(project)
        || project.contains('\u{fffd}')
        || contents.contains('\u{fffd}')
    {
        return None;
    }
    let start = Path::new(project);
    let Some(located) = locate_project_manifest(start) else {
        return Some(config_not_found());
    };
    let validation = match evaluate(contents, &located)? {
        Ok(validation) => validation,
        Err(errors) => {
            return Some(Response::json(
                400,
                &json!({
                    "error": "invalid_config",
                    "message": "apm.yml failed validation",
                    "validation": { "valid": false, "errors": errors },
                }),
            ));
        }
    };
    // `findProjectConfig` runs after the write: what it answers is settled before, so a hold
    // writes nothing. Its error (`local.toml`) is answered once the file is written.
    let answer = match find_project_config_with(start, contents) {
        Ok(config) => Response::js(&json!({
            "path": located.1.to_string_lossy(),
            "contents": contents,
            "config": summary_json(&config?),
            "validation": validation_json(&validation),
        })),
        Err(error) => refused(500, "config_inspect_failed", &message(error)?),
    };
    std::fs::write(&located.1, contents).ok()?;
    Some(answer)
}

#[cfg(test)]
mod tests {
    use crate::test_support::Home;

    #[test]
    fn holds_touch_nothing() {
        let home = Home::new("project-config");
        let project = home.dot().join("project");
        std::fs::create_dir_all(project.join(".harnesstap")).unwrap();
        let manifest = project.join("apm.yml");
        std::fs::write(&manifest, "name: a\nversion: 1.0.0\n").unwrap();
        let dir = project.to_string_lossy().into_owned();
        let put = |path: &str, contents: &str| {
            home.held(
                "PUT",
                "/v1/config/raw",
                &format!(r#"{{"projectPath":"{path}","contents":"{contents}"}}"#),
            )
        };
        let valid = r"name: b\nversion: 1.0.0\n";
        for path in [
            "project",
            "~/project",
            &format!("{dir}/."),
            &format!("{dir}//"),
        ] {
            assert_eq!(put(path, valid), None, "{path}");
            for route in ["/v1/config", "/v1/config/raw"] {
                let target = format!("{route}?projectPath={path}");
                assert_eq!(home.held("GET", &target, ""), None, "{target}");
            }
        }
        // The YAML parser's message, and a lone surrogate.
        assert_eq!(put(&dir, "name: [\\n"), None);
        assert_eq!(put(&dir, r"name: b\nversion: 1.0.0\n# \ud800"), None);
        // `local.toml` is read after the write: its parser's message holds before it.
        let local = project.join(".harnesstap/local.toml");
        std::fs::write(&local, "a = \n").unwrap();
        assert_eq!(put(&dir, valid), None);
        std::fs::remove_file(&local).unwrap();
        let lock = home.dot().join("profile-apply.lock");
        std::fs::write(&lock, "1\n").unwrap();
        assert_eq!(put(&dir, valid), None);
        // The original's 409 comes before the body checks.
        assert_eq!(home.held("PUT", "/v1/config/raw", "{"), None);
        std::fs::remove_file(&lock).unwrap();
        // A manifest that is a folder.
        std::fs::remove_file(&manifest).unwrap();
        std::fs::create_dir(&manifest).unwrap();
        let target = format!("/v1/config/raw?projectPath={dir}");
        assert_eq!(home.held("GET", &target, ""), None);
        assert_eq!(put(&dir, valid), None);
    }
}
