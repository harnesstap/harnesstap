//! The listening side of the sidecar (`src/agent/serve.ts`): it binds the loopback address only,
//! refuses a request whose `Host` is not a loopback name, and answers through
//! [`agent_commands_rs::handle`], which holds every route.
//!
//! Requests that read run side by side. Those that change something run one at a time, and a
//! profile switch counts as one of them until its last step. A switch can still be cancelled and
//! followed meanwhile, and a second one is refused at once.

use std::convert::Infallible;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use agent_rs::state::AgentState;
use agent_rs::{Ctx, Request, Response, auth, cors, switch};
use bytes::Bytes;
use db_rs::paths::ProcessEnv;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::{Body, Frame, Incoming};
use hyper::header::{HeaderName, HeaderValue};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

const DEFAULT_PORT: u16 = 7474;
const PORT_ATTEMPTS: u16 = 100;
/// The largest request body read. The largest real ones are resource files and import archives.
const BODY_LIMIT: usize = 32 * 1024 * 1024;

type Answer = hyper::Response<BoxBody<Bytes, Infallible>>;

/// What every request of one running sidecar shares.
pub struct Sidecar {
    pub token: String,
    pub port: u16,
    pub version: String,
    pub first_run: bool,
    pub state: AgentState,
    write: Mutex<()>,
}

impl Sidecar {
    pub fn new(token: String, port: u16, version: String, first_run: bool) -> Sidecar {
        Sidecar {
            token,
            port,
            version,
            first_run,
            state: AgentState::default(),
            write: Mutex::new(()),
        }
    }

    fn with_ctx<T>(&self, f: impl FnOnce(&Ctx) -> T) -> T {
        f(&Ctx {
            token: &self.token,
            port: self.port,
            version: &self.version,
            first_run: self.first_run,
            state: &self.state,
            env: &ProcessEnv,
        })
    }

    fn write_slot(&self) -> MutexGuard<'_, ()> {
        // The slot guards no data: a request that panicked in it left nothing to repair here.
        self.write.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Before the process ends: a running switch stops after its current step, and a change under
    /// way gets `limit` to finish.
    pub fn settle(&self, limit: Duration) {
        self.with_ctx(switch::stop);
        let end = Instant::now() + limit;
        while self.write.try_lock().is_err() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// `HARNESSTAP_AGENT_PORT` as `parseInt` reads it, from 1 to 65535, else 7474.
pub fn wanted_port(value: Option<&str>) -> u16 {
    let digits: String = value
        .unwrap_or_default()
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits
        .parse()
        .ok()
        .filter(|p| *p != 0)
        .unwrap_or(DEFAULT_PORT)
}

/// Binds `first` on the loopback address, or one of the ports after it when it is taken.
pub async fn bind(first: u16) -> Result<TcpListener, String> {
    let last = first.saturating_add(PORT_ATTEMPTS - 1);
    for port in first..=last {
        match TcpListener::bind(("127.0.0.1", port)).await {
            Ok(listener) => return Ok(listener),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Err(format!(
        "Unable to bind HarnessTap agent on 127.0.0.1 (ports {first}-{last})"
    ))
}

/// Answers connections until the task is dropped.
pub async fn serve(listener: TcpListener, sidecar: Arc<Sidecar>) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                tokio::spawn(connection(stream, sidecar.clone()));
            }
            // Out of file descriptors, or a client gone before it was accepted.
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

async fn connection(stream: TcpStream, sidecar: Arc<Sidecar>) {
    let service = hyper::service::service_fn(move |request| {
        let sidecar = sidecar.clone();
        async move { Ok::<_, Infallible>(answer(request, sidecar).await) }
    });
    // An error here is a client that left or did not speak HTTP.
    let _ = hyper::server::conn::http1::Builder::new()
        .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
        .await;
}

fn error(status: u16, code: &str, message: &str) -> Response {
    Response::json(status, &json!({ "error": code, "message": message }))
}

/// Whether the `Host` header names this machine. A web page that points its own name at the
/// loopback address sends that name.
fn is_loopback_host(host: Option<&str>) -> bool {
    let Some(host) = host else { return false };
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    };
    ["127.0.0.1", "localhost", "[::1]"]
        .iter()
        .any(|n| name.eq_ignore_ascii_case(n))
}

/// Whether a request waits for its turn to change something.
fn takes_write_slot(method: &str, path: &str) -> bool {
    !matches!(method, "GET" | "HEAD" | "OPTIONS")
        && path != "/v1/switch"
        && switch::switch_segment(path, "cancel").is_none()
        && !path.starts_with("/v1/cloud/auth/login")
        && !path.starts_with("/v1/github/auth/login")
}

async fn answer(request: hyper::Request<Incoming>, sidecar: Arc<Sidecar>) -> Answer {
    let started = Instant::now();
    let method = request.method().as_str().to_owned();
    let path = request.uri().path().to_owned();
    let answer = respond(request, &path, sidecar).await;
    // The query is left out: it can name folders and searches.
    println!(
        "[ht-agent] {method} {path} {} {:.1}ms",
        answer.status().as_u16(),
        started.elapsed().as_secs_f64() * 1000.0
    );
    answer
}

async fn respond(request: hyper::Request<Incoming>, path: &str, sidecar: Arc<Sidecar>) -> Answer {
    let (parts, body) = request.into_parts();
    let mut request = Request {
        method: parts.method.as_str().to_owned(),
        target: parts
            .uri
            .path_and_query()
            .map_or_else(|| path.to_owned(), |t| t.as_str().to_owned()),
        headers: parts
            .headers
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_owned(),
                    String::from_utf8_lossy(value.as_bytes()).into_owned(),
                )
            })
            .collect(),
        body: Vec::new(),
    };
    // The choices below read the same method and path as the routes do.
    let refused = if !is_loopback_host(request.header("host")) {
        Some(error(
            403,
            "forbidden_host",
            "The HarnessTap agent only answers requests to this computer",
        ))
    } else if !agent_rs::is_canonical(&request, path) {
        Some(error(
            400,
            "invalid_request",
            "The request path is not valid",
        ))
    } else {
        None
    };
    // Read even for a refusal: closing with an unread body resets the connection, and the
    // client loses the answer.
    let body = Limited::new(body, BODY_LIMIT).collect().await;
    if let Some(refused) = refused {
        return whole(refused);
    }
    match body {
        Ok(body) => request.body = body.to_bytes().to_vec(),
        Err(e) => {
            let refused = if e.is::<LengthLimitError>() {
                error(413, "body_too_large", "The request body is too large")
            } else {
                error(400, "invalid_body", "The request body could not be read")
            };
            return whole(cors::with_cors(&request, refused));
        }
    }
    if parts.method == hyper::Method::GET
        && let Some(id) = switch::switch_segment(path, "events")
    {
        return events(&request, id, &sidecar);
    }
    let slot = takes_write_slot(&request.method, path);
    let starts_switch = parts.method == hyper::Method::POST && path == "/v1/switch";
    let worker = sidecar.clone();
    let done = tokio::task::spawn_blocking(move || {
        let _slot = slot.then(|| worker.write_slot());
        worker.with_ctx(|ctx| {
            agent_commands_rs::handle(&request, ctx)
                .unwrap_or_else(|| agent_rs::unanswered(&request, ctx))
        })
    })
    .await;
    let response = done.unwrap_or_else(|_| {
        error(
            500,
            "internal_error",
            "HarnessTap could not answer this request",
        )
    });
    if starts_switch && response.status == 202 {
        tokio::task::spawn_blocking(move || {
            let _slot = sidecar.write_slot();
            sidecar.with_ctx(switch::run_pending);
        });
    }
    whole(response)
}

