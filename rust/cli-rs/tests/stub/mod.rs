//! A home with a library, and a server of the test on 127.0.0.1 that answers as it is told.
#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use cli_rs::{Host, Outcome, ProfileNames};
use serde_json::{Map, Value, json};

pub struct Home {
    pub dir: PathBuf,
    pub root: String,
    pub tty: bool,
    pub proxied: bool,
}

impl Host for Home {
    fn var(&self, name: &str) -> Option<String> {
        let value = match name {
            "HOME" => return Some(self.dir.to_string_lossy().into_owned()),
            "HARNESSTAP_CLOUD_URL" => return Some(self.root.clone()),
            "NO_COLOR" | "CI" | "HARNESSTAP_NO_INTERACTIVE" | "HARNESSTAP_SKIP_UPDATE_CHECK" => "1",
            "NODE_USE_ENV_PROXY" if self.proxied => "1",
            "HTTP_PROXY" if self.proxied => "http://127.0.0.1:9",
            "HARNESSTAP_TELEMETRY" | "FORCE_COLOR" => "0",
            "LANG" | "LC_ALL" => "C.UTF-8",
            "TERM" => "dumb",
            "TZ" => "UTC",
            _ => return None,
        };
        Some(value.to_owned())
    }
    fn stdout_is_tty(&self) -> bool {
        self.tty
    }
    fn stderr_is_tty(&self) -> bool {
        self.tty
    }
    fn stdin_is_tty(&self) -> bool {
        self.tty
    }
    fn cwd(&self) -> Option<String> {
        Some(self.dir.to_string_lossy().into_owned())
    }
    fn profile_names(&mut self) -> ProfileNames {
        ProfileNames::Names(Vec::new())
    }
    fn telemetry_prologue(&mut self, _: &[String]) {}
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub type Seen = Arc<Mutex<Vec<Value>>>;

pub fn header(head: &str, name: &str) -> Option<String> {
    head.lines().find_map(|line| {
        let (key, value) = line.split_once(": ")?;
        key.eq_ignore_ascii_case(name).then(|| value.to_owned())
    })
}

/// Reads one request and gives the next of its answers, as the recorder's server.
pub fn serve(mut stream: TcpStream, stub: &Value, seen: &Seen) {
    let (mut head, mut byte) = (Vec::new(), [0]);
    while !head.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).unwrap_or(0) == 0 {
            return;
        }
        head.push(byte[0]);
    }
    let head = String::from_utf8(head).unwrap();
    let length = header(&head, "content-length").map_or(0, |l| l.parse().unwrap());
    let mut body = vec![0; length];
    stream.read_exact(&mut body).unwrap();
    let request = head.split(" HTTP/1.1").next().unwrap().to_owned();
    let mut sent = json!({ "request": request, "body": String::from_utf8(body).unwrap() });
    for (key, name) in [
        ("authorization", "authorization"),
        ("etag", "if-none-match"),
        ("accept", "accept"),
        ("type", "content-type"),
    ] {
        if let Some(value) = header(&head, name) {
            sent[key] = json!(value);
        }
    }
    let mut seen = seen.lock().unwrap();
    let before = seen.iter().filter(|r| r["request"] == request).count();
    seen.push(sent);
    drop(seen);
    let unexpected = json!([{ "status": 418, "body": "unexpected" }]);
    let answers = stub
        .get(&request)
        .unwrap_or(&unexpected)
        .as_array()
        .unwrap();
    let answer = &answers[before.min(answers.len() - 1)];
    let status = answer["status"].as_u64().unwrap_or(200);
    let body = answer["body"].as_str().unwrap_or_default();
    let mut out = format!("HTTP/1.1 {status} Answer\r\nConnection: close\r\n");
    for (name, value) in answer["headers"].as_object().unwrap_or(&Map::new()) {
        out.push_str(&format!("{name}: {}\r\n", value.as_str().unwrap()));
    }
    if status == 304 {
        out.push_str("\r\n");
    } else {
        out.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    }
    let _ = stream.write_all(out.as_bytes());
}

pub fn version() -> String {
    let manifest: Value = serde_json::from_str(include_str!("../../../../package.json")).unwrap();
    manifest["version"].as_str().unwrap().to_owned()
}

