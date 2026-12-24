//! The requests of the network commands: `cloudFetch` (`src/services/cloud-api-version.ts`) over
//! `fetchWithTimeout` (`src/utils/fetch-with-timeout.ts`), for any method and any status, with
//! the original's error texts.
//!
//! What this client does on its own (ADR-032):
//! - only a request that changes nothing is sent again after a transport error: a GET, or one
//!   its caller marks as [`Request::reads_only`];
//! - a redirect is followed for a GET only, on the same host, never from `https:` to `http:`;
//! - a token goes only to the server of its account, over `https:` (or to this machine);
//! - an answer has a size limit, and its body a time limit of its own.
//!
//! A failure is the message the run ends with. The server may have received the request. Of
//! what the environment tells Node, only the proxy (`NODE_USE_ENV_PROXY`) is followed.

use std::io::ErrorKind;
use std::thread::sleep;
use std::time::Duration;

use serde_json::Value;
use ureq::http::{Method as HttpMethod, Request as HttpRequest, Response};
use url::{Host, Url};

use crate::{
    CONNECT_TIMEOUT, DEFAULT_RETRIES, DEFAULT_TIMEOUT, MAX_BODY_BYTES, MAX_HEADER_BYTES,
    refused_before_connect,
};

/// `AP_PACKAGE_MEDIA_TYPE`.
pub const AP_PACKAGE_MEDIA_TYPE: &str = "application/vnd.harnesstap.ap-package+json";
/// The largest package download, once decoded.
pub const MAX_PACKAGE_BYTES: u64 = 50 * 1024 * 1024;
/// How long a body may take once its headers are in.
const BODY_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_REDIRECTS: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Patch,
    Delete,
}

/// An access token and the base URL of the account it was issued for.
#[derive(Clone, Copy)]
pub struct Token<'a> {
    pub value: &'a str,
    pub base_url: &'a str,
}

pub struct Request<'a> {
    pub method: Method,
    pub url: &'a str,
    pub accept: Option<&'a str>,
    pub token: Option<Token<'a>>,
    /// Sent as `application/json`.
    pub json: Option<&'a Value>,
    /// Sent as `application/x-www-form-urlencoded`, when there is no `json`.
    pub form: Option<&'a [(&'a str, &'a str)]>,
    /// A server that is not HarnessTap's: it is not told the versions of this CLI.
    pub third_party: bool,
    pub user_agent: &'a str,
    /// A POST that changes nothing on the server.
    pub reads_only: bool,
    /// `If-None-Match`.
    pub etag: Option<&'a str>,
    /// The largest answer, once decoded.
    pub limit: u64,
    pub timeout: Duration,
}

