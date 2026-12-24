//! What the catalog says about published plugins, and their packages: `fetchCatalogPlugin` and
//! `downloadCatalogPackage` (`src/services/catalog-client.ts`), and `defaultFetchUpstreamLatest`
//! (`src/services/upstream-check.ts`), over [`crate::client`] and [`crate::account`].
//!
//! A lookup always ends in an answer or a message. Messages may hold text of the server: the caller makes it safe to print.

use std::path::Path;
use std::time::Instant;

use emit_rs::js::trim;
use emit_rs::json::stringify;
use serde_json::{Map, Value, json};

use crate::account::{Account, Run, ensure, force_refresh};
use crate::client::{
    AP_PACKAGE_MEDIA_TYPE, Answer, MAX_PACKAGE_BYTES, Method, Request, Token, send,
};
use crate::{ListOptions, encode_uri_component, public_plugins_url, search_params};

/// `CATALOG_LIST_TIMEOUT_MESSAGE`.
const TIMEOUT_MESSAGE: &str =
    "Catalog request timed out (30s). Try again, or list local plugins without --remote.";
const UNREADABLE: &str = "The catalog's list of plugins cannot be read";
/// The pages read to find one plugin. The original sets no limit.
const MAX_PAGES: usize = 100;
/// `UPDATES_SINCE_BATCH`.
const BATCH: usize = 100;
/// `UPDATES_SINCE_CACHE_KEEP`.
const CACHE_KEEP: usize = 20;
/// The longest text of the server a message holds, in characters.
const MAX_SERVER_TEXT: usize = 500;

/// `UpstreamQuery`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    /// `org/catalog/slug`.
    pub base: String,
    pub version: String,
    pub range: String,
}

/// `UpstreamLatest`, before the versions are compared with the range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Latest {
    /// The versions the catalog offers, as it gives them.
    Versions(Vec<String>),
    Unpublished(String),
    Unreachable(String),
}

/// A package as the catalog gives it, unread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    /// The text of its envelope.
    pub text: String,
    /// Where it came from, for messages.
    pub url: String,
}

/// The catalog of a run, with its account when it is signed in.
pub struct Catalog<'a> {
    root: &'a str,
    accounts: &'a Path,
    /// `--account`, else the default account.
    name: Option<&'a str>,
    run: Run<'a>,
    /// `Err`: why the account cannot be used.
    account: Result<Option<Account>, String>,
}

impl<'a> Catalog<'a> {
    /// `resolveCatalogAccess({ account })` on the server `root`, which may renew the access
    /// token.
    pub fn open(root: &'a str, accounts: &'a Path, name: Option<&'a str>, run: Run<'a>) -> Self {
        let account = ensure(accounts, name, &run);
        Catalog {
            root: root.trim_end_matches('/'),
            accounts,
            name,
            run,
            account,
        }
    }

    /// `createPublicCatalogClient(root)`: no account is read.
    pub fn public(root: &'a str, run: Run<'a>) -> Self {
        Catalog {
            root: root.trim_end_matches('/'),
            accounts: Path::new(""),
            name: None,
            run,
            account: Ok(None),
        }
    }

    /// `listPluginsInScope(options)`, unsorted: the rows as the catalog gives them. The orgs
    /// and the selectors of `options` are the user's catalogs.
    pub fn list_in_scope(&mut self, options: &ListOptions) -> Result<Vec<Value>, String> {
        if self.account.as_ref().map_err(Clone::clone)?.is_some() {
            return self.list(options);
        }
        let mut rows = Vec::new();
        if !options.orgs.is_empty() {
            rows = self.list(&ListOptions {
                selectors: &[],
                ..*options
            })?;
        }
        let org = |selector: &str| selector.split('/').next().map(str::to_owned);
        let alone = options.selectors.iter().copied();
        let alone: Vec<&str> = alone
            .filter(|s| !org(s).is_some_and(|org| options.orgs.contains(&org.as_str())))
            .collect();
        if !alone.is_empty() {
            rows.extend(self.list(&ListOptions {
                orgs: &[],
                selectors: &alone,
                ..*options
            })?);
        }
        Ok(rows)
    }

