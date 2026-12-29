//! Replays the requests recorded from the original sidecar (`record/record.sh`, one folder per
//! route group under `cases/`) against `agent_commands_rs::handle`, the way `rust-anything app replay`
//! replays a server: one fresh HOME per group, the requests in case-name order, then status,
//! the recorded headers and the body. A body that parses as JSON on both sides is compared as a
//! tree: the same keys in the same order, the same array items, equal scalars, where a recorded
//! `[..]` stands for exactly one scalar and strings are compared after the recording's
//! normalizers. Other bodies and headers use the text matching of `[..]` and `...` wildcards.
//! Every case of a group must be answered by Rust: a group is recorded once all its routes are
//! ported.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use regex::Regex;
use serde_json::Value;

/// Bodies compared as JSON trees and as text, for the summary line.
static TREE_BODIES: AtomicUsize = AtomicUsize::new(0);
static TEXT_BODIES: AtomicUsize = AtomicUsize::new(0);

const REPLAY_TOKEN: &str = "ht-replay-token";
const TIMESTAMP: &str = r"\b(?:Mon|Tue|Wed|Thu|Fri|Sat|Sun) (?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec) \d{2} \d{4} \d{2}:\d{2}:\d{2} GMT[+-]\d{4}(?: \([^)\n]*\))?|\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}(?::\d{2}(?:[.,]\d+)?)?(?:Z|[+-]\d{2}:?\d{2})?|\b\d{2}:\d{2}:\d{2}(?:[.,]\d+)?\b";
const UUID: &str =
    r"\b[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\b";

struct Case {
    name: String,
    request: agent_rs::Request,
    status: u16,
    headers: BTreeMap<String, String>,
    body: Option<String>,
}

/// The crate that holds the recordings.
fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../agent-rs")
}

/// The version the cases were recorded with, so a release changes nothing.
fn package_version() -> String {
    let file = crate_dir().join("../recorded-version");
    std::fs::read_to_string(file).unwrap().trim().to_owned()
}

fn normalizers(dir: &Path) -> Vec<Regex> {
    let text = std::fs::read_to_string(dir.join("normalize.json")).unwrap_or("{}".into());
    let config: Value = serde_json::from_str(&text).unwrap();
    let mut patterns = Vec::new();
    for name in config["normalize"].as_array().into_iter().flatten() {
        match name.as_str().unwrap() {
            "timestamps" => patterns.push(TIMESTAMP.to_owned()),
            "uuids" => patterns.push(UUID.to_owned()),
            other => panic!("normalizer {other} is not supported here"),
        }
    }
    if let Some(own) = config["normalizers"].as_object() {
        patterns.extend(own.values().map(|v| v.as_str().unwrap().to_owned()));
    }
    patterns.iter().map(|p| Regex::new(p).unwrap()).collect()
}

fn normalize(patterns: &[Regex], text: &str) -> String {
    // The default profile's description is blank on purpose; older recordings still have one.
    let text = text.replace("Bootstrap profile from init", "");
    patterns
        .iter()
        .fold(text, |out, p| p.replace_all(&out, "[..]").into_owned())
}

fn strings(table: Option<&toml::Value>) -> BTreeMap<String, String> {
    table
        .and_then(toml::Value::as_table)
        .map(|t| {
            t.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
                .collect()
        })
        .unwrap_or_default()
}

fn load_cases(dir: &Path) -> Vec<Case> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|path| {
            let doc: toml::Value = std::fs::read_to_string(path).unwrap().parse().unwrap();
            let request = &doc["request"];
            let response = &doc["response"];
            let body_file = path.with_extension("body");
            Case {
                name: path.file_stem().unwrap().to_string_lossy().into_owned(),
                request: agent_rs::Request {
                    method: request["method"].as_str().unwrap().to_owned(),
                    target: request["path"].as_str().unwrap().to_owned(),
                    // An HTTP server drops the spaces and tabs around a header value
                    // (RFC 9110 field values), so the original never sees them.
                    headers: strings(request.get("headers"))
                        .into_iter()
                        .map(|(k, v)| (k, v.trim_matches([' ', '\t']).to_owned()))
                        .collect(),
                    body: request
                        .get("body")
                        .and_then(toml::Value::as_str)
                        .unwrap_or_default()
                        .as_bytes()
                        .to_vec(),
                },
                status: u16::try_from(response["status"].as_integer().unwrap()).unwrap(),
                headers: strings(response.get("headers")),
                body: body_file
                    .exists()
                    .then(|| std::fs::read_to_string(&body_file).unwrap()),
            }
        })
        .collect()
}