impl<'a> Request<'a> {
    pub fn new(method: Method, url: &'a str) -> Self {
        Request {
            method,
            url,
            accept: None,
            token: None,
            json: None,
            form: None,
            third_party: false,
            // What undici's fetch says.
            user_agent: "node",
            reads_only: method == Method::Get,
            etag: None,
            limit: MAX_BODY_BYTES,
            timeout: DEFAULT_TIMEOUT,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    pub etag: Option<String>,
    /// `x-request-id`.
    pub request_id: Option<String>,
    pub body: Vec<u8>,
}

impl Answer {
    pub fn ok(&self) -> bool {
        matches!(self.status, 200..=299)
    }

    /// The status with its standard text (`404 Not Found`).
    pub fn status_line(&self) -> String {
        let status = ureq::http::StatusCode::from_u16(self.status);
        status.map_or_else(|_| self.status.to_string(), |status| status.to_string())
    }

    /// `response.json()`, past a BOM and with U+FFFD for what is not UTF-8; `None` when it is
    /// not JSON.
    pub fn json(&self) -> Option<Value> {
        let text = String::from_utf8_lossy(&self.body);
        serde_json::from_str(text.strip_prefix('\u{FEFF}').unwrap_or(&text)).ok()
    }
}

enum Transport {
    TimedOut,
    Refused,
    Unreachable,
    Other,
}

/// Sends `request`. A 426 is a failure with `CliTooOldError`'s text; every other status is an
/// answer.
pub fn send(
    request: &Request,
    cli_version: &str,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Answer, String> {
    let failed = |message: String| Err(message);
    let shown = request.url;
    let Some(mut url) = Url::parse(shown).ok().filter(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
    }) else {
        return failed(format!(
            "Not a URL a request can be sent to: {}",
            without_credentials(shown)
        ));
    };
    url.set_fragment(None);
    if let Some(token) = &request.token
        && !may_receive(&url, token.base_url)
    {
        return failed(not_its_server(shown));
    }
    let attempts = if request.reads_only {
        DEFAULT_RETRIES + 1
    } else {
        1
    };
    let mut redirects = 0;
    let response = loop {
        let response = match with_retries(request, &url, cli_version, attempts, env) {
            Ok(response) => response,
            Err(error) => return failed(transport_text(&error, request, attempts)),
        };
        if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            break response;
        }
        let location = response.headers().get("location");
        let next = location
            .and_then(|l| l.to_str().ok())
            .and_then(|l| url.join(l).ok());
        redirects += 1;
        match next {
            Some(next)
                if request.method == Method::Get
                    && redirects <= MAX_REDIRECTS
                    && same_host_no_downgrade(&url, &next) =>
            {
                url = next;
                url.set_fragment(None);
            }
            _ => return failed(format!("The server redirects somewhere else: {shown}")),
        }
    };
    let answer = read(response, request.limit).map_err(|reason| format!("{reason}: {shown}"))?;
    if answer.status == 426 && !request.third_party {
        return failed(too_old(&answer, cli_version));
    }
    Ok(answer)
}

/// `url` as an error shows it: without a user or password. `url` need not be a URL, so all that
/// stands before the last `@` is dropped, whatever the parser would make of it.
fn without_credentials(url: &str) -> String {
    match url.rsplit_once('@') {
        Some((before, rest)) => match before.split_once("://") {
            Some((scheme, _)) if scheme.bytes().all(|b| b.is_ascii_alphanumeric()) => {
                format!("{scheme}://{rest}")
            }
            _ => rest.to_owned(),
        },
        None => url.to_owned(),
    }
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain(name)) => name == "localhost",
        None => false,
    }
}

pub(crate) fn not_its_server(url: &str) -> String {
    format!("The account's token is only sent to its own server over https: {url}")
}

/// Whether a token issued for `base_url` may go to `url`.
pub(crate) fn may_receive(url: &Url, base_url: &str) -> bool {
    Url::parse(base_url).is_ok_and(|base| base.origin() == url.origin())
        && (url.scheme() == "https" || is_loopback(url))
}

/// Whether what `url` answers cannot be changed on its way here.
pub fn over_https_or_local(url: &str) -> bool {
    Url::parse(url).is_ok_and(|url| url.scheme() == "https" || is_loopback(&url))
}

/// The same server, or its `https:` side on the default ports.
fn same_host_no_downgrade(from: &Url, to: &Url) -> bool {
    let upgraded = from.scheme() == "http"
        && to.scheme() == "https"
        && from.host() == to.host()
        && from.port().is_none()
        && to.port().is_none();
    to.username().is_empty()
        && to.password().is_none()
        && (from.origin() == to.origin() || upgraded)
}

fn with_retries(
    request: &Request,
    url: &Url,
    cli_version: &str,
    attempts: u64,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Response<ureq::Body>, Transport> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        match once(request, url, cli_version, env) {
            Err(_) if attempt < attempts => sleep(Duration::from_millis(250 * attempt)),
            done => return done,
        }
    }
}

/// The proxy of `url`, as Node reads it with `NODE_USE_ENV_PROXY`.
fn proxy(url: &Url, env: &dyn Fn(&str) -> Option<String>) -> Result<Option<ureq::Proxy>, ()> {
    let set = |names: [&str; 2]| names.iter().find_map(|n| env(n).filter(|v| !v.is_empty()));
    // What a loopback address is trusted with (a token over http) stays on this machine.
    if is_loopback(url) || env("NODE_USE_ENV_PROXY").as_deref() != Some("1") {
        return Ok(None);
    }
    let names = match url.scheme() {
        "https" => ["https_proxy", "HTTPS_PROXY"],
        _ => ["http_proxy", "HTTP_PROXY"],
    };
    let Some(address) = set(names) else {
        return Ok(None);
    };
    let host = url.host_str().unwrap_or_default();
    let with_port = format!("{host}:{}", url.port_or_known_default().unwrap_or_default());
    let direct = set(["no_proxy", "NO_PROXY"]).unwrap_or_default();
    let direct = direct
        .split([',', ' '])
        .filter(|n| !n.is_empty())
        .any(|name| {
            let name = name.trim_start_matches('*').trim_start_matches('.');
            let under = format!(".{name}");
            name.is_empty()
                || [host, &with_port]
                    .iter()
                    .any(|host| *host == name || host.ends_with(&under))
        });
    if direct {
        return Ok(None);
    }
    ureq::Proxy::new(&address).map(Some).map_err(|_| ())
}

