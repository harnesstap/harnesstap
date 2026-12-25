//! The accounts of `cloud-accounts.json` (`src/config/cloud-accounts.ts`) and their access
//! tokens: `ensureCloudAccountAccess` and `forceRefreshCloudAccountAccess`
//! (`src/services/cloud-account-auth.ts`).
//!
//! A refresh is one POST that makes the stored refresh token useless, so everything that could
//! stop the run is checked first: what the store holds, and that a new one can be written next
//! to it. A store that cannot be read safely ends the run.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use js_json_rs::JsonValue;
use serde_json::{Map, Value, json};
use url::Url;

use crate::client::{Method, Request, may_receive, not_its_server, send};
use crate::device_login::write_private;

/// `ACCESS_TOKEN_SKEW_SECONDS`.
const SKEW_SECONDS: f64 = 60.0;
/// What `clearCloudTokens` deletes.
const TOKEN_FIELDS: [&str; 4] = [
    "accessToken",
    "accessTokenExpiresAt",
    "refreshToken",
    "refreshTokenExpiresAt",
];

/// An account with a token to send. No `Debug`: it holds the tokens.
pub struct Account {
    pub name: String,
    /// `cloudBaseUrl` without its trailing slashes.
    pub base_url: String,
    pub access_token: String,
    fields: Map<String, Value>,
}

impl Account {
    /// A text field of the account, such as `orgSlug`.
    pub fn text(&self, key: &str) -> Option<&str> {
        self.fields.get(key).and_then(Value::as_str)
    }
}

/// How a run reaches the server.
pub struct Run<'a> {
    pub cli_version: &'a str,
    pub env: &'a dyn Fn(&str) -> Option<String>,
    /// Unix seconds.
    pub now: i64,
}

/// Held from reading the store to writing the new token: a refresh token is sent once, whatever
/// the number of requests of this process that find the access token expired.
static RENEWING: Mutex<()> = Mutex::new(());

/// `ensureCloudAccountAccess(name)`: the account with a usable access token, refreshed when it
/// is about to expire. `Ok(None)`: not signed in.
pub fn ensure(path: &Path, name: Option<&str>, run: &Run) -> Result<Option<Account>, String> {
    let settled = |stored: &Stored| stored.usable(run.now) || stored.refresh.is_none();
    match Stored::read(path, name)? {
        None => return Ok(None),
        Some(stored) if settled(&stored) => return Ok(stored.current()),
        Some(_) => {}
    }
    let _renewing = RENEWING.lock().unwrap_or_else(PoisonError::into_inner);
    // Another request may have renewed it in the meantime.
    let Some(stored) = Stored::read(path, name)? else {
        return Ok(None);
    };
    if settled(&stored) {
        return Ok(stored.current());
    }
    match stored.renew(path, run)? {
        Renewed::Yes(account) => Ok(Some(account)),
        Renewed::SignedOut => Ok(None),
        // The access token may still work.
        Renewed::Failed(stored) => Ok(stored.current()),
    }
}

/// `forceRefreshCloudAccountAccess(name)`, after a 401 on the access token `rejected`. When the
/// store holds another one by now, that is the new token. `Ok(None)`: no new token.
pub fn force_refresh(
    path: &Path,
    name: Option<&str>,
    rejected: &str,
    run: &Run,
) -> Result<Option<Account>, String> {
    let _renewing = RENEWING.lock().unwrap_or_else(PoisonError::into_inner);
    match Stored::read(path, name)? {
        Some(stored) if stored.access.as_deref().is_some_and(|a| a != rejected) => {
            Ok(stored.current())
        }
        Some(stored) if stored.refresh.is_some() => match stored.renew(path, run)? {
            Renewed::Yes(account) => Ok(Some(account)),
            Renewed::SignedOut | Renewed::Failed(_) => Ok(None),
        },
        _ => Ok(None),
    }
}

/// `updateCloudAccount(name, { orgId, orgSlug })`: the org the account works in. Not while a token
/// is renewed: the store holds one that works once.
pub fn set_org(path: &Path, name: &str, id: &str, slug: &str) -> Result<(), String> {
    let _renewing = RENEWING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut store = load(path)?.ok_or_else(|| unusable(path))?;
    let account = store.get_mut("accounts").and_then(|a| a.get_mut(name));
    let account = account.and_then(Value::as_object_mut);
    let account = account.ok_or_else(|| format!("Cloud account not found: {name}"))?;
    account.insert("orgId".into(), id.into());
    account.insert("orgSlug".into(), slug.into());
    let text = emit_rs::json::stringify(&store, "  ");
    write_private(path, &text).map_err(|_| unusable(path))
}