pub fn cli(home: &mut Home, args: &[&str]) -> Option<(String, String, u8)> {
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    match cli_rs::run(home, "dist/bin.js", &args, &version()) {
        Outcome::Original => None,
        Outcome::Answer {
            stdout,
            stderr,
            code,
        }
        | Outcome::Acted {
            stdout,
            stderr,
            code,
            ..
        } => Some((stdout, stderr, code)),
    }
}

pub fn library(home: &Home) -> rusqlite::Connection {
    rusqlite::Connection::open(home.dir.join(".harnesstap/harnesstap.db")).unwrap()
}

pub fn insert(db: &rusqlite::Connection, table: &str, row: &Map<String, Value>) {
    let columns: Vec<&str> = row.keys().map(String::as_str).collect();
    let holes = vec!["?"; columns.len()].join(", ");
    let columns = columns.join("\", \"");
    let sql = format!("INSERT INTO {table} (\"{columns}\") VALUES ({holes})");
    let values = row.values().map(|v| v.as_str().unwrap());
    db.execute(&sql, rusqlite::params_from_iter(values))
        .unwrap();
}

/// Adds `resources` to the library, attached to the plugins they name by position.
pub fn hold(home: &Home, resources: &Value) {
    let db = library(home);
    for (i, resource) in resources.as_array().unwrap().iter().enumerate() {
        let mut row = json!({ "id": format!("R{i:025}"), "origin_kind": "local_snapshot", "content_hash": format!("h{i}"), "created_at": "2026-01-01", "updated_at": "2026-01-01" });
        let row = row.as_object_mut().unwrap();
        row.extend(resource.as_object().unwrap().clone());
        let holders = row.shift_remove("plugins").unwrap();
        insert(&db, "resources", row);
        for holder in holders.as_array().unwrap() {
            let plugin = format!("P{:025}", holder.as_u64().unwrap());
            let link =
                json!({ "plugin_id": plugin, "resource_id": row["id"], "order": i.to_string() });
            insert(&db, "plugin_resources", link.as_object().unwrap());
        }
    }
}

/// A home with a library of `plugins`, on a server that answers as `stub` says.
pub fn start(plugins: &Value, stub: &Value) -> (Home, Seen) {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let name = format!(
        "ht-cli-catalog-check-{}-{}",
        std::process::id(),
        COUNT.fetch_add(1, Ordering::Relaxed)
    );
    let mut home = Home {
        dir: std::env::temp_dir().join(name),
        root: format!("http://{}", listener.local_addr().unwrap()),
        tty: false,
        proxied: false,
    };
    let seen = Seen::default();
    let (stub, log) = (stub.clone(), seen.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            serve(stream.unwrap(), &stub, &log);
        }
    });
    std::fs::create_dir_all(home.dir.join(".harnesstap/cache")).unwrap();
    // A write that keeps the library it makes.
    cli(&mut home, &["plugin", "create", "seed"]).expect("answered");
    let db = library(&home);
    db.execute("DELETE FROM plugins", []).unwrap();
    db.execute("DELETE FROM notifications", []).unwrap();
    for (i, plugin) in plugins.as_array().unwrap().iter().enumerate() {
        let mut row = plugin.as_object().unwrap().clone();
        row.insert("id".into(), json!(format!("P{i:025}")));
        for time in ["created_at", "updated_at"] {
            row.insert(time.into(), json!("2026-01-01"));
        }
        insert(&db, "plugins", &row);
    }
    (home, seen)
}

pub fn rows(db: &rusqlite::Connection, sql: &str) -> Value {
    let mut stmt = db.prepare(sql).unwrap();
    let count = stmt.column_count();
    let row = |r: &rusqlite::Row| {
        let cell = |i| match r.get(i).unwrap() {
            rusqlite::types::Value::Integer(n) => n.to_string(),
            rusqlite::types::Value::Text(text) => text,
            other => panic!("{other:?}"),
        };
        Ok((0..count).map(cell).collect::<Vec<String>>().join("|"))
    };
    let rows = stmt.query_map([], row).unwrap();
    json!(rows.map(Result::unwrap).collect::<Vec<String>>())
}
