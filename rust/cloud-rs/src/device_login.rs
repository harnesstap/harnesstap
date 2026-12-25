//! Signing in with a code typed in a browser: the cloud's device login (`requestDeviceCode`,
//! `pollDeviceTokenOnce` and `whoami` in `src/services/cloud-client.ts`) and GitHub's
//! (`src/services/github-device-flow.ts`), with the two files they end in
//! (`src/config/cloud-accounts.ts`, `src/config/github-session.ts`).
//!
//! Unlike the original, only an `http:` or `https:` address is shown for the browser, and the
//! wait a rate limit asks for is five seconds more than the last one.

use std::fs;
use std::io::Write;
use std::path::Path;

use emit_rs::js::trim;
use serde_json::{Map, Value, json};
use url::Url;

use crate::account::{self, Account, Run};
use crate::client::{Answer, Method, Request, Token, may_receive, send};
use crate::encode_uri_component;

/// What one more "slow down" adds to the wait between two polls.
const SLOWER_MS: u64 = 5000;

/// The code to type, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: String,
    /// Seconds the code stays valid.
    pub expires_in: u64,
    /// Seconds between two polls.
    pub interval: u64,
}

#[derive(Debug, PartialEq)]
pub enum Poll {
    /// Not confirmed yet: ask again after this many milliseconds.
    Pending(u64),
    /// The server's token answer.
    Authorized(Value),
    Failed(String),
}

fn text<'a>(body: &'a Value, key: &str) -> Option<&'a str> {
    body.get(key)
        .and_then(Value::as_str)
        .map(trim)
        .filter(|s| !s.is_empty())
}

fn seconds(body: &Value, key: &str, default: u64) -> u64 {
    match body.get(key).and_then(Value::as_f64) {
        // A day is longer than any code lives.
        Some(n) if n >= 0.0 => n.min(86_400.0) as u64,
        _ => default,
    }
}

fn web_url(value: Option<&str>) -> Option<Url> {
    Url::parse(value?)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"))
}

fn is_loopback_http(url: &Url) -> bool {
    url.scheme() == "http"
        && matches!(
            url.host_str(),
            Some("localhost" | "127.0.0.1" | "[::1]" | "::1")
        )
}

fn device(body: &Value, page: String, complete: Option<&str>, expires_in: u64) -> Option<Device> {
    let user_code = text(body, "user_code")?.to_owned();
    Some(Device {
        device_code: text(body, "device_code")?.to_owned(),
        verification_uri_complete: complete.map_or_else(
            || format!("{page}?user_code={}", encode_uri_component(&user_code)),
            str::to_owned,
        ),
        user_code,
        verification_uri: page,
        expires_in: seconds(body, "expires_in", expires_in),
        interval: seconds(body, "interval", 5),
    })
}

/// `readResponseBody`: the JSON body, `{}` when it is empty or no JSON, and its text.
fn body(answer: &Answer) -> (Value, String) {
    let text = String::from_utf8_lossy(&answer.body).into_owned();
    (
        answer.json().unwrap_or_else(|| Value::Object(Map::new())),
        trim(&text).to_owned(),
    )
}

// The cloud.

/// `apiErrorText`.
fn cloud_error(body: &Value, raw: &str) -> Option<String> {
    let error = body.get("error");
    if let Some(told) = error.and_then(|e| text(e, "message").or_else(|| text(e, "code"))) {
        return Some(told.to_owned());
    }
    if body.as_object().is_none_or(|b| !b.is_empty()) {
        return Some(body.to_string());
    }
    match raw.char_indices().nth(240) {
        _ if raw.is_empty() => None,
        Some((end, _)) => Some(format!("{}...", &raw[..end])),
        None => Some(raw.to_owned()),
    }
}

/// The address of `path` on the server to sign in to: a code and the tokens it gives travel only
/// over https, or to this machine.
fn sign_in_url(base_url: &str, path: &str) -> Result<String, String> {
    let url = format!("{base_url}{path}");
    match Url::parse(&url).is_ok_and(|u| may_receive(&u, base_url)) {
        true => Ok(url),
        false => Err(format!("Signing in needs an https address: {base_url}")),
    }
}