    /// The `plugins` of one page.
    pub fn list(&mut self, options: &ListOptions) -> Result<Vec<Value>, String> {
        match self.page(options)?.get_mut("plugins") {
            Some(Value::Array(rows)) => Ok(std::mem::take(rows)),
            _ => Err(UNREADABLE.to_owned()),
        }
    }

    /// Gives `each` page of a list until its end or `deadline`. `false`: not all were read.
    pub fn pages(
        &mut self,
        options: &ListOptions,
        deadline: Instant,
        mut each: impl FnMut(Vec<Value>),
    ) -> Result<bool, String> {
        self.account.as_ref().map_err(Clone::clone)?;
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            if Instant::now() >= deadline {
                return Ok(false);
            }
            let mut page = self.page(&ListOptions {
                cursor: cursor.as_deref(),
                ..*options
            })?;
            match page.get_mut("plugins") {
                Some(Value::Array(rows)) => each(std::mem::take(rows)),
                _ => return Err(UNREADABLE.to_owned()),
            }
            match page.get("nextCursor").and_then(Value::as_str) {
                Some(next) if !next.is_empty() && cursor.as_deref() != Some(next) => {
                    cursor = Some(next.to_owned());
                }
                _ => return Ok(true),
            }
        }
        Ok(false)
    }

    /// `fetchCatalogPlugin(...).latestVersion`.
    pub fn latest_version(
        &mut self,
        org: &str,
        catalog: &str,
        slug: &str,
    ) -> Result<String, String> {
        let key = format!("{org}/{catalog}/{slug}");
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let page = self.page(&ListOptions {
                catalog: Some(catalog),
                limit: Some(50),
                cursor: cursor.as_deref(),
                orgs: &[org],
                selectors: &[&key],
                ..Default::default()
            })?;
            let Some(plugins) = page.get("plugins").and_then(Value::as_array) else {
                return Err(UNREADABLE.to_owned());
            };
            let found = plugins.iter().find_map(|plugin| {
                let text = |name: &str| plugin.get(name).and_then(Value::as_str);
                let same = text("orgSlug") == Some(org)
                    && text("catalogSlug").unwrap_or("default") == catalog
                    && text("slug") == Some(slug);
                // isCatalogPluginInstallable
                text("latestVersion").filter(|v| same && !v.is_empty())
            });
            if let Some(version) = found {
                return Ok(version.to_owned());
            }
            match page.get("nextCursor").and_then(Value::as_str) {
                Some(next) if !next.is_empty() && cursor.as_deref() != Some(next) => {
                    cursor = Some(next.to_owned());
                }
                _ => break,
            }
        }
        Err(format!("Catalog plugin not found: {key}"))
    }

    /// The account with a new token, after a 401 on the one it had.
    fn renewed(&self) -> Result<Option<Account>, String> {
        match &self.account {
            Ok(Some(account)) => {
                force_refresh(self.accounts, self.name, &account.access_token, &self.run)
            }
            _ => Ok(None),
        }
    }

    /// `listPlugins(options)` of the signed-in client, else of the public one.
    fn page(&mut self, options: &ListOptions) -> Result<Value, String> {
        let signed_in = matches!(&self.account, Ok(Some(_)));
        let (kind, url) = if signed_in {
            let params = search_params(options);
            let url = format!("{}/api/catalog/plugins?{params}", self.root);
            ("catalog", url)
        } else {
            ("public", public_plugins_url(self.root, options))
        };
        let mut answer = self.get(&url)?;
        if signed_in && answer.status == 401 {
            match self.renewed() {
                Ok(Some(account)) => {
                    self.account = Ok(Some(account));
                    answer = self.get(&url)?;
                }
                // The next lookup starts from what the store holds now.
                _ => self.account = ensure(self.accounts, self.name, &self.run).or(Ok(None)),
            }
        }
        if !answer.ok() {
            return Err(format!("Failed to list {kind} plugins: {}", answer.status));
        }
        answer
            .json()
            .ok_or_else(|| "The catalog's list of plugins cannot be read".to_owned())
    }

    fn get(&self, url: &str) -> Result<Answer, String> {
        let account = self.account.as_ref().map_err(Clone::clone)?;
        let request = Request {
            token: account.as_ref().map(token),
            ..Request::new(Method::Get, url)
        };
        self.send(&request)
    }

    /// [`Catalog::send_plain`] with `formatCatalogRequestError`.
    fn send(&self, request: &Request) -> Result<Answer, String> {
        self.send_plain(request).map_err(|message| {
            if message.starts_with("Request timed out after") {
                return TIMEOUT_MESSAGE.to_owned();
            }
            message
        })
    }

    fn send_plain(&self, request: &Request) -> Result<Answer, String> {
        send(request, self.run.cli_version, self.run.env)
    }

    /// `downloadCatalogPackage(...)` of `[org, catalog, slug]`. `in_scope`: whether the user's
    /// catalogs include the plugin, without which only a signed-in user may ask for it.
    pub fn download(
        &mut self,
        plugin: [&str; 3],
        version: &str,
        in_scope: bool,
    ) -> Result<Package, String> {
        let [org, catalog, slug] = plugin;
        let signed_in = self.account.as_ref().map_err(Clone::clone)?.is_some();
        // formatPublishedSelector
        let short = match catalog {
            "default" => format!("{org}/{slug}"),
            _ => format!("{org}/{catalog}/{slug}"),
        };
        // formatOutOfScopeMessage
        let outside = || {
            Err(format!(
                "Plugin {short} is not in your catalog scope.\nConnect the org: ht plugin catalog connect org <slug>\nConnect one lib: ht plugin catalog connect plugin {short}"
            ))
        };
        if !in_scope && !signed_in {
            return outside();
        }
        let name = format!("{org}/{catalog}/{slug}");
        // A URL drops these segments, and the request would go to another address.
        if [org, catalog, slug, version]
            .iter()
            .any(|part| matches!(*part, "" | "." | ".."))
        {
            return Err(format!("Not a plugin of a catalog: {name}@{version}"));
        }
        let path = [org, catalog, slug].map(encode_uri_component).join("/");
        let path = format!("{path}/versions/{}/package", encode_uri_component(version));
        if signed_in {
            let url = format!("{}/api/catalog/{path}", self.root);
            let mut answer = self.package(&url, true)?;
            if answer.status == 401
                && let Some(account) = self.renewed()?
            {
                self.account = Ok(Some(account));
                answer = self.package(&url, true)?;
            }
            if answer.status != 404 {
                return read_package(&answer, url, &name, version);
            }
            if !in_scope {
                return outside();
            }
        }
        let url = format!("{}/api/public/{path}", self.root);
        let answer = self.package(&url, false)?;
        if answer.status == 404 {
            return Err(format!("Catalog package not found: {name}@{version}"));
        }
        read_package(&answer, url, &name, version)
    }

    fn package(&self, url: &str, signed_in: bool) -> Result<Answer, String> {
        let account = self.account.as_ref().map_err(Clone::clone)?;
        let request = Request {
            accept: Some(AP_PACKAGE_MEDIA_TYPE),
            token: account.as_ref().filter(|_| signed_in).map(token),
            limit: MAX_PACKAGE_BYTES,
            ..Request::new(Method::Get, url)
        };
        self.send_plain(&request)
    }

    /// `defaultFetchUpstreamLatest(queries)`: one answer per query, in order, and the text of
    /// the cache file when it changes. `cache` is its current text.
    pub fn updates_since(
        &mut self,
        queries: &[Query],
        cache: Option<&str>,
    ) -> (Vec<Latest>, Option<String>) {
        let mut cache = match cache.and_then(|text| serde_json::from_str(text).ok()) {
            Some(Value::Object(cache)) => cache,
            _ => Map::new(),
        };
        let mut changed = false;
        let mut out = Vec::with_capacity(queries.len());
        for batch in queries.chunks(BATCH) {
            match self.batch(batch, &mut cache, &mut changed) {
                Batch::Rows(rows) => out.extend(batch.iter().map(|q| from_rows(q, &rows))),
                Batch::Failed(message) => {
                    out.extend(batch.iter().map(|_| Latest::Unreachable(message.clone())));
                }
                Batch::Missing => out.extend(batch.iter().map(|q| self.ask_list(q))),
            }
        }
        let text = changed.then(|| {
            let old = cache.len().saturating_sub(CACHE_KEEP);
            let kept: Map<String, Value> = cache.into_iter().skip(old).collect();
            stringify(&Value::Object(kept), "")
        });
        (out, text)
    }

    fn batch(&self, batch: &[Query], cache: &mut Map<String, Value>, changed: &mut bool) -> Batch {
        let account = match &self.account {
            Ok(account) => account.as_ref(),
            Err(message) => return Batch::Failed(message.clone()),
        };
        let selectors: Vec<Value> = batch
            .iter()
            .map(|q| json!({ "ref": q.base, "version": q.version, "constraint": q.range }))
            .collect();
        let body = json!({ "selectors": selectors });
        let as_who = if account.is_some() { "auth" } else { "public" };
        let key = format!("{}\n{as_who}\n{body}", self.root);
        let cached = cache.get(&key).and_then(|entry| {
            let etag = entry.get("etag")?.as_str()?;
            let items = entry.get("items")?.as_array()?;
            is_etag(etag).then(|| (etag.to_owned(), items.clone()))
        });
        let url = format!("{}/api/catalog/updates-since", self.root);
        let request = Request {
            json: Some(&body),
            reads_only: true,
            etag: cached.as_ref().map(|(etag, _)| etag.as_str()),
            token: account.map(token),
            ..Request::new(Method::Post, &url)
        };
        let answer = match self.send(&request) {
            Ok(answer) => answer,
            Err(message) => return Batch::Failed(message),
        };
        if let (304, Some((_, items))) = (answer.status, cached) {
            return Batch::Rows(items);
        }
        if !answer.ok() {
            let error = CloudError::read(&answer);
            // A server without this request yet.
            if matches!(answer.status, 404 | 405 | 501) && error.code.is_none() {
                return Batch::Missing;
            }
            return Batch::Failed(error.describe(answer.status));
        }
        let rows = match answer.json().as_mut().and_then(|b| b.get_mut("items")) {
            Some(Value::Array(rows)) => std::mem::take(rows),
            _ => Vec::new(),
        };
        if let Some(etag) = answer.etag.as_deref().filter(|etag| is_etag(etag)) {
            cache.shift_remove(&key);
            cache.insert(key, json!({ "etag": etag, "items": rows }));
            *changed = true;
        }
        Batch::Rows(rows)
    }

    /// `latestFromCatalogList`.
    fn ask_list(&mut self, query: &Query) -> Latest {
        let mut parts = query.base.splitn(3, '/');
        let mut part = || parts.next().unwrap_or_default();
        let (org, catalog, slug) = (part(), part(), part());
        match self.latest_version(org, catalog, slug) {
            Ok(version) => Latest::Versions(vec![version]),
            Err(message) if message.to_lowercase().contains("not found") => {
                Latest::Unpublished(format!("{} is not published.", query.base))
            }
            Err(message) => Latest::Unreachable(message),
        }
    }
}

