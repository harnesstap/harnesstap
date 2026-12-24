//! `/v1/cloud/auth` with its login, poll, cancel and logout (`src/agent/cloud-auth-handlers.ts`),
//! over `cloud-accounts.json` (`src/config/cloud-accounts.ts`).
//!
//! A logout is local: it removes the account from the file and tells the server nothing, as the
//! original does. An accounts file this reader cannot use answers an error and is left as it is.
//! The original also counts logins with its telemetry; this one does not.

use std::path::Path;

use cloud_rs::account;
use cloud_rs::device_login as cloud;
use js_json_rs::JsonValue;
use serde_json::{Map, Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::device_login::{Words, with_run};
use crate::{Ctx, Request, Response};

/// `loadCloudAccounts`, read for `getCloudAccount()`. `Ok(None)`: the default store (no file,
/// or one that does not parse). `Err(())`: held.
fn load_store(path: &str) -> Result<Option<JsonValue>, ()> {
    if !std::path::Path::new(path).exists() {
        return Ok(None);
    }
    let bytes = std::fs::read(path).map_err(|_| ())?;
    let Ok(store) = js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes)).ok_or(())? else {
        return Ok(None);
    };
    match &store {
        // `parsed.accounts` on an array is undefined: no default account.
        JsonValue::Array(_) => Ok(None),
        JsonValue::Object(_) => {
            // `if (!parsed.accounts) parsed.accounts = {}`; any other non-object is coerced.
            match store.get("accounts") {
                None | Some(JsonValue::Object(_)) => {}
                Some(v) if !truthy(v) => {}
                Some(_) => return Err(()),
            }
            // A lone surrogate escape reads as U+FFFD, so two names could read the same.
            let fffd = |s: &str| s.contains('\u{FFFD}');
            if let Some(JsonValue::Object(accounts)) = store.get("accounts")
                && accounts.iter().any(|(k, _)| fffd(k))
            {
                return Err(());
            }
            match store.get("default_account") {
                Some(JsonValue::String(s)) if fffd(s) => return Err(()),
                None | Some(JsonValue::String(_)) => {}
                Some(v) if !truthy(v) => {}
                Some(_) => return Err(()),
            }
            Ok(Some(store))
        }
        // `parsed.accounts` throws on null and the assignment on a primitive (strict mode),
        // inside `loadCloudAccounts`' `try`: the default store.
        _ => Ok(None),
    }
}

/// JavaScript truthiness.
pub(crate) fn truthy(value: &JsonValue) -> bool {
    match value {
        JsonValue::Null => false,
        JsonValue::Bool(b) => *b,
        JsonValue::Number(n) => *n != 0.0 && !n.is_nan(),
        JsonValue::String(s) => !s.is_empty(),
        JsonValue::Array(_) | JsonValue::Object(_) => true,
    }
}

/// `getCloudAccount()`: the default account's name (a non-empty string) and its entry.
fn default_account(store: &JsonValue) -> Option<(&str, Option<&JsonValue>)> {
    let Some(JsonValue::String(name)) = store.get("default_account") else {
        return None;
    };
    if name.is_empty() {
        return None;
    }
    let account = store.get("accounts").and_then(|a| a.get(name));
    Some((name, account))
}

fn token_set(account: Option<&JsonValue>, key: &str) -> bool {
    account.and_then(|a| a.get(key)).is_some_and(truthy)
}

/// `buildStatus` where `ensureAccess` returns `null` without the network; `None` otherwise.
fn status(path: &str) -> Option<Value> {
    let store = load_store(path).ok()?;
    if let Some((_, account)) = store.as_ref().and_then(default_account)
        && (token_set(account, "accessToken") || token_set(account, "refreshToken"))
    {
        return None;
    }
    Some(json!({ "authenticated": false }))
}

/// `removeCloudAccount(name)` on the store read: the entry and the default dropped, `accounts`
/// added when missing, then `writeStore` (`JSON.stringify(store, null, 2)`, mode 0600).
fn remove_account(path: &str, store: &JsonValue, name: &str) -> Option<()> {
    let Value::Object(mut map) = store.to_value()? else {
        return None;
    };
    let accounts = map
        .entry("accounts")
        .or_insert_with(|| Value::Object(Default::default()));
    if !emit_rs::js::truthy(accounts) {
        *accounts = Value::Object(Default::default());
    }
    if let Value::Object(accounts) = accounts {
        accounts.shift_remove(name);
    }
    // `default_account` is the name removed, set to undefined: `JSON.stringify` leaves it out.
    map.shift_remove("default_account");
    let text = emit_rs::json::stringify(&Value::Object(map), "  ");
    // A lone surrogate escape reads as U+FFFD here; the original writes the escape back.
    if text.contains('\u{FFFD}') {
        return None;
    }
    cloud::write_private(Path::new(path), &text).ok()?;
    Some(())
}

