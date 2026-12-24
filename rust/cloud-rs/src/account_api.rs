//! What a signed-in user manages in the cloud (`src/services/cloud-client.ts` and the publishing
//! half of `src/services/plugin-publish.ts`): who they are, their orgs, and the plugins of an org.
//!
//! Every request goes to the server of the account whose token it carries. A request that only
//! reads is asked again once after a 401, with a renewed token; one that writes is not, since
//! [`AccountApi::open`] has just renewed a token about to expire. Messages may hold text of the
//! server: the caller makes it safe to print.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use emit_rs::js::trim;
use emit_rs::json::stringify;
use serde_json::{Value, json};

use crate::account::{Account, Run, ensure, force_refresh};
use crate::client::{Answer, Failure, Method, Request, Token, send};
use crate::{ListOptions, encode_uri_component, public_plugins_url, search_params};

/// The longest text of the server a message holds, in characters.
const MAX_SERVER_TEXT: usize = 500;

/// Why a call failed.
#[derive(Debug, Clone, PartialEq)]
pub enum ApiError {
    /// The server refused: `prefix` names the call, `body` is its JSON answer, if it is JSON.
    Refused {
        prefix: &'static str,
        status: u16,
        body: Option<Value>,
        request_id: Option<String>,
    },
    /// No answer, or one that cannot be used.
    Failed(String),
}

impl ApiError {
    pub fn message(&self) -> String {
        match self {
            ApiError::Failed(message) => message.clone(),
            ApiError::Refused {
                prefix,
                status,
                body,
                ..
            } => match body.as_ref().and_then(detail) {
                Some(detail) => format!("{prefix}: {status} {detail}"),
                None => format!("{prefix}: {status}"),
            },
        }
    }

    fn conflict(&self) -> bool {
        matches!(self, ApiError::Refused { status: 409, .. })
    }
}

/// The message or the code of an error body.
fn detail(body: &Value) -> Option<String> {
    let error = body.get("error");
    let text = |value: Option<&Value>| {
        let text = value?.as_str().filter(|t| !t.is_empty())?;
        Some(text.chars().take(MAX_SERVER_TEXT).collect::<String>())
    };
    let nested = |key: &str| text(error.and_then(|e| e.get(key)));
    nested("message")
        .or_else(|| text(body.get("message")))
        .or_else(|| nested("code"))
        .or_else(|| text(error))
        .or_else(|| text(body.get("code")))
}

/// An org the user is a member of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Org {
    pub id: String,
    pub slug: String,
    pub name: String,
}

/// A plugin of an org.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgPlugin {
    pub id: String,
    pub slug: String,
    pub catalog_slug: String,
    pub latest_version: Option<String>,
}

/// A package to publish.
pub struct Publication<'p> {
    pub org: &'p str,
    pub catalog: &'p str,
    pub name: &'p str,
    pub summary: &'p str,
    /// The package's envelope.
    pub package: &'p Value,
}

/// The account API as one account.
pub struct AccountApi<'a> {
    accounts: &'a Path,
    run: Run<'a>,
    account: Account,
}

impl<'a> AccountApi<'a> {
    /// The account `name`, or the default one. `Ok(None)`: not signed in.
    pub fn open(
        accounts: &'a Path,
        name: Option<&str>,
        run: Run<'a>,
    ) -> Result<Option<Self>, String> {
        let account = ensure(accounts, name, &run).map_err(plain)?;
        Ok(account.map(|account| AccountApi {
            accounts,
            run,
            account,
        }))
    }

    pub fn account(&self) -> &Account {
        &self.account
    }

    fn send(&self, method: Method, path: &str, body: Option<&Value>) -> Result<Answer, ApiError> {
        let url = format!("{}/api{path}", self.account.base_url);
        let request = Request {
            token: Some(Token {
                value: &self.account.access_token,
                base_url: &self.account.base_url,
            }),
            json: body,
            ..Request::new(method, &url)
        };
        send(&request, self.run.cli_version, self.run.env).map_err(|f| ApiError::Failed(plain(f)))
    }

