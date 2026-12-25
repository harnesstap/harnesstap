//! `GET /v1/config`, `GET /v1/config/raw` and `PUT /v1/config/raw`
//! (`src/agent/parity-handlers/project-config.ts`), on `apm_rs::project_config`.
//!
//! A project path that is not absolute is a 400, a config file that cannot be read or written a
//! 500, and a `PUT` while a switch or an apply runs a 409. Everything a `PUT` answers is settled
//! before the file is written.

use std::path::{Path, PathBuf};

use apm_rs::project_config::{
    ProjectConfigValidation, find_project_config, find_project_config_with,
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

fn unusable(error: &str, what: &str, cause: &std::io::Error) -> Response {
    refused(500, error, &format!("apm.yml cannot be {what}: {cause}"))
}

fn validation_json(validation: &ProjectConfigValidation) -> Value {
    json!({ "valid": validation.valid, "errors": validation.errors })
}

/// The normalized project path. A relative one would depend on where the sidecar was started.
pub(crate) fn absolute_project_path(path: &str) -> Result<String, Response> {
    if os_rs::is_absolute(path) {
        return Ok(db_rs::paths::posix_resolve("/", path));
    }
    Err(refused(
        400,
        "invalid_project_path",
        "projectPath must be an absolute path",
    ))
}

/// `readProjectPathFromQuery`, or the refusal.
fn query_path(request: &Request, target: &Target, ctx: &Ctx) -> Result<String, Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Err(denied);
    }
    let path = target
        .param("projectPath")
        .or_else(|| target.param("project"))
        .unwrap_or_default();
    match trim(&path) {
        "" => Err(missing_project_path()),
        path => absolute_project_path(path),
    }
}

/// `evaluateProjectConfigContents`: the validation when it is valid, else the error texts.
fn evaluate(
    contents: &str,
    (root, config_path): &(PathBuf, PathBuf),
) -> Result<ProjectConfigValidation, Vec<String>> {
    let label = config_path.to_string_lossy();
    let config = parse_project_config_contents(contents, &label, Some(root))
        .map_err(|error| vec![error.message])?;
    let validation = validate_project_config(&config);
    if validation.valid {
        Ok(validation)
    } else {
        Err(validation.errors)
    }
}

/// `handleInspectGet`.
pub(crate) fn handle_inspect(request: &Request, target: &Target, ctx: &Ctx) -> Response {
    let path = match query_path(request, target, ctx) {
        Ok(path) => path,
        Err(response) => return response,
    };
    let config = match find_project_config(Path::new(&path)) {
        Ok(Some(config)) => config,
        Ok(None) => return config_not_found(),
        Err(error) => return refused(400, "invalid_config", &error.message),
    };
    Response::js(&json!({
        "config": summary_json(&config),
        "validation": validation_json(&validate_project_config(&config.config)),
    }))
}

/// `handleRawGet`.
pub(crate) fn handle_raw_get(request: &Request, target: &Target, ctx: &Ctx) -> Response {
    let path = match query_path(request, target, ctx) {
        Ok(path) => path,
        Err(response) => return response,
    };
    let Some(located) = locate_project_manifest(Path::new(&path)) else {
        return config_not_found();
    };
    let contents = match std::fs::read(&located.1) {
        Ok(contents) => contents,
        Err(error) => return unusable("config_unreadable", "read", &error),
    };
    let contents = String::from_utf8_lossy(&contents);
    let validation = match evaluate(&contents, &located) {
        Ok(validation) => validation_json(&validation),
        Err(errors) => json!({ "valid": false, "errors": errors }),
    };
    Response::js(&json!({
        "path": located.1.to_string_lossy(),
        "contents": contents,
        "validation": validation,
    }))
}

/// `handleRawPut`.
pub(crate) fn handle_raw_put(request: &Request, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    if crate::apply_lock_held(ctx) || crate::switch::in_progress(ctx) {
        return crate::switch::busy();
    }
    let Some(body) = request_json(request) else {
        return Response::json(400, &json!({ "error": "invalid_json" }));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return refused(400, "invalid_body", "Body must be a JSON object");
    }
    let project = match body.get("projectPath") {
        Some(JsonValue::String(s)) if !trim(s).is_empty() => trim(s),
        _ => return missing_project_path(),
    };
    let Some(JsonValue::String(contents)) = body.get("contents") else {
        return refused(400, "invalid_body", "contents must be a string");
    };
    let project = match absolute_project_path(project) {
        Ok(project) => project,
        Err(response) => return response,
    };
    let start = Path::new(&project);
    let Some(located) = locate_project_manifest(start) else {
        return config_not_found();
    };
    let validation = match evaluate(contents, &located) {
        Ok(validation) => validation,
        Err(errors) => {
            return Response::json(
                400,
                &json!({
                    "error": "invalid_config",
                    "message": "apm.yml failed validation",
                    "validation": { "valid": false, "errors": errors },
                }),
            );
        }
    };
    let answer = match find_project_config_with(start, contents) {
        Ok(Some(config)) => Response::js(&json!({
            "path": located.1.to_string_lossy(),
            "contents": contents,
            "config": summary_json(&config),
            "validation": validation_json(&validation),
        })),
        Ok(None) => return config_not_found(),
        Err(error) => return refused(500, "config_inspect_failed", &error.message),
    };
    if let Err(error) = std::fs::write(&located.1, contents) {
        return unusable("config_unwritable", "written", &error);
    }
    answer
}

#[cfg(test)]
mod tests {
    use crate::test_support::Home;

    #[test]
    fn refusals_touch_nothing() {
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
        for path in ["project", "~/project"] {
            assert_eq!(put(path, valid), Some(400), "{path}");
            for route in ["/v1/config", "/v1/config/raw"] {
                let target = format!("{route}?projectPath={path}");
                assert_eq!(home.held("GET", &target, ""), Some(400), "{target}");
            }
        }
        assert_eq!(put(&dir, "name: [\\n"), Some(400));
        // A `local.toml` that does not parse is reported before the write.
        let local = project.join(".harnesstap/local.toml");
        std::fs::write(&local, "a = \n").unwrap();
        assert_eq!(put(&dir, valid), Some(500));
        std::fs::remove_file(&local).unwrap();
        let lock = home.dot().join("profile-apply.lock");
        std::fs::write(&lock, "1\n").unwrap();
        assert_eq!(put(&dir, valid), Some(409));
        // The 409 comes before the body checks.
        assert_eq!(home.held("PUT", "/v1/config/raw", "{"), Some(409));
        std::fs::remove_file(&lock).unwrap();
        // A manifest that is a folder.
        std::fs::remove_file(&manifest).unwrap();
        std::fs::create_dir(&manifest).unwrap();
        let target = format!("/v1/config/raw?projectPath={dir}");
        assert_eq!(home.held("GET", &target, ""), Some(500));
        assert_eq!(put(&dir, valid), Some(500));
        std::fs::remove_dir(&manifest).unwrap();
        std::fs::write(&manifest, "name: a\nversion: 1.0.0\n").unwrap();
        let body = format!(r#"{{"projectPath":"{dir}/./","contents":"{valid}"}}"#);
        assert_eq!(home.call("PUT", "/v1/config/raw", &body), Some(200));
        let kept = std::fs::read_to_string(&manifest).unwrap();
        assert_eq!(kept, "name: b\nversion: 1.0.0\n");
    }
}