/// `throwIfCatalogPackageYanked`, then the text of a package.
fn read_package(
    answer: &Answer,
    url: String,
    name: &str,
    version: &str,
) -> Result<Package, String> {
    if answer.status == 410 {
        let body = answer.json().unwrap_or_default();
        let yanked = body.get("error").and_then(Value::as_str) == Some("yanked");
        let reason = body.get("reason").and_then(Value::as_str).map(trim);
        return Err(match reason.filter(|r| yanked && !r.is_empty()) {
            Some(reason) => {
                let reason: String = reason.chars().take(MAX_SERVER_TEXT).collect();
                format!("{name}@{version} is yanked: {reason}")
            }
            None => format!("{name}@{version} was yanked and is no longer installable."),
        });
    }
    if !answer.ok() {
        return Err(format!("Failed to download {name}: {}", answer.status));
    }
    let text = String::from_utf8_lossy(&answer.body);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned();
    Ok(Package { text, url })
}

enum Batch {
    Rows(Vec<Value>),
    Failed(String),
    Missing,
}

fn token(account: &Account) -> Token<'_> {
    Token {
        value: &account.access_token,
        base_url: &account.base_url,
    }
}

/// Whether a stored or received tag can be sent back as it is.
fn is_etag(etag: &str) -> bool {
    (1..=1024).contains(&etag.len()) && etag.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

/// The row of `query`, then `latestFromUpdatesSince`.
fn from_rows(query: &Query, rows: &[Value]) -> Latest {
    let about = |row: &&Value| row.get("ref").and_then(Value::as_str) == Some(&query.base);
    let row = rows
        .iter()
        .filter(about)
        .find(|row| row.get("constraint").and_then(Value::as_str) == Some(&query.range))
        .or_else(|| {
            let mut whole = rows.iter().filter(about);
            whole.find(|row| row.get("constraint").is_none())
        });
    let Some(row) = row else {
        return Latest::Unpublished(format!("{} is not published.", query.base));
    };
    let yanked = row
        .get("latest_in_range_yanked")
        .is_some_and(emit_rs::js::truthy);
    let version = |key: &str| row.get(key).and_then(Value::as_str).map(str::to_owned);
    Latest::Versions(
        [
            version("latest_in_range").filter(|_| !yanked),
            version("latest_major"),
        ]
        .into_iter()
        .flatten()
        .filter(|v| !v.is_empty())
        .collect(),
    )
}

/// `CloudErrorInfo`.
struct CloudError {
    code: Option<String>,
    message: Option<String>,
    request_id: Option<String>,
}

impl CloudError {
    /// `readCloudError`.
    fn read(answer: &Answer) -> Self {
        let body = answer.json().unwrap_or_default();
        let text = |value: Option<&Value>| {
            let text = value?.as_str()?;
            (!text.is_empty()).then(|| text.chars().take(MAX_SERVER_TEXT).collect::<String>())
        };
        let error = body.get("error");
        let nested = |key: &str| text(error.and_then(|e| e.get(key)));
        let top = |key: &str| text(body.get(key));
        CloudError {
            code: nested("code")
                .or_else(|| text(error))
                .or_else(|| top("code")),
            message: nested("message").or_else(|| top("message")),
            request_id: nested("requestId")
                .or_else(|| top("requestId"))
                .or_else(|| text(Some(&json!(answer.request_id)))),
        }
    }

    /// `describeCloudError`.
    fn describe(&self, status: u16) -> String {
        let request = match &self.request_id {
            Some(id) => format!(" (request {id})"),
            None => String::new(),
        };
        let what = match self.code.as_deref() {
            Some("catalog_not_found") => "Cloud could not find the catalog for this check",
            Some("not_found") => "Cloud could not find what this check asked for",
            _ => {
                let detail = self.message.as_ref().or(self.code.as_ref());
                let detail = detail.map(|d| format!(" {d}")).unwrap_or_default();
                return format!("Cloud answered {status}{detail}{request}");
            }
        };
        match &self.message {
            Some(message) => format!("{what}: {message}{request}"),
            None => format!("{what}.{request}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::http;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::sync::mpsc::{Receiver, channel};

    /// A server that gives `answers` in order, one per connection, and the requests it got.
    fn script(answers: Vec<Vec<u8>>) -> (String, Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        let (sent, requests) = channel();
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

    fn answer(status: &str, extra: &str, body: &str) -> Vec<u8> {
        http(status, extra, body.len(), body.as_bytes())
    }

    fn with<T>(root: &str, accounts: &Path, go: impl FnOnce(&mut Catalog) -> T) -> T {
        let run = Run {
            cli_version: "1.2.3",
            env: &|_| None,
            now: 1_800_000_000,
        };
        go(&mut Catalog::open(root, accounts, None, run))
    }

    fn no_account() -> PathBuf {
        PathBuf::from("/nonexistent/cloud-accounts.json")
    }

    fn query(base: &str) -> Query {
        Query {
            base: base.to_owned(),
            version: "1.0.0".to_owned(),
            range: "^1.0.0".to_owned(),
        }
    }

    fn versions(list: &[&str]) -> Latest {
        Latest::Versions(list.iter().map(|v| (*v).to_owned()).collect())
    }

    #[test]
    fn a_plugin_is_looked_for_page_by_page() {
        let (root, requests) = script(vec![
            answer(
                "200 OK",
                "",
                r#"{"plugins":[{"orgSlug":"o","slug":"s","latestVersion":"9.0.0"},{"orgSlug":"o","catalogSlug":"c","slug":"s","latestVersion":null}],"nextCursor":"n/2"}"#,
            ),
            answer(
                "200 OK",
                "",
                r#"{"plugins":[7,{"orgSlug":"o","catalogSlug":"c","slug":"s","latestVersion":"1.2.0"}],"nextCursor":null}"#,
            ),
            answer("200 OK", "", r#"{"plugins":[],"nextCursor":null}"#),
            answer("503 No", "", ""),
            answer("200 OK", "", "[]"),
        ]);
        with(&root, &no_account(), |catalog| {
            let mut latest = || catalog.latest_version("o", "c", "s");
            assert_eq!(latest(), Ok("1.2.0".to_owned()));
            for want in [
                "Catalog plugin not found: o/c/s",
                "Failed to list public plugins: 503",
                "The catalog's list of plugins cannot be read",
            ] {
                assert_eq!(latest(), Err(want.to_owned()));
            }
        });
        let first = requests.recv().unwrap();
        assert!(
            first.starts_with(
                "GET /api/public/plugins?catalog=c&limit=50&org=o&selector=o%2Fc%2Fs HTTP/1.1\r\n"
            ),
            "{first}"
        );
        assert!(requests.recv().unwrap().contains("&cursor=n%2F2&"));
    }

    #[test]
    fn pages_that_never_end_are_left() {
        let page = r#"{"plugins":[],"nextCursor":"same"}"#;
        let (root, requests) = script(vec![answer("200 OK", "", page); 5]);
        with(&root, &no_account(), |catalog| {
            let got = catalog.latest_version("o", "c", "s");
            assert_eq!(got, Err("Catalog plugin not found: o/c/s".to_owned()));
        });
        assert_eq!(requests.try_iter().count(), 2);
    }

    #[test]
    fn a_refused_token_is_renewed_once() {
        let (root, requests) = script(vec![
            answer("401 No", "", ""),
            answer("200 OK", "", r#"{"access_token":"a2"}"#),
            answer(
                "200 OK",
                "",
                r#"{"plugins":[{"orgSlug":"o","slug":"s","latestVersion":"1.0.1"}]}"#,
            ),
            // The next lookup: refused again, and the renewal signs out.
            answer("401 No", "", ""),
            answer("401 No", "", ""),
            answer("200 OK", "", r#"{"plugins":[]}"#),
        ]);
        let dir = std::env::temp_dir().join(format!("cloud-rs-catalog-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cloud-accounts.json");
        let account = json!({ "cloudBaseUrl": root, "accessToken": "a1", "refreshToken": "r1" });
        let store = json!({ "default_account": "me", "accounts": { "me": account } });
        std::fs::write(&path, store.to_string()).unwrap();
        with(&root, &path, |catalog| {
            let mut latest = || catalog.latest_version("o", "default", "s");
            assert_eq!(latest(), Ok("1.0.1".to_owned()));
            assert_eq!(
                latest(),
                Err("Failed to list catalog plugins: 401".to_owned())
            );
            assert_eq!(
                latest(),
                Err("Catalog plugin not found: o/default/s".to_owned())
            );
        });
        std::fs::remove_dir_all(&dir).unwrap();
        let requests: Vec<String> = requests.try_iter().collect();
        let sent = |i: usize| {
            let lower = requests[i].to_lowercase();
            let token = lower.split("authorization: bearer ").nth(1);
            let token = token
                .and_then(|t| t.split("\r\n").next())
                .map(str::to_owned);
            (requests[i].split([' ', '?']).nth(1).unwrap(), token)
        };
        let token = |t: &str| Some(t.to_owned());
        assert_eq!(sent(0), ("/api/catalog/plugins", token("a1")));
        assert_eq!(sent(1), ("/api/cli/token/refresh", None));
        assert_eq!(sent(2), ("/api/catalog/plugins", token("a2")));
        assert_eq!(sent(3), ("/api/catalog/plugins", token("a2")));
        assert_eq!(sent(4), ("/api/cli/token/refresh", None));
        assert_eq!(sent(5), ("/api/public/plugins", None));
    }

    #[test]
    fn updates_are_asked_together_and_kept_for_a_304() {
        let rows = r#"{"items":[{"ref":"o/c/a","constraint":"^2.0.0","latest_in_range":"2.9.9"},{"ref":"o/c/a","constraint":"^1.0.0","latest_in_range":"1.1.0","latest_major":"2.0.0"},{"ref":"o/c/b","latest_in_range":"1.5.0","latest_in_range_yanked":true,"latest_major":""},null]}"#;
        let (root, requests) = script(vec![
            answer("200 OK", "ETag: \"v1\"\r\n", rows),
            b"HTTP/1.1 304 Not Modified\r\n\r\n".to_vec(),
        ]);
        let queries = [query("o/c/a"), query("o/c/b"), query("o/c/x")];
        let want = [
            versions(&["1.1.0", "2.0.0"]),
            versions(&[]),
            Latest::Unpublished("o/c/x is not published.".to_owned()),
        ];
        with(&root, &no_account(), |catalog| {
            let (got, cache) = catalog.updates_since(&queries, Some("not json"));
            assert_eq!(got, want);
            let cache = cache.unwrap();
            let (got, unchanged) = catalog.updates_since(&queries, Some(&cache));
            assert_eq!((got.as_slice(), unchanged), (want.as_slice(), None));
        });
        let first = requests.recv().unwrap();
        let body = r#"{"selectors":[{"ref":"o/c/a","version":"1.0.0","constraint":"^1.0.0"},"#;
        assert!(first.starts_with("POST /api/catalog/updates-since HTTP/1.1\r\n"));
        assert!(first.contains(&format!("\r\n\r\n{body}")), "{first}");
        assert!(!first.to_lowercase().contains("if-none-match"));
        let second = requests.recv().unwrap().to_lowercase();
        assert!(second.contains("\r\nif-none-match: \"v1\"\r\n"), "{second}");
    }

    #[test]
    fn the_cache_keeps_its_newest_twenty() {
        let old: Map<String, Value> = (0..25)
            .map(|i| (format!("k{i}"), json!({ "etag": "e", "items": [] })))
            .collect();
        let (root, _requests) = script(vec![answer("200 OK", "ETag: x\r\n", "{}")]);
        with(&root, &no_account(), |catalog| {
            let text = Value::Object(old).to_string();
            let (_, cache) = catalog.updates_since(&[query("o/c/a")], Some(&text));
            let cache: Map<String, Value> = serde_json::from_str(&cache.unwrap()).unwrap();
            assert_eq!(cache.len(), 20);
            assert_eq!(cache.keys().next().unwrap(), "k6");
            assert!(cache.keys().next_back().unwrap().starts_with(&root));
        });
    }

    #[test]
    fn a_failure_is_worded_as_the_original() {
        for (status, extra, body, want) in [
            (
                "500 No",
                "X-Request-Id: r9\r\n",
                "oops",
                "Cloud answered 500 (request r9)",
            ),
            (
                "403 No",
                "",
                r#"{"error":{"code":"denied","message":"no access","requestId":"r1"}}"#,
                "Cloud answered 403 no access (request r1)",
            ),
            ("400 No", "", r#"{"error":"bad"}"#, "Cloud answered 400 bad"),
            (
                "404 No",
                "",
                r#"{"error":{"code":"catalog_not_found"}}"#,
                "Cloud could not find the catalog for this check.",
            ),
            (
                "404 No",
                "",
                r#"{"code":"not_found","message":"o/c/a"}"#,
                "Cloud could not find what this check asked for: o/c/a",
            ),
        ] {
            let (root, _requests) = script(vec![answer(status, extra, body)]);
            with(&root, &no_account(), |catalog| {
                let (got, cache) = catalog.updates_since(&[query("o/c/a")], None);
                assert_eq!(got, [Latest::Unreachable(want.to_owned())]);
                assert_eq!(cache, None);
            });
        }
    }

    #[test]
    fn an_older_server_is_asked_plugin_by_plugin() {
        let (root, _requests) = script(vec![
            answer("404 No", "", "<html>"),
            answer(
                "200 OK",
                "",
                r#"{"plugins":[{"orgSlug":"o","catalogSlug":"c","slug":"a","latestVersion":"2.0.0"}]}"#,
            ),
            answer("200 OK", "", r#"{"plugins":[]}"#),
            answer("500 No", "", ""),
        ]);
        with(&root, &no_account(), |catalog| {
            let queries = [query("o/c/a"), query("o/c/b"), query("o/c/d")];
            assert_eq!(
                catalog.updates_since(&queries, None).0,
                [
                    versions(&["2.0.0"]),
                    Latest::Unpublished("o/c/b is not published.".to_owned()),
                    Latest::Unreachable("Failed to list public plugins: 500".to_owned()),
                ]
            );
        });
    }

    #[test]
    fn a_package_comes_from_the_public_address_without_the_token() {
        let (root, requests) = script(vec![
            answer("404 No", "", ""),
            answer("200 OK", "", "the package"),
            answer("404 No", "", ""),
        ]);
        let dir = std::env::temp_dir().join(format!("cloud-rs-package-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cloud-accounts.json");
        let account = json!({ "cloudBaseUrl": root, "accessToken": "a1" });
        let store = json!({ "default_account": "me", "accounts": { "me": account } });
        std::fs::write(&path, store.to_string()).unwrap();
        with(&root, &path, |catalog| {
            let mut get = |in_scope| catalog.download(["o", "c", "s"], "1.0.0", in_scope);
            let package = get(true).unwrap();
            assert_eq!(package.text, "the package");
            assert_eq!(
                package.url,
                format!("{root}/api/public/o/c/s/versions/1.0.0/package")
            );
            // Out of scope, only the account's own catalogs are asked.
            assert!(get(false).is_err_and(|m| m.contains("is not in your catalog scope")));
        });
        let _ = std::fs::remove_dir_all(&dir);
        let got: Vec<String> = requests.try_iter().map(|r| r.to_lowercase()).collect();
        let asked: Vec<(&str, bool)> = got
            .iter()
            .map(|r| (r.split(' ').nth(1).unwrap(), r.contains("bearer a1")))
            .collect();
        assert_eq!(
            asked,
            [
                ("/api/catalog/o/c/s/versions/1.0.0/package", true),
                ("/api/public/o/c/s/versions/1.0.0/package", false),
                ("/api/catalog/o/c/s/versions/1.0.0/package", true),
            ]
        );
    }

    #[test]
    fn a_name_that_would_change_the_address_is_not_asked() {
        let (root, requests) = script(vec![]);
        with(&root, &no_account(), |catalog| {
            for (plugin, version) in [
                (["o", "..", "s"], "1.0.0"),
                (["o", "c", ""], "1.0.0"),
                (["o", "c", "s"], "."),
            ] {
                assert!(catalog.download(plugin, version, true).is_err());
            }
        });
        assert_eq!(requests.try_iter().count(), 0);
    }
}