    fn call(
        &mut self,
        prefix: &'static str,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, ApiError> {
        let mut answer = self.send(method, path, body)?;
        if answer.status == 401 && method == Method::Get {
            let name = self.account.name.clone();
            // A server the account no longer names must not get the new token.
            if let Ok(Some(account)) = force_refresh(self.accounts, Some(&name), &self.run)
                && account.base_url == self.account.base_url
            {
                self.account = account;
                answer = self.send(method, path, body)?;
            }
        }
        if !answer.ok() {
            return Err(ApiError::Refused {
                prefix,
                status: answer.status,
                body: answer.json(),
                request_id: answer.request_id,
            });
        }
        if method == Method::Delete {
            return Ok(Value::Null);
        }
        answer
            .json()
            .ok_or_else(|| ApiError::Failed(format!("{prefix}: the answer cannot be read")))
    }

    /// `whoami`.
    pub fn whoami(&mut self) -> Result<Value, ApiError> {
        self.call("whoami failed", Method::Get, "/me", None)
    }

    /// `listOrgs`. An entry without an id or a slug is left out: it cannot be named.
    pub fn orgs(&mut self) -> Result<Vec<Org>, ApiError> {
        const WHAT: &str = "listOrgs failed";
        let answer = self.call(WHAT, Method::Get, "/me/orgs", None)?;
        let org = |entry: &Value| {
            let slug = text(entry, "slug")?;
            Some(Org {
                id: text(entry, "id")?,
                name: text(entry, "name").unwrap_or_else(|| slug.clone()),
                slug,
            })
        };
        Ok(entries(WHAT, &answer, "orgs")?
            .iter()
            .filter_map(org)
            .collect())
    }

    /// `listPlugins(orgId)`.
    pub fn plugins(&mut self, org_id: &str) -> Result<Vec<OrgPlugin>, ApiError> {
        const WHAT: &str = "list plugins failed";
        let path = format!("/plugins?orgId={}", encode_uri_component(org_id));
        let answer = self.call(WHAT, Method::Get, &path, None)?;
        Ok(entries(WHAT, &answer, "plugins")?
            .iter()
            .filter_map(plugin)
            .collect())
    }

    /// `createPlugin`.
    pub fn create_plugin(
        &mut self,
        org_id: &str,
        name: &str,
        summary: &str,
        catalog: &str,
    ) -> Result<OrgPlugin, ApiError> {
        const WHAT: &str = "create plugin failed";
        let body = json!({
            "orgId": org_id,
            "name": name,
            "slug": to_slug(name),
            "summary": summary,
            "catalogSlug": catalog,
        });
        let answer = self.call(WHAT, Method::Post, "/plugins", Some(&body))?;
        answer
            .get("plugin")
            .and_then(plugin)
            .ok_or_else(|| ApiError::Failed(format!("{WHAT}: the answer does not name the plugin")))
    }

    /// `publishVersion`: the version the server stored.
    pub fn publish_version(
        &mut self,
        org_id: &str,
        plugin_id: &str,
        version: &str,
        summary: &str,
        package: &Value,
    ) -> Result<String, ApiError> {
        let body = json!({
            "orgId": org_id,
            "pluginId": plugin_id,
            "version": version,
            "summary": summary,
            "package": package,
        });
        let answer = self.call("publish failed", Method::Patch, "/plugins", Some(&body))?;
        let stored = answer.get("version").and_then(|v| text(v, "version"));
        Ok(stored.unwrap_or_else(|| version.to_owned()))
    }

    /// `deletePlugin`.
    pub fn delete_plugin(&mut self, org_id: &str, plugin_id: &str) -> Result<(), ApiError> {
        let path = format!(
            "/plugins/{}?orgId={}",
            encode_uri_component(plugin_id),
            encode_uri_component(org_id)
        );
        self.call("delete plugin failed", Method::Delete, &path, None)
            .map(|_| ())
    }