/// The recorded `[..]` that stands for one whole scalar.
const WILDCARD: &str = "[..]";

/// A recorded JSON body: a `[..]` outside a string (a scalar the recorder replaced) is read as
/// the string `"[..]"`. `None` for a body that is not JSON.
fn parse_recorded_json(text: &str) -> Option<Value> {
    let mut out = String::with_capacity(text.len());
    let (mut in_string, mut escaped) = (false, false);
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if !in_string && rest.starts_with(WILDCARD) {
            out.push_str("\"[..]\"");
            rest = &rest[WILDCARD.len()..];
            continue;
        }
        if in_string {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
        } else if c == '"' {
            in_string = true;
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    serde_json::from_str(&out).ok()
}

/// The replay's HOME in Rust's answers, written as the recordings write the recorder's
/// (`/tmp/ht-home.XXXXXX` became `/tmp/ht-home.[..]` when two recording runs differed).
struct Homes {
    replay: String,
    recorded: String,
}

impl Homes {
    fn new(home: &str) -> Self {
        let parent = home.rsplit_once('/').map_or("", |(p, _)| p);
        Homes {
            replay: home.to_owned(),
            recorded: format!("{parent}/ht-home.{WILDCARD}"),
        }
    }

    fn normalize(&self, patterns: &[Regex], text: &str) -> String {
        // `/tmp` and `/etc` are links on macOS; the recordings were made on Linux.
        let text = if cfg!(target_os = "macos") {
            &text
                .replace("/private/tmp/", "/tmp/")
                .replace("/private/etc", "/etc")
        } else {
            text
        };
        normalize(patterns, &text.replace(&self.replay, &self.recorded))
    }
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Every difference between a recorded JSON tree and Rust's, one line each with its path.
/// A recorded `"[..]"` matches exactly one scalar (never an object or an array); strings match
/// when equal after `normalize`; objects need the same keys in the same order, arrays the same
/// items.
fn json_diff(
    expected: &Value,
    actual: &Value,
    path: &str,
    normalize: &dyn Fn(&str) -> String,
    diffs: &mut Vec<String>,
) {
    match (expected, actual) {
        (Value::String(e), _) if e == WILDCARD => {
            if matches!(actual, Value::Array(_) | Value::Object(_)) {
                diffs.push(format!("{path}: expected one scalar, got {}", kind(actual)));
            }
        }
        (Value::String(e), Value::String(a)) => {
            let (e, a) = (normalize(e), normalize(a));
            if e != a {
                diffs.push(format!("{path}:\n- {e:?}\n+ {a:?}"));
            }
        }
        (Value::Array(e), Value::Array(a)) => {
            for (i, (e, a)) in e.iter().zip(a).enumerate() {
                json_diff(e, a, &format!("{path}[{i}]"), normalize, diffs);
            }
            if e.len() != a.len() {
                diffs.push(format!(
                    "{path}: expected {} items, got {}{}",
                    e.len(),
                    a.len(),
                    if a.len() > e.len() {
                        format!(", extra {}", Value::Array(a[e.len()..].to_vec()))
                    } else {
                        String::new()
                    }
                ));
            }
        }
        (Value::Object(e), Value::Object(a)) => {
            for (key, e) in e {
                match a.get(key) {
                    Some(a) => json_diff(e, a, &format!("{path}.{key}"), normalize, diffs),
                    None => diffs.push(format!("{path}.{key}: missing")),
                }
            }
            for (key, a) in a {
                if !e.contains_key(key) {
                    diffs.push(format!("{path}.{key}: unexpected, got {a}"));
                }
            }
            let (ek, ak): (Vec<&String>, Vec<&String>) = (e.keys().collect(), a.keys().collect());
            if ek.len() == ak.len() && ek != ak && e.keys().all(|k| a.contains_key(k)) {
                diffs.push(format!("{path}: key order {ek:?}, got {ak:?}"));
            }
        }
        _ if expected == actual => {}
        _ => diffs.push(format!("{path}:\n- {expected}\n+ {actual}")),
    }
}

/// `[..]` is any text within a line.
fn line_matches(expected: &str, actual: &str) -> bool {
    if !expected.contains("[..]") {
        return expected == actual;
    }
    let parts: Vec<&str> = expected.split("[..]").collect();
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    let Some(rest) = actual.strip_prefix(first) else {
        return false;
    };
    let Some(mut rest) = rest.strip_suffix(last) else {
        return false;
    };
    for mid in &parts[1..parts.len() - 1] {
        match rest.find(mid) {
            Some(i) => rest = &rest[i + mid.len()..],
            None => return false,
        }
    }
    true
}

fn lines(text: &str) -> Vec<&str> {
    let text = text.strip_suffix('\n').unwrap_or(text);
    if text.is_empty() {
        return Vec::new();
    }
    text.split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect()
}

/// trycmd's matching: a `...` line is any number of lines.
fn text_matches(expected: &str, actual: &str) -> bool {
    let (e, a) = (lines(expected), lines(actual));
    let m = a.len();
    let mut next = vec![false; m + 1];
    next[m] = true;
    for line in e.iter().rev() {
        let mut cur = vec![false; m + 1];
        for j in (0..=m).rev() {
            cur[j] = if *line == "..." {
                next[j] || (j < m && cur[j + 1])
            } else {
                j < m && line_matches(line, a[j]) && next[j + 1]
            };
        }
        next = cur;
    }
    next[0]
}

/// The variables `rust/run-sandboxed.sh` sets, with HOME a fresh folder.
fn sandbox_env(home: &str) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    for (k, v) in [
        ("HOME", home),
        ("HARNESSTAP_TELEMETRY", "0"),
        ("NO_COLOR", "1"),
        ("FORCE_COLOR", "0"),
        ("TERM", "dumb"),
        ("CI", "1"),
        ("TZ", "UTC"),
        ("HTTP_PROXY", "http://127.0.0.1:9"),
        ("HTTPS_PROXY", "http://127.0.0.1:9"),
        ("HARNESSTAP_CLOUD_URL", "http://127.0.0.1:9"),
        ("HARNESSTAP_MCP_REGISTRY_URL", "http://127.0.0.1:9"),
        ("HARNESSTAP_NO_INTERACTIVE", "1"),
    ] {
        env.insert(k.to_owned(), v.to_owned());
    }
    for (k, sub) in [
        ("XDG_CONFIG_HOME", ".config"),
        ("XDG_DATA_HOME", ".local/share"),
        ("XDG_CACHE_HOME", ".cache"),
        ("XDG_STATE_HOME", ".local/state"),
    ] {
        env.insert(k.to_owned(), format!("{home}/{sub}"));
    }
    env
}

/// Whether this file system lists a folder's names newest first (tmpfs on recent kernels) or
/// oldest first; panics on one that lists by neither (`record/serve-original.ts` does the same).
fn lists_newest_first(parent: &Path) -> bool {
    let probe = parent.join(format!(".ht-order-probe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&probe);
    std::fs::create_dir_all(&probe).unwrap();
    std::fs::write(probe.join("a"), "").unwrap();
    std::fs::write(probe.join("b"), "").unwrap();
    let names = listing(&probe);
    std::fs::remove_dir_all(&probe).unwrap();
    match names.join(",").as_str() {
        "b,a" => true,
        "a,b" => false,
        other => panic!("cannot set a listing order on this file system ({other})"),
    }
}

/// The names `read_dir` returns, in its order.
fn listing(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

/// `copyInReverseByteOrder` from `record/serve-original.ts`: every folder ends up listing its
/// names in reverse byte order, which the sidecar (Bun) reads as is.
fn copy_tree_in_reverse_byte_order(from: &Path, to: &Path, newest_first: bool) {
    std::fs::create_dir_all(to).unwrap();
    let mut want = listing(from);
    want.sort_by(|a, b| b.as_bytes().cmp(a.as_bytes()));
    let mut create = want.clone();
    if newest_first {
        create.reverse();
    }
    for name in &create {
        let source = from.join(name);
        if source.is_dir() {
            std::fs::create_dir(to.join(name)).unwrap();
        } else {
            std::fs::copy(&source, to.join(name)).unwrap();
        }
    }
    for name in &want {
        if from.join(name).is_dir() {
            copy_tree_in_reverse_byte_order(&from.join(name), &to.join(name), newest_first);
        }
    }
    let copied: Vec<String> = listing(to)
        .into_iter()
        .filter(|n| want.contains(n))
        .collect();
    assert_eq!(
        copied,
        want,
        "{} does not list in reverse byte order",
        to.display()
    );
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let path = entry.path();
        // A symlink is copied as a link, as `cpSync` does.
        if let Ok(target) = std::fs::read_link(&path) {
            std::os::unix::fs::symlink(target, to.join(entry.file_name())).unwrap();
        } else if path.is_dir() {
            copy_tree(&path, &to.join(entry.file_name()));
        } else {
            std::fs::copy(&path, to.join(entry.file_name())).unwrap();
        }
    }
}

/// The failures of one group, one line block per case.
/// `record/state.ts`'s `GET /__replay/state`: the HOME tree and the library's rows, blanked and
/// sorted the same way.
const STATE_PATH: &str = "/__replay/state";

fn blank(text: &str, home: &str) -> String {
    static PATTERNS: std::sync::OnceLock<[(Regex, &str); 3]> = std::sync::OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        [
            (Regex::new(r"\b[0-9A-HJKMNP-TV-Z]{26}\b").unwrap(), "[ULID]"),
            (
                Regex::new(
                    r"[0-9]{4}-[0-9]{2}-[0-9]{2}[T ][0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]+)?Z?",
                )
                .unwrap(),
                "[TS]",
            ),
            (Regex::new(r"\b1[6-9][0-9]{11}\b").unwrap(), "[MS]"),
        ]
    });
    patterns
        .iter()
        .fold(text.replace(home, "[HOME]"), |out, (p, with)| {
            p.replace_all(&out, *with).into_owned()
        })
}

fn by_bytes(a: &String, b: &String) -> std::cmp::Ordering {
    a.as_bytes().cmp(b.as_bytes())
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// UTF-8 bytes blanked as text; anything else as is.
fn blank_bytes(bytes: &[u8], home: &str) -> Vec<u8> {
    match std::str::from_utf8(bytes) {
        // `TextDecoder` drops a leading BOM.
        Ok(text) => blank(text.strip_prefix('\u{FEFF}').unwrap_or(text), home).into_bytes(),
        Err(_) => bytes.to_vec(),
    }
}

fn walk_state(
    root: &Path,
    relative: &str,
    out: &mut Vec<String>,
    hashes: &mut HashMap<String, String>,
    home: &Path,
) {
    use std::os::unix::fs::PermissionsExt;
    for entry in std::fs::read_dir(root.join(relative)).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = if relative.is_empty() {
            name.clone()
        } else {
            format!("{relative}/{name}")
        };
        if relative.is_empty()
            && (name == ".cache" || name == ".bun" || name.starts_with(".ht-order-probe-"))
        {
            continue;
        }
        // The library itself (read as rows) and the files only a listening server writes.
        const SKIP_FILES: [&str; 6] = [
            ".harnesstap/harnesstap.db",
            ".harnesstap/harnesstap.db-wal",
            ".harnesstap/harnesstap.db-shm",
            ".harnesstap/harnesstap.db-journal",
            ".harnesstap/agent-port",
            ".harnesstap/agent-token",
        ];
        if SKIP_FILES.contains(&path.as_str()) {
            continue;
        }
        let full = root.join(&path);
        let meta = std::fs::symlink_metadata(&full).unwrap();
        if meta.file_type().is_symlink() {
            let target = std::fs::read_link(&full).unwrap();
            out.push(format!("l {path} -> {}", target.to_string_lossy()));
        } else if meta.is_dir() {
            out.push(format!("d {path}"));
            walk_state(root, &path, out, hashes, home);
        } else {
            let bytes = std::fs::read(&full).unwrap();
            let raw = sha256_hex(&bytes);
            let sha = sha256_hex(&blank_bytes(&bytes, &home.to_string_lossy()));
            if sha != raw {
                hashes.insert(raw, sha.clone());
            }
            out.push(format!(
                "f {path} {:o} {sha}",
                meta.permissions().mode() & 0o777
            ));
        }
    }
}

/// A cell as `JSON.stringify` prints what `bun:sqlite` returns: a whole real as an integer, a
/// blob as hex.
fn state_cell(value: rusqlite::types::ValueRef, home: &str) -> Value {
    use rusqlite::types::ValueRef;
    match value {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::from(i),
        ValueRef::Real(f) if f.fract() == 0.0 && f.abs() < 9.007_199_254_740_992e15 => {
            Value::from(f as i64)
        }
        ValueRef::Real(f) => Value::from(f),
        ValueRef::Text(t) => Value::from(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(b) => Value::from(
            blank_bytes(b, home)
                .iter()
                .map(|x| format!("{x:02x}"))
                .collect::<String>(),
        ),
    }
}

fn replay_state(home: &Path, projects: Option<&Path>) -> String {
    let mut files = Vec::new();
    let mut hashes = HashMap::new();
    walk_state(home, "", &mut files, &mut hashes, home);
    // `?projects`: the group's project folders too (outside HOME), listed the same way.
    let mut project_files = Vec::new();
    if let Some(projects) = projects {
        walk_state(projects, "", &mut project_files, &mut hashes, home);
    }
    let home_text = home.to_string_lossy();
    let mut files: Vec<String> = files.iter().map(|f| blank(f, &home_text)).collect();
    files.sort_by(by_bytes);
    let db = rusqlite::Connection::open_with_flags(
        home.join(".harnesstap/harnesstap.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let mut tables: Vec<String> = db
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    tables.sort_by(by_bytes);
    let hex64 = Regex::new("[0-9a-f]{64}").unwrap();
    let registry =
        Regex::new(r"(?:^|/)plugins/(?:installed_plugins|known_marketplaces|installed)\.json$")
            .unwrap();
    let mut rows = serde_json::Map::new();
    for table in tables {
        if table == "plugin_resources" {
            continue;
        }
        let mut statement = db.prepare(&format!("SELECT * FROM \"{table}\"")).unwrap();
        let columns = statement.column_count();
        let names: Vec<String> = statement
            .column_names()
            .iter()
            .map(|n| (*n).to_owned())
            .collect();
        let path_at = names.iter().position(|n| n == "path");
        let hash_at = names.iter().position(|n| n == "generated_hash");
        let mut lines: Vec<String> = statement
            .query_map([], |row| {
                let mut cells: Vec<Value> = (0..columns)
                    .map(|i| state_cell(row.get_ref(i).unwrap(), &home_text))
                    .collect();
                // A plugin registry row's generated_hash covers `lastUpdated` (state.ts).
                if let (Some(p), Some(h)) = (path_at, hash_at)
                    && cells[p].as_str().is_some_and(|p| registry.is_match(p))
                {
                    cells[h] = Value::from("[CLOCK]");
                }
                let text = hex64
                    .replace_all(&Value::Array(cells).to_string(), |c: &regex::Captures| {
                        hashes
                            .get(&c[0])
                            .cloned()
                            .unwrap_or_else(|| c[0].to_owned())
                    })
                    .into_owned();
                Ok(blank(&text, &home_text))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        lines.sort_by(by_bytes);
        rows.insert(table, lines.into());
    }
    let mut state = serde_json::Map::new();
    state.insert("db".into(), rows.into());
    state.insert("home".into(), files.into());
    if projects.is_some() {
        let mut project_files: Vec<String> =
            project_files.iter().map(|f| blank(f, &home_text)).collect();
        project_files.sort_by(by_bytes);
        state.insert("projects".into(), project_files.into());
    }
    format!(
        "{}\n",
        serde_json::to_string_pretty(&Value::Object(state)).unwrap()
    )
}

fn replay_group(dir: &Path) -> Vec<String> {
    let patterns = normalizers(dir);
    let cases = load_cases(dir);
    assert!(!cases.is_empty(), "no cases in {}", dir.display());
    // The recordings ran under /tmp/ht-home.XXXXXX (run-sandboxed.sh with TMPDIR unset), or
    // /dev/shm/ht-home.XXXXXX for a group that pins its listing order (`record.sh`).
    let setup = dir.join("setup");
    let reverse_disk_order = setup.join("reverse-disk-order").is_file();
    let home = format!(
        "{}/ht-home.replay-{}-{}",
        if reverse_disk_order {
            "/dev/shm"
        } else {
            "/tmp"
        },
        std::process::id(),
        dir.file_name().unwrap().to_string_lossy()
    );
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let mut vars = sandbox_env(&home);
    // `setup/env.json`: the group's own variables, as `record/serve-original.ts` sets them.
    match std::fs::read_to_string(setup.join("env.json")) {
        Ok(text) => {
            let own: BTreeMap<String, String> = serde_json::from_str(&text).unwrap();
            for key in own.keys() {
                assert!(
                    !vars.contains_key(key),
                    "{}: env.json may not override the sandbox's {key}",
                    dir.display()
                );
            }
            vars.extend(own);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => panic!("{}: cannot read setup/env.json: {e}", dir.display()),
    }
    let env = |name: &str| vars.get(name).cloned();
    let version = package_version();
    // `record/serve-original.ts`'s setup: the home files and projects, the boot, the seed.
    if setup.join("home").is_dir() {
        if reverse_disk_order {
            let newest_first = lists_newest_first(Path::new("/dev/shm"));
            copy_tree_in_reverse_byte_order(&setup.join("home"), Path::new(&home), newest_first);
        } else {
            copy_tree(&setup.join("home"), Path::new(&home));
        }
    }
    let group = dir.file_name().unwrap().to_string_lossy().into_owned();
    let projects_dir = PathBuf::from("/tmp/ht-agent-projects").join(&group);
    if setup.join("projects").is_dir() {
        let projects = PathBuf::from("/tmp/ht-agent-projects").join(&group);
        let _ = std::fs::remove_dir_all(&projects);
        copy_tree(&setup.join("projects"), &projects);
    }
    // The original boots before it listens (`bootAgentDatabase`).
    let first_run = agent_rs::boot::boot(&env).unwrap();
    if let Ok(mut seed) = std::fs::read_to_string(setup.join("seed.sql")) {
        if cfg!(target_os = "macos") {
            // A project's identity is its real path.
            seed = seed.replace("path:/tmp/", "path:/private/tmp/");
        }
        rusqlite::Connection::open(Path::new(&home).join(".harnesstap/harnesstap.db"))
            .unwrap()
            .execute_batch(&seed)
            .unwrap();
    }
    let ctx = agent_rs::Ctx {
        token: REPLAY_TOKEN,
        port: 7474,
        version: &version,
        first_run,
        state: &Default::default(),
        env: &env,
    };
    let mut failures = Vec::new();
    for case in &cases {
        let wants_projects = case.request.target.split_once('?').is_some_and(|(_, q)| {
            q.split('&')
                .any(|p| p == "projects" || p.starts_with("projects="))
        });
        let response = if case.request.target.split('?').next() == Some(STATE_PATH) {
            Some(agent_rs::Response {
                status: 200,
                headers: vec![("content-type".into(), "application/json".into())],
                body: replay_state(
                    Path::new(&home),
                    wants_projects.then_some(projects_dir.as_path()),
                )
                .into_bytes(),
            })
        } else {
            agent_commands_rs::handle(&case.request, &ctx)
        };
        let Some(response) = response else {
            failures.push(format!("{}: not answered by Rust", case.name));
            continue;
        };
        let mut problems = Vec::new();
        if response.status != case.status {
            problems.push(format!(
                "status: expected {}, got {}",
                case.status, response.status
            ));
        }
        for (key, expected) in &case.headers {
            let actual = response
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v.as_str());
            match actual {
                None => problems.push(format!("header {key}: missing, expected {expected}")),
                Some(actual) => {
                    let (e, a) = (normalize(&patterns, expected), normalize(&patterns, actual));
                    if !line_matches(&e, &a) {
                        problems.push(format!("header {key}:\n- {e}\n+ {a}"));
                    }
                }
            }
        }
        if let Some(expected) = &case.body {
            let actual = String::from_utf8_lossy(&response.body);
            let homes = Homes::new(&home);
            match (
                parse_recorded_json(expected),
                serde_json::from_str::<Value>(&actual),
            ) {
                (Some(e), Ok(a)) => {
                    TREE_BODIES.fetch_add(1, Ordering::Relaxed);
                    let mut diffs = Vec::new();
                    json_diff(&e, &a, "$", &|s| homes.normalize(&patterns, s), &mut diffs);
                    if !diffs.is_empty() {
                        problems.push(format!("body:\n{}", diffs.join("\n")));
                    }
                }
                _ => {
                    TEXT_BODIES.fetch_add(1, Ordering::Relaxed);
                    let (e, a) = (
                        normalize(&patterns, expected),
                        normalize(&patterns, &actual),
                    );
                    if !text_matches(&e, &a) {
                        problems.push(format!("body:\n- {e}\n+ {a}"));
                    }
                }
            }
        }
        if !problems.is_empty() {
            failures.push(format!("{}:\n{}", case.name, problems.join("\n")));
        }
    }
    let _ = std::fs::remove_dir_all(&home);
    failures
}

#[test]
fn recorded_sidecar_cases_match() {
    let mut groups: Vec<PathBuf> = std::fs::read_dir(crate_dir().join("cases"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    groups.sort();
    let mut failures = Vec::new();
    let mut total = 0;
    for group in &groups {
        // These groups pin the listing order of Linux's tmpfs under /dev/shm; macOS has neither.
        if cfg!(target_os = "macos") && group.join("setup/reverse-disk-order").is_file() {
            eprintln!("skipped on macOS (needs /dev/shm): {}", group.display());
            continue;
        }
        total += load_cases(group).len();
        failures.extend(replay_group(group));
    }
    assert!(
        failures.is_empty(),
        "{} of {total} cases differ:\n{}",
        failures.len(),
        failures.join("\n\n")
    );
    eprintln!(
        "{total}/{total} recorded sidecar cases match ({} bodies compared as JSON trees, {} as text)",
        TREE_BODIES.load(Ordering::Relaxed),
        TEXT_BODIES.load(Ordering::Relaxed)
    );
}

#[test]
fn wildcards_match_as_trycmd_does() {
    assert!(line_matches("a [..] b", "a 1 2 b"));
    assert!(!line_matches("a [..] b", "a 1 2 c"));
    assert!(text_matches("x\n...\nz\n", "x\ny\ny\nz\n"));
    assert!(!text_matches("x\nz\n", "x\ny\nz\n"));
}

fn diff(expected: &str, actual: &str) -> Vec<String> {
    let mut diffs = Vec::new();
    json_diff(
        &parse_recorded_json(expected).unwrap(),
        &serde_json::from_str(actual).unwrap(),
        "$",
        &|s| s.to_owned(),
        &mut diffs,
    );
    diffs
}

#[test]
fn json_bodies_match_as_trees() {
    assert!(diff(r#"{"a":[1,"x"],"b":null}"#, r#"{"a":[1,"x"],"b":null}"#).is_empty());
    // A wildcard is one scalar, of any type, whether the recorder quoted it or not.
    assert!(diff(r#"{"id":"[..]","n":[..]}"#, r#"{"id":"01J","n":3}"#).is_empty());
    assert!(diff(r#"{"id":"[..]"}"#, r#"{"id":false}"#).is_empty());
    assert!(!diff(r#"{"id":"[..]"}"#, r#"{"id":{"a":1}}"#).is_empty());
    assert!(!diff(r#"{"id":"[..]"}"#, r#"{"id":[1]}"#).is_empty());
    // Never a run of items, keys or text.
    assert!(
        !diff(
            r#"{"r":[{"id":"[..]"}]}"#,
            r#"{"r":[{"id":"a"},{"id":"b"}]}"#
        )
        .is_empty()
    );
    assert!(!diff(r#"{"r":[1,2]}"#, r#"{"r":[1]}"#).is_empty());
    assert!(!diff(r#"{"a":"[..]"}"#, r#"{"a":1,"b":2}"#).is_empty());
    assert!(!diff(r#"{"a":1,"b":2}"#, r#"{"a":1}"#).is_empty());
    assert!(!diff(r#"{"p":"/x/[..]/y"}"#, r#"{"p":"/x/a/b/y"}"#).is_empty());
    assert!(!diff(r#"{"a":1,"b":2}"#, r#"{"b":2,"a":1}"#).is_empty());
    assert!(!diff(r#"{"a":1}"#, r#"{"a":"1"}"#).is_empty());
    // A `[..]` inside a string is text of that string.
    assert!(diff(r#"{"s":"a [..] b"}"#, r#"{"s":"a [..] b"}"#).is_empty());
}
