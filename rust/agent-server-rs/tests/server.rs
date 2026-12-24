//! The built sidecar, started with a temporary HOME and spoken to over its port.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_ht-agent");

struct Agent {
    child: Child,
    stdin: Option<ChildStdin>,
    home: PathBuf,
    port: u16,
    token: String,
}

fn command(home: &Path, port: u16) -> Command {
    let mut command = Command::new(BIN);
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("HARNESSTAP_AGENT_PORT", port.to_string())
        .env("HARNESSTAP_CLOUD_URL", "http://127.0.0.1:9")
        .env("DO_NOT_TRACK", "1");
    command
}

impl Agent {
    fn start(name: &str, port: u16) -> Agent {
        let home = std::env::temp_dir().join(format!("ht-agent-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let mut child = command(&home, port)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stderr.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert!(line.contains("listening on http://127.0.0.1:"), "{line}");
        let read = |name: &str| {
            std::fs::read_to_string(home.join(".harnesstap").join(name))
                .unwrap()
                .trim()
                .to_owned()
        };
        Agent {
            stdin: child.stdin.take(),
            port: read("agent-port").parse().unwrap(),
            token: read("agent-token"),
            child,
            home,
        }
    }

    /// The status and body of one request, with the headers given.
    fn raw(&self, first: &str, headers: &str, body: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let length = body.len();
        write!(
            stream,
            "{first} HTTP/1.1\r\n{headers}Connection: close\r\nContent-Length: {length}\r\n\r\n{body}"
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        let status = answer[9..12].parse().unwrap();
        let (_, body) = answer.split_once("\r\n\r\n").unwrap();
        (status, body.to_owned())
    }

    fn send(&self, first: &str, body: &str) -> (u16, String) {
        let headers = format!(
            "Host: localhost\r\nAuthorization: Bearer {}\r\n",
            self.token
        );
        self.raw(first, &headers, body)
    }

    fn ends_well(&mut self) {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "{status}");
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("the sidecar still runs");
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

#[test]
fn answers_only_this_computer_with_the_token() {
    let agent = Agent::start("auth", 17474);
    assert_eq!(agent.send("GET /v1/profiles", "").0, 200);
    let host = "Host: localhost\r\n";
    assert_eq!(agent.raw("GET /v1/health", host, "").0, 200);
    for first in [
        "GET /v1/profiles",
        "POST /v1/switch",
        "GET /v1/switch/x/events",
    ] {
        assert_eq!(agent.raw(first, host, "{}").0, 401, "{first}");
    }
    let elsewhere = format!(
        "Host: example.com\r\nAuthorization: Bearer {}\r\n",
        agent.token
    );
    assert_eq!(agent.raw("GET /v1/profiles", &elsewhere, "").0, 403);
    assert_eq!(agent.send("GET /v1/nothing", "").0, 404);
}

/// The routes that share their work with the CLI's commands are served too.
#[test]
fn the_routes_shared_with_the_commands_are_answered() {
    let agent = Agent::start("commands", 17974);
    let (status, body) = agent.send("GET /v1/catalogs/registered", "");
    assert_eq!(status, 200, "{body}");
}

#[test]
fn a_path_the_routes_would_read_another_way_is_refused() {
    let agent = Agent::start("paths", 17574);
    let host = "Host: localhost\r\n";
    for first in [
        "GET /v1/x/../switch/x/events",
        "GET /v1/%2e%2e/v1/switch/x/events",
        "post /v1/switch",
    ] {
        assert_eq!(agent.raw(first, host, "{}").0, 400, "{first}");
        assert_eq!(agent.send(first, "{}").0, 400, "{first}");
    }
}

/// Closing with an unread body resets the connection, and the client loses the answer.
#[test]
fn a_refusal_reaches_a_client_still_sending_its_body() {
    let agent = Agent::start("late-body", 18074);
    for (host, status) in [("localhost", "400"), ("example.com", "403")] {
        let mut stream = TcpStream::connect(("127.0.0.1", agent.port)).unwrap();
        let limit = Some(Duration::from_secs(20));
        stream.set_read_timeout(limit).unwrap();
        write!(
            stream,
            "GET /v1/x/../y HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Length: 4\r\n\r\n"
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        stream.write_all(b"{").unwrap();
        std::thread::sleep(Duration::from_millis(50));
        stream.write_all(b"  }").unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        assert_eq!(&answer[9..12], status, "{host}");
    }
}

#[cfg(unix)]
#[test]
fn its_files_are_private_and_a_taken_port_is_left() {
    use std::os::unix::fs::PermissionsExt;
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let agent = Agent::start("files", port);
    assert_ne!(agent.port, port);
    for name in ["agent-port", "agent-token"] {
        let file = agent.home.join(".harnesstap").join(name);
        let mode = std::fs::metadata(file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{name}");
    }
}

#[test]
fn a_switch_is_followed_to_its_result() {
    let agent = Agent::start("switch", 17674);
    let (status, body) = agent.send("POST /v1/switch", r#"{"profile":"absent"}"#);
    // Refused at once, or accepted and followed: never left without an answer.
    if status == 202 {
        let id = body.split("\"id\":\"").nth(1).unwrap();
        let id = id.split('"').next().unwrap();
        let (status, events) = agent.send(&format!("GET /v1/switch/{id}/events"), "");
        assert_eq!(status, 200);
        assert!(events.contains("result"), "{events}");
    } else {
        assert!((400..500).contains(&status), "{status} {body}");
    }
}

#[test]
fn it_ends_when_its_stdin_closes() {
    let mut agent = Agent::start("stdin", 17774);
    drop(agent.stdin.take());
    agent.ends_well();
}

#[cfg(unix)]
#[test]
fn it_ends_on_sigterm() {
    let mut agent = Agent::start("sigterm", 17874);
    // SAFETY: the process is this test's own child, not waited for yet.
    assert_eq!(
        unsafe { libc::kill(agent.child.id() as i32, libc::SIGTERM) },
        0
    );
    agent.ends_well();
}

#[test]
fn it_prints_its_version_without_starting() {
    let home = std::env::temp_dir().join("ht-agent-no-home");
    let out = command(&home, 1).arg("--version").output().unwrap();
    assert!(out.status.success());
    assert!(out.stdout.starts_with(b"0.") || out.stdout.starts_with(b"1."));
    assert!(!home.exists());
}