    /// The org `slug` names, and its plugin of that name in `catalog`, if it has one.
    fn find(
        &mut self,
        org: &str,
        catalog: &str,
        name: &str,
    ) -> Result<(Org, Option<OrgPlugin>), ApiError> {
        if trim(org).is_empty() || to_slug(name).is_empty() {
            return Err(ApiError::Failed(
                "publish metadata must include org_slug and plugin_name.".to_owned(),
            ));
        }
        let orgs = self.orgs()?;
        let Some(found) = orgs.into_iter().find(|o| o.slug == org) else {
            return Err(ApiError::Failed(format!("Organization not found: {org}")));
        };
        let plugin = self.lookup(&found.id, catalog, name)?;
        Ok((found, plugin))
    }

    fn lookup(
        &mut self,
        org_id: &str,
        catalog: &str,
        name: &str,
    ) -> Result<Option<OrgPlugin>, ApiError> {
        let slug = to_slug(name);
        let plugins = self.plugins(org_id)?;
        Ok(plugins
            .into_iter()
            .find(|p| p.slug == slug && p.catalog_slug == catalog))
    }

    /// `planPublish`: the version a publication would get.
    pub fn next_version(
        &mut self,
        org: &str,
        catalog: &str,
        name: &str,
    ) -> Result<String, ApiError> {
        let (_, plugin) = self.find(org, catalog, name)?;
        Ok(next_publish_version(
            plugin.as_ref().and_then(|p| p.latest_version.as_deref()),
        ))
    }

    /// `publishPlugin`: the plugin is created when the catalog has none of that name.
    pub fn publish(&mut self, of: &Publication) -> Result<String, ApiError> {
        let (org, found) = self.find(of.org, of.catalog, of.name)?;
        let plugin = match found {
            Some(plugin) => plugin,
            None => match self.create_plugin(&org.id, of.name, of.summary, of.catalog) {
                Ok(plugin) => plugin,
                // Somebody else created it since.
                Err(error) if error.conflict() => {
                    let found = self.lookup(&org.id, of.catalog, of.name)?;
                    found.ok_or(error)?
                }
                Err(error) => return Err(error),
            },
        };
        let version = next_publish_version(plugin.latest_version.as_deref());
        self.publish_version(&org.id, &plugin.id, &version, of.summary, of.package)
    }

    /// `updateCloudAccount(name, { orgId, orgSlug })`. The store is written only while the
    /// account still is on the same server.
    pub fn select_org(&self, org: &Org) -> Result<(), String> {
        let not_saved = || "The cloud account could not be saved".to_owned();
        let mut store = fs::read_to_string(self.accounts)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .ok_or_else(not_saved)?;
        let fields = store
            .get_mut("accounts")
            .and_then(|accounts| accounts.get_mut(&self.account.name))
            .and_then(Value::as_object_mut)
            .filter(|fields| {
                let base = fields.get("cloudBaseUrl").and_then(Value::as_str);
                base.is_some_and(|base| base.trim_end_matches('/') == self.account.base_url)
            })
            .ok_or_else(|| "The cloud account changed meanwhile. Try again.".to_owned())?;
        fields.insert("orgId".into(), json!(org.id));
        fields.insert("orgSlug".into(), json!(org.slug));
        replace_private(self.accounts, &stringify(&store, "  ")).map_err(|_| not_saved())
    }
}

/// `listPlugins(options)` on the server `root`: as the account `name` (the default one without a
/// name) when it is signed in, else as anybody.
pub fn list_plugins(
    root: &str,
    accounts: &Path,
    name: Option<&str>,
    run: Run,
    options: &ListOptions,
) -> Result<Value, String> {
    let root = root.trim_end_matches('/');
    let mut account = ensure(accounts, name, &run).map_err(plain)?;
    let (kind, url) = if account.is_some() {
        let url = format!("{root}/api/catalog/plugins?{}", search_params(options));
        ("catalog", url)
    } else {
        ("public", public_plugins_url(root, options))
    };
    let ask = |account: &Option<Account>| {
        let request = Request {
            token: account.as_ref().map(|account| Token {
                value: &account.access_token,
                base_url: &account.base_url,
            }),
            ..Request::new(Method::Get, &url)
        };
        send(&request, run.cli_version, run.env).map_err(plain)
    };
    let mut answer = ask(&account)?;
    if answer.status == 401
        && account.is_some()
        && let Ok(Some(renewed)) = force_refresh(accounts, name, &run)
    {
        account = Some(renewed);
        answer = ask(&account)?;
    }
    if !answer.ok() {
        return Err(format!("Failed to list {kind} plugins: {}", answer.status));
    }
    answer
        .json()
        .filter(|page| page.get("plugins").is_some_and(Value::is_array))
        .ok_or_else(|| "The catalog's list of plugins cannot be read".to_owned())
}