/// The account as the store has it, with one token at least.
struct Stored {
    store: Value,
    name: String,
    base_url: String,
    access: Option<String>,
    refresh: Option<String>,
    expires_at: Option<f64>,
}

enum Renewed {
    Yes(Account),
    SignedOut,
    Failed(Stored),
}

impl Stored {
    /// Whether the access token can still be sent.
    fn usable(&self, now: i64) -> bool {
        self.access.is_some()
            && self
                .expires_at
                .is_none_or(|at| at > now as f64 + SKEW_SECONDS)
    }

    /// `getCloudAccount(name)`.
    fn read(path: &Path, name: Option<&str>) -> Result<Option<Self>, String> {
        if !path.exists() {
            return Ok(None);
        }
        let store = match load(path)? {
            Some(store) => store,
            None => return Ok(None),
        };
        let name = match (name, store.get("default_account")) {
            (Some(name), _) => name,
            (None, Some(Value::String(name))) => name,
            (None, None | Some(Value::Null)) => return Ok(None),
            (None, Some(_)) => return Err(unusable(path)),
        };
        let account = match store.get("accounts") {
            Some(Value::Object(accounts)) => accounts.get(name),
            None | Some(Value::Null) => None,
            Some(_) => return Err(unusable(path)),
        };
        let Some(Value::Object(account)) = account.filter(|_| !name.is_empty()) else {
            return Ok(None);
        };
        let token = |key: &str| match account.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) if s.is_empty() => Ok(None),
            Some(Value::String(s)) if sendable(s) => Ok(Some(s.clone())),
            Some(_) => Err(unusable(path)),
        };
        let (access, refresh) = (token("accessToken")?, token("refreshToken")?);
        if access.is_none() && refresh.is_none() {
            return Ok(None);
        }
        let Some(Value::String(base)) = account.get("cloudBaseUrl") else {
            return Err(unusable(path));
        };
        Ok(Some(Stored {
            name: name.to_owned(),
            base_url: base.trim_end_matches('/').to_owned(),
            access,
            refresh,
            expires_at: expires_at(account.get("accessTokenExpiresAt")),
            store,
        }))
    }

    fn current(self) -> Option<Account> {
        let fields = self.store["accounts"][&self.name].as_object()?.clone();
        Some(Account {
            access_token: self.access?,
            name: self.name,
            base_url: self.base_url,
            fields,
        })
    }

    /// `refreshCloudAccessToken`, then `updateCloudAccount` or `clearCloudTokens`.
    fn renew(self, path: &Path, run: &Run) -> Result<Renewed, String> {
        let Some(refresh) = &self.refresh else {
            return Ok(Renewed::Failed(self));
        };
        let url = format!("{}/api/cli/token/refresh", self.base_url);
        if !Url::parse(&url).is_ok_and(|u| may_receive(&u, &self.base_url)) {
            return Err(not_its_server(&url));
        }
        let file = NewStore::open(path).ok_or_else(|| unusable(path))?;
        let body = json!({ "refresh_token": refresh });
        let request = Request {
            json: Some(&body),
            ..Request::new(Method::Post, &url)
        };
        let answer = match send(&request, run.cli_version, run.env) {
            Ok(answer) => answer,
            Err(_) => return Ok(Renewed::Failed(self)),
        };
        // Another run may have renewed, signed out or replaced the account meanwhile. The store is
        // written only while the account is the one whose token was sent; the new token then
        // serves this run alone.
        let current = load(path).ok().flatten().filter(|store| {
            let account = &store["accounts"][&self.name];
            let base = account["cloudBaseUrl"].as_str().unwrap_or("");
            account["refreshToken"].as_str() == Some(refresh)
                && base.trim_end_matches('/') == self.base_url
        });
        let unchanged = current.is_some();
        let mut store = current.unwrap_or_else(|| self.store.clone());
        let Some(fields) = store["accounts"][&self.name].as_object_mut() else {
            return Ok(Renewed::Failed(self));
        };
        if matches!(answer.status, 400 | 401) {
            for field in TOKEN_FIELDS {
                fields.shift_remove(field);
            }
            if unchanged {
                file.replace(&store);
            }
            return Ok(Renewed::SignedOut);
        }
        let body = answer.json().filter(|_| answer.ok());
        let Some((body, access)) = body.as_ref().and_then(|body| {
            let access = body.get("access_token")?.as_str()?;
            (!access.is_empty() && sendable(access)).then_some((body, access))
        }) else {
            return Ok(Renewed::Failed(self));
        };
        let new_refresh = body
            .get("refresh_token")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty() && sendable(t))
            .unwrap_or(refresh);
        let seconds = body.get("expires_in").and_then(Value::as_f64);
        let seconds = seconds.filter(|s| s.abs() < 1e12).unwrap_or(3600.0);
        fields.insert("accessToken".into(), json!(access));
        fields.insert("refreshToken".into(), json!(new_refresh));
        fields.insert(
            "accessTokenExpiresAt".into(),
            json!(run.now + seconds.floor() as i64),
        );
        for key in ["orgId", "orgSlug"] {
            if let Some(Value::String(text)) = body.get(key)
                && !text.is_empty()
            {
                fields.insert(key.into(), json!(text));
            }
        }
        if let Some(scopes @ Value::Array(_)) = body.get("scopes") {
            fields.insert("scopes".into(), scopes.clone());
        }
        let account = Account {
            access_token: access.to_owned(),
            fields: fields.clone(),
            name: self.name,
            base_url: self.base_url,
        };
        if unchanged {
            file.replace(&store);
        }
        Ok(Renewed::Yes(account))
    }
}

