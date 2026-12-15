//! `GET /v1/profiles/cloud` and `POST /v1/profiles/cloud/pull` (`handleBrowse` and `handlePull` in
//! `src/agent/profile-cloud-handlers.ts`), up to their cloud sign-in check.
//!
//! Answered: the token, the pull body checks, then the 401 `auth_required` when
//! `cloud-accounts.json` holds no account (`resolveCatalogAccess`). The catalog settings cannot
//! change that answer: `loadCatalogSettings` catches its errors and nothing is requested yet.
//!
//! Held (`None`, nothing written): any account in `cloud-accounts.json` (what follows refreshes
//! a token, sends a request or writes), what `cloud_auth` holds of that file, and a pull while
//! `profile-apply.lock` exists (a running switch takes it, and the original then answers 409).
//!
//! The switch registry lives in the original sidecar's memory (#846): without that lock, pull
//! answers as if no switch were in progress, a wave 4 cutover gate.

use emit_rs::js::trim;
use js_json_rs::JsonValue;
use serde_json::json;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::{Ctx, Request, Response};

/// `requireCloudAuth` where no account is signed in; `None` holds.
fn auth_required(ctx: &Ctx) -> Option<Response> {
    crate::cloud_auth::no_accounts(ctx).then(|| {
        Response::json(
            401,
            &json!({
                "error": "auth_required",
                "message": "Sign in to a HarnessTap cloud account to browse or pull profiles",
            }),
        )
    })
}

/// `parsePullInput`'s refusal, if any.
fn invalid_input(request: &Request) -> Option<Response> {
    let refuse = |body| Some(Response::json(400, &body));
    let Some(body) = request_json(request) else {
        return refuse(json!({ "error": "invalid_json" }));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return refuse(json!({ "error": "invalid_body" }));
    }
    let filled = |v: &JsonValue| matches!(v, JsonValue::String(s) if !trim(s).is_empty());
    if !body.get("selector").is_some_and(filled) {
        return refuse(json!({
            "error": "invalid_selector",
            "message": "selector must be a non-empty string",
        }));
    }
    if !body.get("as").is_none_or(filled) {
        return refuse(
            json!({ "error": "invalid_as", "message": "as must be a non-empty string" }),
        );
    }
    if !matches!(body.get("use"), None | Some(JsonValue::Bool(_))) {
        return refuse(json!({ "error": "invalid_use", "message": "use must be a boolean" }));
    }
    None
}

/// `handleBrowse`.
pub(crate) fn handle_browse(request: &Request, ctx: &Ctx) -> Option<Response> {
    require_agent_bearer_auth(request, ctx.token).or_else(|| auth_required(ctx))
}

/// `handlePull`.
pub(crate) fn handle_pull(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let dir = db_rs::paths::harnesstap_dir(ctx.env);
    if std::path::Path::new(&dir)
        .join("profile-apply.lock")
        .exists()
    {
        return None;
    }
    invalid_input(request).or_else(|| auth_required(ctx))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every file and folder under `dir`, with the files' bytes.
    fn tree(dir: &std::path::Path) -> Vec<(std::path::PathBuf, Option<Vec<u8>>)> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            out.push((path.clone(), std::fs::read(&path).ok()));
            if path.is_dir() {
                out.extend(tree(&path));
            }
        }
        out.sort();
        out
    }

    #[test]
    fn holds_touch_nothing() {
        let home = std::env::temp_dir().join(format!("agent-rs-cloud-p-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let dot = home.join(".harnesstap");
        std::fs::create_dir_all(&dot).unwrap();
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        let ctx = Ctx {
            token: "t",
            port: 0,
            version: "0",
            first_run: false,
            env: &env,
        };
        let call = |method: &str, target: &str, body: &str| {
            let request = Request {
                method: method.into(),
                target: target.into(),
                headers: vec![("Authorization".into(), "Bearer t".into())],
                body: body.into(),
            };
            let before = tree(&home);
            let response = crate::handle(&request, &ctx);
            assert_eq!(tree(&home), before, "{method} {target} {body}");
            response.map(|r| r.status)
        };
        let browse = || call("GET", "/v1/profiles/cloud?q=a", "");
        let pull = |body: &str| call("POST", "/v1/profiles/cloud/pull", body);
        let valid = r#"{"selector":"o/c/p"}"#;

        let accounts = dot.join("cloud-accounts.json");
        let deep = format!("{}1{}", "[".repeat(200_000), "]".repeat(200_000));
        for text in [
            r#"{"default_account":"a","accounts":{"a":{"accessToken":"x"}}}"#,
            r#"{"default_account":"a","accounts":{"a":{"refreshToken":"x","accessTokenExpiresAt":1}}}"#,
            r#"{"default_account":"a","accounts":{"a":{}}}"#,
            r#"{"accounts":{"a":{"accessToken":"x"}}}"#,
            r#"{"default_account":5,"accounts":{}}"#,
            r#"{"default_account":"\ud800","accounts":{}}"#,
            r#"{"default_account":"a","accounts":[]}"#,
            deep.as_str(),
        ] {
            std::fs::write(&accounts, text).unwrap();
            let label = &text[..text.len().min(80)];
            assert_eq!(browse(), None, "{label}");
            assert_eq!(pull(valid), None, "{label}");
            // The body checks come before the account.
            assert_eq!(pull("{}"), Some(400), "{label}");
        }
        for text in ["", "{", "null", "[]", "{}", r#"{"accounts":null}"#] {
            std::fs::write(&accounts, text).unwrap();
            assert_eq!(browse(), Some(401), "{text}");
            assert_eq!(pull(valid), Some(401), "{text}");
        }

        // A file that cannot be read.
        std::fs::remove_file(&accounts).unwrap();
        std::fs::create_dir(&accounts).unwrap();
        assert_eq!(browse(), None);
        assert_eq!(pull(valid), None);
        std::fs::remove_dir(&accounts).unwrap();

        // A switch may be running: the original's 409 comes before the body checks.
        std::fs::write(dot.join("profile-apply.lock"), "1\n").unwrap();
        assert_eq!(pull(valid), None);
        assert_eq!(pull("{"), None);
        assert_eq!(browse(), Some(401));
        std::fs::remove_dir_all(&home).unwrap();
    }
}
