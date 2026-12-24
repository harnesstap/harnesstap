//! `/v1/github/auth` with its login, poll, cancel and logout
//! (`src/agent/github-auth-handlers.ts`), over `github-session.json`
//! (`src/config/github-session.ts`). None of them reads `GH_TOKEN`, `GITHUB_TOKEN` or the `gh`
//! CLI.

use std::path::Path;

use cloud_rs::device_login::{Poll, github_client_id, save_github_session};
use js_json_rs::JsonValue;
use serde_json::{Map, Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::device_login::{Words, with_run};
use crate::{Ctx, Request, Response};

fn session_path(ctx: &Ctx) -> String {
    let dir = db_rs::paths::harnesstap_dir(ctx.env);
    db_rs::paths::posix_join(&[&dir, "github-session.json"])
}

/// `loadGithubSession`: the session when it reads, parses and has a `clientId` string and a
/// non-empty `accessToken` string.
fn load_session(path: &str) -> Option<Value> {
    let bytes = std::fs::read(path).ok()?;
    let session = js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes))?.ok()?;
    let valid = matches!(session.get("clientId"), Some(JsonValue::String(_)))
        && matches!(session.get("accessToken"), Some(JsonValue::String(t)) if !t.is_empty());
    session.to_value().filter(|_| valid)
}

/// `ensureGithubSessionAccess`: the session while its token is valid, or renewed.
fn usable_session(ctx: &Ctx) -> Option<Value> {
    let path = session_path(ctx);
    let session = load_session(&path)?;
    with_run(ctx, |run| {
        let expires = session.get("accessTokenExpiresAt").and_then(Value::as_f64);
        if expires.is_none_or(|at| at > run.now as f64 + 30.0) {
            return Some(session);
        }
        let renewed = ctx.state.github.renew(&session, run)?;
        save_github_session(Path::new(&path), &renewed).ok()?;
        Some(renewed)
    })
}

/// `buildStatus`.
fn status(ctx: &Ctx) -> Map<String, Value> {
    let session = ctx.state.github_login.alone(|| usable_session(ctx));
    let mut out = Map::new();
    out.insert("authenticated".into(), session.is_some().into());
    let told = |key: &str| {
        let text = session.as_ref()?.get(key)?.as_str()?;
        (!text.is_empty()).then(|| text.to_owned())
    };
    for key in ["login", "name"] {
        if let Some(value) = told(key) {
            out.insert(key.into(), value.into());
        }
    }
    let client = told("clientId").unwrap_or_else(|| github_client_id(&|n| ctx.env.var(n)));
    out.insert("clientId".into(), client.into());
    ctx.state.github_login.add_to(&mut out);
    out
}

/// `handleStatus`.
pub(crate) fn handle_github_auth_status(request: &Request, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    Response::json(200, &Value::Object(status(ctx)))
}

/// `handleLogin`.
pub(crate) fn handle_login(request: &Request, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    match with_run(ctx, |run| ctx.state.github.device(run)) {
        Ok(device) => {
            ctx.state.github_login.start("", device);
            Response::json(200, &Value::Object(status(ctx)))
        }
        Err(message) => Response::json(
            502,
            &json!({ "error": "github_login_failed", "message": message }),
        ),
    }
}

/// `handleLoginPoll`.
pub(crate) fn handle_login_poll(request: &Request, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    let words = Words {
        none: "No GitHub login in progress",
        expired: "GitHub login code expired",
    };
    let github = &ctx.state.github;
    let unfinished = with_run(ctx, |run| {
        ctx.state.github_login.poll(
            &words,
            |p| {
                let answer = github.poll(&p.device.device_code, p.interval_ms, run)?;
                Ok(match answer {
                    Poll::Authorized(token) => Poll::Authorized(github.session(&token, run)),
                    other => other,
                })
            },
            |_, session| save_github_session(Path::new(&session_path(ctx)), &session),
        )
    });
    unfinished.unwrap_or_else(|| {
        Response::json(200, &json!({ "status": "complete", "auth": status(ctx) }))
    })
}

/// `handleLoginCancel`.
pub(crate) fn handle_login_cancel(request: &Request, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    ctx.state.github_login.clear();
    Response::json(200, &Value::Object(status(ctx)))
}

/// `handleLogout`: the session file is removed (a link is removed, not its target).
pub(crate) fn handle_github_auth_logout(request: &Request, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    ctx.state.github_login.clear();
    let removed = ctx
        .state
        .github_login
        .alone(|| std::fs::remove_file(session_path(ctx)));
    match removed {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Response::json(
            500,
            &json!({
                "error": "github_logout_failed",
                "message": "The GitHub session file could not be removed",
            }),
        ),
        _ => Response::json(200, &Value::Object(status(ctx))),
    }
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

    fn signed_in(ctx: &Ctx) -> bool {
        status(ctx)["authenticated"] == true
    }

    #[test]
    fn an_expired_session_is_signed_out_when_it_cannot_be_renewed() {
        let text =
            r#"{"clientId":"c","accessToken":"a","accessTokenExpiresAt":1,"refreshToken":"r"}"#;
        with_session("no-secret", Some(text), &[], |ctx, path| {
            assert!(!signed_in(ctx));
            assert_eq!(std::fs::read_to_string(path).unwrap(), text);
        });
        let text = r#"{"clientId":"c","accessToken":"a","login":"octo","name":7}"#;
        with_session("valid", Some(text), &[], |ctx, _| {
            assert_eq!(
                Value::Object(status(ctx)),
                json!({ "authenticated": true, "login": "octo", "clientId": "c" })
            );
        });
    }

    #[test]
    fn a_session_path_that_is_a_folder_is_left_and_reported() {
        with_session("folder", None, &[], |ctx, path| {
            std::fs::create_dir(path).unwrap();
            let request = Request {
                headers: vec![("Authorization".into(), "Bearer t".into())],
                ..Request::default()
            };
            assert_eq!(handle_github_auth_logout(&request, ctx).status, 500);
            assert!(Path::new(path).is_dir());
            assert!(!signed_in(ctx));
        });
    }
}