/// `requestDeviceCode(baseUrl)`.
pub fn cloud_device(base_url: &str, run: &Run) -> Result<Device, String> {
    let url = sign_in_url(base_url, "/api/cli/device/code")?;
    let scopes = json!({ "scopes": ["read", "publish"] });
    let request = Request {
        json: Some(&scopes),
        ..Request::new(Method::Post, &url)
    };
    let answer = send(&request, run.cli_version, run.env)?;
    let (body, raw) = body(&answer);
    if !answer.ok() {
        if answer.status == 503 || raw.to_lowercase().contains("no available server") {
            return Err(
                "HarnessTap Cloud is temporarily unavailable. Try again in a few minutes."
                    .to_owned(),
            );
        }
        let detail =
            cloud_error(&body, &raw).unwrap_or_else(|| "empty response (try again)".to_owned());
        return Err(format!(
            "Failed to request device code: {} {detail}",
            answer.status
        ));
    }
    // A server behind a proxy may name itself by its own loopback address.
    let usable = |key: &str| {
        text(&body, key).filter(|v| web_url(Some(v)).is_some_and(|u| !is_loopback_http(&u)))
    };
    let page = usable("verification_uri").map_or_else(
        || format!("{}/cli/auth/device", base_url.trim_end_matches('/')),
        str::to_owned,
    );
    device(&body, page, usable("verification_uri_complete"), 600)
        .ok_or_else(|| "Failed to request device code: the answer holds no code".to_owned())
}

/// `pollDeviceTokenOnce(baseUrl, deviceCode, { intervalMs })`.
pub fn cloud_poll(
    base_url: &str,
    device_code: &str,
    interval_ms: u64,
    run: &Run,
) -> Result<Poll, String> {
    let url = sign_in_url(base_url, "/api/cli/device/token")?;
    let code = json!({ "device_code": device_code });
    let request = Request {
        json: Some(&code),
        ..Request::new(Method::Post, &url)
    };
    let answer = send(&request, run.cli_version, run.env)?;
    let (body, raw) = body(&answer);
    if answer.ok() {
        return Ok(match text(&body, "access_token") {
            Some(_) => Poll::Authorized(body),
            None => Poll::Failed("Failed to poll device token: the answer holds no token".into()),
        });
    }
    let code = body.get("error").and_then(|e| text(e, "code"));
    Ok(match code {
        Some("authorization_pending") => Poll::Pending(interval_ms),
        Some("slow_down" | "rate_limit_exceeded") => Poll::Pending(interval_ms + SLOWER_MS),
        _ if answer.status >= 500
            || matches!(answer.status, 408 | 425)
            || (code.is_none() && raw.is_empty()) =>
        {
            Poll::Pending(interval_ms)
        }
        _ => Poll::Failed(format!(
            "Failed to poll device token: {}",
            cloud_error(&body, &raw).unwrap_or_else(|| answer.status.to_string())
        )),
    })
}

/// `accountFromToken`: the account a token answer makes.
pub fn cloud_account(base_url: &str, token: &Value, now: i64) -> Value {
    let mut account = Map::new();
    account.insert("cloudBaseUrl".into(), base_url.into());
    for (field, key) in [
        ("accessToken", "access_token"),
        ("refreshToken", "refresh_token"),
    ] {
        if let Some(value) = text(token, key) {
            account.insert(field.into(), value.into());
        }
    }
    let lasts = seconds(token, "expires_in", 0);
    if lasts > 0 {
        account.insert("accessTokenExpiresAt".into(), (now + lasts as i64).into());
    }
    for key in ["orgId", "orgSlug"] {
        if let Some(value) = text(token, key) {
            account.insert(key.into(), value.into());
        }
    }
    let scopes = token.get("scopes").filter(|s| s.is_array());
    account.insert(
        "scopes".into(),
        scopes.cloned().unwrap_or_else(|| json!([])),
    );
    Value::Object(account)
}

/// `saveCloudAccount(name, account)` and `setDefaultCloudAccount(name)`, in one write. The other
/// accounts stay. A store that does not parse is replaced; one that cannot be read is an error.
pub fn save_cloud_account(path: &Path, name: &str, account: Value) -> Result<(), String> {
    let unusable = || format!("The accounts file cannot be used: {}", path.display());
    let mut store = match fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Map::new(),
        Err(_) => return Err(unusable()),
        Ok(bytes) => {
            let parsed = js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes))
                .ok_or_else(unusable)?
                .ok()
                .and_then(|store| store.to_value());
            match parsed {
                Some(Value::Object(store)) => store,
                _ => Map::new(),
            }
        }
    };
    let accounts = store.entry("accounts").or_insert_with(|| json!({}));
    if accounts.is_null() {
        *accounts = json!({});
    }
    let Value::Object(accounts) = accounts else {
        return Err(unusable());
    };
    accounts.insert(name.to_owned(), account);
    store.insert("default_account".into(), name.into());
    let text = emit_rs::json::stringify(&Value::Object(store), "  ");
    // Text this reader could not keep: writing it would change another account.
    if text.contains('\u{FFFD}') {
        return Err(unusable());
    }
    write_private(path, &text).map_err(|_| unusable())
}

