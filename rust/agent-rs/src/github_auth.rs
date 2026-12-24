//! `GET /v1/github/auth` and `POST /v1/github/auth/logout` (`handleStatus` and `handleLogout` in
//! `src/agent/github-auth-handlers.ts`), over `github-session.json`
//! (`src/config/github-session.ts`), `ensureGithubSessionAccess`
//! (`src/services/github-credentials.ts`) and `resolveGithubAppClientId`
//! (`src/config/github-app.ts`). Neither reads `GH_TOKEN`, `GITHUB_TOKEN` or the `gh` CLI.
//!
//! Held (the original answers), before anything is removed: an expired session with a refresh
//! token while `HARNESSTAP_GITHUB_APP_CLIENT_SECRET` is set (the original refreshes it over the
//! network), a `login` or `name` that is truthy but not a string, and a logout whose session
//! path is a folder or cannot be removed.
//!
//! The device login (`pendingLogin`) lives in the original's process: these answers are the
//! original's with no login pending, and a Rust logout does not clear one.

use js_json_rs::JsonValue;
use serde_json::{Map, Value};

use crate::auth::require_agent_bearer_auth;
use crate::cloud_auth::truthy;
use crate::{Ctx, Request, Response};

const DEFAULT_GITHUB_APP_CLIENT_ID: &str = "Iv23liiaeCAUoGKe2uUx";

fn env_trimmed(ctx: &Ctx, name: &str) -> Option<String> {
    let value = ctx.env.var(name)?;
    let value = emit_rs::js::trim(&value);
    (!value.is_empty()).then(|| value.to_owned())
}

/// `resolveGithubAppClientId`.
fn client_id(ctx: &Ctx) -> String {
    env_trimmed(ctx, "HARNESSTAP_GITHUB_APP_CLIENT_ID")
        .unwrap_or_else(|| DEFAULT_GITHUB_APP_CLIENT_ID.to_owned())
}

fn session_path(ctx: &Ctx) -> String {
    let dir = db_rs::paths::harnesstap_dir(ctx.env);
    db_rs::paths::posix_join(&[&dir, "github-session.json"])
}

/// `loadGithubSession`: the session when it reads, parses and has a `clientId` string and a
/// non-empty `accessToken` string. `None` holds.
fn load_session(path: &str) -> Option<Option<JsonValue>> {
    let Ok(bytes) = std::fs::read(path) else {
        return Some(None);
    };
    let Ok(session) = js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes))? else {
        return Some(None);
    };
    let valid = matches!(session.get("clientId"), Some(JsonValue::String(_)))
        && matches!(session.get("accessToken"), Some(JsonValue::String(t)) if !t.is_empty());
    Some(valid.then_some(session))
}

fn now_seconds() -> f64 {
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    since.as_secs() as f64
}

/// `buildStatus`; `None` where `ensureGithubSessionAccess` would refresh over the network.
fn status(ctx: &Ctx) -> Option<Value> {
    let mut out = Map::new();
    let Some(session) = load_session(&session_path(ctx))? else {
        out.insert("authenticated".into(), false.into());
        out.insert("clientId".into(), client_id(ctx).into());
        return Some(Value::Object(out));
    };
    // `sessionTokenUsable`.
    let expired = matches!(session.get("accessTokenExpiresAt"), Some(JsonValue::Number(at)) if *at <= now_seconds() + 30.0);
    if expired {
        let refresh = session.get("refreshToken").is_some_and(truthy);
        if refresh && env_trimmed(ctx, "HARNESSTAP_GITHUB_APP_CLIENT_SECRET").is_some() {
            return None;
        }
        out.insert("authenticated".into(), false.into());
        out.insert("clientId".into(), client_id(ctx).into());
        return Some(Value::Object(out));
    }
    out.insert("authenticated".into(), true.into());
    for key in ["login", "name"] {
        match session.get(key) {
            // A lone surrogate escape reads as U+FFFD; the original echoes the escape.
            Some(JsonValue::String(s)) if s.contains('\u{FFFD}') => return None,
            Some(JsonValue::String(s)) if !s.is_empty() => {
                out.insert(key.into(), s.clone().into());
            }
            // A truthy non-string is echoed as is; not modelled.
            Some(v) if truthy(v) => return None,
            _ => {}
        }
    }
    let session_client = match session.get("clientId") {
        Some(JsonValue::String(s)) if s.contains('\u{FFFD}') => return None,
        Some(JsonValue::String(s)) if !s.is_empty() => s.clone(),
        _ => client_id(ctx),
    };
    out.insert("clientId".into(), session_client.into());
    Some(Value::Object(out))
}