/// Writes `text` over `path` in one step, readable by its owner only. A link stays a link, and a
/// file this user may not write stays as it is.
fn replace_private(path: &Path, text: &str) -> io::Result<()> {
    let target = fs::canonicalize(path)?;
    OpenOptions::new().write(true).open(&target)?;
    let temporary =
        target.with_file_name(format!(".cloud-accounts.{}.org.tmp", std::process::id()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    let written = file
        .write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&temporary, &target));
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}

fn plain(failure: Failure) -> String {
    match failure {
        Failure::Failed(message) => message,
        Failure::Unsent => {
            "The cloud cannot be asked with these network settings or this account file".to_owned()
        }
    }
}

fn text(of: &Value, key: &str) -> Option<String> {
    let text = of.get(key)?.as_str()?;
    (!text.is_empty()).then(|| text.to_owned())
}

fn entries<'v>(what: &str, answer: &'v Value, key: &str) -> Result<&'v Vec<Value>, ApiError> {
    answer
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| ApiError::Failed(format!("{what}: the answer has no {key}")))
}

fn plugin(entry: &Value) -> Option<OrgPlugin> {
    Some(OrgPlugin {
        id: text(entry, "id")?,
        slug: text(entry, "slug")?,
        catalog_slug: text(entry, "catalogSlug").unwrap_or_else(|| "default".to_owned()),
        latest_version: text(entry, "latestVersion"),
    })
}

/// `toSlug`.
pub fn to_slug(name: &str) -> String {
    let lower = name.to_lowercase();
    let words = lower.split(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit());
    let words: Vec<&str> = words.filter(|w| !w.is_empty()).collect();
    words.join("-")
}