/// `client.whoami()`: `GET /api/me`, with a new token after a 401.
pub fn whoami(path: &Path, account: &Account, run: &Run) -> Result<Value, String> {
    let ask = |account: &Account| {
        let url = format!("{}/api/me", account.base_url);
        let request = Request {
            token: Some(Token {
                value: &account.access_token,
                base_url: &account.base_url,
            }),
            ..Request::new(Method::Get, &url)
        };
        send(&request, run.cli_version, run.env)
    };
    let mut answer = ask(account)?;
    if answer.status == 401
        && let Some(renewed) =
            account::force_refresh(path, Some(&account.name), &account.access_token, run)?
    {
        answer = ask(&renewed)?;
    }
    answer
        .json()
        .filter(|_| answer.ok())
        .ok_or_else(|| format!("whoami failed: {}", answer.status))
}

// GitHub.

/// GitHub's servers. Tests name others.
#[derive(Clone, Debug)]
pub struct Github {
    pub web: String,
    pub api: String,
}

impl Default for Github {
    fn default() -> Self {
        Github {
            web: "https://github.com".to_owned(),
            api: "https://api.github.com".to_owned(),
        }
    }
}

/// `DEFAULT_GITHUB_APP_CLIENT_ID`.
const GITHUB_CLIENT_ID: &str = "Iv23liiaeCAUoGKe2uUx";

fn set(env: &dyn Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    let value = env(name)?;
    let value = trim(&value);
    (!value.is_empty()).then(|| value.to_owned())
}

/// `resolveGithubAppClientId`.
pub fn github_client_id(env: &dyn Fn(&str) -> Option<String>) -> String {
    set(env, "HARNESSTAP_GITHUB_APP_CLIENT_ID").unwrap_or_else(|| GITHUB_CLIENT_ID.to_owned())
}

/// `resolveGithubAppClientSecret`.
pub fn github_client_secret(env: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    set(env, "HARNESSTAP_GITHUB_APP_CLIENT_SECRET")
}

impl Github {
    fn post(&self, path: &str, form: &[(&str, &str)], run: &Run) -> Result<Answer, String> {
        let url = format!("{}{path}", self.web);
        let request = Request {
            accept: Some("application/json"),
            form: Some(form),
            third_party: true,
            ..Request::new(Method::Post, &url)
        };
        send(&request, run.cli_version, run.env)
    }

    /// `requestGithubDeviceCode`.
    pub fn device(&self, run: &Run) -> Result<Device, String> {
        let id = github_client_id(run.env);
        let answer = self.post("/login/device/code", &[("client_id", &id)], run)?;
        let (body, _) = body(&answer);
        if !answer.ok() {
            let fallback = format!("Failed to request GitHub device code ({})", answer.status);
            return Err(github_error(&body, &fallback));
        }
        let page = text(&body, "verification_uri")
            .filter(|v| web_url(Some(v)).is_some())
            .unwrap_or("https://github.com/login/device")
            .to_owned();
        let complete =
            text(&body, "verification_uri_complete").filter(|v| web_url(Some(v)).is_some());
        device(&body, page, complete, 900)
            .ok_or_else(|| github_error(&body, "GitHub device code response was missing codes"))
    }

    /// `pollGithubDeviceTokenOnce(deviceCode, { intervalMs })`.
    pub fn poll(&self, device_code: &str, interval_ms: u64, run: &Run) -> Result<Poll, String> {
        let id = github_client_id(run.env);
        let secret = github_client_secret(run.env);
        let mut form = vec![
            ("client_id", id.as_str()),
            ("device_code", device_code),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ];
        if let Some(secret) = &secret {
            form.push(("client_secret", secret));
        }
        let answer = self.post("/login/oauth/access_token", &form, run)?;
        let (body, _) = body(&answer);
        Ok(match text(&body, "error") {
            Some("authorization_pending") => Poll::Pending(interval_ms),
            Some("slow_down") => Poll::Pending(interval_ms + SLOWER_MS),
            Some("expired_token") => Poll::Failed("GitHub login code expired".to_owned()),
            Some("access_denied") => Poll::Failed("GitHub login was denied".to_owned()),
            Some(code) => Poll::Failed(github_error(&body, code)),
            None if answer.ok() && text(&body, "access_token").is_some() => Poll::Authorized(body),
            None if answer.status >= 500 || matches!(answer.status, 408 | 429) => {
                Poll::Pending(interval_ms)
            }
            None => {
                let fallback = format!("Failed to poll GitHub device token ({})", answer.status);
                Poll::Failed(github_error(&body, &fallback))
            }
        })
    }