/// `handleStatus`.
pub(crate) fn handle_github_auth_status(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    Some(Response::json(200, &status(ctx)?))
}

/// `handleLogout`: `clearGithubSession` removes `github-session.json` when it exists (a link is
/// removed, not its target), then `buildStatus`.
pub(crate) fn handle_github_auth_logout(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let path = session_path(ctx);
    // `existsSync` follows links: a dangling link is left alone.
    if std::path::Path::new(&path).exists() {
        // `rmSync` refuses a folder, and the original's fallback then throws.
        if std::fs::symlink_metadata(&path).ok()?.is_dir() {
            return None;
        }
        std::fs::remove_file(&path).ok()?;
    }
    Some(Response::json(200, &status(ctx)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_session(
        name: &str,
        text: Option<&str>,
        vars: &[(&str, &str)],
        check: impl Fn(&Ctx, &str),
    ) {
        let dir = std::env::temp_dir().join(format!(
            "agent-rs-github-auth-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir
            .join("github-session.json")
            .to_string_lossy()
            .into_owned();
        if let Some(text) = text {
            std::fs::write(&path, text).unwrap();
        }
        let home = dir.to_string_lossy().into_owned();
        let env = |key: &str| {
            if key == "HARNESSTAP_HOME" {
                return Some(home.clone());
            }
            vars.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_owned())
        };
        let ctx = Ctx {
            token: "t",
            port: 0,
            version: "",
            first_run: false,
            state: &Default::default(),
            env: &env,
        };
        check(&ctx, &path);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_expired_session_is_held_only_when_it_could_refresh() {
        let text =
            r#"{"clientId":"c","accessToken":"a","accessTokenExpiresAt":1,"refreshToken":"r"}"#;
        let secret = [("HARNESSTAP_GITHUB_APP_CLIENT_SECRET", "s")];
        with_session("refresh", Some(text), &secret, |ctx, _| {
            assert_eq!(status(ctx), None);
        });
        with_session("no-secret", Some(text), &[], |ctx, _| {
            assert_eq!(status(ctx).unwrap()["authenticated"], false);
        });
        with_session(
            "blank-secret",
            Some(text),
            &[("HARNESSTAP_GITHUB_APP_CLIENT_SECRET", " ")],
            |ctx, _| {
                assert_eq!(status(ctx).unwrap()["authenticated"], false);
            },
        );
    }

    #[test]
    fn a_logout_removes_the_session_file_then_answers_unauthenticated() {
        // The original removes the file first, so after it the status needs no refresh.
        let text =
            r#"{"clientId":"c","accessToken":"a","accessTokenExpiresAt":1,"refreshToken":"r"}"#;
        let secret = [("HARNESSTAP_GITHUB_APP_CLIENT_SECRET", "s")];
        with_session("logout", Some(text), &secret, |ctx, path| {
            let request = Request {
                headers: vec![("Authorization".into(), "Bearer t".into())],
                ..Request::default()
            };
            let response = handle_github_auth_logout(&request, ctx).unwrap();
            assert_eq!(response.status, 200);
            assert!(!std::path::Path::new(path).exists());
        });
    }

    #[test]
    fn a_lone_surrogate_in_an_echoed_string_is_held() {
        for text in [
            r#"{"clientId":"c","accessToken":"a","login":"\ud800"}"#,
            r#"{"clientId":"c","accessToken":"a","name":"x\udbff"}"#,
            r#"{"clientId":"\ud800","accessToken":"a"}"#,
        ] {
            with_session("surrogate", Some(text), &[], |ctx, _| {
                assert_eq!(status(ctx), None, "{text}");
            });
        }
    }

    #[test]
    fn a_folder_or_odd_identity_is_held() {
        with_session("folder", None, &[], |ctx, path| {
            std::fs::create_dir(path).unwrap();
            let request = Request {
                headers: vec![("Authorization".into(), "Bearer t".into())],
                ..Request::default()
            };
            assert_eq!(handle_github_auth_logout(&request, ctx), None);
            assert!(std::path::Path::new(path).is_dir());
            // `loadGithubSession` catches the read error: no session.
            assert_eq!(status(ctx).unwrap()["authenticated"], false);
        });
        let text = r#"{"clientId":"","accessToken":"a","login":7,"name":0}"#;
        with_session("login-number", Some(text), &[], |ctx, _| {
            assert_eq!(status(ctx), None);
        });
    }
}
