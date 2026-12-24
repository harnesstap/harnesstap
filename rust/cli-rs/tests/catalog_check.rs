//! `plugin check` and `plugin update` on plugins and links of a catalog against the original's recorded runs
//! (`make-catalog-check-fixtures.mjs`): output, exit code, requests, library and files. The
//! catalog is a server of the test on 127.0.0.1 and the tokens are made up.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use cli_rs::{Host, Outcome, ProfileNames};
use serde_json::{Map, Value, json};

struct Home {
    dir: PathBuf,
    root: String,
    tty: bool,
    proxied: bool,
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

type Seen = Arc<Mutex<Vec<Value>>>;

fn header(head: &str, name: &str) -> Option<String> {
    head.lines().find_map(|line| {
        let (key, value) = line.split_once(": ")?;
        key.eq_ignore_ascii_case(name).then(|| value.to_owned())
    })
}

/// Reads one request and gives the next of its answers, as the recorder's server.
fn serve(mut stream: TcpStream, stub: &Value, seen: &Seen) {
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

fn version() -> String {
    let manifest: Value = serde_json::from_str(include_str!("../../../package.json")).unwrap();
    manifest["version"].as_str().unwrap().to_owned()
}

fn cli(home: &mut Home, args: &[&str]) -> Option<(String, String, u8)> {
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

fn library(home: &Home) -> rusqlite::Connection {
    rusqlite::Connection::open(home.dir.join(".harnesstap/harnesstap.db")).unwrap()
}

fn insert(db: &rusqlite::Connection, table: &str, row: &Map<String, Value>) {
    let columns: Vec<&str> = row.keys().map(String::as_str).collect();
    let holes = vec!["?"; columns.len()].join(", ");
    let columns = columns.join("\", \"");
    let sql = format!("INSERT INTO {table} (\"{columns}\") VALUES ({holes})");
    let values = row.values().map(|v| v.as_str().unwrap());
    db.execute(&sql, rusqlite::params_from_iter(values))
        .unwrap();
}

/// Adds `resources` to the library, attached to the plugins they name by position.
fn hold(home: &Home, resources: &Value) {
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
fn start(plugins: &Value, stub: &Value) -> (Home, Seen) {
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

fn rows(db: &rusqlite::Connection, sql: &str) -> Value {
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

/// What the recorder keeps of the library and the files.
/// `text` with the folder and the times of the run replaced, as the recorder does.
fn shown(home: &Home, text: String) -> String {
    let time = r#"("checked_at": "|"accessTokenExpiresAt": )[12][^",\n]*"#;
    let time = regex::Regex::new(time).unwrap();
    let text = text.replace(&home.root, "<root>");
    time.replace_all(&text, "$1<ts>").into_owned()
}

fn after(home: &Home) -> Value {
    let file = |name: &str| {
        let text = std::fs::read_to_string(home.dir.join(".harnesstap").join(name)).ok();
        json!(text.map(|text| shown(home, text)))
    };
    let db = library(home);
    json!({
        "accounts": file("cloud-accounts.json"),
        "cache": file("cache/updates-since.json"),
        "plugins": rows(&db, "SELECT name, version, origin_locator, origin_fingerprint, origin_fingerprint_kind FROM plugins ORDER BY id"),
        "resources": rows(&db, "SELECT type, name, namespace, description, source, origin_kind, origin_ref, metadata, content_hash FROM resources ORDER BY type, name, namespace"),
        "attached": rows(&db, "SELECT p.name, r.type, r.name, r.namespace, a.\"order\", a.harness_scope FROM plugin_resources a JOIN plugins p ON p.id = a.plugin_id JOIN resources r ON r.id = a.resource_id ORDER BY p.id, a.\"order\""),
        "lock": file("upstream-update.lock"),
        "checks": rows(&db, "SELECT plugin_name, ref, local_version, latest_in_range, latest_major, status, dismissed_version, message FROM upstream_checks ORDER BY plugin_name, ref"),
        "notifications": rows(&db, "SELECT kind, title, body, plugin_name, payload FROM notifications ORDER BY plugin_name, kind"),
    })
}

/// Where two values first differ.
fn difference(want: &Value, got: &Value) -> String {
    let (want, got) = (want.to_string(), got.to_string());
    let same = want.chars().zip(got.chars()).take_while(|(a, b)| a == b);
    let at = same.count().saturating_sub(40);
    let near = |text: &str| text.chars().skip(at).take(160).collect::<String>();
    format!("\n  want {}\n  got  {}", near(&want), near(&got))
}

#[test]
fn runs_match_the_original() {
    let runs: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/catalog-check-runs.json")).unwrap();
    let mut failures = Vec::new();
    for run in &runs {
        let args: Vec<&str> = run["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a.as_str().unwrap())
            .collect();
        let label = format!("{} {} {}", run["library"], args.join(" "), run["note"]);
        let (mut home, seen) = start(&run["plugins"], &run["stub"]);
        hold(&home, &run["resources"]);
        for (key, name) in [
            ("accounts", "cloud-accounts.json"),
            ("cache", "cache/updates-since.json"),
            ("config", "config.jsonc"),
        ] {
            if let Some(text) = run["before"][key].as_str() {
                let path = home.dir.join(".harnesstap").join(name);
                std::fs::write(path, text.replace("<root>", &home.root)).unwrap();
            }
        }
        let Some((stdout, stderr, code)) = cli(&mut home, &args) else {
            failures.push(format!("[{label}] handed back"));
            continue;
        };
        let requests = json!(*seen.lock().unwrap());
        let got = json!({ "stdout": shown(&home, stdout), "stderr": shown(&home, stderr), "code": code, "requests": requests, "after": after(&home) });
        for (key, got) in got.as_object().unwrap() {
            if run[key] != *got {
                let near = difference(&run[key], got);
                failures.push(format!("[{label}] {key}{near}"));
            }
        }
    }
    let (count, all) = (failures.len(), failures.join("\n"));
    assert!(failures.is_empty(), "{count} mismatches:\n{all}");
}

const LIST: &str =
    "GET /api/public/plugins?catalog=tools&limit=50&org=acme&selector=acme%2Ftools%2Fsolo";
const UPDATES: &str = "POST /api/catalog/updates-since";

fn solo() -> Value {
    json!([{ "name": "solo", "version": "1.0.0", "origin": "catalog", "origin_locator": "acme/tools/solo" }])
}

/// Text of the server is escaped where it would drive the terminal or not fit the table, and the
/// run is answered whatever it holds.
#[test]
fn text_of_the_server_is_escaped() {
    let hostile =
        json!({ "error": { "code": "x", "message": "a\u{1b}[2J\nb\u{202e}é" } }).to_string();
    let page = json!({ "plugins": [{ "orgSlug": "acme", "catalogSlug": "tools", "slug": "solo", "latestVersion": "9\u{1b}[31m" }] });
    let stub = json!({ LIST: [{ "body": page.to_string() }], UPDATES: [{ "status": 500, "body": hostile }] });
    for args in [
        &["plugin", "check"][..],
        &["plugin", "check", "--format", "json"],
    ] {
        let (mut home, _seen) = start(&solo(), &stub);
        let (stdout, stderr, code) = cli(&mut home, args).expect("answered");
        assert_eq!((stderr.as_str(), code), ("", 1), "{stdout}");
        let raw = |c: char| c != '\n' && (c.is_control() || c == '\u{202e}');
        assert!(!stdout.contains(raw), "{stdout:?}");
        let checks = after(&home)["checks"].to_string();
        assert!(checks.contains("Cloud answered 500 a"), "{checks}");
        assert!(!checks.contains("u001b"), "{checks}");
        if args.len() > 2 {
            let out: Value = serde_json::from_str(&stdout).unwrap();
            let message = &out["results"][0]["message"];
            assert_eq!(
                message,
                "The catalog's latest version is not a valid version"
            );
        }
        assert_eq!(
            after(&home)["plugins"],
            json!(["solo|1.0.0|acme/tools/solo||"])
        );
    }
}

/// What the original has to answer is known before the first request.
#[test]
fn nothing_is_asked_when_the_run_is_handed_back() {
    let git = json!({ "name": "remote", "version": "1.0.0", "origin": "upstream", "origin_locator": "https://git.invalid/acme/remote.git" });
    let mut both = solo();
    both.as_array_mut().unwrap().push(git);
    let named = json!([{ "name": "s\u{f6}lo", "version": "1.0.0", "origin": "catalog", "origin_locator": "acme/tools/solo" }]);
    let check = ["plugin", "check"];
    let verbose = ["plugin", "check", "-v"];
    let asked = |plugins: &Value, args: &[&str], set: fn(&mut Home)| {
        let (mut home, seen) = start(plugins, &json!({}));
        set(&mut home);
        let before = after(&home);
        let answered = cli(&mut home, args).is_some();
        assert_eq!(after(&home), before);
        assert_eq!(seen.lock().unwrap().len(), 0);
        answered
    };
    assert!(!asked(&both, &check, |_| {}), "a git origin");
    assert!(!asked(&named, &check, |_| {}), "text the table cannot hold");
    assert!(
        !asked(&solo(), &check, |home| home.tty = true),
        "a terminal"
    );
    assert!(
        !asked(&solo(), &check, |home| home.proxied = true),
        "a proxy"
    );
    assert!(!asked(&solo(), &verbose, |_| {}), "-v");
    let update = ["plugin", "update", "--all", "--yes"];
    assert!(!asked(&both, &update, |_| {}), "a git origin to update");
    assert!(
        !asked(&named, &update, |_| {}),
        "a name the table cannot hold"
    );
    assert!(
        !asked(&solo(), &update, |home| home.proxied = true),
        "an update through a proxy"
    );
}

const PACKAGE: &str = "GET /api/public/acme/tools/solo/versions/1.4.0/package";

/// A catalog in scope where `solo` has a version 1.4.0 that holds `files`.
fn offered(files: Value) -> Value {
    let mut all = json!({ "plugin.json": { "encoding": "utf8", "content": r#"{"name":"solo","version":"1.4.0"}"# } });
    all.as_object_mut()
        .unwrap()
        .extend(files.as_object().unwrap().clone());
    let body = json!({ "schema": "urn:harnesstap:ap-package:v1", "files": all }).to_string();
    let list =
        "GET /api/public/plugins?catalog=tools&limit=50&org=acme&selector=acme%2Ftools%2Fsolo";
    let row = json!({ "orgSlug": "acme", "catalogSlug": "tools", "slug": "solo", "latestVersion": "1.4.0" });
    json!({ list: [{ "body": json!({ "plugins": [row], "nextCursor": null }).to_string() }], PACKAGE: [{ "body": body }] })
}

/// `plugin update solo` on `stub`, with `resources` in the library: its row, and what is there
/// before and after.
fn updated(stub: &Value, resources: &Value) -> (Value, Value, Value) {
    updated_in(&solo(), stub, resources)
}

/// [`updated`] in a library of `plugins`.
fn updated_in(plugins: &Value, stub: &Value, resources: &Value) -> (Value, Value, Value) {
    let (mut home, _seen) = start(plugins, stub);
    hold(&home, resources);
    let config = r#"{"catalog":{"connectedOrgs":["acme"]}}"#;
    std::fs::write(home.dir.join(".harnesstap/config.jsonc"), config).unwrap();
    let before = after(&home);
    let out = cli(&mut home, &["plugin", "update", "solo", "--format", "json"]).unwrap();
    let rows: Value = serde_json::from_str(&out.0).unwrap();
    let row = rows["results"][0].clone();
    (row, before, after(&home))
}

#[test]
fn a_package_that_is_not_safe_changes_nothing() {
    let text = |content: &str| json!({ "encoding": "utf8", "content": content });
    let skill = "---\nname: a\ndescription: b\n---\nc\n";
    for path in [
        "../x",
        "/x",
        "skills/../../x/SKILL.md",
        "skills/a/../../../x",
    ] {
        let files = json!({ "skills/a/SKILL.md": text(skill), path: text("x") });
        let (row, before, after) = updated(&offered(files), &json!([]));
        assert_eq!(row["status"], "failed", "{path}: {row}");
        assert_eq!(
            after["plugins"][0].as_str().unwrap().split('|').nth(1),
            Some("1.0.0")
        );
        for kept in ["resources", "attached", "lock"] {
            assert_eq!(after[kept], before[kept], "{path}");
        }
    }
}

#[test]
fn an_update_leaves_a_resource_of_the_same_name_alone() {
    let skill = "---\nname: a\ndescription: b\n---\nc\n";
    let files = json!({ "skills/a/SKILL.md": { "encoding": "utf8", "content": skill } });
    // Held by no plugin, then by this one and by another.
    for holders in [json!([]), json!([0, 1])] {
        let shared = holders.as_array().unwrap().len();
        let mine = json!([{ "type": "skill", "name": "a", "content": "mine", "plugins": holders }]);
        let mut plugins = solo();
        let other = json!({ "name": "other", "version": "1.0.0", "origin": "authored" });
        plugins.as_array_mut().unwrap().push(other);
        let (row, before, after) = updated_in(&plugins, &offered(files.clone()), &mine);
        assert_eq!(row["status"], "updated", "{row}");
        let mine = before["resources"][0].as_str().unwrap();
        let kept = after["resources"].as_array().unwrap();
        assert!(kept.iter().any(|r| r == mine), "{kept:?}");
        assert_eq!(kept.len(), 2);
        let attached = after["attached"].as_array().unwrap();
        let of = |plugin: &str| {
            let rows = attached.iter().map(|a| a.as_str().unwrap());
            rows.filter(|a| a.starts_with(plugin)).collect::<Vec<_>>()
        };
        assert_eq!(of("solo|").len(), 1, "{attached:?}");
        assert!(
            of("solo|")[0].starts_with("solo|skill|a|solo|"),
            "{attached:?}"
        );
        assert_eq!(of("other|").len(), shared / 2, "{attached:?}");
    }
}

#[test]
fn a_reason_of_the_server_is_escaped() {
    let mut stub = offered(json!({}));
    let body = json!({ "error": "yanked", "reason": "bad \u{1b}[2J\u{202e}" }).to_string();
    stub[PACKAGE] = json!([{ "status": 410, "body": body }]);
    let (row, ..) = updated(&stub, &json!([]));
    let message = row["message"].as_str().unwrap();
    assert!(message.contains("bad "), "{message}");
    assert!(!message.contains(['\u{1b}', '\u{202e}']), "{message:?}");
}

/// Another update runs: the original waits for it or takes the lock over.
#[test]
fn an_update_under_way_is_handed_back() {
    let (mut home, seen) = start(&solo(), &offered(json!({})));
    let lock = home.dir.join(".harnesstap/upstream-update.lock");
    std::fs::write(&lock, "1").unwrap();
    let before = after(&home);
    assert!(cli(&mut home, &["plugin", "update", "solo", "--format", "json"]).is_none());
    assert_eq!(after(&home), before);
    assert_eq!(seen.lock().unwrap().len(), 0);
}

/// Once the library has changed, the run is answered whatever version the package gives.
#[test]
fn an_update_to_any_version_text_is_answered() {
    for version in ["1.4.0-\u{e9}", "1.4.0\n2", "1.4.0\u{1b}[2J"] {
        let manifest = json!({ "name": "solo", "version": version }).to_string();
        let files = json!({ "plugin.json": { "encoding": "utf8", "content": manifest } });
        let (mut home, _seen) = start(&solo(), &offered(files));
        let config = r#"{"catalog":{"connectedOrgs":["acme"]}}"#;
        std::fs::write(home.dir.join(".harnesstap/config.jsonc"), config).unwrap();
        let out = cli(&mut home, &["plugin", "update", "solo"]).expect("an answer");
        assert!(!out.0.contains(version), "{}", out.0);
    }
}
