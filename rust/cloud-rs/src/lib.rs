//! The catalog and cloud HTTP client as the CLI's catalog lookups use it: `fetchWithTimeout`
//! (`src/utils/fetch-with-timeout.ts`) with its retry loop and error texts, `resolveCloudBaseUrl`
//! (`src/config/catalog.ts`), the public catalog's list and package URLs (`buildSearchParams`,
//! `listPlugins` and `downloadPackage` in `src/services/public-catalog-client.ts`), and the MCP
//! Registry URLs of `src/services/mcp-registry.ts`.
//!
//! Two outcomes of a request are answered. [`fetch_refused`]: Node's fetch (undici) refuses an
//! `http:` or `https:` URL on a WHATWG "bad port" before any connection, which is what
//! `rust/run-sandboxed.sh` points the service URLs at. [`get_json`]: an idempotent GET that gets
//! a 2xx answer with a JSON body (ADR-020). Both return `None` for the rest, and the caller
//! hands the run back to the original, which sends the request itself.
//!
//! [`client`] sends the requests of the network commands, whatever the method and the status.

pub mod account;
pub mod catalog;
pub mod client;
pub mod device_login;
pub mod session;

use std::thread::sleep;
use std::time::Duration;

use emit_rs::js::trim;
use serde_json::Value;
use url::{Url, form_urlencoded};

/// `DEFAULT_CLOUD_BASE_URL`.
pub const DEFAULT_CLOUD_BASE_URL: &str = "https://harnesstap.com";
/// `DEFAULT_CATALOG_ORG_SLUG`.
pub const DEFAULT_CATALOG_ORG_SLUG: &str = "harnesstap-cloud";
/// `OPEN_CATALOG_ORG_ALIASES`: the scope's orgs when the config connects no other.
pub const OPEN_CATALOG_ORG_ALIASES: [&str; 2] = [DEFAULT_CATALOG_ORG_SLUG, "harnessdeck-cloud"];
/// `DEFAULT_RETRIES`: `fetchWithTimeout` tries `retries + 1` times.
const DEFAULT_RETRIES: u64 = 2;
/// `DEFAULT_TIMEOUT_MS`.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// undici's connect timeout, shorter than [`DEFAULT_TIMEOUT`].
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The largest body [`get_json`] reads, once decoded. The original sets no limit.
const MAX_BODY_BYTES: u64 = 10 * 1024 * 1024;
/// Node's `--max-http-header-size` default.
const MAX_HEADER_BYTES: usize = 16 * 1024;

/// The ports undici's fetch blocks before any connection (`fetch failed`, cause `bad port`).
/// Listed by fetching every port 1 to 65535 of `http:` and `https:` with the `node:24` image
/// (v24.23.0); the same list as the Fetch standard's bad ports.
const BAD_PORTS: [u16; 82] = [
    1, 7, 9, 11, 13, 15, 17, 19, 20, 21, 22, 23, 25, 37, 42, 43, 53, 69, 77, 79, 87, 95, 101, 102,
    103, 104, 109, 110, 111, 113, 115, 117, 119, 123, 135, 137, 139, 143, 161, 179, 389, 427, 465,
    512, 513, 514, 515, 526, 530, 531, 532, 540, 548, 554, 556, 563, 587, 601, 636, 989, 990, 993,
    995, 1719, 1720, 1723, 2049, 3659, 4045, 4190, 5060, 5061, 6000, 6566, 6665, 6666, 6667, 6668,
    6669, 6679, 6697, 10080,
];

/// JS `value.replace(/\/+$/, "")`.
fn strip_trailing_slashes(value: &str) -> &str {
    value.trim_end_matches('/')
}

/// `resolveCloudBaseUrl(override)` when the config sets no `catalog.cloudBaseUrl`: `--base-url`,
/// then `HARNESSTAP_CLOUD_URL`, then [`DEFAULT_CLOUD_BASE_URL`]. A value counts when it is not
/// blank; it is used untrimmed, without its trailing slashes.
pub fn resolve_cloud_base_url(base_url: Option<&str>, env: Option<&str>) -> String {
    [base_url, env]
        .into_iter()
        .flatten()
        .find(|value| !trim(value).is_empty())
        .map_or(DEFAULT_CLOUD_BASE_URL, strip_trailing_slashes)
        .to_owned()
}