    /// The session a token answer makes (`sessionFromDeviceToken`), with the user it belongs to
    /// when GitHub tells (`fetchGithubUser`).
    pub fn session(&self, token: &Value, run: &Run) -> Value {
        let mut session = session_tokens(token, run);
        if let Some(value) = text(token, "access_token")
            && let Some(user) = self.user(value, run)
            && let Some(login) = text(&user, "login")
        {
            session.insert("login".into(), login.into());
            let id = user.get("id").filter(|id| id.is_number());
            session.insert("userId".into(), id.cloned().unwrap_or_else(|| json!(0)));
            if let Some(name) = text(&user, "name") {
                session.insert("name".into(), name.into());
            }
        }
        Value::Object(session)
    }

    fn user(&self, token: &str, run: &Run) -> Option<Value> {
        let url = format!("{}/user", self.api);
        let request = Request {
            accept: Some("application/vnd.github+json"),
            token: Some(Token {
                value: token,
                base_url: &self.api,
            }),
            third_party: true,
            ..Request::new(Method::Get, &url)
        };
        let answer = send(&request, run.cli_version, run.env).ok()?;
        answer.json().filter(|_| answer.ok())
    }

    /// `refreshGithubAccessToken` as `ensureGithubSessionAccess` uses it: the session with new
    /// tokens. `None` when it cannot be renewed.
    pub fn renew(&self, session: &Value, run: &Run) -> Option<Value> {
        let id = github_client_id(run.env);
        let secret = github_client_secret(run.env)?;
        let form = [
            ("client_id", id.as_str()),
            ("client_secret", &secret),
            ("grant_type", "refresh_token"),
            ("refresh_token", text(session, "refreshToken")?),
        ];
        let answer = self.post("/login/oauth/access_token", &form, run).ok()?;
        let (body, _) = body(&answer);
        if !answer.ok() || text(&body, "access_token").is_none() {
            return None;
        }
        let mut renewed = session.as_object()?.clone();
        // The old expiry is not the new token's.
        renewed.shift_remove("accessTokenExpiresAt");
        renewed.extend(session_tokens(&body, run));
        Some(Value::Object(renewed))
    }
}

fn session_tokens(token: &Value, run: &Run) -> Map<String, Value> {
    let mut session = Map::new();
    session.insert("clientId".into(), github_client_id(run.env).into());
    for (field, key) in [
        ("accessToken", "access_token"),
        ("tokenType", "token_type"),
        ("refreshToken", "refresh_token"),
    ] {
        if let Some(value) = text(token, key) {
            session.insert(field.into(), value.into());
        }
    }
    for (field, key) in [
        ("accessTokenExpiresAt", "expires_in"),
        ("refreshTokenExpiresAt", "refresh_token_expires_in"),
    ] {
        if let Some(lasts) = token.get(key).and_then(Value::as_f64)
            && lasts > 0.0
            && lasts < 1e12
        {
            session.insert(field.into(), (run.now + lasts as i64).into());
        }
    }
    session
}

/// `oauthErrorMessage`.
fn github_error(body: &Value, fallback: &str) -> String {
    let code = text(body, "error");
    if code == Some("incorrect_client_credentials") {
        return "GitHub rejected the App credentials. Set HARNESSTAP_GITHUB_APP_CLIENT_SECRET if this GitHub App requires a client secret for device flow.".to_owned();
    }
    text(body, "error_description")
        .or_else(|| text(body, "message"))
        .or(code)
        .unwrap_or(fallback)
        .to_owned()
}

/// `saveGithubSession`.
pub fn save_github_session(path: &Path, session: &Value) -> Result<(), String> {
    let text = format!("{}\n", emit_rs::json::stringify(session, "  "));
    write_private(path, &text)
        .map_err(|e| format!("The GitHub session could not be saved: {}", e.kind()))
}

