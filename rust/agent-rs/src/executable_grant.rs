//! `POST /v1/approve` and `POST /v1/deny` (`src/agent/parity-handlers/approve.ts`), on
//! `apm_rs::executable_trust::write_project_executable_grant`.
//!
//! Held (`None`, nothing written): `profile-apply.lock` present (a switch or an apply may be
//! running, and the original then answers 409), a project path that is not absolute and
//! normalized, a path or ref holding U+FFFD (it may be a lone surrogate), and what the writer
//! holds or cannot read or write (YAML and file system messages are the original's).
//!
//! The switch registry and the apply flag live in the original sidecar's memory (#846): without
//! that lock, these answer as if neither were running, a wave 4 cutover gate.

use apm_rs::executable_trust::{GrantSide, TrustError, write_project_executable_grant};
use emit_rs::js::trim;
use js_json_rs::JsonValue;
use serde_json::json;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::{Ctx, Request, Response};

fn refused(error: &str, message: &str) -> Response {
    Response::json(400, &json!({ "error": error, "message": message }))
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

/// Whether `path` is what `join` reads it as, a trailing slash aside.
fn is_normalized(path: &str) -> bool {
    path.starts_with('/')
        && !path.contains("//")
        && !path.split('/').any(|part| matches!(part, "." | ".."))
}

/// `tryHandle`.
pub(crate) fn handle_grant(request: &Request, side: GrantSide, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let Some(body) = request_json(request) else {
        return Some(Response::json(400, &json!({ "error": "invalid_json" })));
    };
    let (project, refs) = match parse_body(&body) {
        Ok(parsed) => parsed,
        Err(response) => return Some(response),
    };
    let lossy = |s: &str| s.contains('\u{fffd}');
    if crate::apply_lock_held(ctx)
        || !is_normalized(project)
        || lossy(project)
        || refs.iter().any(|r| lossy(r))
    {
        return None;
    }
    match write_project_executable_grant(project, side, &refs, None) {
        Ok(()) => Some(Response::json(
            200,
            &json!({
                "written": "project",
                "side": side.as_str(),
                "refs": refs,
                "project_path": project,
            }),
        )),
        Err(TrustError::Thrown(message)) => Some(refused("grant_failed", &message)),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {

    use crate::test_support::Home;

    #[test]
    fn holds_touch_nothing() {
        let home = Home::new("grant");
        let project = home.dot().join("project");
        std::fs::create_dir(&project).unwrap();
        let manifest = project.join("apm.yml");
        let dir = project.to_string_lossy().into_owned();
        let body =
            |path: &str, refs: &str| format!(r#"{{"projectPath":"{path}","refs":[{refs}]}}"#);
        let valid = body(&dir, r#""a/b""#);
        for path in ["/v1/approve", "/v1/deny"] {
            for held in [
                body("project", r#""a/b""#),
                body("~/project", r#""a/b""#),
                body(&format!("{dir}/../project"), r#""a/b""#),
                body(&format!("{dir}//"), r#""a/b""#),
                body(&format!("{dir}/\\ud800"), r#""a/b""#),
                body(&format!("{dir}/missing"), r#""a/b""#),
                body(&dir, r#""a\ud800""#),
                body(&dir, r#""__proto__""#),
            ] {
                assert_eq!(home.held("POST", path, &held), None, "{held}");
            }
            // Other methods belong to the original's 404.
            assert_eq!(home.held("GET", path, ""), None);
            assert_eq!(home.held("post", path, &valid), None);
        }
        for text in ["name: a # note\n", "name: [\n", "a: &x 1\nb: *x\n"] {
            std::fs::write(&manifest, text).unwrap();
            assert_eq!(home.held("POST", "/v1/approve", &valid), None, "{text}");
        }
        std::fs::remove_file(&manifest).unwrap();
        // A switch or an apply may be running. The original checks the body first.
        let lock = home.dot().join("profile-apply.lock");
        std::fs::write(&lock, "1\n").unwrap();
        assert_eq!(home.held("POST", "/v1/approve", &valid), None);
        assert_eq!(home.held("POST", "/v1/approve", "{}"), Some(400));
        std::fs::remove_file(&lock).unwrap();
        assert_eq!(home.call("POST", "/v1/approve", &valid), Some(200));
        assert!(manifest.exists());
    }
}
