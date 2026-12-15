//! `GET /v1/cloud/auth` and `POST /v1/cloud/auth/logout` (`handleStatus` and `handleLogout` in
//! `src/agent/cloud-auth-handlers.ts`), over `cloud-accounts.json` (`src/config/cloud-accounts.ts`)
//! and `ensureCloudAccountAccess` (`src/services/cloud-account-auth.ts`).
//!
//! Answered: the states where `ensureCloudAccountAccess` finds no usable account without the
//! network (no file, a file that does not parse or is not an object, no default account, a
//! default naming a missing account, an account with neither token), all
//! `{"authenticated":false}`; and the logout of a default account with no refresh token (an
//! access token alone is not revoked), which rewrites the file without it.
//!
//! Held (the original answers), before anything is written: status on an account with either
//! token (it refreshes or calls `whoami`), logout on one with a refresh token (it revokes it),
//! a file it cannot read, an `accounts` that is truthy but not an object, a default account that
//! is truthy but not a string (JavaScript coercion), a `default_account` or account name holding
//! U+FFFD (lone surrogate escapes such as `\ud800` and `\udbff` read alike, so the wrong account
//! could be picked), and a logout rewrite holding U+FFFD (the original writes the escape back).
//!
//! The device login (`pendingLogin`) lives in the original's process: these answers are the
//! original's with no login pending, and a Rust logout does not clear one.

use js_json_rs::JsonValue;
use serde_json::{Value, json};

use crate::auth::require_agent_bearer_auth;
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
    std::fs::write(path, text).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Some(())
}

fn accounts_path(ctx: &Ctx) -> String {
    let dir = db_rs::paths::harnesstap_dir(ctx.env);
    db_rs::paths::posix_join(&[&dir, "cloud-accounts.json"])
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

/// `handleStatus`.
pub(crate) fn handle_cloud_auth_status(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    Some(Response::json(200, &status(&accounts_path(ctx))?))
}

/// `handleLogout`.
pub(crate) fn handle_cloud_auth_logout(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let path = accounts_path(ctx);
    let store = load_store(&path).ok()?;
    if let Some(store) = &store
        && let Some((name, account)) = default_account(store)
    {
        // `revokeRefreshToken` calls the cloud.
        if token_set(account, "refreshToken") {
            return None;
        }
        remove_account(&path, store, name)?;
    }
    Some(Response::json(200, &status(&path)?))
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
    fn a_logout_that_would_revoke_writes_nothing() {
        let text = r#"{"default_account":"a","accounts":{"a":{"refreshToken":"r"}}}"#;
        let path = temp_file("revoke", text);
        let request = Request {
            headers: vec![("Authorization".into(), "Bearer t".into())],
            ..Request::default()
        };
        let dir = std::path::Path::new(&path)
            .parent()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let env = |name: &str| (name == "HARNESSTAP_HOME").then(|| dir.clone());
        let ctx = Ctx {
            token: "t",
            port: 0,
            version: "",
            first_run: false,
            env: &env,
        };
        assert_eq!(handle_cloud_auth_logout(&request, &ctx), None);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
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