/// Replaces `path` in one step with `text`, readable by its owner only. A link stays a link.
pub fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let target = os_rs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let temporary = target.with_file_name(format!(".{name}.{}.login", std::process::id()));
    let _ = fs::remove_file(&temporary);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let written = options.open(&temporary).and_then(|mut file| {
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temporary, &target)
    });
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{http, serve};

    fn no_env(_: &str) -> Option<String> {
        None
    }

    const RUN: Run = Run {
        cli_version: "1",
        env: &no_env,
        now: 1000,
    };

    fn answering(status: &str, body: &str) -> String {
        let (addr, _requests) = serve(Some(http(status, "", body.len(), body.as_bytes())));
        format!("http://{addr}")
    }

    #[test]
    fn the_cloud_page_is_never_a_loopback_or_odd_address() {
        for shown in ["http://localhost:3000/x", "javascript:alert(1)", ""] {
            let body = json!({
                "device_code": "d", "user_code": "A B", "verification_uri": shown,
                "verification_uri_complete": shown,
            });
            let base = answering("200 OK", &body.to_string());
            let device = cloud_device(&base, &RUN).unwrap();
            assert_eq!(device.verification_uri, format!("{base}/cli/auth/device"));
            assert_eq!(
                device.verification_uri_complete,
                format!("{base}/cli/auth/device?user_code=A%20B")
            );
            assert_eq!((device.expires_in, device.interval), (600, 5));
        }
        let base = answering("503 No", "");
        assert!(
            cloud_device(&base, &RUN)
                .unwrap_err()
                .contains("temporarily unavailable")
        );
    }

    #[test]
    fn a_code_is_only_asked_for_over_https_or_on_this_machine() {
        // Nothing resolves `.invalid`: a request would fail with another message.
        for base in ["http://cloud.invalid", "ftp://cloud.invalid", "nowhere"] {
            let refused = format!("Signing in needs an https address: {base}");
            assert_eq!(cloud_device(base, &RUN), Err(refused.clone()));
            assert_eq!(cloud_poll(base, "d", 5000, &RUN), Err(refused));
        }
    }

    #[test]
    fn a_cloud_poll_waits_fails_or_gives_the_token() {
        let error = |code: &str| json!({ "error": { "code": code } }).to_string();
        for (status, body, expected) in [
            (
                "400 No",
                error("authorization_pending"),
                Poll::Pending(5000),
            ),
            ("400 No", error("slow_down"), Poll::Pending(10_000)),
            ("502 No", "down".to_owned(), Poll::Pending(5000)),
            ("400 No", String::new(), Poll::Pending(5000)),
            (
                "400 No",
                error("expired_token"),
                Poll::Failed("Failed to poll device token: expired_token".into()),
            ),
            (
                "200 OK",
                r#"{"access_token":"t"}"#.to_owned(),
                Poll::Authorized(json!({ "access_token": "t" })),
            ),
        ] {
            let base = answering(status, &body);
            assert_eq!(cloud_poll(&base, "d", 5000, &RUN), Ok(expected), "{body}");
        }
    }

    #[test]
    fn a_github_poll_waits_fails_or_gives_the_token() {
        for (body, expected) in [
            (r#"{"error":"authorization_pending"}"#, Poll::Pending(5000)),
            (r#"{"error":"slow_down"}"#, Poll::Pending(10_000)),
            (
                r#"{"error":"access_denied"}"#,
                Poll::Failed("GitHub login was denied".into()),
            ),
            (
                r#"{"error":"x","error_description":"Why"}"#,
                Poll::Failed("Why".into()),
            ),
            (
                r#"{"access_token":"t"}"#,
                Poll::Authorized(json!({ "access_token": "t" })),
            ),
        ] {
            let web = answering("200 OK", body);
            let github = Github {
                api: web.clone(),
                web,
            };
            assert_eq!(github.poll("d", 5000, &RUN), Ok(expected), "{body}");
        }
    }

    #[test]
    fn saving_an_account_keeps_the_others_and_is_private() {
        let dir = std::env::temp_dir().join(format!("cloud-rs-login-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("home/cloud-accounts.json");
        let account = cloud_account(
            "https://x",
            &json!({ "access_token": "t", "expires_in": 60 }),
            1000,
        );
        save_cloud_account(&path, "default", account).unwrap();
        save_cloud_account(&path, "other", json!({ "scopes": [] })).unwrap();
        let store: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            store,
            json!({
                "accounts": {
                    "default": {
                        "cloudBaseUrl": "https://x", "accessToken": "t",
                        "accessTokenExpiresAt": 1060, "scopes": [],
                    },
                    "other": { "scopes": [] },
                },
                "default_account": "other",
            })
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        // A store another account could be lost from is left as it is.
        let kept = r#"{"accounts":[1]}"#;
        fs::write(&path, kept).unwrap();
        assert!(save_cloud_account(&path, "default", json!({})).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), kept);
        let _ = fs::remove_dir_all(&dir);
    }
}