fn accounts_path(ctx: &Ctx) -> String {
    let dir = db_rs::paths::harnesstap_dir(ctx.env);
    db_rs::paths::posix_join(&[&dir, "cloud-accounts.json"])
}

/// Whether `ensureCloudAccountAccess()` is `null` without the network. `false` also where the
/// store is held.
pub(crate) fn signed_out(ctx: &Ctx) -> bool {
    status(&accounts_path(ctx)).is_some()
}

/// Whether the store holds no account at all, where `ensureCloudAccountAccess` is `null`
/// whatever `default_account` says. `false` also where the store is held.
pub(crate) fn no_accounts(ctx: &Ctx) -> bool {
    match load_store(&accounts_path(ctx)) {
        Ok(None) => true,
        Ok(Some(store)) => {
            !matches!(store.get("accounts"), Some(JsonValue::Object(a)) if !a.is_empty())
        }
        Err(()) => false,
    }
}

/// `resolveCloudBaseUrl()`: the environment's, then the settings', then the default.
fn base_url(ctx: &Ctx) -> String {
    let dir = db_rs::paths::harnesstap_dir(ctx.env);
    let settings = std::fs::read_to_string(settings_rs::settings_path(&dir)).ok();
    let settings = settings.and_then(|text| settings_rs::parse_jsonc(&text).ok());
    let from_settings = settings
        .as_ref()
        .and_then(|s| s.get("catalog")?.get("cloudBaseUrl")?.as_str());
    cloud_rs::resolve_cloud_base_url(
        ctx.env.var("HARNESSTAP_CLOUD_URL").as_deref(),
        from_settings,
    )
}

fn field(value: Option<&Value>, key: &str) -> Option<String> {
    let text = emit_rs::js::trim(value?.get(key)?.as_str()?);
    (!text.is_empty()).then(|| text.to_owned())
}

/// `buildStatus`.
fn build_status(ctx: &Ctx) -> Result<Map<String, Value>, String> {
    let path = accounts_path(ctx);
    let path = Path::new(&path);
    let mut out = Map::new();
    out.insert("authenticated".into(), false.into());
    with_run(ctx, |run| {
        let Some(account) = account::ensure(path, None, run)? else {
            return Ok(());
        };
        out.insert("accountName".into(), account.name.clone().into());
        if let Ok(me) = cloud::whoami(path, &account, run) {
            out.insert("authenticated".into(), true.into());
            let own = |key: &str| {
                let text = emit_rs::js::trim(account.text(key)?);
                (!text.is_empty()).then(|| text.to_owned())
            };
            let user = me.get("user");
            let email = field(user, "email")
                .or_else(|| field(Some(&me), "user_email"))
                .or_else(|| own("userEmail"));
            let name = field(user, "name")
                .or_else(|| field(Some(&me), "user_name"))
                .or_else(|| own("userName"));
            let org = own("orgSlug")
                .or_else(|| field(me.get("activeOrg"), "slug"))
                .or_else(|| field(Some(&me), "org_slug"));
            for (key, value) in [("email", email), ("name", name), ("orgSlug", org)] {
                if let Some(value) = value {
                    out.insert(key.into(), value.into());
                }
            }
        }
        out.insert("cloudBaseUrl".into(), account.base_url.clone().into());
        Ok::<_, String>(())
    })?;
    ctx.state.cloud_login.add_to(&mut out);
    Ok(out)
}

fn answer(status: Result<Map<String, Value>, String>) -> Response {
    match status {
        Ok(status) => Response::json(200, &Value::Object(status)),
        Err(message) => unusable(&message),
    }
}

fn unusable(message: &str) -> Response {
    Response::json(
        500,
        &json!({ "error": "cloud_accounts_unusable", "message": message }),
    )
}

/// `handleStatus`.
pub(crate) fn handle_cloud_auth_status(request: &Request, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    answer(build_status(ctx))
}

/// `handleLogin`.
pub(crate) fn handle_login(request: &Request, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    let base = base_url(ctx);
    match with_run(ctx, |run| cloud::cloud_device(&base, run)) {
        Ok(device) => {
            ctx.state.cloud_login.start(&base, device);
            answer(build_status(ctx))
        }
        Err(message) => Response::json(
            502,
            &json!({ "error": "cloud_login_failed", "message": message }),
        ),
    }
}