fn once(
    request: &Request,
    url: &Url,
    cli_version: &str,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Response<ureq::Body>, Transport> {
    if refused_before_connect(url.as_str()) {
        return Err(Transport::Refused);
    }
    let proxy = proxy(url, env).map_err(|()| Transport::Other)?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(proxy)
        .max_redirects(0)
        .max_response_header_size(MAX_HEADER_BYTES)
        .http_status_as_error(false)
        .timeout_connect(Some(CONNECT_TIMEOUT.min(request.timeout)))
        .timeout_send_request(Some(request.timeout))
        .timeout_send_body(Some(BODY_TIMEOUT))
        .timeout_recv_response(Some(request.timeout))
        .timeout_recv_body(Some(BODY_TIMEOUT))
        .build()
        .into();
    let method = match request.method {
        Method::Get => HttpMethod::GET,
        Method::Post => HttpMethod::POST,
        Method::Patch => HttpMethod::PATCH,
        Method::Delete => HttpMethod::DELETE,
    };
    let mut out = HttpRequest::builder()
        .method(method)
        .uri(url.as_str())
        // What undici's fetch adds.
        .header("accept", request.accept.unwrap_or("*/*"))
        .header("accept-language", "*")
        .header("sec-fetch-mode", "cors")
        .header("user-agent", request.user_agent);
    if !request.third_party {
        // `cloudRequestHeaders`.
        out = out
            .header("x-harnesstap-cli-version", cli_version)
            .header("x-harnesstap-api-version", "1");
    }
    if let Some(token) = &request.token {
        out = out.header("authorization", format!("Bearer {}", token.value));
    }
    if let Some(etag) = request.etag {
        out = out.header("if-none-match", etag);
    }
    let body = match (request.json, request.form) {
        (Some(json), _) => Some(("application/json", json.to_string())),
        (None, Some(form)) => {
            let mut pairs = url::form_urlencoded::Serializer::new(String::new());
            Some((
                "application/x-www-form-urlencoded",
                pairs.extend_pairs(form).finish(),
            ))
        }
        (None, None) => None,
    };
    let sent = match body {
        Some((kind, body)) => out
            .header("content-type", kind)
            .body(body)
            .map_err(ureq::Error::from)
            .and_then(|r| agent.run(r)),
        None => out
            .body(())
            .map_err(ureq::Error::from)
            .and_then(|r| agent.run(r)),
    };
    sent.map_err(|error| match error {
        // undici's own connect timeout is not the caller's.
        ureq::Error::Timeout(ureq::Timeout::Connect) => Transport::Other,
        ureq::Error::Timeout(_) => Transport::TimedOut,
        ureq::Error::HostNotFound => Transport::Unreachable,
        ureq::Error::Io(e) => match e.kind() {
            ErrorKind::ConnectionRefused => Transport::Refused,
            ErrorKind::ConnectionReset
            | ErrorKind::HostUnreachable
            | ErrorKind::NetworkUnreachable => Transport::Unreachable,
            _ => Transport::Other,
        },
        _ => Transport::Other,
    })
}

/// `formatFetchFailure`.
fn transport_text(error: &Transport, request: &Request, attempts: u64) -> String {
    let url = request.url;
    match error {
        Transport::TimedOut => format!(
            "Request timed out after {}ms ({attempts} attempts): {url}",
            request.timeout.as_millis()
        ),
        Transport::Refused => format!("Connection refused ({attempts} attempts): {url}"),
        Transport::Unreachable => {
            format!("Could not reach the server ({attempts} attempts): {url}")
        }
        Transport::Other => format!("fetch failed ({attempts} attempts): {url}"),
    }
}

fn read(mut response: Response<ureq::Body>, limit: u64) -> Result<Answer, &'static str> {
    const TOO_LARGE: &str = "The server's answer is too large";
    let status = response.status().as_u16();
    let headers = response.headers();
    let mut encodings = headers.get_all("content-encoding").iter();
    if !encodings.all(|v| v.as_bytes().eq_ignore_ascii_case(b"identity")) {
        return Err("The server's answer has an unknown encoding");
    }
    let length = headers.get("content-length");
    let length = length.and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
    if length.is_some_and(|n| n > limit) {
        return Err(TOO_LARGE);
    }
    let text = |name: &str| headers.get(name)?.to_str().ok().map(str::to_owned);
    let (etag, request_id) = (text("etag"), text("x-request-id"));
    let body = response.body_mut().with_config().limit(limit);
    match body.read_to_vec() {
        Ok(body) => Ok(Answer {
            status,
            etag,
            request_id,
            body,
        }),
        Err(ureq::Error::BodyExceedsLimit(_)) => Err(TOO_LARGE),
        Err(_) => Err("The server's answer was cut short"),
    }
}