fn build(response: Response, body: BoxBody<Bytes, Infallible>) -> Answer {
    let mut answer = hyper::Response::new(body);
    *answer.status_mut() = hyper::StatusCode::from_u16(response.status)
        .unwrap_or(hyper::StatusCode::INTERNAL_SERVER_ERROR);
    for (name, value) in &response.headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_bytes(value.as_bytes()),
        ) {
            answer.headers_mut().append(name, value);
        }
    }
    answer
}

fn whole(mut response: Response) -> Answer {
    let body = std::mem::take(&mut response.body);
    build(response, Full::new(Bytes::from(body)).boxed())
}

/// `GET /v1/switch/:id/events` as a stream that ends after the `result` event.
fn events(request: &Request, id: &str, sidecar: &Sidecar) -> Answer {
    if let Some(refused) = auth::require_agent_bearer_auth(request, &sidecar.token) {
        return whole(cors::with_cors(request, refused));
    }
    let (sender, receiver) = unbounded_channel();
    let subscriber =
        Box::new(move |event: &Value| sender.send(Bytes::from(switch::sse(event))).is_ok());
    if !sidecar.with_ctx(|ctx| switch::subscribe(ctx, id, subscriber)) {
        let missing = Response::json(404, &json!({ "error": "not_found" }));
        return whole(cors::with_cors(request, missing));
    }
    let mut response = Response::empty(200);
    for (name, value) in switch::SSE_HEADERS {
        response.set_header(name, value);
    }
    build(cors::with_cors(request, response), Events(receiver).boxed())
}

/// The events of one switch: the stream ends when the switch drops its subscriber.
struct Events(UnboundedReceiver<Bytes>);

impl Body for Events {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        self.0.poll_recv(cx).map(|b| b.map(|b| Ok(Frame::data(b))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_hosts_are_answered() {
        for host in ["127.0.0.1:7474", "localhost:1", "LOCALHOST", "[::1]:7474"] {
            assert!(is_loopback_host(Some(host)), "{host}");
        }
        for host in [
            "example.com",
            "127.0.0.1.example.com:7474",
            "localhost:x",
            "",
        ] {
            assert!(!is_loopback_host(Some(host)), "{host}");
        }
        assert!(!is_loopback_host(None));
    }

    #[test]
    fn the_port_is_read_as_the_original_reads_it() {
        assert_eq!(wanted_port(None), 7474);
        assert_eq!(wanted_port(Some(" 8080x")), 8080);
        for bad in ["0", "65536", "x", "-1"] {
            assert_eq!(wanted_port(Some(bad)), 7474, "{bad}");
        }
    }

    #[test]
    fn a_switch_and_the_logins_do_not_wait_for_other_changes() {
        assert!(takes_write_slot("POST", "/v1/profiles"));
        for path in [
            "/v1/switch",
            "/v1/switch/x/cancel",
            "/v1/cloud/auth/login/poll",
        ] {
            assert!(!takes_write_slot("POST", path), "{path}");
        }
        assert!(!takes_write_slot("GET", "/v1/profiles"));
    }
}