/// `handleLoginPoll`.
pub(crate) fn handle_login_poll(request: &Request, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    let words = Words {
        none: "No cloud login in progress",
        expired: "Cloud login code expired",
    };
    let unfinished = with_run(ctx, |run| {
        ctx.state.cloud_login.poll(
            &words,
            |p| cloud::cloud_poll(&p.base_url, &p.device.device_code, p.interval_ms, run),
            |p, token| {
                let account = cloud::cloud_account(&p.base_url, &token, run.now);
                cloud::save_cloud_account(Path::new(&accounts_path(ctx)), "default", account)
            },
        )
    });
    unfinished.unwrap_or_else(|| match build_status(ctx) {
        Ok(auth) => Response::json(200, &json!({ "status": "complete", "auth": auth })),
        Err(message) => unusable(&message),
    })
}

/// `handleLoginCancel`.
pub(crate) fn handle_login_cancel(request: &Request, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    ctx.state.cloud_login.clear();
    answer(build_status(ctx))
}

/// `handleLogout`.
pub(crate) fn handle_cloud_auth_logout(request: &Request, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    ctx.state.cloud_login.clear();
    let path = accounts_path(ctx);
    let removed = match load_store(&path) {
        Err(()) => None,
        Ok(store) => match store
            .as_ref()
            .and_then(|s| Some((s, default_account(s)?.0)))
        {
            Some((store, name)) => remove_account(&path, store, name),
            None => Some(()),
        },
    };
    match removed {
        Some(()) => answer(build_status(ctx)),
        None => unusable(&format!("The accounts file cannot be used: {path}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str, text: &str) -> String {
        let dir =
            std::env::temp_dir().join(format!("agent-rs-cloud-auth-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cloud-accounts.json");
        std::fs::write(&path, text).unwrap();
        path.to_string_lossy().into_owned()
    }

    /// A server that answers each request with the next of `answers`, and the requests' first
    /// lines.
    fn stub(answers: Vec<(u16, Value)>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let served = std::thread::spawn(move || {
            let mut lines = Vec::new();
            for (status, body) in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let mut seen = Vec::new();
                let mut part = [0; 4096];
                loop {
                    let n = stream.read(&mut part).unwrap();
                    seen.extend(&part[..n]);
                    let text = String::from_utf8_lossy(&seen).to_lowercase();
                    let length = text
                        .split("content-length: ")
                        .nth(1)
                        .and_then(|l| l.split("\r\n").next()?.parse().ok())
                        .unwrap_or(0);
                    if n == 0
                        || text
                            .split_once("\r\n\r\n")
                            .is_some_and(|(_, body)| body.len() >= length)
                    {
                        break;
                    }
                }
                let seen = String::from_utf8_lossy(&seen).into_owned();
                lines.push(seen.lines().next().unwrap_or_default().to_owned());
                let body = body.to_string();
                let head = format!(
                    "HTTP/1.1 {status} X\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                stream.write_all((head + &body).as_bytes()).unwrap();
            }
            lines
        });
        (url, served)
    }

    fn device_code() -> (u16, Value) {
        let body = json!({ "device_code": "d", "user_code": "AB-CD", "interval": 1 });
        (200, body)
    }

    #[test]
    fn a_cloud_login_goes_from_its_code_to_an_account_and_out() {
        let pending = json!({ "error": { "code": "authorization_pending" } });
        let me = json!({ "user": { "email": "someone@example.com" }, "org_slug": "acme" });
        let (url, served) = stub(vec![
            device_code(),
            (400, pending),
            (200, json!({ "access_token": "t", "expires_in": 3600 })),
            (200, me),
        ]);
        let home = crate::test_support::Home::new("cloud-login");
        let settings = json!({ "catalog": { "cloudBaseUrl": url } }).to_string();
        std::fs::write(home.dot().join("config.jsonc"), settings).unwrap();
        let state = Default::default();
        let post = |path: &str| home.send(&state, "POST", path, &json!({}));
        assert_eq!(post("/v1/cloud/auth/login/poll").0, 409);
        let (status, body) = post("/v1/cloud/auth/login");
        assert_eq!((status, &body["authenticated"]), (200, &json!(false)));
        assert_eq!(body["pendingLogin"]["user_code"], "AB-CD");
        assert_eq!(
            post("/v1/cloud/auth/login/poll"),
            (200, json!({ "status": "pending", "intervalMs": 1000 }))
        );
        let (status, body) = post("/v1/cloud/auth/login/poll");
        assert_eq!(
            (status, body),
            (
                200,
                json!({ "status": "complete", "auth": {
                    "authenticated": true, "accountName": "default",
                    "email": "someone@example.com", "orgSlug": "acme", "cloudBaseUrl": url,
                } })
            )
        );
        assert_eq!(
            post("/v1/cloud/auth/logout"),
            (200, json!({ "authenticated": false }))
        );
        let stored = std::fs::read_to_string(home.dot().join("cloud-accounts.json")).unwrap();
        assert!(!stored.contains("accessToken"), "{stored}");
        assert_eq!(served.join().unwrap().len(), 4);
    }

    #[test]
    fn a_cancelled_login_stores_no_token() {
        let state = crate::state::AgentState::default();
        let (url, _served) = stub(vec![device_code()]);
        let run = account::Run {
            cli_version: "1",
            env: &|_| None,
            now: 0,
        };
        let device = cloud::cloud_device(&url, &run).unwrap();
        state.cloud_login.start(&url, device);
        let words = Words {
            none: "none",
            expired: "expired",
        };
        let answer = state.cloud_login.poll(
            &words,
            |_| {
                state.cloud_login.clear();
                Ok(cloud::Poll::Authorized(json!({ "access_token": "t" })))
            },
            |_, _| panic!("the token of a cancelled login is stored"),
        );
        assert_eq!(answer.map(|r| r.status), Some(409));
    }

    #[test]
    fn a_github_login_goes_from_its_code_to_a_session() {
        let (url, served) = stub(vec![
            device_code(),
            (200, json!({ "access_token": "t", "token_type": "bearer" })),
            (200, json!({ "login": "octo", "id": 7 })),
        ]);
        let state = crate::state::AgentState {
            github: cloud::Github {
                web: url.clone(),
                api: url,
            },
            ..Default::default()
        };
        let home = crate::test_support::Home::new("github-login");
        let post = |path: &str| home.send(&state, "POST", path, &json!({}));
        let (status, body) = post("/v1/github/auth/login");
        assert_eq!((status, &body["authenticated"]), (200, &json!(false)));
        assert_eq!(
            body["pendingLogin"]["verification_uri"],
            "https://github.com/login/device"
        );
        let (status, body) = post("/v1/github/auth/login/poll");
        assert_eq!((status, &body["auth"]["login"]), (200, &json!("octo")));
        let session = home.dot().join("github-session.json");
        assert!(session.exists());
        assert_eq!(post("/v1/github/auth/logout").1["authenticated"], false);
        assert!(!session.exists());
        assert_eq!(served.join().unwrap().len(), 3);
    }

    #[test]
    fn an_account_with_a_token_is_held() {
        for text in [
            r#"{"default_account":"a","accounts":{"a":{"accessToken":"x"}}}"#,
            r#"{"default_account":"a","accounts":{"a":{"refreshToken":"x","accessTokenExpiresAt":1}}}"#,
        ] {
            assert_eq!(status(&temp_file("token", text)), None, "{text}");
        }
        let text =
            r#"{"default_account":"a","accounts":{"a":{"accessToken":"","refreshToken":0}}}"#;
        assert_eq!(
            status(&temp_file("falsy", text)),
            Some(json!({ "authenticated": false }))
        );
    }

    #[test]
    fn stores_the_original_coerces_or_throws_on_are_held() {
        for text in [
            r#"{"default_account":5,"accounts":{}}"#,
            r#"{"default_account":"a","accounts":"abc"}"#,
            r#"{"default_account":"a","accounts":[{}]}"#,
        ] {
            assert_eq!(status(&temp_file("odd", text)), None, "{text}");
        }
        for text in [
            "[]",
            "{",
            "null",
            "5",
            "\"x\"",
            r#"{"default_account":0,"accounts":null}"#,
        ] {
            assert_eq!(
                status(&temp_file("default", text)),
                Some(json!({ "authenticated": false })),
                "{text}"
            );
        }
    }

    #[test]
    fn lone_surrogate_names_are_held() {
        for text in [
            r#"{"default_account":"\ud800","accounts":{"\udbff":{"accessToken":"x"}}}"#,
            r#"{"default_account":"a","accounts":{"\ud800":{}}}"#,
            r#"{"default_account":"\udbff","accounts":{}}"#,
        ] {
            let path = temp_file("surrogate-name", text);
            assert_eq!(status(&path), None, "{text}");
            assert_eq!(load_store(&path).ok(), None, "{text}");
        }
    }

    #[test]
    fn a_lone_surrogate_is_held_before_the_write() {
        let text = r#"{"default_account":"a","accounts":{"a":{}},"x":"\ud800"}"#;
        let path = temp_file("surrogate", text);
        let store = load_store(&path).unwrap().unwrap();
        assert_eq!(remove_account(&path, &store, "a"), None);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }

    #[test]
    fn removing_keeps_the_other_keys_in_order() {
        let text =
            r#"{"x":1,"default_account":"a","accounts":{"2":{},"a":{"accessToken":""},"1":{}}}"#;
        let path = temp_file("remove", text);
        let store = load_store(&path).unwrap().unwrap();
        remove_account(&path, &store, "a").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\n  \"x\": 1,\n  \"accounts\": {\n    \"1\": {},\n    \"2\": {}\n  }\n}"
        );
    }
}