/// `CliTooOldError`. The server's fix is a command to run: only the one this CLI knows is shown.
fn too_old(answer: &Answer, cli_version: &str) -> String {
    let body = answer.json();
    let minimum = body
        .as_ref()
        .and_then(|b| b.get("minimumVersion")?.as_str())
        .filter(|v| {
            (1..=64).contains(&v.len())
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
        })
        .unwrap_or("a newer version");
    format!(
        "Your HarnessTap CLI ({cli_version}) is too old for this cloud API, which requires {minimum} or newer.\n  fix: npm install -g harnesstap@latest"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{http, serve};
    use serde_json::json;
    use std::net::TcpListener;

    fn no_env(_: &str) -> Option<String> {
        None
    }

    fn go(request: &Request) -> Result<Answer, String> {
        send(request, "1.2.3", &no_env)
    }

    fn message(request: &Request) -> String {
        match go(request) {
            Err(message) => message,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn answers_every_status_with_its_body() {
        for (line, status) in [("200 OK", 200), ("404 Not Found", 404), ("410 Gone", 410)] {
            let (addr, requests) = serve(Some(http(line, "", 7, b"{\"a\":1}")));
            let url = format!("http://{addr}/x?q=1#part");
            let answer = go(&Request::new(Method::Get, &url)).unwrap();
            assert_eq!(
                (answer.status, answer.json()),
                (status, Some(json!({"a": 1})))
            );
            assert_eq!(answer.ok(), status == 200);
            let head = requests.recv().unwrap().to_lowercase();
            assert!(head.starts_with("get /x?q=1 http/1.1\r\n"), "{head}");
            for line in [
                "accept: */*",
                "accept-language: *",
                "sec-fetch-mode: cors",
                "user-agent: node",
                "x-harnesstap-cli-version: 1.2.3",
                "x-harnesstap-api-version: 1",
            ] {
                assert_eq!(
                    head.matches(&format!("\r\n{line}\r\n")).count(),
                    1,
                    "{line}"
                );
            }
            assert!(!head.contains("authorization"));
        }
    }

    #[test]
    fn sends_json_and_the_token_to_the_accounts_server() {
        let (addr, requests) = serve(Some(http("201 Created", "", 2, b"{}")));
        let (url, base) = (format!("http://{addr}/api"), format!("http://{addr}/"));
        let body = json!({"b": 1, "a": "x"});
        for method in [Method::Post, Method::Patch, Method::Delete] {
            let request = Request {
                token: Some(Token {
                    value: "fake",
                    base_url: &base,
                }),
                json: Some(&body),
                ..Request::new(method, &url)
            };
            assert_eq!(go(&request).unwrap().status, 201);
            let head = requests.recv().unwrap().to_lowercase();
            assert!(
                head.contains("\r\nauthorization: bearer fake\r\n"),
                "{head}"
            );
            assert!(head.contains("\r\ncontent-type: application/json\r\n"));
            assert!(head.contains("\r\ncontent-length: 15\r\n"), "{head}");
        }
    }

    #[test]
    fn a_token_never_goes_to_another_server() {
        let (addr, requests) = serve(Some(http("200 OK", "", 2, b"{}")));
        let url = format!("http://{addr}/api");
        for base_url in ["https://harnesstap.com", "http://127.0.0.1:1", "", "nope"] {
            let request = Request {
                token: Some(Token {
                    value: "fake",
                    base_url,
                }),
                ..Request::new(Method::Get, &url)
            };
            let text = message(&request);
            assert!(text.contains("only sent to its own server"), "{text}");
            assert!(!text.contains("fake"));
        }
        assert!(requests.try_recv().is_err());
        let url = |u: &str| Url::parse(u).unwrap();
        assert!(may_receive(
            &url("https://a.test/x"),
            "https://a.test/base/"
        ));
        assert!(!may_receive(&url("http://a.test/x"), "http://a.test"));
        assert!(!may_receive(
            &url("https://a.test:8443/x"),
            "https://a.test"
        ));
        assert!(!may_receive(
            &url("https://a.test.evil.test/"),
            "https://a.test"
        ));
    }

    #[test]
    fn follows_a_redirect_only_on_the_same_host() {
        let (other, followed) = serve(Some(http("200 OK", "", 2, b"{}")));
        let away = http(
            "302 Found",
            &format!("Location: http://{other}/\r\n"),
            0,
            b"",
        );
        let base = |addr| format!("http://{addr}");
        for token in [false, true] {
            let (addr, _requests) = serve(Some(away.clone()));
            let (url, base) = (format!("http://{addr}/a"), base(addr));
            let token = token.then_some(Token {
                value: "fake",
                base_url: &base,
            });
            let request = Request {
                token,
                ..Request::new(Method::Get, &url)
            };
            assert!(message(&request).starts_with("The server redirects somewhere else: "));
        }
        assert!(followed.try_recv().is_err());
        let (addr, requests) = serve(Some(http("307 Moved", "Location: /b\r\n", 0, b"")));
        let url = format!("http://{addr}/a");
        assert!(message(&Request::new(Method::Get, &url)).contains("redirects"));
        assert_eq!(requests.try_iter().count(), MAX_REDIRECTS + 1);
        assert!(message(&Request::new(Method::Post, &url)).contains("redirects"));
        assert_eq!(requests.try_iter().count(), 1);
        let url = |u: &str| Url::parse(u).unwrap();
        for (from, to, follows) in [
            ("http://a.test/", "https://a.test/x", true),
            ("https://a.test/", "http://a.test/x", false),
            ("https://a.test/", "https://b.a.test/x", false),
            ("http://a.test:81/", "https://a.test/x", false),
            ("https://a.test/", "https://u:p@a.test/x", false),
        ] {
            let got = same_host_no_downgrade(&url(from), &url(to));
            assert_eq!(got, follows, "{from} {to}");
        }
    }

    #[test]
    fn only_a_get_is_sent_again() {
        for (method, times) in [(Method::Get, 3), (Method::Post, 1), (Method::Delete, 1)] {
            // Closes the connection without an answer.
            let (addr, requests) = serve(Some(Vec::new()));
            let url = format!("http://{addr}/");
            let text = message(&Request::new(method, &url));
            assert!(
                text.contains(&format!("({times} attempts): {url}")),
                "{text}"
            );
            assert_eq!(requests.try_iter().count(), times);
        }
    }

    #[test]
    fn words_a_failure_as_the_original() {
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = closed.local_addr().unwrap();
        drop(closed);
        for url in [format!("http://{addr}/"), "http://127.0.0.1:9/".into()] {
            let text = message(&Request::new(Method::Get, &url));
            assert_eq!(text, format!("Connection refused (3 attempts): {url}"));
        }
        let (silent, _requests) = serve(None);
        let url = format!("http://{silent}/");
        let request = Request {
            timeout: Duration::from_millis(100),
            ..Request::new(Method::Get, &url)
        };
        let want = format!("Request timed out after 100ms (3 attempts): {url}");
        assert_eq!(message(&request), want);
        for url in ["nope", "file:///etc/hosts", "http://u:p@127.0.0.1/"] {
            assert!(message(&Request::new(Method::Get, url)).starts_with("Not a URL"));
        }
    }

    #[test]
    fn a_refused_url_is_shown_without_its_credentials() {
        for (url, shown) in [
            ("https://me:secret@h.example/x", "https://h.example/x"),
            ("https://secret@h.example/x", "https://h.example/x"),
            ("http://me:se/cret@h.example/x", "http://h.example/x"),
            ("http://me:se@cret@h.example/x", "http://h.example/x"),
            ("http:/me:secret@h.example/x", "h.example/x"),
            ("me:secret@h.example/x", "h.example/x"),
            ("not a url", "not a url"),
        ] {
            let error = message(&Request::new(Method::Get, url));
            assert_eq!(
                error,
                format!("Not a URL a request can be sent to: {shown}")
            );
        }
    }

    #[test]
    fn refuses_an_answer_too_large_cut_short_or_encoded() {
        let mut zipped = flate2::write::GzEncoder::new(Vec::new(), Default::default());
        std::io::Write::write_all(&mut zipped, b"12345678901").unwrap();
        let zipped = zipped.finish().unwrap();
        let gzip = "Content-Encoding: gzip\r\n";
        for (name, response, want) in [
            (
                "once decoded",
                http("200 OK", gzip, zipped.len(), &zipped),
                "too large",
            ),
            (
                "length",
                http("200 OK", "", 11, b"12345678901"),
                "too large",
            ),
            (
                "no length",
                b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n12345678901".to_vec(),
                "too large",
            ),
            ("short", http("200 OK", "", 9, b"1"), "cut short"),
            (
                "encoding",
                http("200 OK", "Content-Encoding: br\r\n", 2, b"{}"),
                "unknown encoding",
            ),
        ] {
            let (addr, _requests) = serve(Some(response));
            let url = format!("http://{addr}/");
            let request = Request {
                limit: 10,
                ..Request::new(Method::Get, &url)
            };
            let text = message(&request);
            assert!(text.contains(want), "{name}: {text}");
        }
        let (addr, _requests) = serve(Some(http("200 OK", "", 10, b"1234567890")));
        let url = format!("http://{addr}/");
        let request = Request {
            limit: 10,
            ..Request::new(Method::Get, &url)
        };
        assert_eq!(go(&request).unwrap().body.len(), 10, "at the limit");
    }

    #[test]
    fn reads_json_as_the_original_does() {
        let json = |body: &[u8]| {
            let answer = Answer {
                status: 200,
                etag: None,
                request_id: None,
                body: body.to_vec(),
            };
            answer.json().map(|value| value.to_string())
        };
        assert_eq!(
            json(b"\xef\xbb\xbf{\"b\":1,\"a\":2}").as_deref(),
            Some(r#"{"b":1,"a":2}"#)
        );
        assert_eq!(json(b"\"\xff\"").as_deref(), Some("\"\u{FFFD}\""));
        // `JSON.parse` rounds correctly; `serde_json` does only with `float_roundtrip`.
        assert_eq!(
            json(b"927.31285092534963243").as_deref(),
            Some("927.3128509253496")
        );
        assert_eq!(json(b"<html>"), None);
        assert_eq!(json(b""), None);
    }

    #[test]
    fn a_426_names_the_version_and_a_known_fix() {
        let said = |body: &str| {
            let (addr, _requests) = serve(Some(http(
                "426 Upgrade Required",
                "",
                body.len(),
                body.as_bytes(),
            )));
            message(&Request::new(Method::Get, &format!("http://{addr}/")))
        };
        let text = said(r#"{"minimumVersion":"2.0.0","fix":"something else"}"#);
        assert_eq!(
            text,
            "Your HarnessTap CLI (1.2.3) is too old for this cloud API, which requires 2.0.0 or newer.\n  fix: npm install -g harnesstap@latest"
        );
        for body in ["", "{}", r#"{"minimumVersion":"\u001b[2J"}"#] {
            assert!(said(body).contains("requires a newer version or newer"));
        }
    }

    #[test]
    fn a_proxy_is_used_when_node_is_told_to_use_it() {
        let (addr, requests) = serve(Some(http("502 No", "", 0, b"")));
        let env = |on: &'static str, direct: &'static str| {
            move |name: &str| match name {
                "NODE_USE_ENV_PROXY" => Some(on.to_owned()),
                "HTTP_PROXY" => Some(format!("http://{addr}")),
                "NO_PROXY" => Some(direct.to_owned()),
                _ => None,
            }
        };
        let url = Url::parse("http://catalog.invalid/").unwrap();
        assert!(matches!(proxy(&url, &env("0", "")), Ok(None)));
        assert!(matches!(
            proxy(&url, &env("1", "a.test, .invalid")),
            Ok(None)
        ));
        assert!(matches!(
            proxy(&url, &env("1", "catalog.invalid:80")),
            Ok(None)
        ));
        assert!(matches!(
            proxy(&url, &env("1", "catalog.invalid:81")),
            Ok(Some(_))
        ));
        for local in ["http://127.0.0.1:1/", "http://localhost/", "http://[::1]/"] {
            let local = Url::parse(local).unwrap();
            assert!(matches!(proxy(&local, &env("1", "")), Ok(None)), "{local}");
        }
        let _ = send(
            &Request::new(Method::Post, url.as_str()),
            "1",
            &env("1", ""),
        );
        assert!(requests.recv().unwrap().contains("catalog.invalid"));
    }
}
