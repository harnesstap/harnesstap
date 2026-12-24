//! `POST /v1/approve` and `POST /v1/deny` (`src/agent/parity-handlers/approve.ts`), on
//! `apm_rs::executable_trust::write_project_executable_grant`.
//!
//! `profile-apply.lock` present or a switch running is a 409, a project path that is not absolute
//! a 400 `invalid_project_path`, and what the writer cannot read, write or rewrite as it was a
//! 400 `grant_failed`, with nothing written.

use apm_rs::executable_trust::{GrantSide, TrustError, write_project_executable_grant};
use emit_rs::js::trim;
use js_json_rs::JsonValue;
use serde_json::json;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::project_config::absolute_project_path;
use crate::{Ctx, Request, Response};

fn refused(error: &str, message: &str) -> Response {
    Response::json(400, &json!({ "error": error, "message": message }))
}

/// Why nothing was granted.
fn failure(error: TrustError, side: GrantSide) -> String {
    match error {
        TrustError::Thrown(message) | TrustError::Model(message) => message,
        TrustError::Policy(e) => e.message,
        TrustError::Yaml(e) => format!("apm.yml cannot be read: {e}"),
        TrustError::Lock(e) => format!("The lockfile cannot be read: {e}"),
        TrustError::Io(e) => format!("apm.yml cannot be read or written: {e}"),
        TrustError::Held(_) => format!(
            "apm.yml holds comments, aliases or values that cannot be rewritten as they are. Add the refs under executables.{} by hand.",
            side.as_str()
        ),
    }
}

/// `parseBody`: the trimmed project path and refs.
fn parse_body(body: &JsonValue) -> Result<(&str, Vec<String>), Response> {
    if !matches!(body, JsonValue::Object(_)) {
        return Err(refused("invalid_body", "Body must be a JSON object"));
    }
    let project = match body.get("projectPath") {
        Some(JsonValue::String(s)) if !trim(s).is_empty() => trim(s),
        _ => return Err(refused("missing_project_path", "projectPath is required")),
    };
    let not_strings = || refused("invalid_refs", "refs must be an array of strings");
    let Some(JsonValue::Array(entries)) = body.get("refs") else {
        return Err(not_strings());
    };
    let mut refs = Vec::new();
    for entry in entries {
        match entry {
            JsonValue::String(s) if !trim(s).is_empty() => refs.push(trim(s).to_owned()),
            _ => return Err(not_strings()),
        }
    }
    if refs.is_empty() {
        return Err(refused(
            "invalid_refs",
            "refs must include at least one package ref",
        ));
    }
    Ok((project, refs))
}

/// `tryHandle`.
pub(crate) fn handle_grant(request: &Request, side: GrantSide, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    let Some(body) = request_json(request) else {
        return Response::json(400, &json!({ "error": "invalid_json" }));
    };
    let (project, refs) = match parse_body(&body) {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    if crate::apply_lock_held(ctx) || crate::switch::in_progress(ctx) {
        return crate::switch::busy();
    }
    let root = match absolute_project_path(project) {
        Ok(root) => root,
        Err(response) => return response,
    };
    match write_project_executable_grant(&root, side, &refs, None) {
        Ok(()) => Response::json(
            200,
            &json!({
                "written": "project",
                "side": side.as_str(),
                "refs": refs,
                "project_path": project,
            }),
        ),
        Err(error) => refused("grant_failed", &failure(error, side)),
    }
}

#[cfg(test)]
mod tests {

    use crate::test_support::Home;

    #[test]
    fn refusals_touch_nothing() {
        let home = Home::new("grant");
        let project = home.dot().join("project");
        std::fs::create_dir(&project).unwrap();
        let manifest = project.join("apm.yml");
        let dir = project.to_string_lossy().into_owned();
        let body =
            |path: &str, refs: &str| format!(r#"{{"projectPath":"{path}","refs":[{refs}]}}"#);
        let valid = body(&dir, r#""a/b""#);
        for path in ["/v1/approve", "/v1/deny"] {
            for refused in [
                body("project", r#""a/b""#),
                body("~/project", r#""a/b""#),
                body(&format!("{dir}/missing"), r#""a/b""#),
                body(&dir, r#""__proto__""#),
            ] {
                assert_eq!(home.held("POST", path, &refused), Some(400), "{refused}");
            }
            assert_eq!(home.held("GET", path, ""), Some(404));
            assert_eq!(home.held("post", path, &valid), Some(404));
        }
        for text in ["name: [\n", "a: &x 1\nb: *x\n"] {
            std::fs::write(&manifest, text).unwrap();
            assert_eq!(
                home.held("POST", "/v1/approve", &valid),
                Some(400),
                "{text}"
            );
        }
        // A grant keeps the comments of the manifest.
        std::fs::write(&manifest, "name: a # note\n").unwrap();
        assert_eq!(home.call("POST", "/v1/approve", &valid), Some(200));
        let granted = std::fs::read_to_string(&manifest).unwrap();
        assert!(granted.starts_with("name: a # note\n") && granted.contains("a/b"));
        std::fs::remove_file(&manifest).unwrap();
        // A switch or an apply may be running. The body is checked first.
        let lock = home.dot().join("profile-apply.lock");
        std::fs::write(&lock, "1\n").unwrap();
        assert_eq!(home.held("POST", "/v1/approve", &valid), Some(409));
        assert_eq!(home.held("POST", "/v1/approve", "{}"), Some(400));
        std::fs::remove_file(&lock).unwrap();
        assert_eq!(home.call("POST", "/v1/approve", &valid), Some(200));
        assert!(manifest.exists());
        let around = body(&format!("{dir}/../project//"), r#""a/c""#);
        let (status, answer) = home.json("POST", "/v1/approve", &around);
        assert_eq!(
            (status, &answer["project_path"]),
            (200, &serde_json::json!(format!("{dir}/../project//")))
        );
        assert!(std::fs::read_to_string(&manifest).unwrap().contains("a/c"));
    }
}