/// `CatalogListOptions` as `buildSearchParams` reads them.
#[derive(Default)]
pub struct ListOptions<'a> {
    pub q: Option<&'a str>,
    pub tag: Option<&'a str>,
    pub catalog: Option<&'a str>,
    pub limit: Option<u32>,
    pub cursor: Option<&'a str>,
    pub sort: Option<&'a str>,
    pub orgs: &'a [&'a str],
    pub selectors: &'a [&'a str],
}

/// `buildSearchParams(options).toString()`: `URLSearchParams`' form encoding.
pub fn search_params(options: &ListOptions) -> String {
    let mut params = form_urlencoded::Serializer::new(String::new());
    fn trimmed(value: Option<&str>) -> Option<&str> {
        value.map(trim).filter(|v| !v.is_empty())
    }
    if let Some(q) = trimmed(options.q) {
        params.append_pair("q", q);
    }
    if let Some(tag) = trimmed(options.tag) {
        params.append_pair("tag", tag);
    }
    if let Some(catalog) = trimmed(options.catalog) {
        params.append_pair("catalog", catalog);
    }
    if let Some(limit) = options.limit {
        params.append_pair("limit", &limit.to_string());
    }
    if let Some(cursor) = options.cursor.filter(|c| !c.is_empty()) {
        params.append_pair("cursor", cursor);
    }
    if let Some(sort) = options.sort.filter(|s| !s.is_empty()) {
        params.append_pair("sort", sort);
    }
    for org in options.orgs {
        params.append_pair("org", org);
    }
    for selector in options.selectors {
        params.append_pair("selector", selector);
    }
    params.finish()
}

/// The URL `createPublicCatalogClient(base_url).listPlugins(options)` fetches.
pub fn public_plugins_url(base_url: &str, options: &ListOptions) -> String {
    format!(
        "{}/api/public/plugins?{}",
        strip_trailing_slashes(base_url),
        search_params(options)
    )
}

/// The URL `createPublicCatalogClient(base_url).downloadPackage(org, name, version, catalog)`
/// fetches.
pub fn public_package_url(
    base_url: &str,
    org: &str,
    catalog: &str,
    name: &str,
    version: &str,
) -> String {
    format!(
        "{}/api/public/{}/{}/{}/versions/{}/package",
        strip_trailing_slashes(base_url),
        encode_uri_component(org),
        encode_uri_component(catalog),
        encode_uri_component(name),
        encode_uri_component(version)
    )
}

/// `DEFAULT_MCP_REGISTRY_URL` (`src/services/mcp-registry.ts`).
pub const DEFAULT_MCP_REGISTRY_URL: &str = "https://registry.modelcontextprotocol.io";

/// `mcpRegistryBaseUrl()`: `HARNESSTAP_MCP_REGISTRY_URL` trimmed when it is not blank, else
/// [`DEFAULT_MCP_REGISTRY_URL`], without one trailing slash.
pub fn mcp_registry_base_url(env: Option<&str>) -> String {
    let base = env
        .map(trim)
        .filter(|v| !v.is_empty())
        .unwrap_or(DEFAULT_MCP_REGISTRY_URL);
    base.strip_suffix('/').unwrap_or(base).to_owned()
}

/// The URL `searchMcpRegistryServers(search, ...)` (or `listMcpRegistryServers` without a
/// search) fetches; `limit` is `String(limit)`.
pub fn mcp_registry_servers_url(
    base_url: &str,
    search: Option<&str>,
    limit: &str,
    cursor: Option<&str>,
) -> String {
    let mut params = form_urlencoded::Serializer::new(String::new());
    if let Some(search) = search {
        params.append_pair("search", search);
    }
    params.append_pair("version", "latest");
    params.append_pair("limit", limit);
    if let Some(cursor) = cursor.filter(|c| !c.is_empty()) {
        params.append_pair("cursor", cursor);
    }
    format!("{base_url}/v0.1/servers?{}", params.finish())
}