fn unusable(path: &Path) -> String {
    format!("The accounts file cannot be used: {}", path.display())
}

/// Whether a token can be a header value. Node takes Latin-1 too; no server issues that.
fn sendable(token: &str) -> bool {
    token.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

/// `loadCloudAccounts`: `None` for the default store.
fn load(path: &Path) -> Result<Option<Value>, String> {
    let bytes = fs::read(path).map_err(|_| unusable(path))?;
    let text = String::from_utf8(bytes).map_err(|_| unusable(path))?;
    let store = match js_json_rs::parse_bounded(&text).ok_or_else(|| unusable(path))? {
        Ok(store @ JsonValue::Object(_)) => store.to_value().ok_or_else(|| unusable(path))?,
        _ => return Ok(None),
    };
    // A lone surrogate reads as U+FFFD here; the original writes the escape back.
    if store.to_string().contains('\u{FFFD}') {
        return Err(unusable(path));
    }
    Ok(Some(store))
}

/// `parseExpiresAtSeconds`. Any other text is no known time: the server says when to renew.
fn expires_at(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) if s.len() <= 15 && s.bytes().all(|b| b.is_ascii_digit()) => {
            s.parse().ok()
        }
        _ => None,
    }
}

/// The store to come: a private file next to the current one, removed unless it replaces it.
struct NewStore {
    file: File,
    temporary: PathBuf,
    /// Without links: a linked store stays a link.
    target: PathBuf,
}

impl NewStore {
    fn open(path: &Path) -> Option<Self> {
        let target = os_rs::canonicalize(path).ok()?;
        // `writeFileSync` fails on a file this user may not write; a rename would not.
        OpenOptions::new().write(true).open(&target).ok()?;
        let name = format!(".cloud-accounts.{}.tmp", std::process::id());
        let temporary = target.with_file_name(name);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&temporary).ok()?;
        Some(NewStore {
            file,
            temporary,
            target,
        })
    }

    /// `writeStore`. A failure is not reported: the run has its token, and the next one signs
    /// in again.
    fn replace(mut self, store: &Value) {
        let text = emit_rs::json::stringify(store, "  ");
        if self.file.write_all(text.as_bytes()).is_ok() && self.file.sync_all().is_ok() {
            let _ = fs::rename(&self.temporary, &self.target);
        }
    }
}

impl Drop for NewStore {
    fn drop(&mut self) {
        // Gone already once renamed.
        let _ = fs::remove_file(&self.temporary);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{http, serve};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const NOW: i64 = 1_800_000_000;

    struct Dir(PathBuf);

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A store with `account` as its default, `main`.
    fn store(account: Value) -> (Dir, PathBuf) {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("cloud-rs-{}-{n}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cloud-accounts.json");
        let store = json!({ "default_account": "main", "extra": 1, "accounts": { "main": account, "other": { "cloudBaseUrl": "https://b.test" } } });
        fs::write(&path, store.to_string()).unwrap();
        (Dir(dir), path)
    }

    fn account(addr: &str, expires_at: Value) -> Value {
        json!({ "cloudBaseUrl": format!("http://{addr}//"), "orgSlug": "old", "scopes": ["read"], "accessToken": "a1", "accessTokenExpiresAt": expires_at, "refreshToken": "r1", "refreshTokenExpiresAt": 5 })
    }

    fn run() -> Run<'static> {
        Run {
            cli_version: "1.2.3",
            env: &|_| None,
            now: NOW,
        }
    }