/// `nextPublishVersion`: the next patch, `1.0.0` for a first version.
pub fn next_publish_version(latest: Option<&str>) -> String {
    let next = |latest: &str| {
        let mut parts = latest.splitn(3, '.');
        let number = |part: &str| -> Option<u64> {
            let plain = part == "0" || !part.starts_with('0');
            (plain && part.bytes().all(|b| b.is_ascii_digit())).then(|| part.parse().ok())?
        };
        let (major, minor) = (number(parts.next()?)?, number(parts.next()?)?);
        let patch = parts.next()?;
        let digits = patch.bytes().take_while(u8::is_ascii_digit).count();
        let patch = number(&patch[..digits])?.checked_add(1)?;
        Some(format!("{major}.{minor}.{patch}"))
    };
    latest.and_then(next).unwrap_or_else(|| "1.0.0".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::http;
    use std::io::Read;
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{Receiver, channel};

    /// A server that gives `answers` in order, one per connection, and the requests it got.
    fn script(answers: &[(&str, &str)]) -> (String, Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        let (sent, requests) = channel();
        let answers: Vec<Vec<u8>> = answers
            .iter()
            .map(|(status, body)| http(status, "", body.len(), body.as_bytes()))
            .collect();
        std::thread::spawn(move || {
            for answer in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut byte = [0];
                let mut end = None;
                while end != Some(request.len()) && stream.read(&mut byte).unwrap_or(0) == 1 {
                    request.push(byte[0]);
                    if end.is_none() && request.ends_with(b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&request).to_lowercase();
                        let length = head.split("content-length: ").nth(1);
                        let length = length.and_then(|l| l.split("\r\n").next()?.parse().ok());
                        end = Some(request.len() + length.unwrap_or(0));
                    }
                }
                let _ = sent.send(String::from_utf8(request).unwrap());
                let _ = stream.write_all(&answer);
            }
        });
        (root, requests)
    }

    struct Accounts(PathBuf);

    impl Drop for Accounts {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.0.parent().unwrap());
        }
    }

    fn accounts(root: &str) -> Accounts {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("cloud-rs-api-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cloud-accounts.json");
        let account = json!({ "cloudBaseUrl": root, "accessToken": "a1", "refreshToken": "r1" });
        let store = json!({ "default_account": "me", "accounts": { "me": account } });
        std::fs::write(&path, store.to_string()).unwrap();
        Accounts(path)
    }

    fn with<T>(path: &Path, go: impl FnOnce(&mut AccountApi) -> T) -> T {
        let run = Run {
            cli_version: "1.2.3",
            env: &|_| None,
            now: 1_800_000_000,
        };
        go(&mut AccountApi::open(path, None, run).unwrap().unwrap())
    }

    const ORGS: &str = r#"{"orgs":[{"id":"o1","slug":"acme","name":"Acme"},{"slug":"no-id"},{"id":"o2","slug":"b"}]}"#;

    fn publication(package: &Value) -> Publication<'_> {
        Publication {
            org: "acme",
            catalog: "default",
            name: "My Plugin",
            summary: "S",
            package,
        }
    }

    #[test]
    fn a_first_publication_creates_the_plugin() {
        let (root, requests) = script(&[
            ("200 OK", ORGS),
            (
                "200 OK",
                r#"{"plugins":[{"id":"p0","slug":"my-plugin","catalogSlug":"other","latestVersion":"4.0.0"}]}"#,
            ),
            (
                "200 OK",
                r#"{"plugin":{"id":"p1","slug":"my-plugin","catalogSlug":"default"}}"#,
            ),
            ("200 OK", r#"{"version":{"version":"1.0.0"}}"#),
        ]);
        let at = accounts(&root);
        let package = json!({ "files": [] });
        let got = with(&at.0, |api| api.publish(&publication(&package)));
        assert_eq!(got, Ok("1.0.0".to_owned()));
        let sent: Vec<String> = requests.try_iter().collect();
        let first = |i: usize| sent[i].lines().next().unwrap();
        assert_eq!(first(0), "GET /api/me/orgs HTTP/1.1");
        assert_eq!(first(1), "GET /api/plugins?orgId=o1 HTTP/1.1");
        assert_eq!(first(2), "POST /api/plugins HTTP/1.1");
        assert!(sent[2].ends_with(
            r#"{"orgId":"o1","name":"My Plugin","slug":"my-plugin","summary":"S","catalogSlug":"default"}"#
        ));
        assert_eq!(first(3), "PATCH /api/plugins HTTP/1.1");
        assert!(sent[3].contains(r#""pluginId":"p1","version":"1.0.0""#));
        assert!(
            sent.iter()
                .all(|r| r.to_lowercase().contains("authorization: bearer a1"))
        );
    }

    #[test]
    fn a_plugin_created_meanwhile_is_used() {
        let (root, _requests) = script(&[
            ("200 OK", ORGS),
            ("200 OK", r#"{"plugins":[]}"#),
            ("409 No", r#"{"error":{"code":"conflict"}}"#),
            (
                "200 OK",
                r#"{"plugins":[{"id":"p1","slug":"my-plugin","latestVersion":"1.2.3"}]}"#,
            ),
            ("200 OK", "{\"version\":{}}"),
        ]);
        let at = accounts(&root);
        let package = json!({});
        let got = with(&at.0, |api| api.publish(&publication(&package)));
        assert_eq!(got, Ok("1.2.4".to_owned()));
    }

    #[test]
    fn a_refusal_keeps_what_the_server_said() {
        let (root, requests) = script(&[
            ("200 OK", ORGS),
            (
                "200 OK",
                r#"{"plugins":[{"id":"p1","slug":"my-plugin","latestVersion":"1.2.3"}]}"#,
            ),
            ("401 No", r#"{"error":{"code":"denied","message":"no"}}"#),
            ("404 No", ""),
            ("200 OK", "[]"),
        ]);
        let at = accounts(&root);
        let package = json!({});
        with(&at.0, |api| {
            let refused = api.publish(&publication(&package)).unwrap_err();
            assert_eq!(refused.message(), "publish failed: 401 no");
            let gone = api.delete_plugin("o1", "p/1").unwrap_err();
            assert_eq!(gone.message(), "delete plugin failed: 404");
            let odd = api.orgs().unwrap_err();
            assert_eq!(odd.message(), "listOrgs failed: the answer has no orgs");
        });
        // A write is not sent twice.
        let sent: Vec<String> = requests.try_iter().collect();
        assert_eq!(sent.len(), 5);
        assert!(sent[3].starts_with("DELETE /api/plugins/p%2F1?orgId=o1 HTTP/1.1\r\n"));
    }

    #[test]
    fn a_read_is_asked_again_with_a_new_token() {
        let (root, requests) = script(&[
            ("401 No", ""),
            ("200 OK", r#"{"access_token":"a2"}"#),
            ("200 OK", ORGS),
        ]);
        let at = accounts(&root);
        let orgs = with(&at.0, |api| api.orgs()).unwrap();
        assert_eq!(orgs.len(), 2);
        assert_eq!((orgs[1].slug.as_str(), orgs[1].name.as_str()), ("b", "b"));
        let last = requests.try_iter().last().unwrap().to_lowercase();
        assert!(last.contains("authorization: bearer a2"));
    }

    #[test]
    fn the_chosen_org_is_stored_unless_the_account_changed() {
        let at = accounts("http://127.0.0.1:9");
        let org = Org {
            id: "o1".into(),
            slug: "acme".into(),
            name: "Acme".into(),
        };
        let read = || -> Value { serde_json::from_slice(&std::fs::read(&at.0).unwrap()).unwrap() };
        with(&at.0, |api| {
            api.select_org(&org).unwrap();
            assert_eq!(read()["accounts"]["me"]["orgSlug"], "acme");
            assert_eq!(read()["accounts"]["me"]["orgId"], "o1");
            assert_eq!(read()["accounts"]["me"]["accessToken"], "a1");
            let mut other = read();
            other["accounts"]["me"]["cloudBaseUrl"] = json!("https://b.test");
            std::fs::write(&at.0, other.to_string()).unwrap();
            assert!(api.select_org(&org).is_err());
            assert_eq!(read(), other);
        });
        assert_eq!(
            std::fs::read_dir(at.0.parent().unwrap()).unwrap().count(),
            1
        );
    }

    #[test]
    fn plugins_are_listed_as_the_account_or_as_anybody() {
        let page = r#"{"plugins":[{"slug":"a"}]}"#;
        let (root, requests) = script(&[("200 OK", page), ("200 OK", page), ("200 OK", "[]")]);
        let at = accounts(&root);
        let list = |name: Option<&str>| {
            let run = Run {
                cli_version: "1.2.3",
                env: &|_| None,
                now: 1_800_000_000,
            };
            let options = ListOptions {
                q: Some("x"),
                ..Default::default()
            };
            list_plugins(&root, &at.0, name, run, &options)
        };
        assert_eq!(list(None).unwrap()["plugins"][0]["slug"], "a");
        assert_eq!(list(Some("nobody")).unwrap()["plugins"][0]["slug"], "a");
        assert!(list(None).is_err());
        let sent: Vec<String> = requests.try_iter().map(|r| r.to_lowercase()).collect();
        assert!(sent[0].starts_with("get /api/catalog/plugins?q=x "));
        assert!(sent[0].contains("bearer a1"));
        assert!(sent[1].starts_with("get /api/public/plugins?q=x "));
        assert!(!sent[1].contains("authorization"));
    }

    #[test]
    fn versions_and_slugs() {
        for (latest, next) in [
            (None, "1.0.0"),
            (Some("nope"), "1.0.0"),
            (Some("1.02.3"), "1.0.0"),
            (Some("1.2.9"), "1.2.10"),
            (Some("2.0.0-beta.1"), "2.0.1"),
        ] {
            assert_eq!(next_publish_version(latest), next, "{latest:?}");
        }
        assert_eq!(to_slug(" My  Plugin_é2! "), "my-plugin-2");
    }
}