/// The URL `fetchMcpRegistryServer(identity)` fetches, split by `splitMcpRegistryIdentity`
/// (`name@version` after the last `/`, else `latest`).
pub fn mcp_registry_server_url(base_url: &str, identity: &str) -> String {
    let trimmed = trim(identity);
    let (name, version) = match trimmed.rfind('@') {
        Some(at)
            if at > 0
                && at + 1 < trimmed.len()
                && trimmed.rfind('/').is_none_or(|slash| at > slash) =>
        {
            (&trimmed[..at], &trimmed[at + 1..])
        }
        _ => (trimmed, "latest"),
    };
    format!(
        "{base_url}/v0.1/servers/{}/versions/{}",
        encode_uri_component(name),
        encode_uri_component(version)
    )
}

/// JS `encodeURIComponent` of a well-formed string.
fn encode_uri_component(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Whether undici refuses `url` before any connection: an `http:` or `https:` URL without
/// credentials (the `Request` constructor throws on those first) on a bad port.
fn refused_before_connect(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    matches!(parsed.scheme(), "http" | "https")
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.port().is_some_and(|port| BAD_PORTS.contains(&port))
}

/// `fetchWithTimeout(url)` with the default timeout and retries, for a request undici refuses
/// before any connection: waits out the retry delays (250 ms, then 500 ms) and returns the error
/// `formatFetchFailure` throws, `Connection refused (3 attempts): <url>` with `url` as given
/// (`String(input)`). `None` when the request would go out: the caller hands the run back.
pub fn fetch_refused(url: &str) -> Option<String> {
    if !refused_before_connect(url) {
        return None;
    }
    for attempt in 0..DEFAULT_RETRIES {
        sleep(Duration::from_millis(250 * (attempt + 1)));
    }
    Some(format!(
        "Connection refused ({} attempts): {url}",
        DEFAULT_RETRIES + 1
    ))
}

/// Whether the environment may make Node's fetch connect or check TLS in a way [`get_json`]
/// does not: a proxy (`NODE_USE_ENV_PROXY`), Node options, other CAs or no TLS check; or print
/// what it does (`NODE_DEBUG`).
pub fn node_fetch_differs(env: &dyn Fn(&str) -> Option<String>) -> bool {
    let any = |names: &[&str]| names.iter().any(|name| env(name).is_some());
    any(&[
        "NODE_OPTIONS",
        "NODE_EXTRA_CA_CERTS",
        "NODE_TLS_REJECT_UNAUTHORIZED",
        "NODE_DEBUG",
    ]) || (any(&["NODE_USE_ENV_PROXY"])
        && any(&["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"]))
}

/// `fetchWithTimeout(url, { headers })` then `response.json()`, for a GET with no side effect:
/// the original sends it again when this returns `None`. That is every outcome but a 2xx answer
/// with a JSON body both read the same: a transport error, a timeout, another status (redirects
/// are not followed), a body past [`MAX_BODY_BYTES`], not UTF-8, with a BOM or not JSON for
/// `serde_json`, and a response undici refuses ([`undici_reads`]). Nothing is sent when `env` changes how Node's fetch connects.
pub fn get_json(
    url: &str,
    headers: &[(&str, &str)],
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<Value> {
    if node_fetch_differs(env) {
        return None;
    }
    get_json_within(url, headers, DEFAULT_TIMEOUT)
}

fn get_json_within(url: &str, headers: &[(&str, &str)], timeout: Duration) -> Option<Value> {
    let mut url = Url::parse(url).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    url.set_fragment(None);
    let mut request = agent(timeout)
        .get(url.as_str())
        // What undici's fetch adds. ureq adds `accept-encoding: gzip`, which it decodes.
        .header("accept-language", "*")
        .header("sec-fetch-mode", "cors");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let mut response = request.call().ok()?;
    if !undici_reads(&response) {
        return None;
    }
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_BODY_BYTES)
        .read_to_vec()
        .ok()?;
    serde_json::from_slice(&body).ok()
}

/// Whether `response` is a 2xx with a body whose framing and encoding undici takes too. ureq
/// removes `content-encoding` and `content-length` from a body it decodes (gzip), so their
/// repeats are not seen there (ADR-020).
fn undici_reads(response: &ureq::http::Response<ureq::Body>) -> bool {
    let status = response.status().as_u16();
    let values = |name: &str| -> Vec<&[u8]> {
        let values = response.headers().get_all(name).iter();
        values.map(|value| value.as_bytes()).collect()
    };
    let lengths = values("content-length");
    let transfers = values("transfer-encoding");
    matches!(status, 200..=299)
        // Statuses with a null body in the Fetch standard.
        && !matches!(status, 204 | 205)
        && values("content-encoding").iter().all(|v| *v == b"identity")
        && lengths.len() + transfers.len() <= 1
        && lengths.iter().all(|v| v.iter().all(u8::is_ascii_digit))
        && transfers.iter().all(|v| v.eq_ignore_ascii_case(b"chunked"))
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        // ureq reads the proxy variables by default; Node's fetch does not.
        .proxy(None)
        .max_redirects(0)
        .max_response_header_size(MAX_HEADER_BYTES)
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .build()
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener};
    use std::sync::mpsc::{Receiver, channel};

    /// Answers each connection with `response` (none: keeps it open), and gives each request head.
    pub(crate) fn serve(response: Option<Vec<u8>>) -> (SocketAddr, Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (sent, requests) = channel();
        std::thread::spawn(move || {
            let mut open = Vec::new();
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    if stream.read(&mut byte).unwrap_or(0) == 0 {
                        break;
                    }
                    head.push(byte[0]);
                }
                let _ = sent.send(String::from_utf8(head).unwrap());
                match &response {
                    Some(bytes) => drop(stream.write_all(bytes)),
                    None => open.push(stream),
                }
            }
        });
        (addr, requests)
    }

    pub(crate) fn http(status: &str, extra: &str, length: usize, body: &[u8]) -> Vec<u8> {
        let head = format!("HTTP/1.1 {status}\r\n{extra}Content-Length: {length}\r\n\r\n");
        [head.as_bytes(), body].concat()
    }

    fn get(addr: SocketAddr) -> Option<Value> {
        let url = format!("http://{addr}/v0.1/servers?q=a+b#frag");
        get_json_within(&url, &[("User-Agent", "harnesstap")], DEFAULT_TIMEOUT)
    }

    fn gzip(body: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), Default::default());
        encoder.write_all(body).unwrap();
        encoder.finish().unwrap()
    }

    const CHUNKED: &[u8] = b"2\r\n{}\r\n0\r\n\r\n";

    fn chunked(extra: &str) -> Vec<u8> {
        let head = format!("HTTP/1.1 200 OK\r\n{extra}\r\n\r\n");
        [head.as_bytes(), CHUNKED].concat()
    }

    #[test]
    fn answers_a_2xx_json_body() {
        let (addr, requests) = serve(Some(http("200 OK", "", 12, b"{\"b\":1,\"a\":")));
        assert_eq!(get(addr), None, "not JSON");
        let head = requests.recv().unwrap().to_lowercase();
        assert!(head.starts_with("get /v0.1/servers?q=a+b http/1.1\r\n"));
        for line in [
            "user-agent: harnesstap",
            "accept-language: *",
            "sec-fetch-mode: cors",
        ] {
            assert_eq!(head.matches(line).count(), 1, "{line} in {head}");
        }
        for status in ["200 OK", "203 Non-Authoritative Information"] {
            let (addr, _requests) = serve(Some(http(status, "", 13, b"{\"b\":1,\"a\":2}")));
            let value = get(addr).unwrap();
            assert_eq!(value.to_string(), "{\"b\":1,\"a\":2}");
        }
        let zipped = gzip(b"{}");
        let mut full = vec![b' '; MAX_BODY_BYTES as usize - 1];
        full.push(b'1');
        for (name, response) in [
            (
                "gzip",
                http(
                    "200 OK",
                    "Content-Encoding: gzip\r\n",
                    zipped.len(),
                    &zipped,
                ),
            ),
            (
                "identity",
                http("200 OK", "Content-Encoding: identity\r\n", 2, b"{}"),
            ),
            ("chunked", chunked("Transfer-Encoding: Chunked")),
            ("at the size limit", http("200 OK", "", full.len(), &full)),
            // Node's fetch refuses these two. ureq does not show them: accepted (ADR-020).
            (
                "100 Continue",
                [
                    b"HTTP/1.1 100 Continue\r\n\r\n",
                    &*http("200 OK", "", 2, b"{}"),
                ]
                .concat(),
            ),
            (
                "bare LF",
                b"HTTP/1.1 200 OK\nContent-Length: 2\n\n{}".to_vec(),
            ),
        ] {
            assert!(get(serve(Some(response)).0).is_some(), "{name}");
        }
    }

    /// `JSON.parse` rounds correctly; `serde_json` does only with `float_roundtrip`.
    #[test]
    fn reads_long_decimals_like_json_parse() {
        for number in [
            "927.31285092534963243",
            "105.13833818393328094",
            "295.31924344364899904",
        ] {
            let body = number.as_bytes();
            let (addr, _requests) = serve(Some(http("200 OK", "", body.len(), body)));
            let want: f64 = number.parse().unwrap();
            assert_eq!(get(addr).unwrap().as_f64(), Some(want), "{number}");
        }
    }

    #[test]
    fn hands_back_everything_else() {
        let (target, followed) = serve(Some(http("200 OK", "", 2, b"{}")));
        let location = format!("Location: http://{target}/\r\n");
        // JSON too, so that only its size hands it back.
        let mut big = vec![b' '; MAX_BODY_BYTES as usize];
        big.push(b'1');
        let zipped = gzip(&big);
        assert!(zipped.len() < 100_000);
        let long_header = format!("X: {}\r\n", "a".repeat(MAX_HEADER_BYTES));
        for (name, response) in [
            ("404", http("404 Not Found", "", 2, b"{}")),
            ("500", http("500 Internal Server Error", "", 2, b"{}")),
            ("redirect", http("302 Found", &location, 2, b"{}")),
            ("no content", http("204 No Content", "", 0, b"")),
            ("truncated", http("200 OK", "", 100, b"{}")),
            ("empty", http("200 OK", "", 0, b"")),
            ("too large", http("200 OK", "", big.len(), &big)),
            (
                "gzip past the limit",
                http(
                    "200 OK",
                    "Content-Encoding: gzip\r\n",
                    zipped.len(),
                    &zipped,
                ),
            ),
            ("large headers", http("200 OK", &long_header, 2, b"{}")),
            ("204 with a body", http("204 No Content", "", 2, b"{}")),
            ("205", http("205 Reset Content", "", 2, b"{}")),
            (
                "deflate",
                http("200 OK", "Content-Encoding: deflate\r\n", 2, b"{}"),
            ),
            (
                "GZIP",
                http("200 OK", "Content-Encoding: GZIP\r\n", 2, b"{}"),
            ),
            (
                "unknown encoding",
                http("200 OK", "Content-Encoding: identity, foo\r\n", 2, b"{}"),
            ),
            (
                "two lengths",
                http("200 OK", "Content-Length: 2\r\n", 2, b"{}"),
            ),
            (
                "length list",
                b"HTTP/1.1 200 OK\r\nContent-Length: 2, 2\r\n\r\n{}".to_vec(),
            ),
            (
                "length and chunked",
                chunked("Content-Length: 12\r\nTransfer-Encoding: chunked"),
            ),
            (
                "two transfer encodings",
                chunked("Transfer-Encoding: chunked, gzip"),
            ),
            ("not UTF-8", http("200 OK", "", 3, b"\"\xff\"")),
            ("BOM", http("200 OK", "", 5, b"\xef\xbb\xbf{}")),
            ("lone surrogate", http("200 OK", "", 8, b"\"\\ud800\"")),
            ("number past f64", http("200 OK", "", 5, b"1e999")),
            ("not HTTP", b"nope\r\n\r\n".to_vec()),
        ] {
            let started = std::time::Instant::now();
            assert_eq!(get(serve(Some(response)).0), None, "{name}");
            assert!(started.elapsed() < DEFAULT_TIMEOUT / 2, "{name} timed out");
        }
        assert!(followed.try_recv().is_err(), "the redirect was followed");
        let (silent, _requests) = serve(None);
        let timeout = Duration::from_millis(200);
        let url = format!("http://{silent}/");
        assert_eq!(get_json_within(&url, &[], timeout), None, "timeout");
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = closed.local_addr().unwrap();
        drop(closed);
        assert_eq!(get(addr), None, "refused");
        let plain = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("https://{}/", plain.local_addr().unwrap());
        let server = std::thread::spawn(move || plain.accept().unwrap().0.write_all(b"nope"));
        assert_eq!(get_json_within(&url, &[], DEFAULT_TIMEOUT), None, "TLS");
        server.join().unwrap().unwrap();
        for url in [
            "not a url",
            "ftp://127.0.0.1/",
            "http://u:p@127.0.0.1/",
            "http://u@127.0.0.1/",
        ] {
            assert_eq!(get_json_within(url, &[], DEFAULT_TIMEOUT), None, "{url}");
        }
    }

    #[test]
    fn sends_nothing_where_node_may_connect_another_way() {
        let (addr, requests) = serve(Some(http("200 OK", "", 2, b"{}")));
        let get = |set: &[&str]| {
            get_json(&format!("http://{addr}/"), &[], &|name| {
                set.contains(&name).then(|| "http://127.0.0.1:9".to_owned())
            })
        };
        for set in [
            &["NODE_USE_ENV_PROXY", "HTTP_PROXY"][..],
            &["NODE_USE_ENV_PROXY", "https_proxy"],
            &["NODE_OPTIONS"],
            &["NODE_EXTRA_CA_CERTS"],
            &["NODE_TLS_REJECT_UNAUTHORIZED"],
            &["NODE_DEBUG"],
        ] {
            assert_eq!(get(set), None, "{set:?}");
        }
        assert!(requests.try_recv().is_err());
        for set in [&["NODE_USE_ENV_PROXY"][..], &["HTTP_PROXY"]] {
            assert!(get(set).is_some(), "{set:?}");
        }
        assert!(agent(DEFAULT_TIMEOUT).config().proxy().is_none());
    }

    const ORGS: [&str; 2] = OPEN_CATALOG_ORG_ALIASES;

    fn listed(q: &str, tag: Option<&str>) -> String {
        let limit = if trim(q).is_empty() { 50 } else { 25 };
        public_plugins_url(
            "http://127.0.0.1:9",
            &ListOptions {
                q: Some(q),
                tag,
                limit: Some(limit),
                orgs: &ORGS,
                ..ListOptions::default()
            },
        )
    }

    /// URLs from `rust/app-cases` (the original's `URLSearchParams`).
    #[test]
    fn encodes_queries_like_url_search_params() {
        let tail = "org=harnesstap-cloud&org=harnessdeck-cloud";
        let base = "http://127.0.0.1:9/api/public/plugins?";
        for (q, encoded) in [
            ("h\u{e9}llo w\u{f6}rld", "h%C3%A9llo+w%C3%B6rld"),
            ("a\u{a0}b", "a%C2%A0b"),
            ("e\u{301}", "e%CC%81"),
            ("stra\u{df}e", "stra%C3%9Fe"),
            (
                "\u{1f44d}\u{1f3fd} thumbs",
                "%F0%9F%91%8D%F0%9F%8F%BD+thumbs",
            ),
            (
                "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family",
                "%F0%9F%91%A8%E2%80%8D%F0%9F%91%A9%E2%80%8D%F0%9F%91%A7+family",
            ),
            ("\u{131}l\u{131}k \u{131}rmak", "%C4%B1l%C4%B1k+%C4%B1rmak"),
        ] {
            assert_eq!(
                listed(q, None),
                format!("{base}q={encoded}&limit=25&{tail}")
            );
        }
        assert_eq!(
            listed(" react ", Some("profile")),
            format!("{base}q=react&tag=profile&limit=25&{tail}")
        );
        assert_eq!(listed("  ", None), format!("{base}limit=50&{tail}"));
        let sorted = ListOptions {
            q: Some("my-setup"),
            limit: Some(100),
            sort: Some("name"),
            orgs: &ORGS,
            ..ListOptions::default()
        };
        assert_eq!(
            search_params(&sorted),
            format!("q=my-setup&limit=100&sort=name&{tail}")
        );
    }

    /// URLs from `rust/app-cases` and the original's `splitMcpRegistryIdentity`.
    #[test]
    fn builds_mcp_registry_urls() {
        let base = mcp_registry_base_url(Some(" http://127.0.0.1:9// "));
        assert_eq!(base, "http://127.0.0.1:9/");
        assert_eq!(mcp_registry_base_url(Some("  ")), DEFAULT_MCP_REGISTRY_URL);
        let base = "http://127.0.0.1:9";
        assert_eq!(
            mcp_registry_servers_url(base, Some("github"), "20", None),
            "http://127.0.0.1:9/v0.1/servers?search=github&version=latest&limit=20"
        );
        assert_eq!(
            mcp_registry_servers_url(base, None, "5", Some("a b")),
            "http://127.0.0.1:9/v0.1/servers?version=latest&limit=5&cursor=a+b"
        );
        for (identity, tail) in [
            (
                "io.github.github/github-mcp-server",
                "io.github.github%2Fgithub-mcp-server/versions/latest",
            ),
            (" a/b@1.0 ", "a%2Fb/versions/1.0"),
            ("a@b/c", "a%40b%2Fc/versions/latest"),
            ("@x", "%40x/versions/latest"),
            ("x@", "x%40/versions/latest"),
            ("caf\u{e9} (x)*", "caf%C3%A9%20(x)*/versions/latest"),
        ] {
            assert_eq!(
                mcp_registry_server_url(base, identity),
                format!("{base}/v0.1/servers/{tail}")
            );
        }
    }

    #[test]
    fn builds_public_package_urls() {
        assert_eq!(
            public_package_url(
                "http://127.0.0.1:9/",
                "harnesstap-cloud",
                "default",
                "caf\u{e9} x",
                "^1.0.0"
            ),
            "http://127.0.0.1:9/api/public/harnesstap-cloud/default/caf%C3%A9%20x/versions/%5E1.0.0/package"
        );
    }

    #[test]
    fn resolves_the_base_url() {
        assert_eq!(resolve_cloud_base_url(None, None), DEFAULT_CLOUD_BASE_URL);
        assert_eq!(
            resolve_cloud_base_url(Some(" "), Some("http://x:9//")),
            "http://x:9"
        );
        assert_eq!(
            resolve_cloud_base_url(Some(" http://a/ "), Some("http://x")),
            " http://a/ "
        );
        assert_eq!(resolve_cloud_base_url(Some("http://a//"), None), "http://a");
    }

    #[test]
    fn refuses_only_bad_ports_without_credentials() {
        assert!(refused_before_connect("http://127.0.0.1:9/api"));
        assert!(refused_before_connect("https://example.com:6000/x"));
        assert!(refused_before_connect("HTTP://[::1]:9/"));
        assert!(!refused_before_connect("http://u:p@127.0.0.1:9/"));
        assert!(!refused_before_connect("http://127.0.0.1:8/"));
        assert!(!refused_before_connect("https://harnesstap.com/api"));
        assert!(!refused_before_connect("http://127.0.0.1:80/"));
        assert!(!refused_before_connect("ftp://127.0.0.1:9/"));
        assert!(!refused_before_connect("not a url"));
        assert_eq!(fetch_refused("http://127.0.0.1:8/"), None);
    }

    #[test]
    fn prints_the_url_as_given() {
        let url = "http://127.0.0.1:9/api/public/plugins?q=a+b";
        assert_eq!(
            fetch_refused(url).as_deref(),
            Some("Connection refused (3 attempts): http://127.0.0.1:9/api/public/plugins?q=a+b")
        );
    }
}