    fn token(got: Result<Option<Account>, String>) -> Result<Option<String>, String> {
        got.map(|a| a.map(|a| a.access_token))
    }

    fn read(path: &Path) -> Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    fn files(dir: &Dir) -> usize {
        fs::read_dir(&dir.0).unwrap().count()
    }

    #[test]
    fn a_token_that_still_works_is_used_as_it_is() {
        let (addr, requests) = serve(Some(http("500 No", "", 0, b"")));
        let far = NOW + 61;
        for at in [json!(far), json!(far.to_string()), Value::Null, json!("")] {
            let (dir, path) = store(account(&addr.to_string(), at));
            let before = fs::read(&path).unwrap();
            let got = ensure(&path, None, &run()).ok().flatten().unwrap();
            assert_eq!(
                (got.name.as_str(), got.access_token.as_str()),
                ("main", "a1")
            );
            assert_eq!(got.base_url, format!("http://{addr}"));
            assert_eq!(got.text("orgSlug"), Some("old"));
            assert_eq!(fs::read(&path).unwrap(), before);
            assert_eq!(files(&dir), 1);
        }
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn an_expiring_token_is_renewed_once_and_stored() {
        let body = br#"{"access_token":"a2","refresh_token":"r2","expires_in":100,"orgSlug":"new","orgId":"","scopes":["read","publish"]}"#;
        let (addr, requests) = serve(Some(http("200 OK", "", body.len(), body)));
        let (dir, path) = store(account(&addr.to_string(), json!(NOW + 60)));
        let got = ensure(&path, Some("main"), &run()).ok().flatten().unwrap();
        assert_eq!(
            (got.access_token.as_str(), got.text("orgSlug")),
            ("a2", Some("new"))
        );
        let head = requests.recv().unwrap();
        assert!(
            head.starts_with("POST /api/cli/token/refresh HTTP/1.1\r\n"),
            "{head}"
        );
        assert!(!head.to_lowercase().contains("authorization"));
        assert!(requests.try_recv().is_err(), "one request");
        let after = read(&path);
        assert_eq!(
            after["accounts"]["main"],
            json!({ "cloudBaseUrl": format!("http://{addr}//"), "orgSlug": "new", "scopes": ["read", "publish"], "accessToken": "a2", "accessTokenExpiresAt": NOW + 100, "refreshToken": "r2", "refreshTokenExpiresAt": 5 })
        );
        assert_eq!(
            (&after["extra"], &after["accounts"]["other"]["cloudBaseUrl"]),
            (&json!(1), &json!("https://b.test"))
        );
        assert_eq!(files(&dir), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn a_refused_refresh_signs_out_and_a_failed_one_keeps_the_token() {
        for (line, body, kept) in [
            ("401 No", "{}", false),
            ("400 No", "{}", false),
            ("500 No", "{}", true),
            ("200 OK", "not json", true),
            ("200 OK", r#"{"access_token":"a\nb"}"#, true),
            ("307 Moved", "", true),
        ] {
            let response = http(line, "Location: /b\r\n", body.len(), body.as_bytes());
            let (addr, _requests) = serve(Some(response));
            let (dir, path) = store(account(&addr.to_string(), json!(1)));
            let want = kept.then(|| "a1".to_owned());
            assert_eq!(token(ensure(&path, None, &run())), Ok(want), "{line}");
            let main = &read(&path)["accounts"]["main"];
            assert_eq!(main.get("refreshToken").is_some(), kept, "{line}");
            assert_eq!(main.get("accessTokenExpiresAt").is_some(), kept);
            assert_eq!(main["orgSlug"], "old");
            assert_eq!(token(force_refresh(&path, None, "a1", &run())), Ok(None));
            assert_eq!(files(&dir), 1);
        }
    }

    #[test]
    fn an_account_changed_during_the_request_is_left_as_it_is() {
        use std::io::Read;
        let body = r#"{"access_token":"a2","refresh_token":"r2"}"#;
        for (line, renewed) in [("200 OK", Some("a2".to_owned())), ("401 No", None)] {
            for change in ["token", "server", "account", "file"] {
                let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                let addr = listener.local_addr().unwrap().to_string();
                let (dir, path) = store(account(&addr, json!(1)));
                let mut after = read(&path);
                match change {
                    "token" => after["accounts"]["main"]["refreshToken"] = json!("r9"),
                    "server" => after["accounts"]["main"]["cloudBaseUrl"] = json!("https://b.test"),
                    _ => after["accounts"] = json!({}),
                }
                let after = (change != "file").then(|| after.to_string());
                let (written, target) = (after.clone(), path.clone());
                let response = http(line, "", body.len(), body.as_bytes());
                let server = std::thread::spawn(move || {
                    let (mut stream, _) = listener.accept().unwrap();
                    let mut request = Vec::new();
                    let mut chunk = [0; 1024];
                    while !request.ends_with(b"}") {
                        let read = stream.read(&mut chunk).unwrap();
                        assert!(read > 0, "the request was cut short");
                        request.extend_from_slice(&chunk[..read]);
                    }
                    match written {
                        Some(text) => fs::write(target, text).unwrap(),
                        None => fs::remove_file(target).unwrap(),
                    }
                    stream.write_all(&response).unwrap();
                });
                let got = token(ensure(&path, None, &run()));
                server.join().unwrap();
                assert_eq!(got, Ok(renewed.clone()), "{line} {change}");
                assert_eq!(fs::read_to_string(&path).ok(), after, "{line} {change}");
                assert_eq!(files(&dir), usize::from(change != "file"));
            }
        }
    }

    #[test]
    fn a_refresh_token_only_goes_to_a_safe_server() {
        for base in ["http://a.test", "ftp://a.test", "nope"] {
            let mut main = account("x", json!(1));
            main["cloudBaseUrl"] = json!(base);
            let (dir, path) = store(main);
            let Err(text) = ensure(&path, None, &run()) else {
                panic!("{base}");
            };
            assert!(text.contains("only sent to its own server") && !text.contains("r1"));
            assert_eq!(files(&dir), 1);
        }
    }

    #[test]
    fn requests_at_the_same_time_send_the_refresh_token_once() {
        let body = br#"{"access_token":"a2","refresh_token":"r2","expires_in":3600}"#;
        for forced in [false, true] {
            // The stub answers one request only: a second one would fail.
            let (addr, requests) = serve(Some(http("200 OK", "", body.len(), body)));
            let (dir, path) = store(account(&addr.to_string(), json!(1)));
            std::thread::scope(|scope| {
                let all: Vec<_> = (0..8)
                    .map(|_| {
                        scope.spawn(|| match forced {
                            true => token(force_refresh(&path, None, "a1", &run())),
                            false => token(ensure(&path, None, &run())),
                        })
                    })
                    .collect();
                for one in all {
                    assert_eq!(one.join().unwrap(), Ok(Some("a2".to_owned())), "{forced}");
                }
            });
            assert!(requests.recv().is_ok() && requests.try_recv().is_err());
            assert_eq!(files(&dir), 1);
        }
    }

    #[test]
    fn a_store_that_cannot_be_used_ends_the_run_before_any_request() {
        let (addr, requests) = serve(Some(http("500 No", "", 0, b"")));
        for (key, value) in [
            ("accessToken", json!(1)),
            ("refreshToken", json!("é")),
            ("cloudBaseUrl", Value::Null),
            ("orgSlug", json!("\u{FFFD}")),
        ] {
            let mut main = account(&addr.to_string(), json!(1));
            main[key] = value;
            let (_dir, path) = store(main);
            assert_eq!(
                token(ensure(&path, None, &run())),
                Err(unusable(&path)),
                "{key}"
            );
        }
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn no_account_is_not_signed_in() {
        let (_dir, path) = store(json!({ "cloudBaseUrl": "https://a.test" }));
        for name in [None, Some("other"), Some("missing"), Some("")] {
            assert_eq!(token(ensure(&path, name, &run())), Ok(None), "{name:?}");
            assert_eq!(token(force_refresh(&path, name, "a1", &run())), Ok(None));
        }
        for text in ["", "{", "[]", "null", "{}", r#"{"default_account":null}"#] {
            fs::write(&path, text).unwrap();
            assert_eq!(token(ensure(&path, None, &run())), Ok(None), "{text}");
        }
        fs::remove_file(&path).unwrap();
        assert_eq!(token(ensure(&path, None, &run())), Ok(None));
    }
}
