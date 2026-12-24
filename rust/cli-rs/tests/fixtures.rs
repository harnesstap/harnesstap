//! Replays `tests/fixtures/runs.json` (recorded by `make-fixtures.mjs` from the original
//! under `rust/run-sandboxed.sh`): every argv the port answers must give the original's
//! stdout, stderr and exit code byte for byte. The rest must be left to the original.
//! `tests/fixtures/projects.json` adds project folders, HOME files and databases: an answered
//! run must also leave the same files and rows, and one left to the original nothing at all.
//! `tests/fixtures/harness-runs.json` adds the harness actions across states: each run
//! rebuilds the state (files and database rows), and an answered run must also leave the
//! same rows and files. `tests/fixtures/colored-runs.json` adds help and errors under the color
//! settings chalk and commander read: every one must be answered and match, but for the runs
//! where Node warns that `NO_COLOR` is ignored. `tests/fixtures/colored-project-runs.json` does
//! the same for project runs of the actions that print `ui` lines, and the `*-colored-runs.json`
//! files for the runs of `apply`, `init`, `plugin`, `environment`, `resource show`, `delete`
//! and `scope`, `profile`, `marketplace`, `harness`, `status` and `scan`, and
//! `scenario-colored-runs.json` for `help scenario`.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use cli_rs::{Host, Outcome, ProfileNames};
use serde::Deserialize;
use serde_json::{Map, Value, json};

#[derive(Deserialize)]
struct Run {
    args: Vec<String>,
    stdout: String,
    stderr: String,
    code: u8,
}

/// The environment `rust/run-sandboxed.sh` sets (with the update check skipped, as the
/// recorder does), a fresh database and no TTY.
struct Sandbox;

impl Host for Sandbox {
    fn var(&self, name: &str) -> Option<String> {
        let value = match name {
            "HARNESSTAP_TELEMETRY" | "FORCE_COLOR" => "0",
            "NO_COLOR" | "CI" | "HARNESSTAP_NO_INTERACTIVE" | "HARNESSTAP_SKIP_UPDATE_CHECK" => "1",
            "TERM" => "dumb",
            "TZ" => "UTC",
            "HARNESSTAP_CLOUD_URL" => "http://127.0.0.1:9",
            "HARNESSTAP_MCP_REGISTRY_URL" => "http://127.0.0.1:9",
            // run-sandboxed.sh: a clone of github.com goes to a proxy nothing listens on.
            "HTTP_PROXY" | "HTTPS_PROXY" | "http_proxy" | "https_proxy" => "http://127.0.0.1:9",
            // Without it `cloud_rs::get_json` would send the runs on other base URLs.
            "NODE_USE_ENV_PROXY" => "1",
            // The recordings ran without gh; an installed gh keeps its state out of HOME.
            "XDG_STATE_HOME" => "/tmp/ht-cli-rs-sandbox/state",
            // Never the real home: the runs that reach a database (`resource list` with a
            // bad type opens it before the error, as the original does) make it here.
            "HOME" => "/tmp/ht-cli-rs-sandbox",
            _ => return None,
        };
        Some(value.to_string())
    }
    fn stdout_is_tty(&self) -> bool {
        false
    }
    fn stderr_is_tty(&self) -> bool {
        false
    }
    fn profile_names(&mut self) -> ProfileNames {
        ProfileNames::Names(Vec::new())
    }
    fn telemetry_prologue(&mut self, _: &[String]) {}
}

/// A recording without what only Node prints: its warning that `NO_COLOR` is ignored, and the
/// stack `--verbose` adds under an error.
fn recorded(json: &str) -> String {
    static NODE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"\(node:[^)]*\) Warning: The 'NO_COLOR' env is ignored due to the 'FORCE_COLOR' env being set\.\\n\(Use `node --trace-warnings \.\.\.` to show where the warning was created\)\\n|\\n    at (?:[^\x22\\]|\\[^n])*",
        )
        .unwrap()
    });
    NODE.replace_all(json, "").into_owned()
}

fn package_version() -> String {
    let manifest: serde_json::Value =
        serde_json::from_str(include_str!("../../../package.json")).expect("package.json");
    manifest["version"].as_str().expect("version").to_string()
}

#[test]
fn answers_match_the_original() {
    let runs: Vec<Run> =
        serde_json::from_str(&recorded(include_str!("fixtures/runs.json"))).expect("fixtures/runs.json");
    let version = package_version();
    let mut answered = 0;
    let mut failures = Vec::new();
    for run in &runs {
        // Each recorded run had a fresh HOME; `plugin create` and `profile create` write.
        let _ = std::fs::remove_dir_all("/tmp/ht-cli-rs-sandbox");
        match cli_rs::run(&mut Sandbox, "dist/bin.js", &run.args, &version) {
            Outcome::Original => {}
            // The recorder skips the update check, so an action adds nothing after it.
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
            } => {
                answered += 1;
                if (stdout.as_str(), stderr.as_str(), code)
                    != (run.stdout.as_str(), run.stderr.as_str(), run.code)
                {
                    failures.push(format!(
                        "{:?}\n  want ({}) {:?} {:?}\n  got  ({code}) {stdout:?} {stderr:?}",
                        run.args, run.code, run.stdout, run.stderr
                    ));
                }
            }
        }
    }
    eprintln!("{answered} of {} runs answered", runs.len());
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // Fewer answers than this means a regression in what the port covers.
    assert!(
        answered * 10 >= runs.len() * 8,
        "only {answered} of {} answered",
        runs.len()
    );
}

/// A run of `tests/fixtures/colored-runs.json`: the sandbox with `env` changed (null unsets)
/// and `tty` the stream that is a terminal (stdin too, under `script`).
#[derive(Deserialize)]
struct ColoredRun {
    args: Vec<String>,
    env: Map<String, Value>,
    #[serde(default)]
    tty: Option<String>,
    stdout: String,
    stderr: String,
    code: u8,
}

impl Host for &ColoredRun {
    fn var(&self, name: &str) -> Option<String> {
        match self.env.get(name) {
            Some(v) => v.as_str().map(str::to_string),
            None => Sandbox.var(name),
        }
    }
    fn stdout_is_tty(&self) -> bool {
        self.tty.as_deref() == Some("stdout")
    }
    fn stdout_columns(&self) -> Option<u32> {
        Some(100)
    }
    fn stderr_is_tty(&self) -> bool {
        self.tty.as_deref() == Some("stderr")
    }
    fn stdin_is_tty(&self) -> bool {
        self.tty.is_some()
    }
    fn profile_names(&mut self) -> ProfileNames {
        ProfileNames::Names(Vec::new())
    }
    fn telemetry_prologue(&mut self, _: &[String]) {}
}

#[test]
fn colored_help_matches_the_original() {
    let runs: Vec<ColoredRun> = serde_json::from_str(&recorded(include_str!("fixtures/colored-runs.json")))
        .expect("fixtures/colored-runs.json");
    let version = package_version();
    let mut answered = 0;
    let mut failures = Vec::new();
    for run in &runs {
        let mut host = run;
        match cli_rs::run(&mut host, "dist/bin.js", &run.args, &version) {
            // Only Node's warning that NO_COLOR is ignored (it prints its pid) is handed back,
            // with an empty NO_COLOR too: Node 22 warns for it, Node 24 does not.
            Outcome::Original => {
                let empty = run.env.get("NO_COLOR").and_then(Value::as_str) == Some("");
                if !empty && !run.stderr.contains("'NO_COLOR' env is ignored") {
                    failures.push(format!("{:?} {:?} handed back", run.args, run.env));
                }
            }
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
            } => {
                answered += 1;
                if (stdout.as_str(), stderr.as_str(), code)
                    != (run.stdout.as_str(), run.stderr.as_str(), run.code)
                {
                    failures.push(format!(
                        "{:?} {:?} {:?}\n  want ({}) {:?} {:?}\n  got  ({code}) {stdout:?} {stderr:?}",
                        run.args, run.env, run.tty, run.code, run.stdout, run.stderr
                    ));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_eq!(answered, 468, "of {}", runs.len());
}

#[test]
fn answers_run_the_prologue_after_root_help() {
    #[derive(Default)]
    struct Tty {
        prologues: usize,
    }
    impl Host for Tty {
        fn var(&self, name: &str) -> Option<String> {
            (name == "FORCE_COLOR").then(|| "3".to_string())
        }
        fn stdout_is_tty(&self) -> bool {
            true
        }
        fn stdout_columns(&self) -> Option<u32> {
            Some(100)
        }
        fn stderr_is_tty(&self) -> bool {
            true
        }
        fn profile_names(&mut self) -> ProfileNames {
            ProfileNames::Unknown
        }
        fn telemetry_prologue(&mut self, _: &[String]) {
            self.prologues += 1;
        }
    }
    let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let mut host = Tty::default();
    // Root help comes before the prologue in the original.
    assert!(matches!(
        cli_rs::run(&mut host, "ht", &args(&["--help"]), "1"),
        Outcome::Answer { code: 0, ref stdout, .. } if stdout.contains("\x1b[1mht\x1b[22m")
    ));
    assert_eq!(host.prologues, 0);
    // An unknown first word needs the profile names, which this host cannot give: the
    // original runs, and a fallback never runs the prologue.
    assert_eq!(
        cli_rs::run(&mut host, "ht", &args(&["frobnicate"]), "1"),
        Outcome::Original
    );
    assert_eq!(host.prologues, 0);
    // Help and errors on a command come after it.
    assert!(matches!(
        cli_rs::run(&mut host, "ht", &args(&["plugin", "--help"]), "1"),
        Outcome::Answer { code: 0, .. }
    ));
    assert!(matches!(
        cli_rs::run(&mut host, "ht", &args(&["plugin", "--bogus"]), "1"),
        Outcome::Answer { code: 1, .. }
    ));
    assert_eq!(host.prologues, 2);
    assert!(matches!(
        cli_rs::run(&mut host, "ht", &args(&["uninstall"]), "1"),
        Outcome::Answer { code: 1, .. }
    ));
    assert_eq!(host.prologues, 2);
}

/// A run of `tests/fixtures/projects.json`: the state it starts from and what it left.
#[derive(Deserialize)]
struct ProjectRun {
    args: Vec<String>,
    #[serde(default)]
    files: Option<Map<String, Value>>,
    #[serde(default)]
    home: Option<Map<String, Value>>,
    /// `true` for the schema, or SQL to run on it.
    #[serde(default)]
    db: Option<Value>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    env: Option<Map<String, Value>>,
    stdout: String,
    stderr: String,
    code: u8,
    changes: Map<String, Value>,
    rows: Option<Value>,
}

/// The sandbox's environment around one project folder and HOME.
struct Project {
    home: String,
    cwd: String,
    env: Map<String, Value>,
    skip_update_check: bool,
}

impl Host for Project {
    fn var(&self, name: &str) -> Option<String> {
        if let Some(v) = self.env.get(name) {
            return v.as_str().map(str::to_string);
        }
        match name {
            "HOME" => Some(self.home.clone()),
            "XDG_CONFIG_HOME" => Some(format!("{}/.config", self.home)),
            "XDG_DATA_HOME" => Some(format!("{}/.local/share", self.home)),
            "XDG_CACHE_HOME" => Some(format!("{}/.cache", self.home)),
            "XDG_STATE_HOME" => Some(format!("{}/.local/state", self.home)),
            "HARNESSTAP_SKIP_UPDATE_CHECK" if !self.skip_update_check => None,
            _ => Sandbox.var(name),
        }
    }
    fn stdout_is_tty(&self) -> bool {
        false
    }
    fn stderr_is_tty(&self) -> bool {
        false
    }
    fn telemetry_prologue(&mut self, _: &[String]) {}
    fn profile_names(&mut self) -> ProfileNames {
        ProfileNames::Unknown
    }
    fn cwd(&self) -> Option<String> {
        Some(self.cwd.clone())
    }
}

fn write_tree(base: &Path, files: &Option<Map<String, Value>>) {
    for (rel, content) in files.iter().flatten() {
        let path = base.join(rel);
        match content.as_str() {
            None => std::fs::create_dir_all(&path).unwrap(),
            Some(text) => {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, text).unwrap();
            }
        }
    }
}

fn is_db_file(name: &str) -> bool {
    ["", "-wal", "-shm", "-journal"]
        .iter()
        .any(|s| name == format!("harnesstap.db{s}"))
}

/// `snapshot` of the recorder: files by path under `tag`, folders as `path/` with no content.
fn snapshot(dir: &Path, tag: &str, out: &mut BTreeMap<String, Option<String>>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = format!("{tag}/{name}");
        let path = entry.path();
        if std::fs::symlink_metadata(&path).unwrap().is_dir() {
            out.insert(format!("{rel}/"), None);
            snapshot(&path, &rel, out);
        } else if !is_db_file(&name) {
            out.insert(rel, Some(std::fs::read_to_string(&path).unwrap()));
        }
    }
}

/// `dumpDb` of the recorder.
fn dump_db(home: &Path) -> Value {
    let path = home.join(".harnesstap/harnesstap.db");
    if !path.exists() {
        return Value::Null;
    }
    let conn =
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let rows = |sql: &str| -> Value {
        let Ok(mut stmt) = conn.prepare(sql) else {
            return Value::Null;
        };
        let n = stmt.column_count();
        let rows: Vec<Value> = stmt
            .query_map([], |row| {
                Ok(Value::Array(
                    (0..n)
                        .map(|i| match row.get_ref(i).unwrap() {
                            rusqlite::types::ValueRef::Text(t) => {
                                Value::String(String::from_utf8_lossy(t).into_owned())
                            }
                            other => Value::String(format!("{other:?}")),
                        })
                        .collect(),
                ))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        Value::Array(rows)
    };
    serde_json::json!({
        "plugins": rows("SELECT name, version, description, tags, origin FROM plugins ORDER BY name, version"),
        "environments": rows("SELECT name, description FROM environments ORDER BY name"),
    })
}

static PROJECT_DIRS: AtomicUsize = AtomicUsize::new(0);

/// Builds the run's starting state, runs the port on it and returns its outcome, the changes on
/// disk (as the recorder words them) and the database rows before and after.
fn run_project(
    run: &ProjectRun,
    skip_update_check: bool,
) -> (Outcome, Map<String, Value>, Value, Value) {
    let n = PROJECT_DIRS.fetch_add(1, Ordering::SeqCst);
    let base = std::env::temp_dir().join(format!("cli-rs-proj-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("project")).unwrap();
    std::fs::create_dir_all(base.join("home")).unwrap();
    let base = base.canonicalize().unwrap();
    let (root, home) = (base.join("project"), base.join("home"));
    write_tree(&root, &run.files);
    write_tree(&home, &run.home);
    let home_s = home.to_string_lossy().into_owned();
    let root_s = root.to_string_lossy().into_owned();
    if let Some(db) = &run.db {
        let env = |name: &str| (name == "HOME").then(|| home_s.clone());
        let opened = db_rs::connection::open(&env).unwrap();
        db_rs::schema::initialize_schema(&opened.conn, Default::default()).unwrap();
        if let Some(sql) = db.as_str() {
            opened
                .conn
                .execute_batch(&sql.replace("[ROOT]", &root_s))
                .unwrap();
        }
    }
    let mut before = BTreeMap::new();
    snapshot(&root, "[ROOT]", &mut before);
    snapshot(&home, "[HOME]", &mut before);
    let rows_before = dump_db(&home);
    let mut host = Project {
        home: home_s.clone(),
        cwd: root
            .join(run.cwd.as_deref().unwrap_or(""))
            .to_string_lossy()
            .trim_end_matches('/')
            .to_string(),
        env: run.env.clone().unwrap_or_default(),
        skip_update_check,
    };
    // `pack` writes `packed_at: new Date().toISOString()` into the bundle's lockfile.
    let iso = regex::Regex::new(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z").unwrap();
    let norm = |s: &str| {
        iso.replace_all(
            &s.replace(&root_s, "[ROOT]").replace(&home_s, "[HOME]"),
            "<ts>",
        )
        .into_owned()
    };
    let outcome = match cli_rs::run(&mut host, "dist/bin.js", &run.args, &package_version()) {
        Outcome::Answer {
            stdout,
            stderr,
            code,
        } => Outcome::Answer {
            stdout: norm(&stdout),
            stderr: norm(&stderr),
            code,
        },
        Outcome::Acted {
            stdout,
            stderr,
            code,
            ..
        } => Outcome::Acted {
            stdout: norm(&stdout),
            stderr: norm(&stderr),
            code,
            // The lengths changed above; the terminal runs check the order.
            order: Vec::new(),
        },
        Outcome::Original => Outcome::Original,
    };
    let mut after = BTreeMap::new();
    snapshot(&root, "[ROOT]", &mut after);
    snapshot(&home, "[HOME]", &mut after);
    let rows_after = dump_db(&home);
    let mut changes = Map::new();
    for key in before.keys().chain(after.keys()) {
        if before.get(key) != after.get(key) {
            let value = match after.get(key) {
                None => Value::String("$deleted".into()),
                Some(None) => Value::Null,
                Some(Some(text)) => Value::String(norm(text)),
            };
            changes.insert(key.clone(), value);
        }
    }
    std::fs::remove_dir_all(&base).unwrap();
    (outcome, changes, rows_before, rows_after)
}

#[test]
fn project_runs_match_the_original() {
    let runs: Vec<ProjectRun> = serde_json::from_str(&recorded(include_str!("fixtures/projects.json")))
        .expect("fixtures/projects.json");
    let mut answered = 0;
    // `pack` under `--verbose` or the root `-v`: answered unless the original prints a stack.
    let mut verbose_pack = 0;
    let mut failures = Vec::new();
    for run in &runs {
        let (outcome, changes, rows_before, rows_after) = run_project(run, true);
        // The ported update notice runs after a Rust answer (ADR-019), so turning the update
        // check on must not change the outcome.
        if run_project(run, false).0 != outcome {
            failures.push(format!("{:?} differs with the update check on", run.args));
        }
        match outcome {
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
            } => {
                answered += 1;
                if run.args.iter().any(|a| a == "pack")
                    && run.args.iter().any(|a| a == "-v" || a == "--verbose")
                {
                    verbose_pack += 1;
                }
                let want_rows = run.rows.clone().unwrap_or(Value::Null);
                if (stdout.as_str(), stderr.as_str(), code)
                    != (run.stdout.as_str(), run.stderr.as_str(), run.code)
                    || changes != run.changes
                    || rows_after != want_rows
                {
                    failures.push(format!(
                        "{:?}\n  want ({}) {:?} {:?} {:?} {want_rows}\n  got  ({code}) {stdout:?} {stderr:?} {changes:?} {rows_after}",
                        run.args, run.code, run.stdout, run.stderr, run.changes
                    ));
                }
            }
            Outcome::Original => {
                if !changes.is_empty() || rows_before != rows_after {
                    failures.push(format!(
                        "{:?} handed back after writing {changes:?}",
                        run.args
                    ));
                }
            }
        }
    }
    eprintln!("{answered} of {} project runs answered", runs.len());
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(
        answered * 10 >= runs.len() * 8,
        "only {answered} of {} answered",
        runs.len()
    );
    assert_eq!(verbose_pack, 11, "pack runs answered under verbose");
}

/// `tests/fixtures/colored-project-runs.json`: project runs of the actions that print `ui` lines
/// or tables (`targets`, `config show`, `resource list`, `harness list`) under the color
/// settings. An answered run must match; a run is handed back only when Node warns that
/// `NO_COLOR` is ignored or the same run with colors off is handed back too.
#[test]
fn colored_project_runs_match_the_original() {
    let runs: Vec<ProjectRun> =
        serde_json::from_str(&recorded(include_str!("fixtures/colored-project-runs.json")))
            .expect("fixtures/colored-project-runs.json");
    let (mut answered, mut colored, mut failures) = (0, 0, Vec::new());
    for run in &runs {
        let (outcome, changes, rows_before, rows_after) = run_project(run, true);
        match outcome {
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
            } => {
                answered += 1;
                colored += usize::from(stdout.contains('\x1b') || stderr.contains('\x1b'));
                let want_rows = run.rows.clone().unwrap_or(Value::Null);
                if (stdout.as_str(), stderr.as_str(), code)
                    != (run.stdout.as_str(), run.stderr.as_str(), run.code)
                    || changes != run.changes
                    || rows_after != want_rows
                {
                    failures.push(format!(
                        "{:?} {:?}\n  want ({}) {:?} {:?}\n  got  ({code}) {stdout:?} {stderr:?}",
                        run.env, run.args, run.code, run.stdout, run.stderr
                    ));
                }
            }
            Outcome::Original => {
                if !changes.is_empty() || rows_before != rows_after {
                    failures.push(format!("{:?} handed back after writing", run.args));
                }
                let env = run.env.as_ref();
                let warns = env.is_some_and(|e| e.get("NO_COLOR") == Some(&json!("1")));
                let plain = ProjectRun {
                    args: run
                        .args
                        .iter()
                        .filter(|a| *a != "--no-color")
                        .cloned()
                        .collect(),
                    env: None,
                    files: run.files.clone(),
                    home: run.home.clone(),
                    db: run.db.clone(),
                    cwd: run.cwd.clone(),
                    stdout: String::new(),
                    stderr: String::new(),
                    code: 0,
                    changes: Map::new(),
                    rows: None,
                };
                if !warns && run_project(&plain, true).0 != Outcome::Original {
                    failures.push(format!("{:?} {:?} handed back", run.env, run.args));
                }
            }
        }
    }
    eprintln!(
        "{answered} of {} colored project runs answered, {colored} in color",
        runs.len()
    );
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_eq!((answered, colored), (1538, 275), "of {}", runs.len());
}

#[derive(Clone, Deserialize)]
struct HarnessRun {
    state: String,
    args: Vec<String>,
    /// Changes to the sandbox's environment (null unsets).
    #[serde(default)]
    env: Map<String, Value>,
    before: Value,
    stdout: String,
    stderr: String,
    code: u8,
    after: Value,
}

/// The sandbox in a HOME of its own, run from `HOME/proj`.
struct InHome {
    home: String,
    cwd: String,
}

impl Host for InHome {
    fn var(&self, name: &str) -> Option<String> {
        if name == "HOME" {
            return Some(self.home.clone());
        }
        Sandbox.var(name)
    }
    fn stdout_is_tty(&self) -> bool {
        false
    }
    fn stderr_is_tty(&self) -> bool {
        false
    }
    fn stdin_is_tty(&self) -> bool {
        false
    }
    fn cwd(&self) -> Option<String> {
        Some(self.cwd.clone())
    }
    fn profile_names(&mut self) -> ProfileNames {
        ProfileNames::Names(Vec::new())
    }
    fn telemetry_prologue(&mut self, _: &[String]) {}
}

fn real(path: &str) -> String {
    std::fs::canonicalize(path)
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

/// The parent process of the runs that name a session's folder after it.
const PARENT_ID: u32 = 4242;

/// The recorder's normalization: `$HOME`, then (`all`) `<ts>`, `<id>` and `<ppid>`.
fn norm(text: &str, home: &str, all: bool) -> String {
    let text = text.replace(&real(home), "$HOME").replace(home, "$HOME");
    if !all {
        return text;
    }
    let text = text.replace(&format!("/sessions/{PARENT_ID}/"), "/sessions/<ppid>/");
    let ts = regex::Regex::new(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z").unwrap();
    let id = regex::Regex::new(r"\b[0-9A-HJKMNP-TV-Z]{26}\b").unwrap();
    let text = ts.replace_all(&text, "<ts>");
    id.replace_all(&text, "<id>").into_owned()
}

fn db_env(home: &str) -> impl Fn(&str) -> Option<String> + '_ {
    move |name: &str| (name == "HOME").then(|| home.to_string())
}

fn sql_value(v: &Value) -> rusqlite::types::Value {
    use rusqlite::types::Value as V;
    match v {
        Value::Null => V::Null,
        Value::Number(n) => n
            .as_i64()
            .map_or_else(|| V::Real(n.as_f64().unwrap()), V::Integer),
        Value::String(s) => V::Text(s.clone()),
        other => {
            let hex = other["$blob"].as_str().unwrap();
            V::Blob(
                (0..hex.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                    .collect(),
            )
        }
    }
}

/// The bytes of a recorded `{"$hex": ...}` file.
fn from_hex(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

/// Writes the recorded files and database rows (`$HOME` read as `home`'s real path).
fn rebuild(home: &str, before: &Value) {
    let text = before.to_string().replace("$HOME", &real(home));
    let before: Value = serde_json::from_str(&text).unwrap();
    for (path, content) in before["files"].as_object().unwrap() {
        let full = format!("{home}/{path}");
        match content {
            Value::Bool(true) => std::fs::create_dir_all(&full).unwrap(),
            Value::String(s) if s != "<db>" => std::fs::write(&full, s).unwrap(),
            Value::Object(o) => match o.get("$hex").and_then(Value::as_str) {
                Some(hex) => std::fs::write(&full, from_hex(hex)).unwrap(),
                None => std::os::unix::fs::symlink(o["$link"].as_str().unwrap(), &full).unwrap(),
            },
            _ => {}
        }
    }
    // Dated in order, as the last write wins a sync's conflict.
    for (n, (path, content)) in before["files"].as_object().unwrap().iter().enumerate() {
        if content.as_str().is_some_and(|c| c != "<db>") {
            let at =
                std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + n as u64);
            let file = std::fs::File::options()
                .append(true)
                .open(format!("{home}/{path}"));
            file.unwrap().set_modified(at).unwrap();
        }
    }
    let tables = before["tables"].as_object().unwrap();
    if tables.is_empty() {
        return;
    }
    let env = db_env(home);
    let db = db_rs::connection::open(&env).unwrap();
    db_rs::schema::initialize_schema(&db.conn, Default::default()).unwrap();
    db.conn.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
    for (table, rows) in tables {
        db.conn
            .execute(&format!("DELETE FROM \"{table}\""), [])
            .unwrap();
        for row in rows.as_array().unwrap() {
            let row = row.as_object().unwrap();
            let columns: Vec<String> = row.keys().map(|k| format!("\"{k}\"")).collect();
            let marks = vec!["?"; row.len()].join(", ");
            let values: Vec<_> = row.values().map(sql_value).collect();
            db.conn
                .execute(
                    &format!(
                        "INSERT INTO \"{table}\" ({}) VALUES ({marks})",
                        columns.join(", ")
                    ),
                    rusqlite::params_from_iter(values),
                )
                .unwrap();
        }
    }
}

/// The files under `home` and every non-empty table, like the recorder's `snapshot`,
/// with rows (and the recorded ones) sorted the same way.
fn harness_snapshot(home: &str) -> Value {
    fn walk(dir: &std::path::Path, rel: &str, files: &mut serde_json::Map<String, Value>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name().to_string_lossy().into_owned();
            let path = format!("{rel}{name}");
            if e.file_type().unwrap().is_symlink() {
                let target = std::fs::read_link(e.path()).unwrap();
                files.insert(path, json!({ "$link": target.to_string_lossy() }));
            } else if e.path().is_dir() {
                files.insert(format!("{path}/"), Value::Bool(true));
                walk(&e.path(), &format!("{path}/"), files);
            } else if [".db", ".db-wal", ".db-shm", ".db-journal"]
                .iter()
                .any(|x| name.ends_with(x))
            {
                files.insert(path, json!("<db>"));
            } else if let Some(members) = std::fs::read(e.path())
                .unwrap()
                .starts_with(&[0x1f, 0x8b])
                .then(|| untar(&e.path()))
                .flatten()
            {
                files.insert(path, json!({ "$tar": members }));
            } else {
                let bytes = std::fs::read(e.path()).unwrap();
                let content = match String::from_utf8(bytes) {
                    Ok(text) => json!(text),
                    Err(e) => {
                        json!({ "$hex": e.as_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>() })
                    }
                };
                files.insert(path, content);
            }
        }
    }
    /// The members of a gzipped tar (`untar` in `make-cluster-fixtures.mjs`), or `None` when `tar`
    /// cannot read it.
    fn untar(file: &std::path::Path) -> Option<serde_json::Map<String, Value>> {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("ht-untar-rs-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ok = std::process::Command::new("tar")
            .arg("-xzf")
            .arg(file)
            .arg("-C")
            .arg(&dir)
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        let mut members = serde_json::Map::new();
        if ok {
            walk(&dir, "", &mut members);
        }
        std::fs::remove_dir_all(&dir).unwrap();
        ok.then_some(members)
    }
    let mut files = serde_json::Map::new();
    walk(std::path::Path::new(home), "", &mut files);
    let mut tables = serde_json::Map::new();
    let db_path = format!("{home}/.harnesstap/harnesstap.db");
    if std::path::Path::new(&db_path).exists() {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let mut names = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
            .unwrap();
        let names: Vec<String> = names
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        for name in names {
            let mut stmt = conn.prepare(&format!("SELECT * FROM \"{name}\"")).unwrap();
            let columns: Vec<String> = stmt.column_names().iter().map(|c| c.to_string()).collect();
            let rows: Vec<Value> = stmt
                .query_map([], |r| {
                    let mut row = serde_json::Map::new();
                    for (i, c) in columns.iter().enumerate() {
                        use rusqlite::types::ValueRef as V;
                        let v = match r.get_ref(i)? {
                            V::Null => Value::Null,
                            V::Integer(n) => json!(n),
                            V::Real(f) if f.fract() == 0.0 => json!(f as i64),
                            V::Real(f) => json!(f),
                            V::Text(t) => json!(String::from_utf8_lossy(t)),
                            V::Blob(b) => json!({ "$blob": b.iter().map(|x| format!("{x:02x}")).collect::<String>() }),
                        };
                        row.insert(c.clone(), v);
                    }
                    Ok(Value::Object(row))
                })
                .unwrap()
                .map(Result::unwrap)
                .collect();
            if !rows.is_empty() {
                tables.insert(name, Value::Array(rows));
            }
        }
    }
    let text = json!({ "files": files, "tables": tables }).to_string();
    sorted(serde_json::from_str(&norm(&text, home, true)).unwrap())
}

fn sorted(mut snapshot: Value) -> Value {
    if let Some(tables) = snapshot["tables"].as_object_mut() {
        for rows in tables.values_mut() {
            if let Some(rows) = rows.as_array_mut() {
                rows.sort_by_key(|r| r.to_string());
            }
        }
    }
    snapshot
}

#[test]
fn harness_runs_match_the_original() {
    let runs: Vec<HarnessRun> = serde_json::from_str(&recorded(include_str!("fixtures/harness-runs.json")))
        .expect("fixtures/harness-runs.json");
    let version = package_version();
    let base = "/tmp/ht-cli-harness-rs";
    let _ = std::fs::remove_dir_all(base);
    let (mut answered, mut failures) = (0, Vec::new());
    for (i, run) in runs.iter().enumerate() {
        let home = format!("{base}/{i}");
        std::fs::create_dir_all(format!("{home}/proj")).unwrap();
        rebuild(&home, &run.before);
        let mut host = InHome {
            cwd: real(&format!("{home}/proj")),
            home: home.clone(),
        };
        // An action answers with `Acted` (the update notice runs after it).
        if let Outcome::Answer {
            stdout,
            stderr,
            code,
        }
        | Outcome::Acted {
            stdout,
            stderr,
            code,
            ..
        } = cli_rs::run(&mut host, "dist/bin.js", &run.args, &version)
        {
            answered += 1;
            let got = (norm(&stdout, &home, true), norm(&stderr, &home, true), code);
            if got != (run.stdout.clone(), run.stderr.clone(), run.code) {
                failures.push(format!(
                    "[{}] {:?}\n  want ({}) {:?} {:?}\n  got  ({}) {:?} {:?}",
                    run.state, run.args, run.code, run.stdout, run.stderr, got.2, got.0, got.1
                ));
            }
            let after = harness_snapshot(&home);
            let want = sorted(run.after.clone());
            if after != want {
                failures.push(format!(
                    "[{}] {:?} state\n  want {want}\n  got  {after}",
                    run.state, run.args
                ));
            }
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
    let _ = std::fs::remove_dir_all(base);
    eprintln!("{answered} of {} harness runs answered", runs.len());
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_eq!(answered, runs.len());
}

/// The content hashes of plugin imports: their metadata carries `imported_at`, so the hash (and
/// the blob it names) changes with the clock.
/// Each is named by its row (`<import:type/namespace/name>`).
fn import_hashes(snapshot: &Value) -> Vec<(String, String)> {
    snapshot["tables"]["resources"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| {
            r["metadata"]
                .as_str()
                .is_some_and(|m| m.contains("\"imported_at\""))
        })
        .filter_map(|r| {
            let hex = r["content_hash"].as_str()?.strip_prefix("sha256:")?;
            let field = |k: &str| r[k].as_str().unwrap_or("").to_owned();
            let name = format!(
                "<import:{}/{}/{}>",
                field("type"),
                field("namespace"),
                field("name")
            );
            Some((hex.to_owned(), name))
        })
        .collect()
}

/// `text` with those hashes (and their blob paths) masked.
fn mask_hashes(text: &str, hashes: &[(String, String)]) -> String {
    hashes.iter().fold(text.to_owned(), |t, (hex, name)| {
        t.replace(&format!("{}/{hex}", &hex[..2]), name)
            .replace(hex.as_str(), name)
    })
}

/// A snapshot with its import hashes masked, without the blob folders they name.
fn mask_imports(snapshot: Value) -> Value {
    let hashes = import_hashes(&snapshot);
    let mut masked: Value =
        serde_json::from_str(&mask_hashes(&snapshot.to_string(), &hashes)).unwrap();
    if let Some(files) = masked["files"].as_object_mut() {
        files.retain(|k, _| {
            !(k.starts_with(".harnesstap/blobs/sha256/")
                && k.len() == ".harnesstap/blobs/sha256/00/".len())
        });
    }
    sorted(masked)
}

/// `tests/fixtures/scan-runs.json` (`make-scan-fixtures.mjs`): `scan` over project trees and
/// plugin sources on a fresh library, a scanned one, one with conflicting edits and one whose
/// project row moved. An answered run must print and leave what the original did; a run handed
/// back must leave every file and row as it found them.
#[test]
fn scan_runs_match_the_original() {
    let runs: Vec<HarnessRun> = serde_json::from_str(&recorded(include_str!("fixtures/scan-runs.json")))
        .expect("fixtures/scan-runs.json");
    let version = package_version();
    let base = "/tmp/ht-cli-scan-rs";
    let _ = std::fs::remove_dir_all(base);
    let (mut answered, mut failures) = (0, Vec::new());
    for (i, run) in runs.iter().enumerate() {
        let home = format!("{base}/{i}");
        std::fs::create_dir_all(format!("{home}/proj")).unwrap();
        rebuild(&home, &run.before);
        let before = harness_snapshot(&home);
        let mut host = InHome {
            cwd: real(&format!("{home}/proj")),
            home: home.clone(),
        };
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &version);
        let after = harness_snapshot(&home);
        match outcome {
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
            } => {
                answered += 1;
                let (mine, theirs) = (import_hashes(&after), import_hashes(&run.after));
                let got = (
                    mask_hashes(&norm(&stdout, &home, true), &mine),
                    norm(&stderr, &home, true),
                    code,
                );
                let want_out = mask_hashes(&run.stdout, &theirs);
                if got != (want_out.clone(), run.stderr.clone(), run.code) {
                    failures.push(format!(
                        "[{}] {:?}\n  want ({}) {:?} {:?}\n  got  ({}) {:?} {:?}",
                        run.state, run.args, run.code, want_out, run.stderr, got.2, got.0, got.1
                    ));
                }
                let (after, want) = (mask_imports(after), mask_imports(run.after.clone()));
                if after != want {
                    failures.push(format!(
                        "[{}] {:?} state\n  want {want}\n  got  {after}",
                        run.state, run.args
                    ));
                }
            }
            Outcome::Original => {
                if after != before {
                    failures.push(format!(
                        "[{}] {:?} handed back after writing\n  before {before}\n  after  {after}",
                        run.state, run.args
                    ));
                }
            }
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
    let _ = std::fs::remove_dir_all(base);
    eprintln!("{answered} of {} scan runs answered", runs.len());
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // Handed back: the Goose plugin CHECK failure, the broken manifest
    // and `--global` installs. Any other hand-back is a regression in what the port covers.
    assert_eq!(answered, 408);
}

/// The sandbox with colors forced on (chalk's FORCE_COLOR).
struct Colored(InHome);
impl Host for Colored {
    fn var(&self, name: &str) -> Option<String> {
        match name {
            "FORCE_COLOR" => Some("1".into()),
            "NO_COLOR" => None,
            _ => self.0.var(name),
        }
    }
    fn stdout_is_tty(&self) -> bool {
        false
    }
    fn stderr_is_tty(&self) -> bool {
        false
    }
    fn stdin_is_tty(&self) -> bool {
        false
    }
    fn cwd(&self) -> Option<String> {
        self.0.cwd()
    }
    fn profile_names(&mut self) -> ProfileNames {
        ProfileNames::Names(Vec::new())
    }
    fn telemetry_prologue(&mut self, _: &[String]) {}
}

/// A colored terminal: no NO_COLOR, no FORCE_COLOR, a real TERM, stdout and stderr TTYs (stdin
/// is not one, so no prompt is in the way). Rust does not color it yet.
struct ColoredTerminal(InHome);
impl Host for ColoredTerminal {
    fn var(&self, name: &str) -> Option<String> {
        match name {
            "NO_COLOR" | "FORCE_COLOR" => None,
            "TERM" => Some("xterm-256color".into()),
            _ => self.0.var(name),
        }
    }
    fn stdout_is_tty(&self) -> bool {
        true
    }
    fn stdout_columns(&self) -> Option<u32> {
        Some(100)
    }
    fn stderr_is_tty(&self) -> bool {
        true
    }
    fn stdin_is_tty(&self) -> bool {
        false
    }
    fn cwd(&self) -> Option<String> {
        self.0.cwd()
    }
    fn profile_names(&mut self) -> ProfileNames {
        ProfileNames::Names(Vec::new())
    }
    fn telemetry_prologue(&mut self, _: &[String]) {}
}

/// Runs each `(run, answered)` on a [`ColoredTerminal`] in a HOME of its own under `base`: it
/// must be answered or handed back as given, and a run handed back must leave the HOME as it
/// found it.
fn on_a_colored_terminal(cases: &[(&HarnessRun, bool)], base: &str) {
    let _ = std::fs::remove_dir_all(base);
    for (i, (run, answered)) in cases.iter().enumerate() {
        let home = format!("{base}/{i}");
        std::fs::create_dir_all(format!("{home}/proj")).unwrap();
        rebuild(&home, &run.before);
        let before = harness_snapshot(&home);
        let mut host = ColoredTerminal(InHome {
            cwd: real(&format!("{home}/proj")),
            home: home.clone(),
        });
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &package_version());
        assert_eq!(
            !matches!(outcome, Outcome::Original),
            *answered,
            "[{}] {:?}",
            run.state,
            run.args
        );
        if !answered {
            assert_eq!(harness_snapshot(&home), before, "{:?} wrote", run.args);
        }
    }
    let _ = std::fs::remove_dir_all(base);
}

/// On a colored terminal every `scan` is answered.
#[test]
fn colored_scans_on_a_terminal_are_answered() {
    let runs: Vec<HarnessRun> = serde_json::from_str(&recorded(include_str!("fixtures/scan-runs.json")))
        .expect("fixtures/scan-runs.json");
    let find = |state: &str, args: &[&str]| {
        runs.iter()
            .find(|r| r.state == state && r.args == args)
            .unwrap()
    };
    on_a_colored_terminal(
        &[
            (find("claude/fresh", &["scan"]), true),
            (
                find(
                    "codexPlugin/fresh",
                    &["scan", "--global", "--dry-run", "--format", "json"],
                ),
                true,
            ),
            (
                find("codexPlugin/fresh", &["scan", "--format", "json"]),
                true,
            ),
        ],
        "/tmp/ht-cli-scan-color-rs",
    );
}

/// On a colored terminal `harness set`, `project set`, `status` and `project status` answer.
#[test]
fn colored_harness_on_a_terminal_is_answered() {
    let runs: Vec<HarnessRun> = serde_json::from_str(&recorded(include_str!("fixtures/harness-runs.json")))
        .expect("fixtures/harness-runs.json");
    let find = |state: &str, args: &[&str]| {
        runs.iter()
            .find(|r| r.state == state && r.args == args)
            .unwrap()
    };
    on_a_colored_terminal(
        &[
            (
                find(
                    "fresh",
                    &["harness", "set", "--harnesses", "codex,claude-code,codex"],
                ),
                true,
            ),
            (
                find(
                    "set",
                    &["harness", "project", "set", "--harnesses", "cursor"],
                ),
                true,
            ),
            (find("fresh", &["harness", "status"]), true),
            (find("project", &["harness", "project", "status"]), true),
            (
                find("set", &["harness", "status", "--format", "json"]),
                true,
            ),
        ],
        "/tmp/ht-cli-harness-color-rs",
    );
}

/// A status JSON output with the hashes of plugin imports masked: their metadata carries
/// `imported_at`, so the hash changes with the clock.
fn mask_import_status_hashes(stdout: &str) -> String {
    let Ok(mut value) = serde_json::from_str::<Value>(stdout) else {
        return stdout.to_owned();
    };
    if let Some(resources) = value
        .pointer_mut("/project_resources/on_disk/resources")
        .and_then(Value::as_array_mut)
    {
        for r in resources {
            if r["metadata"].to_string().contains("imported_at") {
                r["content_hash"] = json!("<hash>");
            }
        }
    }
    value.to_string()
}

/// `tests/fixtures/status-runs.json` (`make-status-fixtures.mjs`): `status` over project trees,
/// plugin sources (one the port holds), a git origin and a lockfile, with no database, an empty one, an import with
/// no project (fresh, edited or with files removed), a linked project, a pending update and an
/// active profile or environment. An answered run must print what the original did and leave
/// what it left (`after` is `null` when it changed nothing); a run handed back must leave every
/// file and row as it found them.
#[test]
fn status_runs_match_the_original() {
    let runs: Vec<HarnessRun> = serde_json::from_str(&recorded(include_str!("fixtures/status-runs.json")))
        .expect("fixtures/status-runs.json");
    let version = package_version();
    let base = "/tmp/ht-cli-status-rs";
    let _ = std::fs::remove_dir_all(base);
    let (mut answered, mut failures) = (0, Vec::new());
    for (i, run) in runs.iter().enumerate() {
        let home = format!("{base}/{i}");
        std::fs::create_dir_all(format!("{home}/proj")).unwrap();
        rebuild(&home, &run.before);
        let before = harness_snapshot(&home);
        let mut host = InHome {
            cwd: real(&format!("{home}/proj")),
            home: home.clone(),
        };
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &version);
        let after = harness_snapshot(&home);
        match outcome {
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
            } => {
                answered += 1;
                let got = (
                    mask_import_status_hashes(&norm(&stdout, &home, true)),
                    norm(&stderr, &home, true),
                    code,
                );
                let want = (
                    mask_import_status_hashes(&run.stdout),
                    run.stderr.clone(),
                    run.code,
                );
                if got != want {
                    failures.push(format!(
                        "[{}] {:?}\n  want ({}) {:?} {:?}\n  got  ({}) {:?} {:?}",
                        run.state, run.args, want.2, want.0, want.1, got.2, got.0, got.1
                    ));
                }
                let left = if run.after.is_null() {
                    before
                } else {
                    sorted(run.after.clone())
                };
                if after != left {
                    failures.push(format!(
                        "[{}] {:?} state\n  want {left}\n  got  {after}",
                        run.state, run.args
                    ));
                }
            }
            Outcome::Original => {
                if after != before {
                    failures.push(format!(
                        "[{}] {:?} handed back after writing\n  before {before}\n  after  {after}",
                        run.state, run.args
                    ));
                }
            }
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
    let _ = std::fs::remove_dir_all(base);
    eprintln!("{answered} of {} status runs answered", runs.len());
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // Handed back: a held plugin scan. Any other hand-back is a regression in what the port covers.
    assert_eq!(answered, 329);
}

/// On a colored terminal `status` is answered.
#[test]
fn colored_status_on_a_terminal_is_answered() {
    let runs: Vec<HarnessRun> = serde_json::from_str(&recorded(include_str!("fixtures/status-runs.json")))
        .expect("fixtures/status-runs.json");
    let find = |state: &str, args: &[&str]| {
        runs.iter()
            .find(|r| r.state == state && r.args == args)
            .unwrap()
    };
    on_a_colored_terminal(
        &[
            (find("claude/fresh", &["status"]), true),
            (find("claude/fresh", &["status", "--check"]), true),
            (find("claude/fresh", &["status", "--format", "json"]), true),
        ],
        "/tmp/ht-cli-status-color-rs",
    );
}

/// `tests/fixtures/resource-runs.json` (`make-resource-fixtures.mjs`): `resource show`,
/// `delete`, `scope` and `sync` with no database, an empty one and a library with files,
/// plugins and attachments. An answered run must print and leave what the original did; a run
/// handed back must leave every file and row as it found them.
#[test]
fn resource_runs_match_the_original() {
    let runs: Vec<HarnessRun> = serde_json::from_str(&recorded(include_str!("fixtures/resource-runs.json")))
        .expect("fixtures/resource-runs.json");
    let version = package_version();
    let base = "/tmp/ht-cli-resource-rs";
    let _ = std::fs::remove_dir_all(base);
    let (mut handed_back, mut failures) = (Vec::new(), Vec::new());
    for (i, run) in runs.iter().enumerate() {
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        // The real path: `show` shortens paths under HOME, which the recorded rows hold real.
        let home = real(&format!("{base}/{i}"));
        rebuild(&home, &run.before);
        let before = harness_snapshot(&home);
        let mut host = InHome {
            cwd: real(&format!("{home}/proj")),
            home: home.clone(),
        };
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &version);
        let after = harness_snapshot(&home);
        match outcome {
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
            } => {
                let got = (norm(&stdout, &home, true), norm(&stderr, &home, true), code);
                if got != (run.stdout.clone(), run.stderr.clone(), run.code) {
                    failures.push(format!(
                        "[{}] {:?}\n  want ({}) {:?} {:?}\n  got  ({}) {:?} {:?}",
                        run.state, run.args, run.code, run.stdout, run.stderr, got.2, got.0, got.1
                    ));
                }
                let want = sorted(run.after.clone());
                if after != want {
                    failures.push(format!(
                        "[{}] {:?} state\n  want {want}\n  got  {after}",
                        run.state, run.args
                    ));
                }
            }
            Outcome::Original => {
                handed_back.push(format!("[{}] {}", run.state, run.args.join(" ")));
                if after != before {
                    failures.push(format!(
                        "[{}] {:?} handed back after writing",
                        run.state, run.args
                    ));
                }
            }
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
    let _ = std::fs::remove_dir_all(base);
    eprintln!("handed back:\n  {}", handed_back.join("\n  "));
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // Plugins shown for humans, `null` metadata, a timestamp not in `toISOString`'s form, and
    // `sync`.
    assert_eq!(
        handed_back,
        [
            "[lib] resource show toolkit",
            "[lib] resource show nullmeta",
            "[lib] resource show baddate",
            "[lib] resource sync --dry-run",
        ]
    );
}

/// On a colored terminal, where Rust does not color, a human answer that writes (and a JSON one
/// with a deprecated selector notice) hands back before writing; a plain JSON one answers.
#[test]
fn colored_resource_writes_on_a_terminal_are_answered() {
    // A colored terminal: no NO_COLOR, no FORCE_COLOR, a real TERM.
    struct ColoredTty(InHome);
    impl Host for ColoredTty {
        fn var(&self, name: &str) -> Option<String> {
            match name {
                "NO_COLOR" | "FORCE_COLOR" => None,
                "TERM" => Some("xterm-256color".into()),
                _ => self.0.var(name),
            }
        }
        fn stdout_is_tty(&self) -> bool {
            true
        }
        fn stdout_columns(&self) -> Option<u32> {
            Some(100)
        }
        fn stderr_is_tty(&self) -> bool {
            true
        }
        fn stdin_is_tty(&self) -> bool {
            false
        }
        fn cwd(&self) -> Option<String> {
            self.0.cwd()
        }
        fn profile_names(&mut self) -> ProfileNames {
            ProfileNames::Names(Vec::new())
        }
        fn telemetry_prologue(&mut self, _: &[String]) {}
    }
    let runs: Vec<HarnessRun> = serde_json::from_str(&recorded(include_str!("fixtures/resource-runs.json")))
        .expect("fixtures/resource-runs.json");
    let find = |args: &[&str]| {
        runs.iter()
            .find(|r| r.state == "lib" && r.args == args)
            .unwrap()
    };
    let base = "/tmp/ht-cli-resource-color-rs";
    let _ = std::fs::remove_dir_all(base);
    let cases = [
        (find(&["resource", "delete", "lint"]), true),
        (
            find(&["resource", "scope", "deploy", "--add", "cursor"]),
            true,
        ),
        // The deprecation notice is themed for a write, even after JSON.
        (
            find(&[
                "resource",
                "scope",
                "plugin_pin:toolkit@market-a",
                "--add",
                "codex",
                "--format",
                "json",
            ]),
            true,
        ),
        (
            find(&[
                "resource",
                "scope",
                "deploy",
                "--add",
                "gemini-cli",
                "--format",
                "json",
            ]),
            true,
        ),
    ];
    for (i, (run, answered)) in cases.into_iter().enumerate() {
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        let home = real(&format!("{base}/{i}"));
        rebuild(&home, &run.before);
        let before = harness_snapshot(&home);
        let mut host = ColoredTty(InHome {
            cwd: real(&format!("{home}/proj")),
            home: home.clone(),
        });
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &package_version());
        assert_eq!(
            !matches!(outcome, Outcome::Original),
            answered,
            "{:?}",
            run.args
        );
        if !answered {
            assert_eq!(harness_snapshot(&home), before, "{:?} wrote", run.args);
        }
    }
    let _ = std::fs::remove_dir_all(base);
}

/// On a TTY of unknown width `show` takes 80 columns. `tty_runs_match_the_original` covers the known widths.
#[test]
fn resource_show_answers_on_a_tty_of_unknown_width() {
    struct Tty(InHome);
    impl Host for Tty {
        fn var(&self, name: &str) -> Option<String> {
            self.0.var(name)
        }
        fn stdout_is_tty(&self) -> bool {
            true
        }
        fn stdout_columns(&self) -> Option<u32> {
            None
        }
        fn stderr_is_tty(&self) -> bool {
            false
        }
        fn stdin_is_tty(&self) -> bool {
            false
        }
        fn cwd(&self) -> Option<String> {
            self.0.cwd()
        }
        fn profile_names(&mut self) -> ProfileNames {
            ProfileNames::Names(Vec::new())
        }
        fn telemetry_prologue(&mut self, _: &[String]) {}
    }
    let runs: Vec<HarnessRun> = serde_json::from_str(&recorded(include_str!("fixtures/resource-runs.json")))
        .expect("fixtures/resource-runs.json");
    let find = |args: &[&str]| {
        runs.iter()
            .find(|r| r.state == "lib" && r.args == args)
            .unwrap()
    };
    let base = "/tmp/ht-cli-resource-tty-rs";
    let _ = std::fs::remove_dir_all(base);
    let cases = [
        (find(&["resource", "show", "lint"]), true),
        (
            find(&["resource", "show", "lint", "--format", "json"]),
            true,
        ),
    ];
    for (i, (run, answered)) in cases.into_iter().enumerate() {
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        let home = real(&format!("{base}/{i}"));
        rebuild(&home, &run.before);
        let mut host = Tty(InHome {
            cwd: real(&format!("{home}/proj")),
            home: home.clone(),
        });
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &package_version());
        assert_eq!(
            !matches!(outcome, Outcome::Original),
            answered,
            "{:?}",
            run.args
        );
    }
    let _ = std::fs::remove_dir_all(base);
}

/// A snapshot whose `plugin_resources` rows are compared as a set, with their `order` values
/// as a sorted list: `seedDefaultProfileFromLibrary` attaches in `listResources()` order
/// (`updated_at DESC`), and which upserts share a millisecond depends on timing in the
/// original as in the port.
fn attachments_unordered(mut snapshot: Value) -> Value {
    if let Some(rows) = snapshot["tables"]["plugin_resources"].as_array_mut() {
        let mut orders: Vec<i64> = rows.iter().filter_map(|r| r["order"].as_i64()).collect();
        orders.sort_unstable();
        for row in rows.iter_mut() {
            if let Some(row) = row.as_object_mut() {
                row.remove("order");
            }
        }
        rows.sort_by_key(Value::to_string);
        snapshot["tables"]["plugin_resource_orders"] = json!(orders);
    }
    snapshot
}

/// `tests/fixtures/init-runs.json` (`make-init-fixtures.mjs`): `init` over HOME trees (harness
/// folders, a broken settings file, non-ASCII names, custom tracked directories, a bad tracked
/// file) by every flag on a fresh HOME, and the main argvs on an empty database, an earlier
/// init, a harness preference, another profile, the legacy `default` profile, an `empty` active
/// pointer, an existing environment and files that arrive after an init. An answered run must
/// print what the original did and leave what it left; a run handed back must leave every file
/// and row as it found them.
#[test]
fn init_runs_match_the_original() {
    let runs: Vec<HarnessRun> = serde_json::from_str(&recorded(include_str!("fixtures/init-runs.json")))
        .expect("fixtures/init-runs.json");
    let (answered, failures) = replay_init_runs(&runs);
    let answered = answered.iter().filter(|a| **a).count();
    eprintln!("{answered} of {} init runs answered", runs.len());
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // Handed back: the legacy `default` profile (24) and a human table with a non-ASCII
    // tracked path (21). Any other hand-back is a regression in what the port covers.
    assert_eq!(answered, 267);
}

/// `tests/fixtures/init-colored-runs.json` (`make-init-fixtures.mjs --colored-only`): a few
/// `init` argvs on a few trees and states under the color settings. An answered run must match;
/// a run is handed back only when Node warns that `NO_COLOR` is ignored or the same run with
/// colors off is handed back too.
#[test]
fn colored_init_runs_match_the_original() {
    let runs: Vec<HarnessRun> =
        serde_json::from_str(&recorded(include_str!("fixtures/init-colored-runs.json")))
            .expect("fixtures/init-colored-runs.json");
    let (answered, mut failures) = replay_init_runs(&runs);
    let plain: Vec<HarnessRun> = runs
        .iter()
        .map(|run| HarnessRun {
            args: run
                .args
                .iter()
                .filter(|a| *a != "--no-color")
                .cloned()
                .collect(),
            env: Map::new(),
            ..run.clone()
        })
        .collect();
    let (plain_answered, _) = replay_init_runs(&plain);
    for (i, run) in runs.iter().enumerate() {
        let warns = run.env.get("NO_COLOR") == Some(&json!("1"));
        if !answered[i] && !warns && plain_answered[i] {
            failures.push(format!("{:?} {:?} handed back", run.env, run.args));
        }
    }
    let colored = (0..runs.len())
        .filter(|&i| answered[i] && runs[i].stdout.contains('\x1b'))
        .count();
    let answered = answered.iter().filter(|a| **a).count();
    eprintln!(
        "{answered} of {} colored init runs answered, {colored} in color",
        runs.len()
    );
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_eq!((answered, colored), (420, 132));
}

/// Replays init runs, each in a HOME of its own under the recorder's base (path cells are
/// measured before `$HOME` replaces them): whether each was answered, and what differs from the
/// recording.
fn replay_init_runs(runs: &[HarnessRun]) -> (Vec<bool>, Vec<String>) {
    // One test at a time in the shared base.
    static BASE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _base = BASE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let version = package_version();
    // The recorder's HOME is a real path of this length: `/tmp` is a link on macOS.
    let base = if cfg!(target_os = "macos") {
        "/private/tmp/hti"
    } else {
        "/tmp/ht-cli-init"
    };
    let _ = std::fs::remove_dir_all(base);
    let (mut answered, mut failures) = (Vec::new(), Vec::new());
    for (i, run) in runs.iter().enumerate() {
        let home = format!("{base}/{i}");
        std::fs::create_dir_all(format!("{home}/proj")).unwrap();
        rebuild(&home, &run.before);
        let before = harness_snapshot(&home);
        let mut host = InHomeWith {
            in_home: InHome {
                cwd: real(&format!("{home}/proj")),
                home: home.clone(),
            },
            env: &run.env,
        };
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &version);
        let after = harness_snapshot(&home);
        answered.push(outcome != Outcome::Original);
        match outcome {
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
            } => {
                let got = (norm(&stdout, &home, true), norm(&stderr, &home, true), code);
                if got != (run.stdout.clone(), run.stderr.clone(), run.code) {
                    failures.push(format!(
                        "[{}] {:?} {:?}\n  want ({}) {:?} {:?}\n  got  ({}) {:?} {:?}",
                        run.state,
                        run.env,
                        run.args,
                        run.code,
                        run.stdout,
                        run.stderr,
                        got.2,
                        got.0,
                        got.1
                    ));
                }
                let left = if run.after.is_null() {
                    before
                } else {
                    sorted(run.after.clone())
                };
                let (after, left) = (attachments_unordered(after), attachments_unordered(left));
                if after != left {
                    failures.push(format!(
                        "[{}] {:?} state\n  want {left}\n  got  {after}",
                        run.state, run.args
                    ));
                }
            }
            Outcome::Original => {
                if after != before {
                    failures.push(format!(
                        "[{}] {:?} handed back after writing\n  before {before}\n  after  {after}",
                        run.state, run.args
                    ));
                }
            }
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
    let _ = std::fs::remove_dir_all(base);
    (answered, failures)
}

/// The sandbox with some variables changed and stdout maybe a TTY.
struct Tweaked {
    inner: InHome,
    vars: &'static [(&'static str, Option<&'static str>)],
    tty: bool,
}
impl Host for Tweaked {
    fn var(&self, name: &str) -> Option<String> {
        match self.vars.iter().find(|(k, _)| *k == name) {
            Some((_, v)) => v.map(str::to_owned),
            None => self.inner.var(name),
        }
    }
    fn stdout_is_tty(&self) -> bool {
        self.tty
    }
    fn stdout_columns(&self) -> Option<u32> {
        Some(100)
    }
    fn stderr_is_tty(&self) -> bool {
        false
    }
    fn stdin_is_tty(&self) -> bool {
        false
    }
    fn cwd(&self) -> Option<String> {
        self.inner.cwd()
    }
    fn profile_names(&mut self) -> ProfileNames {
        ProfileNames::Names(Vec::new())
    }
    fn telemetry_prologue(&mut self, _: &[String]) {}
}

/// `init` hands back before writing with `HARNESSTAP_FORCE_WIZARD` outside CI (wizard, completion
/// and catalog prompts); with colors on, and on a TTY in CI, it answers, styled.
#[test]
fn init_hands_back_before_writing_where_the_original_may_prompt_or_style() {
    let runs: Vec<HarnessRun> = serde_json::from_str(&recorded(include_str!("fixtures/init-runs.json")))
        .expect("fixtures/init-runs.json");
    let find = |args: &[&str]| {
        runs.iter()
            .find(|r| r.state == "claude/fresh" && r.args == args)
            .unwrap()
    };
    const COLORS: &[(&str, Option<&str>)] = &[("FORCE_COLOR", Some("1")), ("NO_COLOR", None)];
    const WIZARD: &[(&str, Option<&str>)] = &[
        ("HARNESSTAP_FORCE_WIZARD", Some("1")),
        ("CI", None),
        ("HARNESSTAP_NO_INTERACTIVE", None),
    ];
    // argv, variables changed, stdout a TTY, answered.
    type Case = (
        &'static [&'static str],
        &'static [(&'static str, Option<&'static str>)],
        bool,
        bool,
    );
    // `CI` counts unless blank, `0`, `false` or `no` (trimmed, any case).
    const CI_ZERO: &[(&str, Option<&str>)] = &[
        ("HARNESSTAP_FORCE_WIZARD", Some("1")),
        ("CI", Some("0")),
        ("HARNESSTAP_NO_INTERACTIVE", None),
    ];
    const CI_FALSE: &[(&str, Option<&str>)] = &[
        ("HARNESSTAP_FORCE_WIZARD", Some("1")),
        ("CI", Some(" FALSE ")),
        ("HARNESSTAP_NO_INTERACTIVE", None),
    ];
    const CI_NO: &[(&str, Option<&str>)] = &[
        ("HARNESSTAP_FORCE_WIZARD", Some("1")),
        ("CI", Some("no")),
        ("HARNESSTAP_NO_INTERACTIVE", None),
    ];
    const CI_BLANK: &[(&str, Option<&str>)] = &[
        ("HARNESSTAP_FORCE_WIZARD", Some("1")),
        ("CI", Some(" ")),
        ("HARNESSTAP_NO_INTERACTIVE", None),
    ];
    const CI_ON: &[(&str, Option<&str>)] = &[
        ("HARNESSTAP_FORCE_WIZARD", Some("1")),
        ("CI", Some("1")),
        ("HARNESSTAP_NO_INTERACTIVE", None),
    ];
    let cases: [Case; 11] = [
        (&["init"], &[], true, true),
        (&["init", "--format", "json"], &[], true, true),
        (&["init"], COLORS, false, true),
        (&["init", "--format", "json"], COLORS, false, true),
        (&["init"], WIZARD, false, false),
        (
            &["init", "--harnesses", "codex,claude-code"],
            WIZARD,
            false,
            true,
        ),
        (&["init"], CI_ZERO, false, false),
        (&["init"], CI_FALSE, false, false),
        (&["init"], CI_NO, false, false),
        (&["init"], CI_BLANK, false, false),
        (&["init"], CI_ON, false, true),
    ];
    let base = "/tmp/ht-cli-init-tweak";
    let _ = std::fs::remove_dir_all(base);
    for (i, (args, vars, tty, answered)) in cases.into_iter().enumerate() {
        let run = find(args);
        let home = format!("{base}/{i}");
        std::fs::create_dir_all(format!("{home}/proj")).unwrap();
        rebuild(&home, &run.before);
        let before = harness_snapshot(&home);
        let mut host = Tweaked {
            inner: InHome {
                cwd: real(&format!("{home}/proj")),
                home: home.clone(),
            },
            vars,
            tty,
        };
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &package_version());
        assert_eq!(
            !matches!(outcome, Outcome::Original),
            answered,
            "{args:?} {vars:?} tty={tty}"
        );
        if !answered {
            assert_eq!(harness_snapshot(&home), before, "{args:?} wrote");
        }
    }
    let _ = std::fs::remove_dir_all(base);
}

/// `init` reads `active-profile.json` as `JSON.parse` does: in an initialized library, a lone
/// surrogate elsewhere in the file still names the active profile, which stays; a file nested too deep to read, or a name
/// that may hold a lone surrogate, hands back before anything is written.
#[test]
fn init_reads_the_profile_pointer_like_json_parse() {
    let runs: Vec<HarnessRun> = serde_json::from_str(&recorded(include_str!("fixtures/init-runs.json")))
        .expect("fixtures/init-runs.json");
    let deep = format!(
        "{{\"name\":\"work\",\"x\":{}{}}}",
        "[".repeat(200),
        "]".repeat(200)
    );
    // pointer text, answered.
    let cases: [(&str, bool); 4] = [
        ("{\"name\":\"work\"}", true),
        ("{\"name\":\"work\",\"x\":\"\\ud800\"}", true),
        (&deep, false),
        ("{\"name\":\"w\\ud800\"}", false),
    ];
    let base = "/tmp/ht-cli-init-pointer";
    let _ = std::fs::remove_dir_all(base);
    // An initialized library: `global default` exists, so an active pointer stays.
    for state in ["empty/initialized", "claude/initialized"] {
        let run = runs
            .iter()
            .find(|r| r.state == state && r.args == ["init"])
            .unwrap();
        for (i, (pointer, answered)) in cases.into_iter().enumerate() {
            let home = format!("{base}/{i}");
            std::fs::create_dir_all(format!("{home}/proj")).unwrap();
            rebuild(&home, &run.before);
            let file = format!("{home}/.harnesstap/active-profile.json");
            std::fs::write(&file, pointer).unwrap();
            let before = harness_snapshot(&home);
            let mut host = InHome {
                cwd: real(&format!("{home}/proj")),
                home: home.clone(),
            };
            let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &package_version());
            assert_eq!(
                !matches!(outcome, Outcome::Original),
                answered,
                "[{state}] {pointer:.40}"
            );
            if answered {
                assert_eq!(
                    std::fs::read_to_string(&file).unwrap(),
                    pointer,
                    "[{state}]"
                );
            } else {
                assert_eq!(
                    harness_snapshot(&home),
                    before,
                    "[{state}] {pointer:.40} wrote"
                );
            }
            std::fs::remove_dir_all(&home).unwrap();
        }
    }
    let _ = std::fs::remove_dir_all(base);
}

/// A settings file only `JSON.parse` reads (a lone surrogate, a number past `f64`) hands every
/// command back: the readers here would take the defaults.
#[test]
fn a_settings_file_only_json_parse_reads_hands_back() {
    let home = "/tmp/ht-cli-settings-held";
    let _ = std::fs::remove_dir_all(home);
    std::fs::create_dir_all(format!("{home}/proj")).unwrap();
    std::fs::create_dir_all(format!("{home}/.harnesstap")).unwrap();
    for (text, answered) in [
        ("{}", true),
        ("{\"x\":\"\\ud800\"}", true),
        ("{\"x\":1e999}", true),
    ] {
        std::fs::write(format!("{home}/.harnesstap/config.jsonc"), text).unwrap();
        let mut host = InHome {
            cwd: real(&format!("{home}/proj")),
            home: home.to_owned(),
        };
        let args = ["marketplace".to_owned(), "list".to_owned()];
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &args, &package_version());
        assert_eq!(!matches!(outcome, Outcome::Original), answered, "{text}");
    }
    let _ = std::fs::remove_dir_all(home);
}

#[derive(Deserialize)]
struct PluginRun {
    state: String,
    args: Vec<String>,
    stdout: String,
    stderr: String,
    code: u8,
    /// Absent when the original left every file and row as it found them.
    after: Option<Value>,
}

#[derive(Deserialize)]
struct PluginRuns {
    /// Each state's files and rows before a run.
    states: Map<String, Value>,
    runs: Vec<PluginRun>,
}

/// `tests/fixtures/plugin-runs.json` (`make-plugin-fixtures.mjs`): `plugin list`, `show`,
/// `versions`, `doctor --list-checks` and `why` with no database, an empty one, a library of
/// plugins, one with an installed Agent Plugins package, and a project with a lockfile. An
/// answered run must print and leave what the original did; a run handed back must leave every
/// file and row as it found them.
#[test]
fn plugin_runs_match_the_original() {
    let fixtures: PluginRuns = serde_json::from_str(&recorded(include_str!("fixtures/plugin-runs.json")))
        .expect("fixtures/plugin-runs.json");
    let version = package_version();
    let base = "/tmp/ht-cli-plugin-rs";
    let _ = std::fs::remove_dir_all(base);
    let (mut handed_back, mut failures) = (Vec::new(), Vec::new());
    for (i, run) in fixtures.runs.iter().enumerate() {
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        let home = real(&format!("{base}/{i}"));
        rebuild(&home, &fixtures.states[&run.state]);
        let before = harness_snapshot(&home);
        let mut host = InHome {
            cwd: real(&format!("{home}/proj")),
            home: home.clone(),
        };
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &version);
        let after = harness_snapshot(&home);
        match outcome {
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
            } => {
                let got = (norm(&stdout, &home, true), norm(&stderr, &home, true), code);
                if got != (run.stdout.clone(), run.stderr.clone(), run.code) {
                    failures.push(format!(
                        "[{}] {:?}\n  want ({}) {:?} {:?}\n  got  ({}) {:?} {:?}",
                        run.state, run.args, run.code, run.stdout, run.stderr, got.2, got.0, got.1
                    ));
                }
                let want = run.after.clone().map_or_else(|| before.clone(), sorted);
                if after != want {
                    failures.push(format!(
                        "[{}] {:?} state\n  want {want}\n  got  {after}",
                        run.state, run.args
                    ));
                }
            }
            Outcome::Original => {
                handed_back.push(format!("[{}] {}", run.state, run.args.join(" ")));
                if after != before {
                    failures.push(format!(
                        "[{}] {:?} handed back after writing",
                        run.state, run.args
                    ));
                }
            }
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
    let _ = std::fs::remove_dir_all(base);
    eprintln!("handed back:\n  {}", handed_back.join("\n  "));
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // Tables with text whose width is not measured, `--remote`, a time stamp not in
    // `toISOString`'s form, a missing or empty name (the original may prompt), and a name
    // the original would match against an installed package's `plugin.json`.
    assert_eq!(
        handed_back,
        [
            "[ascii] plugin list --remote",
            "[lib] plugin list",
            "[lib] plugin list --show-id",
            "[lib] plugin list --local-only --no-interactive",
            "[lib] plugin list --remote",
            "[lib] plugin show café",
            "[lib] plugin show baddate",
            "[lib] plugin show ",
            "[lib] plugin show",
        ]
    );
}

/// Paths the sandbox cannot record: with telemetry on, a `show` that finds its plugin (the
/// original sends `plugin_used`) hands back; with colors on (off a terminal), answers are
/// styled; on a TTY only JSON answers. Each hand-back leaves files and rows as they were.
#[test]
fn plugin_runs_off_the_sandbox_hand_back_before_writing() {
    struct Telemetry(InHome);
    impl Host for Telemetry {
        fn var(&self, name: &str) -> Option<String> {
            match name {
                "HARNESSTAP_TELEMETRY" => Some("1".into()),
                _ => self.0.var(name),
            }
        }
        fn stdout_is_tty(&self) -> bool {
            false
        }
        fn stderr_is_tty(&self) -> bool {
            false
        }
        fn stdin_is_tty(&self) -> bool {
            false
        }
        fn cwd(&self) -> Option<String> {
            self.0.cwd()
        }
        fn profile_names(&mut self) -> ProfileNames {
            ProfileNames::Names(Vec::new())
        }
        fn telemetry_prologue(&mut self, _: &[String]) {}
    }
    struct Tty(InHome);
    impl Host for Tty {
        fn var(&self, name: &str) -> Option<String> {
            self.0.var(name)
        }
        fn stdout_is_tty(&self) -> bool {
            true
        }
        fn stdout_columns(&self) -> Option<u32> {
            None
        }
        fn stderr_is_tty(&self) -> bool {
            false
        }
        fn stdin_is_tty(&self) -> bool {
            false
        }
        fn cwd(&self) -> Option<String> {
            self.0.cwd()
        }
        fn profile_names(&mut self) -> ProfileNames {
            ProfileNames::Names(Vec::new())
        }
        fn telemetry_prologue(&mut self, _: &[String]) {}
    }
    let fixtures: PluginRuns = serde_json::from_str(&recorded(include_str!("fixtures/plugin-runs.json")))
        .expect("fixtures/plugin-runs.json");
    let run_of = |state: &str, args: &[&str]| {
        fixtures
            .runs
            .iter()
            .find(|r| r.state == state && r.args == args)
            .unwrap()
    };
    let base = "/tmp/ht-cli-plugin-hosts-rs";
    let _ = std::fs::remove_dir_all(base);
    // (state, argv, host kind, answered): 0 telemetry, 1 colors, 2 TTY of unknown width.
    let cases: [(&str, &[&str], u8, bool); 14] = [
        ("lib", &["plugin", "show", "team"], 0, false),
        (
            "lib",
            &["plugin", "show", "team", "--format", "json"],
            0,
            false,
        ),
        ("lib", &["plugin", "show", "nope"], 0, true),
        ("lib", &["plugin", "list", "-s", "TEAM"], 0, true),
        ("ascii", &["plugin", "list"], 1, true),
        ("lib", &["plugin", "show", "team"], 1, true),
        ("lib", &["plugin", "versions", "multi"], 1, true),
        ("nodb", &["plugin", "doctor", "--list-checks"], 1, true),
        ("lib", &["plugin", "why", "base"], 1, true),
        (
            "lib",
            &["plugin", "show", "team", "--format", "json"],
            1,
            true,
        ),
        ("ascii", &["plugin", "list"], 2, false),
        ("lib", &["plugin", "show", "team"], 2, false),
        ("lib", &["plugin", "versions", "multi"], 2, false),
        ("lib", &["plugin", "ls", "--format", "json"], 2, true),
    ];
    for (i, (state, args, kind, answered)) in cases.into_iter().enumerate() {
        let run = run_of(state, args);
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        let home = real(&format!("{base}/{i}"));
        rebuild(&home, &fixtures.states[state]);
        let before = harness_snapshot(&home);
        let in_home = InHome {
            cwd: real(&format!("{home}/proj")),
            home: home.clone(),
        };
        let outcome = match kind {
            0 => cli_rs::run(
                &mut Telemetry(in_home),
                "dist/bin.js",
                &run.args,
                &package_version(),
            ),
            1 => cli_rs::run(
                &mut Colored(in_home),
                "dist/bin.js",
                &run.args,
                &package_version(),
            ),
            _ => cli_rs::run(
                &mut Tty(in_home),
                "dist/bin.js",
                &run.args,
                &package_version(),
            ),
        };
        assert_eq!(
            !matches!(outcome, Outcome::Original),
            answered,
            "{kind} {args:?}"
        );
        if !answered {
            assert_eq!(harness_snapshot(&home), before, "{kind} {args:?} wrote");
        }
    }
    let _ = std::fs::remove_dir_all(base);
}

#[derive(Clone, Deserialize)]
struct ColoredStateRun {
    state: String,
    args: Vec<String>,
    /// Changes to the sandbox's environment (null unsets).
    #[serde(default)]
    env: Map<String, Value>,
    stdout: String,
    stderr: String,
    code: u8,
    /// Absent when the original left every file and row as it found them.
    after: Option<Value>,
    /// In place of `after`, the files and tables that changed (null: gone).
    #[serde(default)]
    patch: Option<Value>,
}

/// `before` with a recorded `patch` applied.
fn patched(before: &Value, patch: &Value) -> Value {
    let mut after = before.clone();
    for (part, changes) in patch.as_object().unwrap() {
        let entries = after[part].as_object_mut().unwrap();
        for (key, value) in changes.as_object().unwrap() {
            if value.is_null() {
                entries.remove(key);
            } else {
                entries.insert(key.clone(), value.clone());
            }
        }
    }
    sorted(after)
}

#[derive(Deserialize)]
struct ColoredStateRuns {
    /// Each state's files and rows before a run.
    states: Map<String, Value>,
    runs: Vec<ColoredStateRun>,
}

/// Replays runs in the format of plugin-runs.json, each in a HOME of its own under `base` with
/// its `env` on top: whether each was answered, and what differs from the recording.
fn replay_state_runs(
    states: &Map<String, Value>,
    runs: &[ColoredStateRun],
    base: &str,
) -> (Vec<bool>, Vec<String>) {
    let version = package_version();
    let _ = std::fs::remove_dir_all(base);
    let (mut answered, mut failures) = (Vec::new(), Vec::new());
    for (i, run) in runs.iter().enumerate() {
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        let home = real(&format!("{base}/{i}"));
        rebuild(&home, &states[&run.state]);
        let before = harness_snapshot(&home);
        let mut host = InHomeWith {
            in_home: InHome {
                cwd: real(&format!("{home}/proj")),
                home: home.clone(),
            },
            env: &run.env,
        };
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &version);
        let after = harness_snapshot(&home);
        answered.push(outcome != Outcome::Original);
        match outcome {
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
            } => {
                let got = (norm(&stdout, &home, true), norm(&stderr, &home, true), code);
                if got != (run.stdout.clone(), run.stderr.clone(), run.code) {
                    failures.push(format!(
                        "[{}] {:?} {:?}\n  want ({}) {:?} {:?}\n  got  ({}) {:?} {:?}",
                        run.state,
                        run.env,
                        run.args,
                        run.code,
                        run.stdout,
                        run.stderr,
                        got.2,
                        got.0,
                        got.1
                    ));
                }
                // Plugin imports carry `imported_at`, so their hashes change with the clock.
                let want = match &run.patch {
                    Some(patch) => patched(&before, patch),
                    None => run.after.clone().unwrap_or_else(|| before.clone()),
                };
                let want = mask_imports(want);
                let after = mask_imports(after);
                if after != want {
                    failures.push(format!(
                        "[{}] {:?} state\n  want {want}\n  got  {after}",
                        run.state, run.args
                    ));
                }
            }
            Outcome::Original => {
                if after != before {
                    failures.push(format!(
                        "[{}] {:?} handed back after writing",
                        run.state, run.args
                    ));
                }
            }
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
    let _ = std::fs::remove_dir_all(base);
    (answered, failures)
}

/// Replays a colored fixture file in the format of plugin-runs.json: an answered run must
/// match, and a run is handed back only when Node warns that `NO_COLOR` is ignored or the same
/// run with colors off (no `--no-color`, the sandbox's color variables) is handed back too.
/// Returns how many runs were answered, and how many of those in color.
fn replay_colored_state_runs(json: &str, base: &str) -> (usize, usize) {
    let fixtures: ColoredStateRuns = serde_json::from_str(&recorded(json)).expect("colored fixtures");
    let runs = &fixtures.runs;
    let (answered, mut failures) = replay_state_runs(&fixtures.states, runs, base);
    let plain: Vec<ColoredStateRun> = runs
        .iter()
        .map(|run| ColoredStateRun {
            args: run
                .args
                .iter()
                .filter(|a| *a != "--no-color")
                .cloned()
                .collect(),
            env: run
                .env
                .iter()
                .filter(|(k, _)| *k != "NO_COLOR" && *k != "FORCE_COLOR")
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            ..run.clone()
        })
        .collect();
    let (plain_answered, _) = replay_state_runs(&fixtures.states, &plain, base);
    for (i, run) in runs.iter().enumerate() {
        let warns = run.env.get("NO_COLOR") == Some(&json!("1"));
        if !answered[i] && !warns && plain_answered[i] {
            failures.push(format!(
                "[{}] {:?} {:?} handed back",
                run.state, run.env, run.args
            ));
        }
    }
    let colored = (0..runs.len())
        .filter(|&i| {
            answered[i] && (runs[i].stdout.contains('\x1b') || runs[i].stderr.contains('\x1b'))
        })
        .count();
    let answered = answered.iter().filter(|a| **a).count();
    eprintln!(
        "{answered} of {} colored runs answered, {colored} in color",
        runs.len()
    );
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    (answered, colored)
}

/// `tests/fixtures/plugin-colored-runs.json` (`make-plugin-fixtures.mjs --colored-only`): every
/// plugin run under the color settings.
#[test]
fn colored_plugin_runs_match_the_original() {
    let counts = replay_colored_state_runs(
        include_str!("fixtures/plugin-colored-runs.json"),
        "/tmp/ht-cli-plugin-colored-rs",
    );
    assert_eq!(counts, (648, 165));
}

/// `tests/fixtures/environment-colored-runs.json` (`make-environment-fixtures.mjs
/// --colored-only`): every environment run under the color settings.
#[test]
fn colored_environment_runs_match_the_original() {
    let counts = replay_colored_state_runs(
        include_str!("fixtures/environment-colored-runs.json"),
        "/tmp/ht-cli-env-colored-rs",
    );
    assert_eq!(counts, (831, 147));
}

/// `tests/fixtures/resource-show-colored-runs.json` (`make-resource-fixtures.mjs
/// --colored-only`): every `resource show` run under the color settings.
#[test]
fn colored_resource_show_runs_match_the_original() {
    let counts = replay_colored_state_runs(
        include_str!("fixtures/resource-show-colored-runs.json"),
        "/tmp/ht-cli-resource-show-colored-rs",
    );
    assert_eq!(counts, (363, 102));
}

/// `tests/fixtures/harness-colored-runs.json` (`make-fixtures.mjs --colored-harness-only`): the
/// `harness set`, `status` and `project` runs under the color settings.
#[test]
fn colored_harness_runs_match_the_original() {
    let counts = replay_colored_state_runs(
        include_str!("fixtures/harness-colored-runs.json"),
        "/tmp/ht-cli-harness-colored-rs",
    );
    assert_eq!(counts, (840, 252));
}

/// `tests/fixtures/status-colored-runs.json` (`make-status-fixtures.mjs --colored-only`): the
/// human `status` and `status --check` runs under the color settings.
#[test]
fn colored_status_runs_match_the_original() {
    let counts = replay_colored_state_runs(
        include_str!("fixtures/status-colored-runs.json"),
        "/tmp/ht-cli-status-colored-rs",
    );
    assert_eq!(counts, (1215, 510));
}

/// `tests/fixtures/status-tracked-runs.json` (`make-status-fixtures.mjs --tracked-only`): the
/// same for a project `apply` and `profile use` wrote to, with drift, pins, lockfiles,
/// environments and upstream checks.
#[test]
fn tracked_status_runs_match_the_original() {
    let counts = replay_colored_state_runs(
        include_str!("fixtures/status-tracked-runs.json"),
        "/tmp/ht-cli-status-tracked-rs",
    );
    assert_eq!(counts, (174, 45));
}

/// `tests/fixtures/revert-runs.json` (`make-status-fixtures.mjs --revert-only`): `history` and
/// `revert` on projects and homes with snapshots, with what each revert left on disk and in the
/// database.
#[test]
fn revert_runs_match_the_original() {
    let counts = replay_colored_state_runs(
        include_str!("fixtures/revert-runs.json"),
        "/tmp/ht-cli-revert-rs",
    );
    assert_eq!(counts, (147, 37));
}

/// `tests/fixtures/mirror-runs.json` (`make-status-fixtures.mjs --mirror-only`): `mirror` on
/// projects with registered harnesses, with the files, links and rows each run left.
#[test]
fn mirror_runs_match_the_original() {
    let counts = replay_colored_state_runs(
        include_str!("fixtures/mirror-runs.json"),
        "/tmp/ht-cli-mirror-rs",
    );
    assert_eq!(counts, (140, 38));
}

/// `tests/fixtures/order-runs.json` (`make-status-fixtures.mjs --order-only`): `migrate
/// resolve-order` with and without saved snapshots, with the rows each run left.
#[test]
fn order_runs_match_the_original() {
    let counts = replay_colored_state_runs(
        include_str!("fixtures/order-runs.json"),
        "/tmp/ht-cli-order-rs",
    );
    assert_eq!(counts, (99, 33));
}

/// A name, what to change in the project, and the arguments to run with.
type Change<'a> = (&'a str, &'a dyn Fn(&str), &'a [&'a str]);

/// Runs `mirror` with `args` on the recorded `state` after `change`, on a pipe and on a terminal:
/// what it shows, its exit code, and the files and rows before and after.
fn mirror_after(
    state: &str,
    change: impl Fn(&str),
    args: &[&str],
) -> Vec<(String, u8, Value, Value)> {
    mirror_with(state, change, args, &[])
}

/// [`mirror_after`] with more environment variables.
fn mirror_with(
    state: &str,
    change: impl Fn(&str),
    args: &[&str],
    vars: &[(&str, &str)],
) -> Vec<(String, u8, Value, Value)> {
    let fixtures: ColoredStateRuns =
        serde_json::from_str(&recorded(include_str!("fixtures/mirror-runs.json"))).unwrap();
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let run = |terminal: bool| {
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let home = format!("/tmp/ht-cli-mirror-links-rs-{n}");
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(format!("{home}/proj")).unwrap();
        let home = real(&home);
        rebuild(&home, &fixtures.states[state]);
        change(&home);
        let before = harness_snapshot(&home);
        let vars = [("TERM", "xterm-256color")]
            .into_iter()
            .chain(vars.iter().copied());
        let env = Map::from_iter(vars.map(|(k, v)| (k.to_owned(), json!(v))));
        let mut host = InHomeWith {
            in_home: InHome {
                cwd: format!("{home}/proj"),
                home: home.clone(),
            },
            env: &env,
        };
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        let version = package_version();
        let outcome = if terminal {
            let mut host = OnTerminal {
                inner: host,
                columns: 100,
            };
            cli_rs::run(&mut host, "dist/bin.js", &args, &version)
        } else {
            cli_rs::run(&mut host, "dist/bin.js", &args, &version)
        };
        let after = harness_snapshot(&home);
        std::fs::remove_dir_all(&home).unwrap();
        match outcome {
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
            } => (stdout + &stderr, code, before, after),
            Outcome::Original => panic!("{args:?} terminal {terminal} handed back"),
        }
    };
    vec![run(false), run(true)]
}

/// `mirror` ends with an error, and writes no file, when an alias path is not inside the project
/// (ADR-027).
#[test]
fn mirror_refuses_an_alias_path_outside_the_project() {
    let outside = |home: &str| {
        std::fs::create_dir_all(format!("{home}/other")).unwrap();
        std::os::unix::fs::symlink("../other", format!("{home}/proj/.cursor")).unwrap();
    };
    for args in [
        &["mirror"][..],
        &["mirror", "--format", "json"],
        &["mirror", "--reference", "auto"],
    ] {
        for (shown, code, before, after) in mirror_after("both/set", outside, args) {
            assert_eq!(code, 1, "{args:?} {shown}");
            assert_eq!(after["files"], before["files"], "{args:?} {shown}");
        }
    }
}

/// `mirror` links to content that is outside the project, and never copies it in (ADR-027).
#[test]
fn mirror_does_not_copy_content_from_outside_the_project() {
    fn move_out(home: &str, path: &str) {
        std::fs::create_dir_all(format!("{home}/other")).unwrap();
        let at = format!("{home}/proj/{path}");
        std::fs::rename(&at, format!("{home}/other/moved")).unwrap();
        std::os::unix::fs::symlink(format!("{home}/other/moved"), at).unwrap();
    }
    let runs = [
        ("both/copy", ".claude/agents/helper.md", 1),
        ("both/copy", ".claude/skills/review/notes.md", 1),
        ("both/copy", ".claude/skills", 1),
        // Into a Cursor rule, and into the `AGENTS.md` of harnesses without skills.
        ("both/set", "CLAUDE.md", 1),
        ("both/many", ".claude/skills", 1),
        // Cursor's own copy goes to the same folder, now outside.
        ("both/set", ".claude/skills", 1),
        ("both/set", ".claude/agents/helper.md", 0),
        ("both/set", ".claude/skills/review/notes.md", 0),
    ];
    for (state, path, want) in runs {
        for args in [&["mirror"][..], &["mirror", "--format", "json"]] {
            for (shown, code, before, after) in mirror_after(state, |h| move_out(h, path), args) {
                assert_eq!(code, want, "{state} {path} {args:?} {shown}");
                if want == 1 {
                    assert!(shown.contains("outside"), "{path} {shown}");
                    assert_eq!(after["files"], before["files"], "{state} {path} {args:?}");
                    continue;
                }
                // Each new link names a path inside the project.
                let mut added = 0;
                for (file, entry) in after["files"].as_object().unwrap() {
                    let Some(target) = entry["$link"].as_str() else {
                        continue;
                    };
                    if before["files"].get(file) == Some(entry) {
                        continue;
                    }
                    added += 1;
                    let folder = file.rsplit_once('/').unwrap().0;
                    let full = db_rs::paths::posix_resolve(&format!("/{folder}"), target);
                    assert!(full.starts_with("/proj/"), "{file} -> {target}");
                }
                assert!(added > 0, "{state} {path} {shown}");
            }
        }
    }
    // A run Rust does not answer otherwise: a folder where an alias goes.
    let held = |home: &str| {
        move_out(home, "CLAUDE.md");
        std::fs::create_dir_all(format!("{home}/proj/AGENTS.md/keep")).unwrap();
    };
    for (shown, code, before, after) in mirror_after("both/set", held, &["mirror"]) {
        assert_eq!(code, 1, "{shown}");
        assert_eq!(after["files"], before["files"], "{shown}");
    }
}

/// `mirror` ends with an error when it reads a skill's command, or a plugin's folder, from
/// outside the project (ADR-027).
#[test]
fn mirror_checks_every_folder_it_reads() {
    let write = |path: String, text: &str| {
        std::fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    let link = std::os::unix::fs::symlink::<String, String>;
    let command = "---\ndescription: Go\n---\noutside text\n";
    let skill_command = |home: &str| {
        let skill = format!("{home}/proj/.claude/skills/review");
        let entry = r#"{"go":{"description":"Go"}}"#;
        write(format!("{skill}/scripts/command-metadata.json"), entry);
        write(format!("{home}/other/go.md"), "outside text\n");
        std::fs::create_dir_all(format!("{skill}/reference")).unwrap();
        link(
            format!("{home}/other/go.md"),
            format!("{skill}/reference/go.md"),
        )
        .unwrap();
    };
    let manifest = |home: &str, commands: &str| {
        let text = json!({"name": "demo", "version": "1.0.0", "commands": commands}).to_string();
        write(format!("{home}/proj/.claude-plugin/plugin.json"), &text);
        write(format!("{home}/other/go.md"), command);
    };
    let custom_folder = |home: &str| {
        manifest(home, "./docs/custom");
        std::fs::create_dir_all(format!("{home}/proj/docs")).unwrap();
        link(format!("{home}/other"), format!("{home}/proj/docs/custom")).unwrap();
    };
    let parent_path = |home: &str| manifest(home, "../other");
    let changes: [Change; 3] = [
        ("skill command", &skill_command, &["mirror"]),
        (
            "custom folder",
            &custom_folder,
            &["mirror", "--reference", "plugin"],
        ),
        (
            "parent path",
            &parent_path,
            &["mirror", "--reference", "plugin"],
        ),
    ];
    for (name, change, args) in changes {
        for json_out in [false, true] {
            let mut args = args.to_vec();
            if json_out {
                args.extend(["--format", "json"]);
            }
            for (shown, code, before, after) in mirror_after("both/copy", change, &args) {
                assert_eq!(code, 1, "{name} {args:?} {shown}");
                assert!(shown.contains("outside the project"), "{name} {shown}");
                assert_eq!(after["files"], before["files"], "{name} {args:?}");
            }
        }
    }
}

/// `scan` and `plugin from-project` end with an error, and store nothing, when a plugin source
/// leads out of its folder, in the runs Rust would hand back too (ADR-028).
#[test]
fn a_plugin_source_that_leads_out_of_its_folder_is_refused() {
    let plugin = |home: &str, at: &str| {
        std::fs::create_dir_all(format!("{home}/other")).unwrap();
        std::fs::write(format!("{home}/other/go.md"), "outside text\n").unwrap();
        std::fs::create_dir_all(format!("{home}/{at}/.claude-plugin")).unwrap();
        std::fs::create_dir_all(format!("{home}/{at}/skills")).unwrap();
        let text = json!({"name": "demo", "version": "1.0.0", "commands": "./cmds"}).to_string();
        std::fs::write(format!("{home}/{at}/.claude-plugin/plugin.json"), text).unwrap();
    };
    let linked = |home: &str, at: &str| {
        plugin(home, at);
        std::os::unix::fs::symlink(format!("{home}/other"), format!("{home}/{at}/skills/out"))
            .unwrap();
    };
    let source = |home: &str| linked(home, "plug");
    let project = |home: &str| linked(home, "proj");
    let inner = |home: &str| {
        linked(home, "proj/.agents/plugins/demo");
        std::fs::write(format!("{home}/proj/.goosehints"), "Hints\n").unwrap();
    };
    let hooks = |home: &str| {
        let folder = format!("{home}/proj/.agents/plugins/demo");
        plugin(home, "proj/.agents/plugins/demo");
        std::fs::write(format!("{folder}/.claude-plugin/plugin.json"), "{}").unwrap();
        std::fs::create_dir_all(format!("{folder}/hooks")).unwrap();
        let link = format!("{folder}/hooks/hooks.json");
        std::os::unix::fs::symlink(format!("{home}/other/go.md"), link).unwrap();
        std::fs::write(format!("{home}/proj/.goosehints"), "Hints\n").unwrap();
    };
    let parent_path = |home: &str| {
        plugin(home, "plug");
        let text = json!({"name": "demo", "version": "1.0.0", "commands": "../other"}).to_string();
        std::fs::write(format!("{home}/plug/.claude-plugin/plugin.json"), text).unwrap();
    };
    let changes: [Change; 16] = [
        ("source", &source, &["scan", "../plug"]),
        ("source", &source, &["scan", "../plug", "--dry-run"]),
        ("source", &source, &["scan", "../plug", "--format", "json"]),
        ("source", &source, &["scan", "../plug", "--global"]),
        ("parent path", &parent_path, &["scan", "../plug"]),
        (
            "parent path",
            &parent_path,
            &["scan", "../plug", "--global"],
        ),
        ("project", &project, &["scan"]),
        ("project", &project, &["scan", "--dry-run"]),
        ("project", &project, &["scan", "--overwrite"]),
        (
            "project",
            &project,
            &["plugin", "from-project", "fresh", "--project", "."],
        ),
        ("inner", &inner, &["scan"]),
        ("inner", &inner, &["status"]),
        ("inner", &inner, &["status", "--format", "json"]),
        ("hooks", &hooks, &["scan"]),
        ("hooks", &hooks, &["status"]),
        (
            "inner",
            &inner,
            &["plugin", "from-project", "fresh", "--project", "."],
        ),
    ];
    for (name, change, args) in changes {
        for (shown, code, before, after) in mirror_after("both/copy", change, args) {
            assert_eq!(code, 1, "{name} {args:?} {shown}");
            assert!(shown.contains("leads outside its folder"), "{name} {shown}");
            assert_eq!(after, before, "{name} {args:?}");
        }
    }
    // Runs `status` hands back before it reads the project.
    for vars in [("TERM", "linux"), ("HARNESSTAP_THEME", "odd")] {
        for args in [&["status"][..], &["status", "--format", "json"]] {
            for (shown, code, before, after) in mirror_with("both/copy", inner, args, &[vars]) {
                assert_eq!(code, 1, "{vars:?} {args:?} {shown}");
                assert!(shown.contains("leads outside its folder"), "{shown}");
                assert_eq!(after, before, "{vars:?} {args:?}");
            }
        }
    }
}

/// The same holds for a run Rust does not answer whatever the files are (ADR-027).
#[test]
fn mirror_checks_the_project_before_it_hands_back() {
    let linked = |home: &str| {
        std::fs::create_dir_all(format!("{home}/other")).unwrap();
        let rules = format!("{home}/other/moved");
        std::fs::rename(format!("{home}/proj/CLAUDE.md"), &rules).unwrap();
        std::os::unix::fs::symlink(rules, format!("{home}/proj/CLAUDE.md")).unwrap();
    };
    let parent_path = |home: &str| {
        let text = json!({"name": "demo", "version": "1.0.0", "commands": "../other"});
        std::fs::create_dir_all(format!("{home}/proj/.claude-plugin")).unwrap();
        std::fs::create_dir_all(format!("{home}/other")).unwrap();
        let path = format!("{home}/proj/.claude-plugin/plugin.json");
        std::fs::write(path, text.to_string()).unwrap();
    };
    let context_file = |home: &str| {
        std::fs::create_dir_all(format!("{home}/other")).unwrap();
        std::fs::write(format!("{home}/other/go.md"), "outside text\n").unwrap();
        let text = json!({"name": "demo", "version": "1.0.0", "contextFileName": "../other/go.md"});
        let path = format!("{home}/proj/gemini-extension.json");
        std::fs::write(path, text.to_string()).unwrap();
    };
    let plugin = ["mirror", "--reference", "plugin"];
    let gemini = ["mirror", "--from", "gemini-cli"];
    let changes: [Change; 3] = [
        ("context file", &context_file, &gemini),
        ("link", &linked, &["mirror"]),
        ("parent path", &parent_path, &plugin),
    ];
    for (name, change, args) in changes {
        for var in [("HARNESSTAP_THEME", "odd"), ("TERM", "linux")] {
            for (shown, code, before, after) in mirror_with("both/copy", change, args, &[var]) {
                assert_eq!(code, 1, "{name} {var:?} {shown}");
                assert!(shown.contains("outside the project"), "{name} {shown}");
                assert_eq!(after["files"], before["files"], "{name} {var:?}");
            }
        }
    }
}

/// `mirror` leaves a file alone when its alias path is that same file, through a linked folder or
/// because the source is a link an earlier `mirror` made (ADR-027).
#[test]
fn mirror_keeps_a_file_that_is_its_own_alias() {
    let linked = |home: &str| {
        std::os::unix::fs::symlink(".claude", format!("{home}/proj/.cursor")).unwrap();
    };
    for (state, args) in [
        ("both/set", &["mirror"][..]),
        ("both/set", &["mirror", "--format", "json"]),
        ("both/again", &["mirror", "--from", "codex"]),
        (
            "both/again",
            &["mirror", "--from", "cursor", "--format", "json"],
        ),
    ] {
        let change = |home: &str| {
            if state == "both/set" {
                linked(home);
            }
        };
        for (shown, code, before, after) in mirror_after(state, change, args) {
            assert_eq!(code, 0, "{args:?} {shown}");
            for file in ["agents/helper.md", "skills/review/SKILL.md"] {
                let path = format!("proj/.claude/{file}");
                assert!(before["files"][&path].is_string(), "{path}");
                assert_eq!(after["files"][&path], before["files"][&path], "{path}");
            }
        }
    }
}

/// `history` shows special characters in a label escaped, and answers even with a date or a letter
/// it would not print itself (ADR-023).
#[test]
fn a_hostile_snapshot_label_does_not_drive_the_terminal() {
    let fixtures: ColoredStateRuns =
        serde_json::from_str(&recorded(include_str!("fixtures/revert-runs.json"))).unwrap();
    let mut state = fixtures.states["claude/twice"].clone();
    state["tables"]["snapshots"][0]["label"] = json!("\u{e9}\u{1b}[2J\u{202e}\u{9b}");
    let home = "/tmp/ht-cli-hostile-label-rs";
    let _ = std::fs::remove_dir_all(home);
    std::fs::create_dir_all(format!("{home}/proj")).unwrap();
    let home = real(home);
    rebuild(&home, &state);
    for zone in ["UTC", "Europe/Paris"] {
        let env = Map::from_iter([("TZ".to_owned(), json!(zone))]);
        let mut host = InHomeWith {
            in_home: InHome {
                cwd: format!("{home}/proj"),
                home: home.clone(),
            },
            env: &env,
        };
        let args = ["history".to_owned()];
        match cli_rs::run(&mut host, "dist/bin.js", &args, &package_version()) {
            Outcome::Answer { stdout, .. } | Outcome::Acted { stdout, .. } => {
                assert!(
                    !stdout.contains(['\u{1b}', '\u{202e}', '\u{9b}']),
                    "{stdout:?}"
                );
            }
            Outcome::Original => panic!("{zone} handed back"),
        }
    }
    // Another command that holds, for a theme it does not know, refuses.
    let env = Map::from_iter([("HARNESSTAP_THEME".to_owned(), json!("odd"))]);
    for args in [&["history"][..], &["status"]] {
        let mut host = InHomeWith {
            in_home: InHome {
                cwd: format!("{home}/proj"),
                home: home.clone(),
            },
            env: &env,
        };
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        match cli_rs::run(&mut host, "dist/bin.js", &args, &package_version()) {
            Outcome::Answer { stdout, stderr, .. } | Outcome::Acted { stdout, stderr, .. } => {
                assert!(!(stdout + &stderr).contains(['\u{1b}', '\u{202e}', '\u{9b}']))
            }
            Outcome::Original => panic!("{args:?} handed back"),
        }
    }
}

/// A revert of a folder backup ends with an error when a path is not inside the root (ADR-024).
#[cfg(unix)]
#[test]
fn a_held_revert_never_follows_a_link_out() {
    let fixtures: ColoredStateRuns =
        serde_json::from_str(&recorded(include_str!("fixtures/revert-runs.json"))).unwrap();
    let state = &fixtures.states["claude/twice"];
    let id = state["tables"]["snapshots"][0]["id"].as_str().unwrap();
    let home = "/tmp/ht-cli-revert-link-rs";
    for (linked, json) in [(false, false), (true, false), (true, true)] {
        let _ = std::fs::remove_dir_all(home);
        std::fs::create_dir_all(format!("{home}/proj")).unwrap();
        let home = real(home);
        rebuild(&home, state);
        let agents = format!("{home}/proj/.claude/agents");
        let outside = format!("{home}/outside");
        if linked {
            std::fs::rename(&agents, &outside).unwrap();
            std::os::unix::fs::symlink(&outside, &agents).unwrap();
            std::fs::write(format!("{outside}/helper.md"), "mine").unwrap();
        }
        std::fs::create_dir_all(format!("{home}/.harnesstap/cache")).unwrap();
        std::fs::write(
            format!("{home}/.harnesstap/cache/host-plugin-view-backups.json"),
            json!({"version": 1, "backups": {id: {}}}).to_string(),
        )
        .unwrap();
        let mut host = InHome {
            cwd: format!("{home}/proj"),
            home: home.clone(),
        };
        let mut args = vec!["revert".to_owned(), id.to_owned()];
        if json {
            args.extend(["--format".to_owned(), "json".to_owned()]);
        }
        match cli_rs::run(&mut host, "dist/bin.js", &args, &package_version()) {
            Outcome::Original => assert!(!linked, "json {json}: handed back"),
            Outcome::Answer { stderr, code, .. } | Outcome::Acted { stderr, code, .. } => {
                assert!(linked, "{stderr}");
                assert_eq!(code, 1);
                assert!(stderr.contains("leads out of that folder"), "{stderr}");
                let kept = std::fs::read_to_string(format!("{outside}/helper.md")).unwrap();
                assert_eq!(kept, "mine");
            }
        }
    }
}

/// Special characters in a lockfile are printed escaped and left out of the hint, and a lockfile
/// that cannot be read ends the run with an error (ADR-023).
#[test]
fn a_hostile_lockfile_does_not_drive_the_terminal() {
    let home = "/tmp/ht-cli-hostile-lock-rs";
    let _ = std::fs::remove_dir_all(home);
    std::fs::create_dir_all(format!("{home}/proj")).unwrap();
    let run = |lock: &str, args: &[&str]| {
        std::fs::write(format!("{home}/proj/apm.lock.yaml"), lock).unwrap();
        let mut host = InHome {
            cwd: real(&format!("{home}/proj")),
            home: home.to_owned(),
        };
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        match cli_rs::run(&mut host, "dist/bin.js", &args, &package_version()) {
            Outcome::Answer { stdout, stderr, .. } | Outcome::Acted { stdout, stderr, .. } => {
                let out = stdout + &stderr;
                assert!(
                    !out.contains(['\u{1b}', '\u{202e}', '\u{9b}']),
                    "{args:?} {out:?}"
                );
                out
            }
            Outcome::Original => panic!("{args:?} handed back"),
        }
    };
    let lock = |root: &str| {
        format!(
            "lockfile_version: \"1\"\nroot: \"{root}\"\nplugins:\n  - name: \"a\\e[2J\\u202e\"\n    version: \"1\"\n"
        )
    };
    let out = run(&lock("x; id"), &["status"]);
    assert!(out.contains("  a\\u{1b}[2J\\u{202e}  (removed)"), "{out}");
    assert!(!out.contains("hint: ht apply"), "{out}");
    assert!(!run(&lock("--force"), &["status"]).contains("hint: ht apply"));
    assert!(run(&lock("one"), &["status"]).contains("hint: ht apply one --update"));
    let version = "lockfile_version: \"\\e[2J\"\n";
    for args in [
        &["status"][..],
        &["lock", "export", "--format", "cyclonedx"],
    ] {
        assert!(run(version, args).contains("\\u{1b}[2J"), "{args:?}");
        for unread in [
            "a: [\u{1b}[2J\n",
            "lockfile_version: \"1\"\nroot: !!binary G1sySg==\nplugins: []\n",
            "a: [\"\\e[2J\"\n",
            // A lone carriage return.
            "a: [x\rok\n",
        ] {
            let out = run(unread, args);
            assert!(
                out.contains("Invalid lockfile in "),
                "{args:?} {unread:?} {out}"
            );
            assert!(
                out.contains(": cannot be read."),
                "{args:?} {unread:?} {out}"
            );
        }
    }

    // A plugin source the port holds: the lockfile is judged before `status` is handed back.
    std::fs::create_dir_all(format!("{home}/proj/.claude-plugin")).unwrap();
    std::fs::write(
        format!("{home}/proj/.claude-plugin/plugin.json"),
        "{\"name\":\"odd\",\"version\":\"1.0.0\",\"description\":\"bad \\ud800\"}\n",
    )
    .unwrap();
    std::fs::create_dir_all(format!("{home}/proj/skills/s")).unwrap();
    std::fs::write(
        format!("{home}/proj/skills/s/SKILL.md"),
        "---\nname: s\ndescription: s\n---\nBody.\n",
    )
    .unwrap();
    let plain = "lockfile_version: \"1\"\nroot: \"x; id\"\nplugins: []\n";
    for held in [&lock("one"), plain, version] {
        let out = run(held, &["status"]);
        assert!(out.contains(": cannot be read."), "{held:?} {out}");
    }
    let mut host = InHome {
        cwd: real(&format!("{home}/proj")),
        home: home.to_owned(),
    };
    let safe = "lockfile_version: \"1\"\nroot: one\nplugins: []\n";
    std::fs::write(format!("{home}/proj/apm.lock.yaml"), safe).unwrap();
    let status = ["status".to_owned()];
    let outcome = cli_rs::run(&mut host, "dist/bin.js", &status, &package_version());
    assert!(matches!(outcome, Outcome::Original), "a safe one still is");
}

/// `tests/fixtures/scan-colored-runs.json` (`make-scan-fixtures.mjs --colored-only`): `scan`,
/// `--dry-run` and the `--global --dry-run` warning on a fresh library, and `scan` and
/// `--overwrite` on a scanned one, under the color settings.
#[test]
fn colored_scan_runs_match_the_original() {
    let counts = replay_colored_state_runs(
        include_str!("fixtures/scan-colored-runs.json"),
        "/tmp/ht-cli-scan-colored-rs",
    );
    assert_eq!(counts, (765, 243));
}

/// `tests/fixtures/scenario-colored-runs.json` (`make-fixtures.mjs --colored-scenarios-only`):
/// `help scenario` under the color settings. Every run is answered and matches, but for the
/// runs where Node warns that `NO_COLOR` is ignored.
#[test]
fn colored_scenario_runs_match_the_original() {
    let runs: Vec<ColoredRun> =
        serde_json::from_str(&recorded(include_str!("fixtures/scenario-colored-runs.json")))
            .expect("fixtures/scenario-colored-runs.json");
    let version = package_version();
    let (mut answered, mut colored, mut failures) = (0, 0, Vec::new());
    for run in &runs {
        let mut host = run;
        match cli_rs::run(&mut host, "dist/bin.js", &run.args, &version) {
            Outcome::Original => {
                if !run.stderr.contains("'NO_COLOR' env is ignored") {
                    failures.push(format!("{:?} {:?} handed back", run.args, run.env));
                }
            }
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
            } => {
                answered += 1;
                colored += usize::from(run.stdout.contains('\x1b'));
                if (stdout.as_str(), stderr.as_str(), code)
                    != (run.stdout.as_str(), run.stderr.as_str(), run.code)
                {
                    failures.push(format!(
                        "{:?} {:?}\n  want ({}) {:?} {:?}\n  got  ({code}) {stdout:?} {stderr:?}",
                        run.args, run.env, run.code, run.stdout, run.stderr
                    ));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_eq!((answered, colored), (280, 114), "of {}", runs.len());
}

/// `tests/fixtures/resource-write-colored-runs.json` (`make-resource-fixtures.mjs
/// --colored-writes-only`): every `resource delete` and `scope` run under the color settings.
#[test]
fn colored_resource_write_runs_match_the_original() {
    let counts = replay_colored_state_runs(
        include_str!("fixtures/resource-write-colored-runs.json"),
        "/tmp/ht-cli-resource-write-colored-rs",
    );
    assert_eq!(counts, (224, 36));
}

/// `tests/fixtures/profile-colored-runs.json` (`make-profile-fixtures.mjs --colored-only`):
/// every `profile list`, `ls` and `show` run without environment changes under the color
/// settings.
#[test]
fn colored_profile_runs_match_the_original() {
    let counts = replay_colored_state_runs(
        include_str!("fixtures/profile-colored-runs.json"),
        "/tmp/ht-cli-profile-colored-rs",
    );
    assert_eq!(counts, (461, 87));
}

/// `tests/fixtures/marketplace-colored-runs.json` (`make-marketplace-fixtures.mjs
/// --colored-only`): every marketplace run without extra variables under the color settings.
#[test]
fn colored_marketplace_runs_match_the_original() {
    let counts = replay_colored_state_runs(
        include_str!("fixtures/marketplace-colored-runs.json"),
        "/tmp/ht-cli-marketplace-colored-rs",
    );
    assert_eq!(counts, (541, 84));
}

/// `tests/fixtures/apply-runs.json` (`make-apply-fixtures.mjs`): `apply` and `install` with no
/// database or an empty one, across project manifests (none, empty, with an environment, `.apm/`
/// dependencies, profiles, bad YAML, one in a parent folder). An answered run must print and
/// leave what the original did; a run handed back must leave every file and row untouched.
#[test]
fn apply_runs_match_the_original() {
    let runs: Vec<HarnessRun> = serde_json::from_str(&recorded(include_str!("fixtures/apply-runs.json")))
        .expect("fixtures/apply-runs.json");
    let (answered, failures) = replay_apply_runs(&runs, "/tmp/ht-cli-apply-rs");
    let answered = answered.iter().filter(|a| **a).count();
    eprintln!("{answered} of {} apply runs answered", runs.len());
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // Handed back: `--global`, a manifest with `dependencies` (apm or MCP), an environment to
    // import, a default profile to install, bad YAML, `install --mcp` with an `apm.yml`. Any
    // other hand-back is a regression. A bare name's refused catalog lookup is answered.
    assert_eq!(answered, 348);
}

/// `tests/fixtures/apply-colored-runs.json` (`make-apply-fixtures.mjs --colored-only`): the
/// refusals of `apply` and `install` under the color settings. An answered run must match; a run
/// is handed back only when Node warns that `NO_COLOR` is ignored or the same run with colors off
/// is handed back too.
#[test]
fn colored_apply_runs_match_the_original() {
    let runs: Vec<HarnessRun> =
        serde_json::from_str(&recorded(include_str!("fixtures/apply-colored-runs.json")))
            .expect("fixtures/apply-colored-runs.json");
    let (answered, mut failures) = replay_apply_runs(&runs, "/tmp/ht-cli-apply-colored-rs");
    let plain: Vec<HarnessRun> = runs
        .iter()
        .map(|run| HarnessRun {
            args: run
                .args
                .iter()
                .filter(|a| *a != "--no-color")
                .cloned()
                .collect(),
            env: Map::new(),
            ..run.clone()
        })
        .collect();
    let (plain_answered, _) = replay_apply_runs(&plain, "/tmp/ht-cli-apply-colored-rs");
    for (i, run) in runs.iter().enumerate() {
        let warns = run.env.get("NO_COLOR") == Some(&json!("1"));
        if !answered[i] && !warns && plain_answered[i] {
            failures.push(format!("{:?} {:?} handed back", run.env, run.args));
        }
    }
    let colored = (0..runs.len())
        .filter(|&i| answered[i] && runs[i].stdout.contains('\x1b'))
        .count();
    let answered = answered.iter().filter(|a| **a).count();
    eprintln!(
        "{answered} of {} colored apply runs answered, {colored} in color",
        runs.len()
    );
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_eq!((answered, colored), (352, 96));
}

/// The sandbox in a HOME of its own with `env` on top.
struct InHomeWith<'a> {
    in_home: InHome,
    env: &'a Map<String, Value>,
}

impl Host for InHomeWith<'_> {
    fn var(&self, name: &str) -> Option<String> {
        match self.env.get(name) {
            Some(v) => v.as_str().map(str::to_string),
            None => self.in_home.var(name),
        }
    }
    fn stdout_is_tty(&self) -> bool {
        false
    }
    fn stderr_is_tty(&self) -> bool {
        false
    }
    fn stdin_is_tty(&self) -> bool {
        false
    }
    fn cwd(&self) -> Option<String> {
        self.in_home.cwd()
    }
    fn parent_id(&self) -> Option<u32> {
        Some(PARENT_ID)
    }
    fn profile_names(&mut self) -> ProfileNames {
        ProfileNames::Names(Vec::new())
    }
    fn telemetry_prologue(&mut self, _: &[String]) {}
}

/// Replays apply runs, each in a HOME of its own under `base`: whether each was answered, and
/// what differs from the recording.
fn replay_apply_runs(runs: &[HarnessRun], base: &str) -> (Vec<bool>, Vec<String>) {
    let version = package_version();
    let _ = std::fs::remove_dir_all(base);
    let (mut answered, mut failures) = (Vec::new(), Vec::new());
    for (i, run) in runs.iter().enumerate() {
        let home = format!("{base}/{i}");
        std::fs::create_dir_all(format!("{home}/proj")).unwrap();
        rebuild(&home, &run.before);
        let before = harness_snapshot(&home);
        let mut host = InHomeWith {
            in_home: InHome {
                cwd: real(&format!("{home}/proj")),
                home: home.clone(),
            },
            env: &run.env,
        };
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &version);
        let after = harness_snapshot(&home);
        answered.push(outcome != Outcome::Original);
        match outcome {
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
            } => {
                let got = (norm(&stdout, &home, true), norm(&stderr, &home, true), code);
                let want = (run.stdout.clone(), run.stderr.clone(), run.code);
                if got != want {
                    failures.push(format!(
                        "[{}] {:?}\n  want ({}) {:?} {:?}\n  got  ({}) {:?} {:?}",
                        run.state, run.args, want.2, want.0, want.1, got.2, got.0, got.1
                    ));
                }
                let left = if run.after.is_null() {
                    before
                } else {
                    sorted(run.after.clone())
                };
                if after != left {
                    failures.push(format!(
                        "[{}] {:?} state\n  want {left}\n  got  {after}",
                        run.state, run.args
                    ));
                }
            }
            Outcome::Original => {
                if after != before {
                    failures.push(format!(
                        "[{}] {:?} handed back after writing\n  before {before}\n  after  {after}",
                        run.state, run.args
                    ));
                }
            }
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
    let _ = std::fs::remove_dir_all(base);
    (answered, failures)
}

/// `apply` into a project whose `.claude/settings.json` only `JSON.parse` reads (a lone surrogate,
/// a number past `f64`): the keys recorded after the write would count the user's as ours, so the
/// run hands back before writing anything. The plain file is written as the original does.
#[test]
fn apply_hands_back_on_claude_settings_only_json_parse_reads() {
    let runs: Vec<HarnessRun> =
        serde_json::from_str(&recorded(include_str!("fixtures/apply-local-runs.json")))
            .expect("fixtures/apply-local-runs.json");
    let base = "/tmp/ht-cli-apply-settings-rs";
    let _ = std::fs::remove_dir_all(base);
    for (i, (settings, answered)) in [
        ("{}\n", true),
        ("{\"x\":\"\\ud800\"}\n", false),
        ("{\"x\":1e400}\n", false),
    ]
    .into_iter()
    .enumerate()
    {
        let run = runs
            .iter()
            .find(|r| r.state == "claude/full" && r.args == ["apply", "demo"])
            .unwrap();
        // A hook in the plugin, so the apply writes `.claude/settings.json`.
        let mut state = run.before.clone();
        let tables = &mut state["tables"];
        let plugin_id = tables["plugin_resources"][0]["plugin_id"].clone();
        let mut resource = tables["resources"][0].clone();
        resource["id"] = json!("01M96FBF2DZZZZZZZZZZZZZENV");
        resource["type"] = json!("hook");
        resource["name"] = json!("MODE");
        resource["content"] = json!("");
        resource["metadata"] = json!("{\"event\":\"Stop\",\"command\":\"true\"}");
        resource["source"] = json!(".claude/settings.json");
        resource["content_hash"] = json!("");
        resource["content_blob_ref"] = json!("");
        tables["resources"].as_array_mut().unwrap().push(resource);
        tables["plugin_resources"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "plugin_id": plugin_id,
                "resource_id": "01M96FBF2DZZZZZZZZZZZZZENV",
                "order": 99,
                "harness_scope": "all",
            }));
        let home = format!("{base}/{i}");
        std::fs::create_dir_all(format!("{home}/proj")).unwrap();
        rebuild(&home, &state);
        std::fs::write(format!("{home}/proj/.claude/settings.json"), settings).unwrap();
        let before = harness_snapshot(&home);
        let mut host = InHome {
            cwd: real(&format!("{home}/proj")),
            home: home.clone(),
        };
        let args = ["apply", "demo", "--on-conflict", "replace"].map(str::to_owned);
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &args, &package_version());
        assert_eq!(
            !matches!(outcome, Outcome::Original),
            answered,
            "{settings}"
        );
        if answered {
            let written =
                std::fs::read_to_string(format!("{home}/proj/.claude/settings.json")).unwrap();
            assert!(written.contains("\"Stop\""), "{written} {outcome:?}");
        } else {
            assert_eq!(harness_snapshot(&home), before, "{settings} wrote");
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
    let _ = std::fs::remove_dir_all(base);
}

/// `tests/fixtures/apply-local-runs.json` (`make-apply-local-fixtures.mjs`): `apply <plugin>` of
/// local library plugins (one resource or several, an MCP server, Unicode names, two plugins, a
/// dependency, a stale file, an edited file) into bare, Claude, manifest and conflicting
/// projects. An answered run must print and leave what the original did; a run handed back must
/// leave every file and row untouched.
#[test]
fn apply_local_runs_match_the_original() {
    let runs: Vec<HarnessRun> =
        serde_json::from_str(&recorded(include_str!("fixtures/apply-local-runs.json")))
            .expect("fixtures/apply-local-runs.json");
    let version = package_version();
    let base = "/tmp/ht-cli-apply-local-rs";
    let _ = std::fs::remove_dir_all(base);
    let (mut answered, mut failures) = (0, Vec::new());
    for (i, run) in runs.iter().enumerate() {
        let home = format!("{base}/{i}");
        std::fs::create_dir_all(format!("{home}/proj")).unwrap();
        rebuild(&home, &run.before);
        let before = harness_snapshot(&home);
        let mut host = InHome {
            cwd: real(&format!("{home}/proj")),
            home: home.clone(),
        };
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &version);
        let after = harness_snapshot(&home);
        match outcome {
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
            } => {
                answered += 1;
                let got = (norm(&stdout, &home, true), norm(&stderr, &home, true), code);
                let want = (run.stdout.clone(), run.stderr.clone(), run.code);
                if got != want {
                    failures.push(format!(
                        "[{}] {:?}\n  want ({}) {:?} {:?}\n  got  ({}) {:?} {:?}",
                        run.state, run.args, want.2, want.0, want.1, got.2, got.0, got.1
                    ));
                }
                let left = if run.after.is_null() {
                    before
                } else {
                    sorted(run.after.clone())
                };
                if after != left {
                    failures.push(format!(
                        "[{}] {:?} state\n  want {left}\n  got  {after}",
                        run.state, run.args
                    ));
                }
            }
            Outcome::Original => {
                if after != before {
                    failures.push(format!(
                        "[{}] {:?} handed back after writing\n  before {before}\n  after  {after}",
                        run.state, run.args
                    ));
                }
            }
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
    let _ = std::fs::remove_dir_all(base);
    eprintln!("{answered} of {} apply-local runs answered", runs.len());
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // Handed back: a plugin with a dependency (catalog installs, pin syncs), a Claude Code plugin
    // config on claude-code (held by `generateFiles`), `--explain`, `--on-conflict prompt`, and
    // a selector not in the library that reaches the catalog (a bare name's refused lookup is
    // answered). Any other hand-back is a regression.
    assert_eq!(answered, 208);
}

/// `tests/fixtures/manifest-apply-runs.json` (`make-manifest-apply-fixtures.mjs`): `apply`,
/// `install` and `compile` with no selector, on an `apm.yml` with `.apm/` primitives (the
/// rust/app-cases `w-apply-*` trees and variants: no, unknown or one target, the manifest in the
/// parent folder, a conflicting AGENTS.md, an org policy, a profile, an environment, MCP
/// servers inline and from the registry), fresh, with an empty database, applied once (then edited, a primitive removed or a
/// deployed file edited) and with a profile plugin of the same name. An answered run must print
/// and leave what the original did; a run handed back must leave every file and row untouched.
#[test]
fn manifest_apply_runs_match_the_original() {
    let runs: Vec<HarnessRun> =
        serde_json::from_str(&recorded(include_str!("fixtures/manifest-apply-runs.json")))
            .expect("fixtures/manifest-apply-runs.json");
    let (answered, failures) = replay_apply_runs(&runs, "/tmp/ht-cli-manifest-apply-rs");
    let answered = answered.iter().filter(|a| **a).count();
    eprintln!("{answered} of {} manifest apply runs answered", runs.len());
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // Handed back: `--explain`, an environment to import or a default profile to install (both
    // skipped on a dry run), an MCP server from the registry. Any other hand-back is a
    // regression.
    assert_eq!(answered, 243);
}

/// A lock the manifest's dependency graph cannot read (a folder, or a file with no read
/// permission) makes the original throw Node's `EISDIR` or `EACCES` text: `apply`, `install` and
/// `compile` from `apm.yml` hand those back with every file and row untouched. `--update` skips
/// that read, and the apply's own lock read hands back too.
#[test]
fn manifest_apply_hands_back_on_a_lock_it_cannot_read() {
    use std::os::unix::fs::PermissionsExt;
    let runs: Vec<HarnessRun> =
        serde_json::from_str(&recorded(include_str!("fixtures/manifest-apply-runs.json")))
            .expect("fixtures/manifest-apply-runs.json");
    let fresh = runs
        .iter()
        .find(|r| r.state == "six/fresh" && r.args == ["apply"])
        .unwrap();
    let base = "/tmp/ht-cli-manifest-lock-rs";
    let _ = std::fs::remove_dir_all(base);
    let argvs: [&[&str]; 4] = [
        &["apply", "--on-conflict", "replace"],
        &["apply", "--dry-run"],
        &["install", "--update"],
        &["compile", "-t", "claude"],
    ];
    let mut i = 0;
    for kind in ["folder", "unreadable"] {
        for args in argvs {
            let home = format!("{base}/{i}");
            i += 1;
            std::fs::create_dir_all(format!("{home}/proj")).unwrap();
            rebuild(&home, &fresh.before);
            let lock = format!("{home}/proj/apm.lock.yaml");
            if kind == "folder" {
                std::fs::create_dir(&lock).unwrap();
            } else {
                std::fs::write(&lock, "lockfile_version: \"1\"\n").unwrap();
            }
            // Before the permission change: the snapshot reads every file.
            let before = harness_snapshot(&home);
            if kind == "unreadable" {
                std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o000)).unwrap();
                // Root reads it anyway: nothing to check there.
                if std::fs::read(&lock).is_ok() {
                    continue;
                }
            }
            let mut host = InHome {
                cwd: real(&format!("{home}/proj")),
                home: home.clone(),
            };
            let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
            let outcome = cli_rs::run(&mut host, "dist/bin.js", &args, &package_version());
            if kind == "unreadable" {
                std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o644)).unwrap();
            }
            assert_eq!(outcome, Outcome::Original, "{kind} {args:?}");
            assert_eq!(harness_snapshot(&home), before, "{kind} {args:?} wrote");
        }
    }
    let _ = std::fs::remove_dir_all(base);
}

/// Off the sandbox, an apply of a local plugin goes to the original before writing when the
/// original would report it to telemetry. On a terminal, in color and with the wizard forced on
/// (nothing here conflicts, so there is nothing to ask) it is answered.
#[test]
fn apply_local_off_the_sandbox_hands_back_before_writing() {
    struct Off(InHome, &'static str);
    impl Host for Off {
        fn var(&self, name: &str) -> Option<String> {
            match (self.1, name) {
                ("telemetry", "HARNESSTAP_TELEMETRY") => Some("1".into()),
                ("colored", "FORCE_COLOR") => Some("1".into()),
                ("colored", "NO_COLOR") => None,
                ("wizard", "HARNESSTAP_FORCE_WIZARD") => Some("1".into()),
                ("wizard", "CI" | "HARNESSTAP_NO_INTERACTIVE") => None,
                _ => self.0.var(name),
            }
        }
        fn stdout_is_tty(&self) -> bool {
            self.1 == "tty"
        }
        fn stdout_columns(&self) -> Option<u32> {
            Some(100)
        }
        fn stderr_is_tty(&self) -> bool {
            false
        }
        fn stdin_is_tty(&self) -> bool {
            false
        }
        fn cwd(&self) -> Option<String> {
            self.0.cwd()
        }
        fn profile_names(&mut self) -> ProfileNames {
            ProfileNames::Names(Vec::new())
        }
        fn telemetry_prologue(&mut self, _: &[String]) {}
    }
    let runs: Vec<HarnessRun> =
        serde_json::from_str(&recorded(include_str!("fixtures/apply-local-runs.json")))
            .expect("fixtures/apply-local-runs.json");
    let find = |args: &[&str]| {
        runs.iter()
            .find(|r| r.state == "bare/one" && r.args == args)
            .unwrap()
    };
    let human = find(&["apply", "demo", "--target", "claude-code"]);
    let json = find(&[
        "apply",
        "demo",
        "--target",
        "claude-code",
        "--format",
        "json",
    ]);
    let base = "/tmp/ht-cli-apply-local-host-rs";
    let _ = std::fs::remove_dir_all(base);
    let cases = [
        ("telemetry", human, false),
        ("telemetry", json, false),
        ("tty", human, true),
        ("tty", json, true),
        ("colored", human, true),
        ("colored", json, true),
        ("wizard", human, true),
    ];
    for (i, (kind, run, answered)) in cases.into_iter().enumerate() {
        let home = format!("{base}/{i}");
        std::fs::create_dir_all(format!("{home}/proj")).unwrap();
        rebuild(&home, &run.before);
        let before = harness_snapshot(&home);
        let mut host = Off(
            InHome {
                cwd: real(&format!("{home}/proj")),
                home: home.clone(),
            },
            kind,
        );
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &package_version());
        assert_eq!(
            !matches!(outcome, Outcome::Original),
            answered,
            "{kind} {:?}",
            run.args
        );
        if !answered {
            assert_eq!(
                harness_snapshot(&home),
                before,
                "{kind} {:?} wrote",
                run.args
            );
        }
    }
    let _ = std::fs::remove_dir_all(base);
}

/// The sandbox with the wizard forced on and neither `CI` nor `HARNESSTAP_NO_INTERACTIVE`, as
/// on a developer's terminal.
struct Wizard(InHome);
impl Host for Wizard {
    fn var(&self, name: &str) -> Option<String> {
        match name {
            "HARNESSTAP_FORCE_WIZARD" => Some("1".into()),
            "CI" | "HARNESSTAP_NO_INTERACTIVE" => None,
            _ => self.0.var(name),
        }
    }
    fn stdout_is_tty(&self) -> bool {
        false
    }
    fn stderr_is_tty(&self) -> bool {
        false
    }
    fn stdin_is_tty(&self) -> bool {
        false
    }
    fn cwd(&self) -> Option<String> {
        self.0.cwd()
    }
    fn profile_names(&mut self) -> ProfileNames {
        ProfileNames::Names(Vec::new())
    }
    fn telemetry_prologue(&mut self, _: &[String]) {}
}

/// Off the sandbox: with colors on, a human `apply` with nothing to apply (its destination line
/// is styled) and JSON are answered; with the wizard
/// forced on, an `apply` with nothing to apply would prompt, so it goes to the original unless
/// it is JSON.
#[test]
fn apply_off_the_sandbox_hands_back_before_writing() {
    let runs: Vec<HarnessRun> = serde_json::from_str(&recorded(include_str!("fixtures/apply-runs.json")))
        .expect("fixtures/apply-runs.json");
    let find = |state: &str, args: &[&str]| {
        runs.iter()
            .find(|r| r.state == state && r.args == args)
            .unwrap()
    };
    let base = "/tmp/ht-cli-apply-host-rs";
    let _ = std::fs::remove_dir_all(base);
    let human = find("empty/fresh", &["apply"]);
    let json = find("empty/fresh", &["apply", "--format", "json"]);
    let missing = find("empty/fresh", &["apply", "--project", "missing"]);
    let cases = [
        ("colored", human, true),
        ("colored", json, true),
        ("colored", missing, true),
        ("wizard", human, false),
        ("wizard", json, true),
        ("wizard", find("empty/fresh", &["install"]), false),
    ];
    for (i, (kind, run, answered)) in cases.into_iter().enumerate() {
        let home = format!("{base}/{i}");
        std::fs::create_dir_all(format!("{home}/proj")).unwrap();
        rebuild(&home, &run.before);
        let before = harness_snapshot(&home);
        let inner = InHome {
            cwd: real(&format!("{home}/proj")),
            home: home.clone(),
        };
        let outcome = if kind == "colored" {
            cli_rs::run(
                &mut Colored(inner),
                "dist/bin.js",
                &run.args,
                &package_version(),
            )
        } else {
            cli_rs::run(
                &mut Wizard(inner),
                "dist/bin.js",
                &run.args,
                &package_version(),
            )
        };
        assert_eq!(
            !matches!(outcome, Outcome::Original),
            answered,
            "{kind} {:?}",
            run.args
        );
        if !answered {
            assert_eq!(
                harness_snapshot(&home),
                before,
                "{kind} {:?} wrote",
                run.args
            );
        }
    }
    let _ = std::fs::remove_dir_all(base);
}

#[derive(Deserialize)]
struct EnvironmentRun {
    state: String,
    args: Vec<String>,
    /// Variables the run adds to the sandbox's environment.
    env: Option<BTreeMap<String, String>>,
    stdout: String,
    stderr: String,
    code: u8,
    /// Absent when the original left every file and row as it found them.
    after: Option<Value>,
}

#[derive(Deserialize)]
struct EnvironmentRuns {
    /// Each state's files and rows before a run.
    states: Map<String, Value>,
    runs: Vec<EnvironmentRun>,
}

/// Replays runs recorded from named states, each in a HOME of its own under `base`: the runs
/// handed back. An answered run must print and leave what the original did; a run handed back
/// must leave every file and row as it found them.
fn replay_runs_from_states(fixtures: &ProfileRuns, base: &str) -> Vec<String> {
    let version = package_version();
    let _ = std::fs::remove_dir_all(base);
    let (mut handed_back, mut failures) = (Vec::new(), Vec::new());
    for (i, run) in fixtures.runs.iter().enumerate() {
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        let home = real(&format!("{base}/{i}"));
        rebuild(&home, &fixtures.states[&run.state]);
        let before = harness_snapshot(&home);
        let mut host = InHomeWith {
            in_home: InHome {
                cwd: real(&format!("{home}/proj")),
                home: home.clone(),
            },
            env: &run.env,
        };
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &version);
        let after = harness_snapshot(&home);
        let env = if run.env.is_empty() {
            String::new()
        } else {
            format!(" {}", Value::Object(run.env.clone()))
        };
        let label = format!("[{}] {}{env}", run.state, run.args.join(" "));
        match outcome {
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
            } => {
                let got = (norm(&stdout, &home, true), norm(&stderr, &home, true), code);
                if got != (run.stdout.clone(), run.stderr.clone(), run.code) {
                    failures.push(format!(
                        "{label}\n  want ({}) {:?} {:?}\n  got  ({}) {:?} {:?}",
                        run.code, run.stdout, run.stderr, got.2, got.0, got.1
                    ));
                }
                let mut want = run.after.clone().map_or_else(|| before.clone(), sorted);
                // Written by the telemetry prologue, which this host leaves out.
                if let Some(files) = want["files"].as_object_mut() {
                    files.remove(".harnesstap/telemetry-state.json");
                }
                #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
                let mut after = after;
                // These files hold the HOME's real path, which is not the recorded one on macOS
                // (`/tmp` is a link there), and their hashes cover it.
                #[cfg(target_os = "macos")]
                for side in [&mut want, &mut after] {
                    let rows = side["tables"]["resource_materializations"].as_array_mut();
                    for row in rows.into_iter().flatten() {
                        if [
                            ".claude/plugins/installed_plugins.json",
                            ".dsh/cordis.patch.yml",
                        ]
                        .iter()
                        .any(|path| row["path"] == *path)
                        {
                            row["generated_hash"] = "<hash of a path>".into();
                        }
                    }
                }
                if after != want {
                    failures.push(format!("{label} state\n  want {want}\n  got  {after}"));
                }
            }
            Outcome::Original => {
                if after != before {
                    failures.push(format!(
                        "{label} handed back after writing\n  before {before}\n  after  {after}"
                    ));
                }
                handed_back.push(label);
            }
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
    let _ = std::fs::remove_dir_all(base);
    eprintln!("handed back:\n  {}", handed_back.join("\n  "));
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    handed_back
}

/// `tests/fixtures/environment-runs.json` (`make-environment-fixtures.mjs`): `environment
/// list`, `show` and `status` with no database, an empty one, a library of environments (env
/// vars, model configs, permissions, secret refs, plugin references), the same with non-ASCII
/// names, and active environments set globally, by `HARNESSTAP_LOCAL_ENVIRONMENT` and by
/// session files, with and without the variables they expect. An answered run must print and
/// leave what the original did; a run handed back must leave every file and row as it found
/// them.
#[test]
fn environment_runs_match_the_original() {
    let fixtures: ProfileRuns =
        serde_json::from_str(&recorded(include_str!("fixtures/environment-runs.json")))
            .expect("fixtures/environment-runs.json");
    let handed_back = replay_runs_from_states(&fixtures, "/tmp/ht-cli-env-rs-runs");
    // Tables with text whose width is not measured, and keychain secret refs.
    assert_eq!(
        handed_back,
        [
            "[uni] environment list",
            "[uni] environment list -s caf\u{e9}",
            "[uni] environment show caf\u{e9}",
            "[uni] environment status",
            "[keyed] environment status",
            "[keyed] environment status --format json",
        ]
    );
    assert_eq!(fixtures.runs.len() - handed_back.len(), 117, "answered");
}

/// `tests/fixtures/environment-write-runs.json` (`make-environment-fixtures.mjs --write`):
/// `environment create`, `edit`, `delete`, `use` and `show --plugin` with no database, an empty
/// one, and a library whose plugins need env keys, declare MCP servers and agents and depend on
/// each other (a cycle, a missing plugin, conflicting versions), from a tracked project with its
/// plugin applied, an untracked one, a harness set, preferred or found on disk, and with the
/// files `use` writes blocked.
#[test]
fn environment_write_runs_match_the_original() {
    let fixtures: ProfileRuns =
        serde_json::from_str(&recorded(include_str!("fixtures/environment-write-runs.json")))
            .expect("fixtures/environment-write-runs.json");
    let handed_back = replay_runs_from_states(&fixtures, "/tmp/ht-cli-env-write-rs");
    // A message `failCaught` rewords, tables with text whose width is not measured, and a file
    // `use` cannot write.
    assert_eq!(
        handed_back,
        [
            "[nodb] environment status --plugins fatal: x",
            "[empty] environment status --plugins fatal: x",
            "[work] environment edit blank --var A=1 --var fatal: x",
            "[uni] environment edit caf\u{e9} --var A=1",
            "[uni] environment edit staging --var K=\u{e9}t\u{e9}",
            "[blocked] environment use staging",
            "[blocked] environment use staging --format json",
            "[blocked] environment use staging --local",
            "[blocked] environment use staging --local --format json",
        ]
    );
    assert_eq!(fixtures.runs.len() - handed_back.len(), 267, "answered");
}

/// `tests/fixtures/harness-sync-runs.json` (`make-sync-fixtures.mjs`): `harness sync` of homes
/// never synced, synced and then edited by the user, holding files of the user's where it
/// writes, with host plugins, applied profiles and up to twelve harnesses, and of projects with
/// and without a git origin or their own harness set, in every plugin resource mode and dry.
#[test]
fn harness_sync_runs_match_the_original() {
    let fixtures: ProfileRuns =
        serde_json::from_str(&recorded(include_str!("fixtures/harness-sync-runs.json")))
            .expect("fixtures/harness-sync-runs.json");
    // The recorder's own folder: some hashes cover paths.
    let handed_back = replay_runs_from_states(&fixtures, "/tmp/ht-cli-sync");
    // A project to move to the git origin it now has.
    assert_eq!(
        handed_back,
        [
            "[project-moved] harness sync --project .",
            "[project-moved] harness sync --project . --format json",
            "[project-moved] harness sync --project . --dry-run --format json",
            "[project-moved] harness sync --project . --plugin-resources copy --format json",
        ]
    );
    assert_eq!(fixtures.runs.len() - handed_back.len(), 238, "answered");
}

/// With colors on (off a terminal), human output is styled; on a TTY, human output hands back
/// (tables are sized to the terminal). Each hand-back leaves files and rows as they were (no
/// database is made); JSON and plain errors are still answered.
#[test]
fn environment_runs_off_the_sandbox_hand_back_before_writing() {
    struct Tty(InHome);
    impl Host for Tty {
        fn var(&self, name: &str) -> Option<String> {
            self.0.var(name)
        }
        fn stdout_is_tty(&self) -> bool {
            true
        }
        fn stdout_columns(&self) -> Option<u32> {
            None
        }
        fn stderr_is_tty(&self) -> bool {
            false
        }
        fn stdin_is_tty(&self) -> bool {
            false
        }
        fn cwd(&self) -> Option<String> {
            self.0.cwd()
        }
        fn profile_names(&mut self) -> ProfileNames {
            ProfileNames::Names(Vec::new())
        }
        fn telemetry_prologue(&mut self, _: &[String]) {}
    }
    let fixtures: ProfileRuns =
        serde_json::from_str(&recorded(include_str!("fixtures/environment-runs.json")))
            .expect("fixtures/environment-runs.json");
    let base = "/tmp/ht-cli-env-hosts-rs";
    let _ = std::fs::remove_dir_all(base);
    // (state, argv, TTY rather than colors, answered)
    let cases: [(&str, &[&str], bool, bool); 9] = [
        ("nodb", &["environment", "list"], false, true),
        ("nodb", &["environment", "status"], false, true),
        ("nodb", &["environment", "show"], false, true),
        ("ascii", &["environment", "show", "staging"], false, true),
        (
            "ascii",
            &["environment", "list", "--format", "json"],
            false,
            true,
        ),
        ("ascii", &["environment", "list"], true, false),
        ("active", &["environment", "status"], true, false),
        (
            "active",
            &["environment", "status", "--format", "json"],
            true,
            true,
        ),
        (
            "ascii",
            &["environment", "show", "staging", "--format", "json"],
            true,
            true,
        ),
    ];
    for (i, (state, args, tty, answered)) in cases.into_iter().enumerate() {
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        let home = real(&format!("{base}/{i}"));
        rebuild(&home, &fixtures.states[state]);
        let before = harness_snapshot(&home);
        let in_home = InHome {
            cwd: real(&format!("{home}/proj")),
            home: home.clone(),
        };
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let outcome = if tty {
            cli_rs::run(&mut Tty(in_home), "dist/bin.js", &args, &package_version())
        } else {
            cli_rs::run(
                &mut Colored(in_home),
                "dist/bin.js",
                &args,
                &package_version(),
            )
        };
        assert_eq!(
            !matches!(outcome, Outcome::Original),
            answered,
            "tty={tty} {args:?}"
        );
        if !answered {
            assert_eq!(harness_snapshot(&home), before, "tty={tty} {args:?} wrote");
        }
    }
    let _ = std::fs::remove_dir_all(base);
}

/// `tests/fixtures/marketplace-runs.json` (`make-marketplace-fixtures.mjs`): `marketplace list`
/// and `show` with no config, an empty one, registered marketplaces (repeated names, entries
/// `parseMarketplaces` drops, tracked branches) with stored catalogs (mixed and repeated
/// flavors, commit-sha versions, warnings, unreadable, `null`, no `plugins` array), Claude's
/// `known_marketplaces.json` with every source kind (which neither command reads), catalogs
/// from before `indexVersion` 2, non-ASCII names, catalog fields that are not strings, a legacy
/// `config.json`, a broken and a `null` config, and bad options. An answered run must print and
/// leave what the original did; a run handed back must leave every file as it found it.
#[test]
fn marketplace_runs_match_the_original() {
    struct WithEnv<'a>(InHome, &'a BTreeMap<String, String>);
    impl Host for WithEnv<'_> {
        fn var(&self, name: &str) -> Option<String> {
            self.1.get(name).cloned().or_else(|| self.0.var(name))
        }
        fn stdout_is_tty(&self) -> bool {
            false
        }
        fn stderr_is_tty(&self) -> bool {
            false
        }
        fn stdin_is_tty(&self) -> bool {
            false
        }
        fn cwd(&self) -> Option<String> {
            self.0.cwd()
        }
        fn profile_names(&mut self) -> ProfileNames {
            ProfileNames::Names(Vec::new())
        }
        fn telemetry_prologue(&mut self, _: &[String]) {}
    }
    let fixtures: EnvironmentRuns =
        serde_json::from_str(&recorded(include_str!("fixtures/marketplace-runs.json")))
            .expect("fixtures/marketplace-runs.json");
    let version = package_version();
    let base = "/tmp/ht-cli-mkt-rs-runs";
    let _ = std::fs::remove_dir_all(base);
    let no_vars = BTreeMap::new();
    let (mut handed_back, mut failures) = (Vec::new(), Vec::new());
    for (i, run) in fixtures.runs.iter().enumerate() {
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        let home = real(&format!("{base}/{i}"));
        rebuild(&home, &fixtures.states[&run.state]);
        let before = harness_snapshot(&home);
        let mut host = WithEnv(
            InHome {
                cwd: real(&format!("{home}/proj")),
                home: home.clone(),
            },
            run.env.as_ref().unwrap_or(&no_vars),
        );
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &version);
        let after = harness_snapshot(&home);
        let mut label = format!("[{}] {}", run.state, run.args.join(" "));
        if let Some(env) = &run.env {
            label.push_str(&format!(" {env:?}"));
        }
        match outcome {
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
            } => {
                let got = (norm(&stdout, &home, true), norm(&stderr, &home, true), code);
                if got != (run.stdout.clone(), run.stderr.clone(), run.code) {
                    failures.push(format!(
                        "{label}\n  want ({}) {:?} {:?}\n  got  ({}) {:?} {:?}",
                        run.code, run.stdout, run.stderr, got.2, got.0, got.1
                    ));
                }
                let want = run.after.clone().map_or_else(|| before.clone(), sorted);
                if after != want {
                    failures.push(format!("{label} state\n  want {want}\n  got  {after}"));
                }
            }
            Outcome::Original => {
                if after != before {
                    failures.push(format!("{label} handed back after writing"));
                }
                handed_back.push(label);
            }
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
    let _ = std::fs::remove_dir_all(base);
    eprintln!("handed back:\n  {}", handed_back.join("\n  "));
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // What the original throws past the action (an invalid `--format`, an unknown `show` name,
    // with `--refresh` too, and catalog fields it cannot read), `--refresh`, catalogs from
    // before `indexVersion` 2 (rewritten), and catalogs or fields the port does not read
    // (not strings, `warnings` not an array of strings, an infinite number, a `\ud800`).
    assert_eq!(
        handed_back,
        [
            "[none] marketplace list --format xml",
            "[none] marketplace show alpha",
            "[none] marketplace show alpha --format json",
            "[none] marketplace show alpha --refresh",
            "[none] marketplace show alpha --format xml",
            "[empty] marketplace show x",
            "[empty] marketplace show x --format json",
            "[reg] marketplace list --format xml",
            "[reg] marketplace show unknown-platform",
            "[reg] marketplace show unknown-platform --format json",
            "[reg] marketplace show nope",
            "[reg] marketplace show nope --format json",
            "[reg] marketplace show ",
            "[reg] marketplace show alpha --format xml",
            "[reg] marketplace show nope --format xml",
            "[reg] marketplace show alpha --refresh",
            "[reg] marketplace show alpha --refresh --format json",
            "[reg] marketplace show nope --refresh",
            "[claude] marketplace show claude-gh",
            "[claude] marketplace show claude-gh --format json",
            "[claude] marketplace show cursor-public",
            "[claudeonly] marketplace show claude-gh",
            "[claudeonly] marketplace show claude-gh --format json",
            "[claudeonly] marketplace show cursor-public",
            "[claudeonly] marketplace show cursor-public --format json",
            "[stale] marketplace list",
            "[stale] marketplace list --format json",
            "[stale] marketplace show old",
            "[stale] marketplace show old --format json",
            "[stale] marketplace show v1",
            "[stale] marketplace show v1 --format json",
            "[odd] marketplace list",
            "[odd] marketplace list --format json",
            "[odd] marketplace show num-version",
            "[odd] marketplace show warn-string",
            "[odd] marketplace show warn-string --format json",
            "[odd] marketplace show warn-mixed",
            "[odd] marketplace show warn-mixed --format json",
            "[odd] marketplace show item-null",
            "[odd] marketplace show num-flavor",
            "[odd] marketplace show infinite",
            "[odd] marketplace show infinite --format json",
            "[odd] marketplace show surrogate",
            "[odd] marketplace show surrogate --format json",
            "[odd] marketplace show num-desc",
            "[odd] marketplace show plugins-ok",
            "[broken] marketplace show x",
        ]
    );
    assert_eq!(fixtures.runs.len() - handed_back.len(), 69, "answered");
}

/// With colors on (off a terminal), tables and `ui` lines are answered in color, and on a TTY
/// sized to it; with the wizard forced and neither `CI` nor
/// `HARNESSTAP_NO_INTERACTIVE` set (the sandbox sets both), human `show` hands back (the browse
/// picker). Nothing is written either way.
#[test]
fn marketplace_runs_off_the_sandbox_are_answered() {
    struct Wizard(InHome);
    impl Host for Wizard {
        fn var(&self, name: &str) -> Option<String> {
            match name {
                "HARNESSTAP_FORCE_WIZARD" => Some("1".into()),
                "CI" | "HARNESSTAP_NO_INTERACTIVE" => None,
                _ => self.0.var(name),
            }
        }
        fn stdout_is_tty(&self) -> bool {
            false
        }
        fn stderr_is_tty(&self) -> bool {
            false
        }
        fn stdin_is_tty(&self) -> bool {
            false
        }
        fn cwd(&self) -> Option<String> {
            self.0.cwd()
        }
        fn profile_names(&mut self) -> ProfileNames {
            ProfileNames::Names(Vec::new())
        }
        fn telemetry_prologue(&mut self, _: &[String]) {}
    }
    struct Tty(InHome);
    impl Host for Tty {
        fn var(&self, name: &str) -> Option<String> {
            self.0.var(name)
        }
        fn stdout_is_tty(&self) -> bool {
            true
        }
        fn stdout_columns(&self) -> Option<u32> {
            Some(100)
        }
        fn stderr_is_tty(&self) -> bool {
            false
        }
        fn stdin_is_tty(&self) -> bool {
            false
        }
        fn cwd(&self) -> Option<String> {
            self.0.cwd()
        }
        fn profile_names(&mut self) -> ProfileNames {
            ProfileNames::Names(Vec::new())
        }
        fn telemetry_prologue(&mut self, _: &[String]) {}
    }
    let fixtures: EnvironmentRuns =
        serde_json::from_str(&recorded(include_str!("fixtures/marketplace-runs.json")))
            .expect("fixtures/marketplace-runs.json");
    let base = "/tmp/ht-cli-mkt-hosts-rs";
    let _ = std::fs::remove_dir_all(base);
    // (state, argv, TTY rather than colors, answered)
    let cases: [(&str, &[&str], bool, bool); 8] = [
        ("reg", &["marketplace", "list"], false, true),
        ("reg", &["marketplace", "show", "alpha"], false, true),
        ("reg", &["marketplace", "show", "no-plugins"], false, true),
        ("none", &["marketplace", "list"], false, true),
        ("reg", &["marketplace", "list"], true, true),
        (
            "reg",
            &["marketplace", "list", "--format", "json"],
            true,
            true,
        ),
        ("reg", &["marketplace", "show", "no-plugins"], true, true),
        (
            "reg",
            &["marketplace", "show", "alpha", "--format", "json"],
            true,
            true,
        ),
    ];
    for (i, (state, args, tty, answered)) in cases.into_iter().enumerate() {
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        let home = real(&format!("{base}/{i}"));
        rebuild(&home, &fixtures.states[state]);
        let before = harness_snapshot(&home);
        let in_home = InHome {
            cwd: real(&format!("{home}/proj")),
            home: home.clone(),
        };
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let outcome = if tty {
            cli_rs::run(&mut Tty(in_home), "dist/bin.js", &args, &package_version())
        } else {
            cli_rs::run(
                &mut Colored(in_home),
                "dist/bin.js",
                &args,
                &package_version(),
            )
        };
        assert_eq!(
            !matches!(outcome, Outcome::Original),
            answered,
            "tty={tty} {args:?}"
        );
        assert_eq!(harness_snapshot(&home), before, "tty={tty} {args:?} wrote");
    }
    // (argv, answered) with the browse picker's gate open.
    let picker: [(&[&str], bool); 5] = [
        (&["marketplace", "show", "alpha"], false),
        (&["marketplace", "show", "no-plugins"], false),
        (&["marketplace", "show", "alpha", "--format", "json"], true),
        (&["marketplace", "show", "alpha", "--no-interactive"], true),
        (&["marketplace", "list"], true),
    ];
    for (i, (args, answered)) in picker.into_iter().enumerate() {
        std::fs::create_dir_all(format!("{base}/p{i}/proj")).unwrap();
        let home = real(&format!("{base}/p{i}"));
        rebuild(&home, &fixtures.states["reg"]);
        let before = harness_snapshot(&home);
        let mut host = Wizard(InHome {
            cwd: real(&format!("{home}/proj")),
            home: home.clone(),
        });
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &args, &package_version());
        assert_eq!(!matches!(outcome, Outcome::Original), answered, "{args:?}");
        assert_eq!(harness_snapshot(&home), before, "{args:?} wrote");
    }
}

#[derive(Deserialize)]
struct ProfileRun {
    state: String,
    args: Vec<String>,
    /// Changes to the sandbox's environment (null unsets).
    #[serde(default)]
    env: Map<String, Value>,
    stdout: String,
    stderr: String,
    code: u8,
    /// Absent when the original left every file and row as it found them.
    after: Option<Value>,
}

#[derive(Deserialize)]
struct ProfileRuns {
    /// The git repositories `add` clones (`make-cluster-fixtures.mjs`): files (a link as
    /// `{"$link": target}`), or null for one with no commit.
    #[serde(default)]
    repos: Map<String, Value>,
    /// Each state's files and rows before a run.
    states: Map<String, Value>,
    runs: Vec<ProfileRun>,
}

/// `tests/fixtures/profile-runs.json` (`make-profile-fixtures.mjs`): `profile list`, `show`,
/// `status`, `stash`, `preview` and `use` with no database, an empty one, a library of profiles (a project profile, a dirty
/// one, frozen versions, one whose latest version lost the tag, shared catalog slugs, extends,
/// a default environment, a bad date), the same with a non-ASCII name, and active profile
/// pointers that are set, blank, `empty`, not a string, not JSON, dangling and not a profile,
/// with Claude Code or Cursor files in HOME, a held apply lock and under colors. An answered run
/// must print and leave what the original did; a run handed back must leave every file and row
/// untouched.
#[test]
fn profile_runs_match_the_original() {
    let fixtures: ProfileRuns = serde_json::from_str(&recorded(include_str!("fixtures/profile-runs.json")))
        .expect("fixtures/profile-runs.json");
    let version = package_version();
    let base = "/tmp/ht-cli-profile-rs";
    let _ = std::fs::remove_dir_all(base);
    let (mut handed_back, mut failures) = (Vec::new(), Vec::new());
    for (i, run) in fixtures.runs.iter().enumerate() {
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        let home = real(&format!("{base}/{i}"));
        rebuild(&home, &fixtures.states[&run.state]);
        let before = harness_snapshot(&home);
        let mut host = InHomeWith {
            in_home: InHome {
                cwd: real(&format!("{home}/proj")),
                home: home.clone(),
            },
            env: &run.env,
        };
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &version);
        let after = harness_snapshot(&home);
        let env = if run.env.is_empty() {
            String::new()
        } else {
            format!(" {}", Value::Object(run.env.clone()))
        };
        let label = format!("[{}] {}{env}", run.state, run.args.join(" "));
        match outcome {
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
            } => {
                let got = (norm(&stdout, &home, true), norm(&stderr, &home, true), code);
                if got != (run.stdout.clone(), run.stderr.clone(), run.code) {
                    failures.push(format!(
                        "{label}\n  want ({}) {:?} {:?}\n  got  ({}) {:?} {:?}",
                        run.code, run.stdout, run.stderr, got.2, got.0, got.1
                    ));
                }
                let want = run.after.clone().map_or_else(|| before.clone(), sorted);
                if after != want {
                    failures.push(format!("{label} state\n  want {want}\n  got  {after}"));
                }
            }
            Outcome::Original => {
                if after != before {
                    failures.push(format!("{label} handed back after writing"));
                }
                handed_back.push(label);
            }
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
    let _ = std::fs::remove_dir_all(base);
    eprintln!("handed back:\n  {}", handed_back.join("\n  "));
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // What `show` throws past the action (no database, a reserved, unknown, ambiguous or
    // untagged name, an invalid `--format`), `--remote`, a date not in `toISOString`'s
    // form, table text whose width is not measured, `status --format json`, `--project` and an
    // invalid `--format`, a full status that records what it finds in HOME or with Cursor's own
    // skills there, and the runs where Node warns that
    // `NO_COLOR` is ignored; `stash` with an invalid `--format` or `--on-conflict` (thrown past
    // the action) or an active profile (the capture); `preview` with a `--format` message
    // `failCaught` rewords, of a tagged profile, of `empty`,
    // of an untagged plugin in human output once harnesses are registered, and in the home scope
    // with Cursor's own skills; `use` (and `--dry-run`) of an ambiguous name, of `empty`, of a profile
    // that pins a host plugin, or with an option thrown past the action; a real `use` with `--changes save` or `stash`, and where the status read fails; `switch`
    // in the same cases, or when the profile it would go back to is held.
    assert_eq!(
        handed_back,
        [
            "[nodb] profile show x",
            "[nodb] profile show x --format json",
            "[nodb] profile show empty",
            "[nodb] profile status --format json",
            "[nodb] profile status --project .",
            "[nodb] profile status --format xml",
            "[nodb] profile stash --on-conflict bogus",
            "[nodb] profile stash --format xml",
            "[nodb-ghost] profile stash",
            "[empty] profile show x",
            "[lib] profile list --remote",
            "[lib] profile show dup",
            "[lib] profile show plain",
            "[lib] profile show lapsed",
            "[lib] profile show baddate",
            "[lib] profile show nope",
            "[lib] profile show nope --format json",
            "[lib] profile show --format xml",
            "[lib] profile show empty",
            "[lib] profile show  empty ",
            "[lib] profile show work --format xml",
            "[lib] profile status --format json",
            "[lib] profile status --project .",
            "[lib] profile status --format xml",
            "[uni] profile list",
            "[uni] profile list -s caf\u{e9}",
            "[work] profile status --format json",
            "[work] profile stash",
            "[work] profile stash --dry-run --format json",
            "[blank] profile status --no-color {\"NO_COLOR\":null,\"FORCE_COLOR\":\"3\"}",
            "[blank] profile status {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[blank] profile stash {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[ghost] profile status --format json",
            "[ghost] profile status --project .",
            "[ghost] profile status --format xml",
            "[ghost] profile status --no-color {\"NO_COLOR\":null,\"FORCE_COLOR\":\"3\"}",
            "[ghost] profile status {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[ghost] profile list {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[ghost] profile show work {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[ghost] profile stash",
            "[locked] profile stash --on-conflict bogus",
            "[plain] profile status --no-color {\"NO_COLOR\":null,\"FORCE_COLOR\":\"3\"}",
            "[plain] profile status {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[cursor] profile status",
            "[claude] profile status --no-color {\"NO_COLOR\":null,\"FORCE_COLOR\":\"3\"}",
            "[claude] profile status {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[pv-nodb] profile preview work --format fatal: x",
            "[pv-nodb] profile preview empty",
            "[pv-nodb] profile preview  empty  --scope both",
            "[pv-nodb] profile preview work --scope both {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[pv-lib] profile preview lapsed@1.0.0",
            "[pv-lib] profile preview work",
            "[pv-lib] profile preview plain --scope both {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[pv-registered] profile preview plain",
            "[use] profile use dup --dry-run",
            "[use] profile use pinned --dry-run",
            "[use] profile use empty --dry-run",
            "[use] profile use work --dry-run --on-conflict bogus",
            "[use] profile use work --dry-run --format xml",
            "[use] profile use work --dry-run {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[use] profile switch pinned --dry-run",
            "[use] profile switch empty --dry-run",
            "[use] profile switch work --dry-run {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[use-mine] profile use servers --dry-run --on-conflict prompt",
            "[use-mine] profile use servers --dry-run --on-conflict prompt --format json",
            "[go] profile use pinned",
            "[go] profile use work --on-conflict bogus",
            "[go] profile use work --no-color {\"NO_COLOR\":null,\"FORCE_COLOR\":\"3\"}",
            "[go] profile use work {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[go] profile switch pinned",
            "[go] profile switch work --on-conflict bogus",
            "[go] profile switch work --no-color {\"NO_COLOR\":null,\"FORCE_COLOR\":\"3\"}",
            "[go] profile switch work {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[go-applied] profile switch pinned",
            "[go-edited] profile use team --changes save",
            "[go-edited] profile use team --changes stash",
            "[go-missing] profile use work",
            "[go-missing] profile use missing-dep",
            "[go-missing] profile switch work",
            "[go-missing] profile switch missing-dep",
            "[go-broken] profile use servers",
            "[go-broken] profile use team",
            "[go-broken] profile use team --changes discard",
            "[go-odd] profile use servers",
            "[go-odd] profile use work",
            "[pv-cursor] profile preview nope",
            "[pv-cursor] profile preview nope --scope both --format json",
            "[st-applied] profile status --no-color {\"NO_COLOR\":null,\"FORCE_COLOR\":\"3\"}",
            "[st-applied] profile status {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[st-mcp] profile status",
            "[st-mcp] profile status --check",
            "[st-mcp] profile status --harness claude-code",
            "[st-work] profile status --harness cursor",
            "[st-host] profile status",
            "[st-host] profile status --check",
            "[go-pinned] profile switch servers",
            "[go-pinned] profile switch missing-dep",
            "[go-pinned] profile use servers",
            "[go-pinned] profile switch servers --dry-run",
        ]
    );
    assert_eq!(fixtures.runs.len() - handed_back.len(), 422, "answered");
}

/// `tests/fixtures/catalog-lookup-runs.json` (`make-catalog-lookup-fixtures.mjs`): the bare-name
/// catalog lookup of `apply`, `profile use`, `profile switch`, `plugin pull` and `profile pull`
/// on a port Node's fetch refuses before any connection, `apply` of published selectors in and
/// out of the catalog scope, with no database, an empty one, a
/// library, an accounts file, catalog settings, the public catalog off, other base URLs, the
/// `--no-pull` and `--dry-run` refusals, colors, and the MCP Registry and `auth` refusals. An answered run must print and leave what
/// the original did; a run handed back must leave every file and row untouched.
#[test]
fn catalog_lookup_runs_match_the_original() {
    let fixtures: ProfileRuns =
        serde_json::from_str(&recorded(include_str!("fixtures/catalog-lookup-runs.json")))
            .expect("fixtures/catalog-lookup-runs.json");
    let version = package_version();
    let base = "/tmp/ht-cli-catalog-lookup-rs";
    let _ = std::fs::remove_dir_all(base);
    let (mut handed_back, mut failures) = (Vec::new(), Vec::new());
    let mut default_url = 0;
    for (i, run) in fixtures.runs.iter().enumerate() {
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        let home = real(&format!("{base}/{i}"));
        rebuild(&home, &fixtures.states[&run.state]);
        let before = harness_snapshot(&home);
        let mut host = InHomeWith {
            in_home: InHome {
                cwd: real(&format!("{home}/proj")),
                home: home.clone(),
            },
            env: &run.env,
        };
        // Runs on the default registry or catalog: nothing but this keeps them off the real one.
        if ["HARNESSTAP_MCP_REGISTRY_URL", "HARNESSTAP_CLOUD_URL"]
            .iter()
            .any(|name| run.env.get(*name) == Some(&Value::Null))
        {
            assert!(cloud_rs::node_fetch_differs(&|name| host.var(name)));
            default_url += 1;
        }
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &version);
        let after = harness_snapshot(&home);
        let env = if run.env.is_empty() {
            String::new()
        } else {
            format!(" {}", Value::Object(run.env.clone()))
        };
        let label = format!("[{}] {}{env}", run.state, run.args.join(" "));
        match outcome {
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
            } => {
                let got = (norm(&stdout, &home, true), norm(&stderr, &home, true), code);
                if got != (run.stdout.clone(), run.stderr.clone(), run.code) {
                    failures.push(format!(
                        "{label}\n  want ({}) {:?} {:?}\n  got  ({}) {:?} {:?}",
                        run.code, run.stdout, run.stderr, got.2, got.0, got.1
                    ));
                }
                let want = run.after.clone().map_or_else(|| before.clone(), sorted);
                if after != want {
                    failures.push(format!("{label} state\n  want {want}\n  got  {after}"));
                }
            }
            Outcome::Original => {
                if after != before {
                    failures.push(format!("{label} handed back after writing"));
                }
                handed_back.push(label);
            }
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
    let _ = std::fs::remove_dir_all(base);
    eprintln!("handed back:\n  {}", handed_back.join("\n  "));
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // git-like text failCaught rewrites, a published selector `apply` installs,
    // a request that would go out, an invalid `--format` or any `--on-conflict` thrown past
    // the action, the `empty` profile, the public catalog off where the original goes on with
    // `resolveRemotePluginSelector`, `--org`, a colored destination line, profiles the library
    // holds or that are not tagged, and every run with an accounts file or catalog settings.
    // The MCP Registry and `auth`: an empty query or identity, a `--limit` other than a plain
    // integer, a request that would go out, telemetry on (`auth login` sends its connect
    // events), an invalid `--format` thrown past `auth status`, an accounts file and an
    // `apm.yml` that `mcp install` edits.
    let mut expected = vec![
        "[nodb] mcp search x --limit abc".to_owned(),
        "[nodb] mcp search x --limit 007".to_owned(),
        "[nodb] mcp search  ".to_owned(),
        "[nodb] mcp search github {\"HARNESSTAP_MCP_REGISTRY_URL\":null}".to_owned(),
        "[nodb] mcp search github {\"HARNESSTAP_MCP_REGISTRY_URL\":\"http://127.0.0.1:8\"}"
            .to_owned(),
        "[nodb] mcp show  ".to_owned(),
        "[nodb] mcp install  ".to_owned(),
        "[nodb] auth login --base-url http://127.0.0.1:8".to_owned(),
        "[nodb] auth login {\"HARNESSTAP_TELEMETRY\":\"1\"}".to_owned(),
        "[nodb] auth status --format xml".to_owned(),
        "[nodb] profile use fatal: nope".to_owned(),
        "[nodb] apply team-base acme/internal/x".to_owned(),
        "[nodb] apply team-base {\"HARNESSTAP_CLOUD_URL\":null}".to_owned(),
        "[nodb] apply team-base {\"HARNESSTAP_CLOUD_URL\":\"http://127.0.0.1:8\"}".to_owned(),
        "[nodb] profile use work --base-url http://127.0.0.1:8".to_owned(),
        "[nodb] profile use work --format xml".to_owned(),
        "[nodb] profile use empty".to_owned(),
        "[nodb] profile use acme/default/work".to_owned(),
        "[nodb] profile use work {\"HARNESSTAP_PUBLIC_CATALOG\":\"false\"}".to_owned(),
        "[nodb] plugin pull team-base --format xml".to_owned(),
        "[nodb] plugin pull team-base --org acme".to_owned(),
        "[nodb] plugin pull x.ap.json".to_owned(),
        "[nodb] plugin pull team-base {\"HARNESSTAP_PUBLIC_CATALOG\":\"no\"}".to_owned(),
    ];
    // A published selector of an open catalog org (the download goes out), and two
    // failing selectors (which one the original reports depends on timing).
    let published = [
        "apply harnessdeck-cloud/default/x",
        "apply acme/x ./build/my-pkg",
    ];
    expected.extend(published.iter().map(|argv| format!("[nodb] {argv}")));
    expected.extend(published.iter().map(|argv| format!("[lib] {argv}")));
    for state in ["accounts", "registered", "no-public"] {
        for argv in [
            "apply team-base",
            "apply team-base --format json",
            "profile use work",
            "profile switch work",
            "plugin pull team-base",
            "profile pull team-base",
        ] {
            expected.push(format!("[{state}] {argv}"));
        }
        // An accounts file or catalog settings: the scope the original reads is not ported.
        if state != "no-public" {
            for argv in [
                "apply ./build/my-pkg",
                "apply ./build/my-pkg --format json",
                "apply acme/internal/x@1.0.0",
            ]
            .iter()
            .chain(&published)
            {
                expected.push(format!("[{state}] {argv}"));
            }
        }
        if state == "accounts" {
            for argv in ["auth status", "auth orgs", "auth login"] {
                expected.push(format!("[{state}] {argv}"));
            }
        }
    }
    expected.push("[apm] mcp install x".to_owned());
    // `apply --explain`: a request that would go out, telemetry on, and roots that resolve (the
    // explanation is not ported).
    expected.extend([
        "[nodb] apply my-setup --explain {\"HARNESSTAP_CLOUD_URL\":\"http://127.0.0.1:8\"}"
            .to_owned(),
        "[nodb] apply my-setup --explain {\"HARNESSTAP_TELEMETRY\":\"1\"}".to_owned(),
        "[lib] apply work --explain".to_owned(),
    ]);
    // Pulls of a published selector: `--version`, an invalid `--format`, a download that would
    // go out, a name the library holds, an accounts file and catalog settings.
    let work = "profile pull harnesstap-cloud/default/work";
    expected.extend([
        format!("[nodb] {work} --version 1.0.0"),
        format!("[nodb] {work} --format xml"),
        format!("[nodb] {work} {{\"HARNESSTAP_CLOUD_URL\":\"http://127.0.0.1:8\"}}"),
        format!("[nodb] {work} {{\"HARNESSTAP_CLOUD_URL\":null}}"),
        format!("[lib] {work}"),
        format!("[accounts] {work}"),
        format!("[registered] {work}"),
        format!("[no-public] {work}"),
    ]);
    assert_eq!(handed_back, expected);
    assert_eq!(default_url, 3);
    assert_eq!(fixtures.runs.len() - handed_back.len(), 145, "answered");
}

#[derive(Deserialize)]
struct MockResponse {
    head: String,
    #[serde(default)]
    body: String,
    /// A body that is not text.
    hex: Option<String>,
}

#[derive(Deserialize)]
struct RegistryRun {
    args: Vec<String>,
    /// Changes to the sandbox's environment (null unsets); `{mock}` is the mock's address.
    env: Map<String, Value>,
    /// The mock's answers, one per connection.
    responses: Vec<String>,
    /// What the original sent: `{ line, headers }`.
    requests: Vec<Value>,
    stdout: String,
    stderr: String,
    code: u8,
}

#[derive(Deserialize)]
struct RegistryRuns {
    responses: BTreeMap<String, MockResponse>,
    runs: Vec<RegistryRun>,
}

/// The recorder's mock: answers each connection on `listener` with the next of `responses`
/// (the last one repeats) and sends what it was asked, as the recorder keeps it.
fn serve_registry(
    listener: std::net::TcpListener,
    responses: Vec<Vec<u8>>,
    requests: std::sync::mpsc::Sender<Value>,
) {
    use std::io::{Read, Write};
    for (i, stream) in listener.incoming().enumerate() {
        let mut stream = stream.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            if stream.read(&mut byte).unwrap_or(0) == 0 {
                break;
            }
            head.push(byte[0]);
        }
        let head = String::from_utf8(head).unwrap();
        let mut lines = head.trim_end().split("\r\n");
        let line = lines.next().unwrap_or_default();
        let headers: BTreeMap<String, &str> = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(name, value)| (name.to_lowercase(), value.trim()))
            .filter(|(name, _)| name != "connection" && name != "accept-encoding")
            .collect();
        let request = json!({ "line": line, "headers": headers });
        if requests.send(request).is_err() {
            return;
        }
        let _ = stream.write_all(&responses[i.min(responses.len() - 1)]);
    }
}

/// `tests/fixtures/mcp-registry-runs.json` (`make-mcp-registry-fixtures.mjs`): `mcp search`,
/// `list` and `show` against a mock MCP Registry on 127.0.0.1, served here from the recorded
/// responses. An answered run must print what the original did after the same request; a run
/// handed back must have sent nothing but the original's first request. No run writes a file.
#[test]
fn mcp_registry_runs_match_the_original() {
    let fixtures: RegistryRuns =
        serde_json::from_str(&recorded(include_str!("fixtures/mcp-registry-runs.json")))
            .expect("fixtures/mcp-registry-runs.json");
    let version = package_version();
    let base = "/tmp/ht-cli-mcp-registry-rs";
    let _ = std::fs::remove_dir_all(base);
    let (mut handed_back, mut failures) = (Vec::new(), Vec::new());
    for (i, run) in fixtures.runs.iter().enumerate() {
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        let home = real(&format!("{base}/{i}"));
        let before = harness_snapshot(&home);
        let responses = run.responses.iter().map(|name| {
            let response = &fixtures.responses[name];
            let body = response.hex.as_deref().map(from_hex);
            let body = body.unwrap_or_else(|| response.body.clone().into_bytes());
            [response.head.as_bytes(), &body].concat()
        });
        let responses = responses.collect();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mock = listener.local_addr().unwrap().to_string();
        let (sent, requests) = std::sync::mpsc::channel();
        std::thread::spawn(move || serve_registry(listener, responses, sent));
        let with_mock = |text: &str| text.replace("{mock}", &mock);
        let env = run.env.iter().map(|(name, value)| {
            let value = value.as_str().map(with_mock);
            (name.clone(), value.map_or(Value::Null, Value::from))
        });
        let mut host = InHomeWith {
            in_home: InHome {
                cwd: real(&format!("{home}/proj")),
                home: home.clone(),
            },
            env: &env.collect(),
        };
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &version);
        let requests: Vec<Value> = requests
            .try_iter()
            .map(|r| serde_json::from_str(&r.to_string().replace(&mock, "{mock}")).unwrap())
            .collect();
        let label = format!("{} <{}>", run.args.join(" "), run.responses.join(" "));
        match outcome {
            Outcome::Acted {
                stdout,
                stderr,
                code,
                ..
            } => {
                let got = (stdout, stderr, code);
                // Single quotes around such a query (ADR-022).
                let want = with_mock(&run.stdout).replace("\"$HOME `x`!\"", "'$HOME `x`!'");
                let want = (want, with_mock(&run.stderr), run.code);
                if got != want {
                    failures.push(format!("{label}\n  want {want:?}\n  got  {got:?}"));
                }
                if requests != run.requests {
                    let want = &run.requests;
                    failures.push(format!(
                        "{label} sent\n  want {want:?}\n  got  {requests:?}"
                    ));
                }
            }
            Outcome::Answer { .. } => failures.push(format!("{label} answered before the action")),
            Outcome::Original => {
                if requests.len() > 1 || !run.requests.starts_with(&requests) {
                    failures.push(format!("{label} handed back after {requests:?}"));
                }
                handed_back.push(format!("{label}: {} sent", requests.len()));
            }
        }
        if harness_snapshot(&home) != before {
            failures.push(format!("{label} wrote"));
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
    let _ = std::fs::remove_dir_all(base);
    eprintln!("handed back:\n  {}", handed_back.join("\n  "));
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // Registry text with control or bidi characters in human output, a cursor that is
    // not plain ASCII, a lone surrogate or U+FFFD to print, a count that is not a safe integer, JSON only
    // `JSON.parse` reads, a body that is not UTF-8 JSON or is cut short, another status, a
    // redirect and an env var named `__proto__`. With `NODE_USE_ENV_PROXY` and a proxy, or
    // `NODE_OPTIONS`, nothing is sent.
    let human = |responses: &str, command: &str| -> Vec<String> {
        let names = responses.split(' ');
        names
            .map(|name| format!("{command} <{name}>: 1 sent"))
            .collect()
    };
    let both = |responses: &str, command: &str| -> Vec<String> {
        let names = responses.split(' ');
        names
            .flat_map(|name| {
                ["", " --format json"].map(|format| format!("{command}{format} <{name}>: 1 sent"))
            })
            .collect()
    };
    let (list, show) = ("mcp list", "mcp show io.example/tool");
    let expected = [
        human("next-quoted cut lines control", list),
        both(
            "count-float count-big replaced lone-surrogate deep bom",
            list,
        ),
        both("not-utf8 html blank no-content truncated 404 500 429", list),
        vec!["mcp list <redirect plain>: 1 sent".to_owned()],
        human("control", list),
        human("404", "mcp search x"),
        human("show-text", show),
        both("proto 404", show),
        human("next-spaced", list),
        human("newline escape bell delete c1 bidi isolate", list),
        human("alm lrm rlm line-separator paragraph-separator", list),
        human("dollar quote percent smart-quote space", list),
        human("backtick bang backslash", list),
        human(
            "cursor-newline cursor-escape name-escape version-escape",
            list,
        ),
        human("dollar", "mcp search x"),
        both("nothing-escape", show),
        human("args-escape url-bidi hint-bell title-newline", show),
        vec!["mcp list <plain>: 0 sent".to_owned(); 2],
    ]
    .concat();
    assert_eq!(handed_back, expected);
    assert_eq!(fixtures.runs.len() - handed_back.len(), 140, "answered");
}

/// Tables, colors and `--format json` are answered on a terminal, with one request each.
#[test]
fn mcp_is_answered_on_a_terminal() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url: &'static str = format!("http://{}", listener.local_addr().unwrap()).leak();
    let body = r#"{"servers":[],"name":"x","remotes":[{"url":"u"}]}"#;
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let (sent, requests) = std::sync::mpsc::channel();
    std::thread::spawn(move || serve_registry(listener, vec![response.into_bytes()], sent));
    let direct = [
        ("NODE_USE_ENV_PROXY", None),
        ("HARNESSTAP_MCP_REGISTRY_URL", Some(url)),
    ];
    let colored = [
        direct[0],
        direct[1],
        ("NO_COLOR", None),
        ("FORCE_COLOR", Some("1")),
    ];
    for (args, vars, answered) in [
        (&["mcp", "list"][..], &direct[..], true),
        (&["mcp", "search", "x"], &direct, true),
        (&["mcp", "show", "x"], &colored, true),
        (&["mcp", "show", "x"], &direct, true),
        (&["mcp", "list", "--format", "json"], &colored, true),
    ] {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let home = "/tmp/ht-cli-mcp-terminal-rs".to_owned();
        let mut host = Tweaked {
            inner: InHome {
                cwd: home.clone(),
                home,
            },
            vars: vars.to_vec().leak(),
            tty: true,
        };
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &args, &package_version());
        assert_eq!(outcome != Outcome::Original, answered, "{args:?}");
        assert_eq!(
            requests.try_iter().count(),
            usize::from(answered),
            "{args:?}"
        );
    }
}

#[derive(Deserialize)]
struct NameRun {
    /// The mock's answer to every request.
    response: String,
    /// What the original sent: `{ line, headers }`.
    requests: Vec<Value>,
    #[serde(flatten)]
    run: ProfileRun,
}

#[derive(Deserialize)]
struct NameRuns {
    responses: BTreeMap<String, MockResponse>,
    states: Map<String, Value>,
    runs: Vec<NameRun>,
}

/// `tests/fixtures/catalog-name-runs.json` (`make-catalog-name-fixtures.mjs`): the bare-name
/// catalog lookup of `apply`, `plugin pull`, `profile pull`, `profile use` and `profile switch`
/// against a mock catalog on 127.0.0.1, served here from the recorded responses. An answered run
/// must print and leave what the original did after the same requests; a run handed back must
/// have sent at most the original's first request, and leave every file and row untouched.
#[test]
fn catalog_name_runs_match_the_original() {
    let fixtures: NameRuns = serde_json::from_str(&recorded(include_str!("fixtures/catalog-name-runs.json")))
        .expect("fixtures/catalog-name-runs.json");
    let version = package_version();
    let base = "/tmp/ht-cli-catalog-name-rs";
    let _ = std::fs::remove_dir_all(base);
    let (mut handed_back, mut failures) = (Vec::new(), Vec::new());
    for (
        i,
        NameRun {
            response,
            requests: sent_by_original,
            run,
        },
    ) in fixtures.runs.iter().enumerate()
    {
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        let home = real(&format!("{base}/{i}"));
        rebuild(&home, &fixtures.states[&run.state]);
        let before = harness_snapshot(&home);
        let served = &fixtures.responses[response];
        let served = [served.head.as_bytes(), served.body.as_bytes()].concat();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mock = listener.local_addr().unwrap().to_string();
        let (sent, requests) = std::sync::mpsc::channel();
        std::thread::spawn(move || serve_registry(listener, vec![served], sent));
        let with_mock = |text: &str| text.replace("{mock}", &mock);
        let env = run.env.iter().map(|(name, value)| {
            let value = value.as_str().map(with_mock);
            (name.clone(), value.map_or(Value::Null, Value::from))
        });
        let mut host = InHomeWith {
            in_home: InHome {
                cwd: real(&format!("{home}/proj")),
                home: home.clone(),
            },
            env: &env.collect(),
        };
        let args: Vec<String> = run.args.iter().map(|a| with_mock(a)).collect();
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &args, &version);
        let requests: Vec<Value> = requests
            .try_iter()
            .map(|r| serde_json::from_str(&r.to_string().replace(&mock, "{mock}")).unwrap())
            .collect();
        let after = harness_snapshot(&home);
        let label = format!("[{}] {} <{response}>", run.state, run.args.join(" "));
        match outcome {
            Outcome::Acted {
                stdout,
                stderr,
                code,
                ..
            } => {
                let got = (
                    norm(&stdout, &home, false),
                    norm(&stderr, &home, false),
                    code,
                );
                let want = (run.stdout.clone(), run.stderr.clone(), run.code);
                if got != want {
                    failures.push(format!("{label}\n  want {want:?}\n  got  {got:?}"));
                }
                if requests != *sent_by_original {
                    failures.push(format!(
                        "{label} sent\n  want {sent_by_original:?}\n  got  {requests:?}"
                    ));
                }
                let want = run.after.clone().map_or_else(|| before.clone(), sorted);
                if after != want {
                    failures.push(format!("{label} state\n  want {want}\n  got  {after}"));
                }
            }
            Outcome::Answer { .. } => failures.push(format!("{label} answered before the action")),
            Outcome::Original => {
                if requests.len() > 1 || !sent_by_original.starts_with(&requests) {
                    failures.push(format!("{label} handed back after {requests:?}"));
                }
                if after != before {
                    failures.push(format!("{label} handed back after writing"));
                }
                handed_back.push(format!("{label}: {} sent", requests.len()));
            }
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
    let _ = std::fs::remove_dir_all(base);
    eprintln!("handed back:\n  {}", handed_back.join("\n  "));
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    let pull = |responses: &str| -> Vec<String> {
        let names = responses.split(' ');
        names
            .map(|name| format!("[nodb] plugin pull team-base <{name}>: 1 sent"))
            .collect()
    };
    let expected = [
        // One match: the original downloads it.
        [
            "apply",
            "plugin pull",
            "profile pull",
            "profile use",
            "profile switch",
        ]
        .iter()
        .flat_map(|command| {
            ["", " --format json"]
                .map(|format| format!("[nodb] {command} team-base{format} <one>: 1 sent"))
        })
        .collect(),
        pull("404 tied-slugs repeated-one joined-key yanked-one over bad-date offset-date"),
        pull("no-org number-version number-summary text-tags"),
        pull("number-tag other-visibility null-row no-plugins"),
        pull("proto escape newline bidi separator replaced redirect"),
        vec![
            "[nodb] plugin pull a\u{1b}[2Jb <empty>: 0 sent".to_owned(),
            // Words `failCaught` maps to a git failure.
            "[nodb] profile use fatal: nope <empty>: 1 sent".to_owned(),
            "[nodb] apply team-base other <empty>: 1 sent".to_owned(),
            "[accounts] apply team-base <empty>: 0 sent".to_owned(),
            "[accounts] plugin pull team-base <empty>: 0 sent".to_owned(),
            "[registered] apply team-base <empty>: 0 sent".to_owned(),
            "[registered] plugin pull team-base <empty>: 0 sent".to_owned(),
            "[nodb] plugin pull team-base --org acme <empty>: 0 sent".to_owned(),
        ],
        // The public catalog off, a forced wizard, a proxy and NODE_OPTIONS.
        vec!["[nodb] plugin pull team-base <empty>: 0 sent".to_owned(); 4],
    ]
    .concat();
    assert_eq!(handed_back, expected);
    assert_eq!(fixtures.runs.len() - handed_back.len(), 52, "answered");
}

/// On a terminal the lookup hands back before any request.
#[test]
fn a_catalog_name_on_a_terminal_hands_back_before_the_request() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url: &'static str = format!("http://{}", listener.local_addr().unwrap()).leak();
    let body = r#"{"plugins":[]}"#;
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let (sent, requests) = std::sync::mpsc::channel();
    std::thread::spawn(move || serve_registry(listener, vec![response.into_bytes()], sent));
    let vars = vec![
        ("NODE_USE_ENV_PROXY", None),
        ("HARNESSTAP_CLOUD_URL", Some(url)),
    ]
    .leak();
    let home = "/tmp/ht-cli-catalog-name-terminal-rs".to_owned();
    for (command, tty) in [
        ("apply", true),
        ("plugin pull", true),
        ("profile use", true),
        ("apply", false),
    ] {
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let args: Vec<String> = command.split(' ').chain(["x"]).map(str::to_owned).collect();
        let mut host = Tweaked {
            inner: InHome {
                cwd: home.clone(),
                home: home.clone(),
            },
            vars,
            tty,
        };
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &args, &package_version());
        assert_eq!(outcome == Outcome::Original, tty, "{args:?}");
        assert_eq!(requests.try_iter().count(), usize::from(!tty), "{args:?}");
    }
    let _ = std::fs::remove_dir_all(&home);
}

/// `tests/fixtures/catalog-runs.json` (`make-catalog-fixtures.mjs`): `plugin list --remote-only`
/// and `profile list --remote-only` with the catalog on ports Node's fetch refuses before any
/// connection, on other base URLs (another port, the default host, credentials, not a URL),
/// with a `cloud-accounts.json`, catalog settings in the config, wizards and colors. An answered
/// run must print and leave what the original did; a run handed back must leave every file and
/// row untouched.
#[test]
fn catalog_runs_match_the_original() {
    let fixtures: ProfileRuns = serde_json::from_str(&recorded(include_str!("fixtures/catalog-runs.json")))
        .expect("fixtures/catalog-runs.json");
    let version = package_version();
    let base = "/tmp/ht-cli-catalog-rs";
    let _ = std::fs::remove_dir_all(base);
    let (mut handed_back, mut failures) = (Vec::new(), Vec::new());
    for (i, run) in fixtures.runs.iter().enumerate() {
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        let home = real(&format!("{base}/{i}"));
        rebuild(&home, &fixtures.states[&run.state]);
        let before = harness_snapshot(&home);
        let mut host = InHomeWith {
            in_home: InHome {
                cwd: real(&format!("{home}/proj")),
                home: home.clone(),
            },
            env: &run.env,
        };
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &version);
        let after = harness_snapshot(&home);
        let env = if run.env.is_empty() {
            String::new()
        } else {
            format!(" {}", Value::Object(run.env.clone()))
        };
        let label = format!("[{}] {}{env}", run.state, run.args.join(" "));
        match outcome {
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
            } => {
                let got = (norm(&stdout, &home, true), norm(&stderr, &home, true), code);
                if got != (run.stdout.clone(), run.stderr.clone(), run.code) {
                    failures.push(format!(
                        "{label}\n  want ({}) {:?} {:?}\n  got  ({}) {:?} {:?}",
                        run.code, run.stdout, run.stderr, got.2, got.0, got.1
                    ));
                }
                let want = run.after.clone().map_or_else(|| before.clone(), sorted);
                if after != want {
                    failures.push(format!("{label} state\n  want {want}\n  got  {after}"));
                }
            }
            Outcome::Original => {
                if after != before {
                    failures.push(format!("{label} handed back after writing"));
                }
                handed_back.push(label);
            }
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
    let _ = std::fs::remove_dir_all(base);
    eprintln!("handed back:\n  {}", handed_back.join("\n  "));
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // A request that would go out (a port Node does not refuse, the default host, credentials,
    // not a URL, not http), a `cloud-accounts.json`, catalog settings, the search wizard,
    // and `--remote` without `--remote-only`.
    let mut expected = vec![
        "[nodb] plugin list --remote-only --base-url http://127.0.0.1:8".to_owned(),
        "[nodb] profile list --remote-only --base-url http://127.0.0.1:8".to_owned(),
        "[nodb] plugin list --remote-only --base-url https://harnesstap.com".to_owned(),
        "[nodb] plugin list --remote-only --base-url http://u:p@127.0.0.1:9".to_owned(),
        "[nodb] plugin list --remote-only --base-url not a url".to_owned(),
        "[nodb] plugin list --remote-only --base-url ftp://127.0.0.1:9".to_owned(),
        "[nodb] plugin list --remote-only {\"HARNESSTAP_CLOUD_URL\":null}".to_owned(),
        "[nodb] profile list --remote-only {\"HARNESSTAP_CLOUD_URL\":null}".to_owned(),
        "[nodb] plugin list --remote-only {\"HARNESSTAP_CLOUD_URL\":\"  \"}".to_owned(),
        "[nodb] plugin list --remote-only {\"HARNESSTAP_CLOUD_URL\":\"http://127.0.0.1:8\"}"
            .to_owned(),
    ];
    // The same eight argvs with a `cloud-accounts.json` and with catalog settings.
    for state in ["accounts", "registered", "connected"] {
        for (cmd, rest) in [
            ("plugin", ""),
            ("profile", ""),
            ("plugin", " -s react"),
            ("profile", " -s react"),
            ("plugin", " --format json"),
            ("profile", " --format json"),
            ("plugin", " -s react --format json"),
            ("profile", " -s react --format json"),
        ] {
            expected.push(format!("[{state}] {cmd} list --remote-only{rest}"));
        }
    }
    assert_eq!(handed_back, expected);
    assert_eq!(fixtures.runs.len() - handed_back.len(), 89, "answered");
}

/// `tests/fixtures/plugin-library-runs.json` (`make-plugin-library-fixtures.mjs`): `plugin
/// delete`, `cut`, `fork` and `rollback` on a library in use (an active profile applied to two
/// harnesses, plugins cut and edited, marketplace and catalog plugins), in both formats and in
/// color, then `edit`, `add --to`, `diff` and `doctor` on it. Handed back: an invalid `--format`
/// the original throws past the action, a marketplace the original would fetch, a `doctor` table
/// with text other than printable ASCII, and what `profile show` leaves. The package with an MCP
/// server this port refuses (`kit`) has its own expectations.
#[test]
fn plugin_library_runs_match_the_original() {
    let (handed_back, unsafe_runs) = replay_plugin_library(
        |state| {
            !["validate", "why", "show", "replace"].contains(&state)
                && !ORIGIN_STATES.contains(&state)
                && !state.starts_with("editor")
                && !state.starts_with("catalog")
        },
        "/tmp/ht-cli-plugin-library-rs",
        "/tmp/ht-cli-plugin-unsafe-rs",
    );
    assert_eq!(unsafe_runs, 17);
    assert_eq!(
        handed_back,
        [
            "plugin edit mine --add plugin:iced --sync",
            "plugin edit mine --add plugin:web@market-a --sync",
            "plugin edit mine --apply sync.json",
            "plugin add one@old --to mine",
            "plugin doctor wide",
            "profile show Nice Kit",
            "profile show nope",
            "profile show dup",
        ]
    );
}

/// The same for `validate` and `validate-package`, on packages of every kind. Handed back:
/// the errors of `validate-package --verbose` (stacks of the original).
#[test]
fn plugin_validate_runs_match_the_original() {
    let (handed_back, unsafe_runs) = replay_plugin_library(
        |state| state == "validate",
        "/tmp/ht-cli-plugin-validate-rs",
        "/tmp/ht-cli-plugin-validate-unsafe-rs",
    );
    assert_eq!(unsafe_runs, 9);
    assert_eq!(
        handed_back,
        [
            "plugin validate-package unmarked --verbose --strict --format json",
            "plugin validate-package badname --verbose",
            "plugin validate-package badname --verbose --strict --format json",
            "plugin validate-package badunmarked --verbose",
            "plugin validate-package badunmarked --verbose --strict --format json",
        ]
    );
}

/// The same for `auto-update` and `catalog`, on four kinds of config.
#[test]
fn plugin_catalog_runs_match_the_original() {
    let (handed_back, _) = replay_plugin_library(
        |state| state.starts_with("catalog"),
        "/tmp/ht-cli-plugin-catalog-rs",
        "/tmp/ht-cli-plugin-catalog-unsafe-rs",
    );
    assert_eq!(handed_back, [""; 0]);
}

/// The same for `why`, on plugins that need each other, a lockfile the original wrote and odd
/// ones. Handed back: a lockfile that isn't YAML. A lockfile's root is printed in
/// escaped form.
#[test]
fn plugin_why_runs_match_the_original() {
    let base = "/tmp/ht-cli-plugin-why-rs";
    let (handed_back, _) = replay_plugin_library(|state| state == "why", base, base);
    assert_eq!(handed_back, ["plugin why core --project broken"]);

    let fixtures: ColoredStateRuns =
        serde_json::from_str(&recorded(include_str!("fixtures/plugin-library-runs.json")))
            .expect("fixtures/plugin-library-runs.json");
    let mut run = fixtures
        .runs
        .into_iter()
        .find(|run| run.state == "why")
        .expect("a why run");
    run.args = ["plugin", "why", "core", "--project", "escape"]
        .map(String::from)
        .to_vec();
    let (out, err, code) = on_state(
        &fixtures.states["why"],
        "/tmp/ht-cli-plugin-why-escape-rs",
        &run,
        false,
        |_| {},
    );
    assert_eq!((out.as_str(), code), ("", 1));
    assert!(err.starts_with("Error: Plugin not found: "), "{err}");
    assert!(!err.contains(['\u{1b}', '\u{202e}']), "{err:?}");
}

/// The same for `show` and `versions`. The local time comes from the C library, which reads the
/// `TZ` of the process, so each zone's runs replay in a process of their own. Handed back: a
/// `TZ` that names no zone file, and text other than printable ASCII in a table. Stored text
/// is printed in escaped form.
#[test]
fn plugin_show_runs_match_the_original() {
    const ZONE: &str = "HT_TEST_SHOW_ZONE";
    let fixtures: ColoredStateRuns =
        serde_json::from_str(&recorded(include_str!("fixtures/plugin-library-runs.json")))
            .expect("fixtures/plugin-library-runs.json");
    let zone = |run: &ColoredStateRun| run.env["TZ"].as_str().expect("a zone").to_owned();
    let (escapes, runs): (Vec<_>, Vec<_>) = fixtures
        .runs
        .into_iter()
        .filter(|run| run.state == "show")
        .partition(|run| run.args[2] == "escape");
    if let Ok(mine) = std::env::var(ZONE) {
        let runs: Vec<_> = runs.into_iter().filter(|run| zone(run) == mine).collect();
        let base = format!("/tmp/ht-cli-plugin-show-rs-{}", mine.replace('/', "-"));
        let (answered, failures) = replay_state_runs(&fixtures.states, &runs, &base);
        assert!(failures.is_empty(), "{}", failures.join("\n"));
        for (run, answered) in runs.iter().zip(answered) {
            assert_eq!(answered, mine != "bogus", "{:?} {:?}", run.env, run.args);
        }
        return;
    }
    let zones: std::collections::BTreeSet<String> = runs.iter().map(zone).collect();
    assert_eq!(zones.len(), 8);
    let children: Vec<_> = zones
        .iter()
        .map(|zone| {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "plugin_show_runs_match_the_original"])
                .env(ZONE, zone)
                .env("TZ", zone)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for (zone, child) in zones.iter().zip(children) {
        let out = child.wait_with_output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "TZ={zone}\n{text}");
        assert!(text.contains("1 passed"), "TZ={zone}\n{text}");
    }

    for (i, run) in escapes.iter().enumerate() {
        let base = format!("/tmp/ht-cli-plugin-show-escape-rs/{i}");
        let (out, err, code) = on_state(&fixtures.states["show"], &base, run, false, |_| {});
        assert_eq!(code, run.code, "{:?} {:?}\n{err}", run.env, run.args);
        // JSON is data, not text for a terminal.
        if run.args.iter().any(|arg| arg == "json") {
            continue;
        }
        // Colors are the only escapes left, and only in a colored run.
        let colored = run.env.contains_key("FORCE_COLOR");
        assert!(
            !out.contains('\u{202e}') && !out.contains("\u{1b}[2J"),
            "{out:?}"
        );
        assert!(colored || !out.contains('\u{1b}'), "{out:?}");
        if run.args[1] == "show" && run.args.len() == 3 {
            assert!(out.contains("\\u{1b}[31mtext"), "{out}");
            assert!(out.contains("bad\\u{1b}[2Jrule"), "{out}");
        }
    }
}

/// The same for `create --on-conflict replace` and `from-project` of a plugin the library holds.
#[test]
fn plugin_replace_runs_match_the_original() {
    let base = "/tmp/ht-cli-plugin-replace-rs";
    let (handed_back, _) = replay_plugin_library(|state| state == "replace", base, base);
    assert_eq!(handed_back, [""; 0]);
}

/// States for `check`, `update`, `search` and the `layer` spelling.
const ORIGIN_STATES: [&str; 4] = ["synced", "cleared", "blank", "origin"];

/// The same for `check`, `update`, `search` and the `layer` spelling, on plugins whose origin
/// is in the library or on this machine. Handed back: `update` when its lock file exists, and
/// a list with text other than printable ASCII.
#[test]
fn plugin_origin_runs_match_the_original() {
    let base = "/tmp/ht-cli-plugin-origin-rs";
    let (handed_back, _) =
        replay_plugin_library(|state| ORIGIN_STATES.contains(&state), base, base);
    assert_eq!(
        handed_back,
        [
            "plugin update nowhere",
            "plugin update --all --yes",
            "layer list",
            "layer list",
            "layer list",
        ]
    );
}

/// The same for `editor`, on plugins with resources of every type. The runs are recorded on a
/// Linux machine without a desktop, so a `PATH` with no opener stands in for one. Handed back:
/// `--verbose`.
#[test]
fn plugin_editor_runs_match_the_original() {
    let mut fixtures: ColoredStateRuns =
        serde_json::from_str(&recorded(include_str!("fixtures/plugin-library-runs.json")))
            .expect("fixtures/plugin-library-runs.json");
    fixtures.runs.retain(|run| run.state.starts_with("editor"));
    for run in &mut fixtures.runs {
        run.env
            .insert("PATH".into(), "/tmp/ht-no-such-folder".into());
        if cfg!(target_os = "macos") {
            run.stderr = run.stderr.replace("spawn xdg-open", "spawn open");
        }
    }
    let (answered, failures) = replay_state_runs(
        &fixtures.states,
        &fixtures.runs,
        "/tmp/ht-cli-plugin-editor-rs",
    );
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    let handed_back: Vec<String> = (fixtures.runs.iter().zip(answered))
        .filter(|(_, answered)| !answered)
        .map(|(run, _)| run.args.join(" "))
        .collect();
    assert_eq!(handed_back, ["plugin editor calm -v"]);

    // A version that names a folder is refused before anything is written.
    let mut state = fixtures.states["editor"].clone();
    let plugins = state["tables"]["plugins"].as_array_mut().unwrap();
    let calm = plugins.iter_mut().find(|p| p["name"] == "calm").unwrap();
    calm["version"] = "../a/b".into();
    let run = (fixtures.runs.iter())
        .find(|run| run.args == ["plugin", "editor", "calm"] && run.env.len() == 1)
        .unwrap();
    let base = "/tmp/ht-cli-plugin-editor-version-rs";
    let (out, err, code) = on_state(&state, base, run, false, |_| {});
    assert_eq!((out.as_str(), code), ("", 1));
    assert_eq!(
        err,
        "Error: Invalid Agent Plugins manifest:\n  version \"../a/b\" is not a valid semantic version.\n"
    );

    // Where a picker would open, a run with nothing to pick from is still answered.
    let mut run = run.clone();
    for (name, value) in [
        ("HARNESSTAP_FORCE_WIZARD", "1"),
        ("CI", "0"),
        ("HARNESSTAP_NO_INTERACTIVE", "0"),
    ] {
        run.env.insert(name.into(), value.into());
    }
    for (args, expected) in [
        (
            &["plugin", "search", "nothing-has-this-name"][..],
            "Error: No plugins found. Try plugin search <query> --refresh.\n",
        ),
        (
            &["plugin", "editor"],
            "Error: No plugins found. Create one with `ht plugin create <name>` first.\n",
        ),
    ] {
        run.args = args.iter().map(|a| (*a).to_owned()).collect();
        let (out, err, code) = on_state(&fixtures.states["editorbare"], base, &run, false, |_| {});
        assert_eq!((out.as_str(), err.as_str(), code), ("", expected, 1));
    }
}

/// Replays the runs of plugin-library-runs.json on the states `of` picks, in HOMEs under `base`,
/// and those that read the unsafe package under `unsafe_base`: the runs handed back, and how
/// many read the unsafe package.
fn replay_plugin_library(
    of: impl Fn(&str) -> bool,
    base: &str,
    unsafe_base: &str,
) -> (Vec<String>, usize) {
    let fixtures: ColoredStateRuns =
        serde_json::from_str(&recorded(include_str!("fixtures/plugin-library-runs.json")))
            .expect("fixtures/plugin-library-runs.json");
    let (unsafe_runs, runs): (Vec<_>, Vec<_>) = fixtures
        .runs
        .into_iter()
        .filter(|run| of(&run.state))
        .partition(reads_the_unsafe_package);
    let (answered, failures) = replay_state_runs(&fixtures.states, &runs, base);
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    let handed_back: Vec<String> = runs
        .iter()
        .zip(&answered)
        .filter(|(_, answered)| !**answered)
        .map(|(run, _)| run.args.join(" "))
        .collect();

    // Answered on purpose with something else than the original printed, and nothing written.
    let reason = "MCP server up: ";
    for (i, run) in unsafe_runs.iter().enumerate() {
        let base = format!("{unsafe_base}/{i}");
        let (out, err, code) = on_state(&fixtures.states[&run.state], &base, run, false, |_| {});
        let label = format!("{:?} {:?}\n{out}{err}", run.env, run.args);
        let check = run.args.iter().position(|a| a == "--check");
        if run.args[1] == "validate" {
            // The server is listed as skipped, not as loaded.
            assert!(out.contains("command \"../../x\"") || out.contains("command \\\"../../x"));
            assert_eq!((code, err.as_str()), (0, ""), "{label}");
        } else if run.args[1] == "validate-package" {
            let json = run.args.iter().any(|a| a == "json");
            let said = if json { &out } else { &err };
            assert!(
                said.contains("Package refused: ") && said.contains(reason) && code == 1,
                "{label}"
            );
        } else if run.args[1] == "diff" {
            assert!(
                err.contains("Package refused: ") && err.contains(reason),
                "{label}"
            );
            assert_eq!((out.as_str(), code), ("", 1), "{label}");
        } else if check.is_some_and(|at| run.args[at + 1] != "skipped-files") {
            assert_eq!((code, err.as_str()), (run.code, ""), "{label}");
        } else {
            assert!(out.contains("mcp.json: ") && code == 1, "{label}");
        }
    }
    (handed_back, unsafe_runs.len())
}

/// Runs of plugin-library-runs.json that read `kit`, a package with an MCP server this port
/// refuses (ADR-021).
fn reads_the_unsafe_package(run: &ColoredStateRun) -> bool {
    let reads = ["diff", "doctor", "validate", "validate-package"];
    reads.contains(&run.args[1].as_str())
        && run.args[2..].iter().any(|a| a == "kit" || a == "./kit")
}

/// Runs `run` in a HOME under `base` holding `state` and what `change` does to it, on a
/// terminal if `tty`: what was printed. It must be answered and leave the files alone.
fn on_state(
    state: &Value,
    base: &str,
    run: &ColoredStateRun,
    tty: bool,
    change: impl Fn(&str),
) -> (String, String, u8) {
    struct OnTty<'a>(InHomeWith<'a>, bool);
    impl Host for OnTty<'_> {
        fn var(&self, name: &str) -> Option<String> {
            self.0.var(name)
        }
        fn stdout_is_tty(&self) -> bool {
            self.1
        }
        fn stderr_is_tty(&self) -> bool {
            self.1
        }
        fn stdin_is_tty(&self) -> bool {
            self.1
        }
        fn cwd(&self) -> Option<String> {
            self.0.cwd()
        }
        fn profile_names(&mut self) -> ProfileNames {
            self.0.profile_names()
        }
        fn telemetry_prologue(&mut self, _: &[String]) {}
    }
    let _ = std::fs::remove_dir_all(base);
    std::fs::create_dir_all(format!("{base}/proj")).unwrap();
    let home = real(base);
    rebuild(&home, state);
    change(&home);
    let before = harness_snapshot(&home);
    let in_home = InHome {
        cwd: real(&format!("{home}/proj")),
        home: home.clone(),
    };
    let env = &run.env;
    let mut host = OnTty(InHomeWith { in_home, env }, tty);
    let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &package_version());
    assert_eq!(harness_snapshot(&home), before, "{:?} wrote", run.args);
    std::fs::remove_dir_all(&home).unwrap();
    match outcome {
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
        } => (stdout, stderr, code),
        Outcome::Original => panic!("{:?} handed back", run.args),
    }
}

/// Nothing a package holds sends `plugin diff` or `plugin doctor` back to the original
/// (ADR-021).
#[test]
fn a_package_cannot_force_a_hand_back() {
    let fixtures: ColoredStateRuns =
        serde_json::from_str(&recorded(include_str!("fixtures/plugin-library-runs.json"))).unwrap();
    let state = &fixtures.states["check"];
    let model = fixtures.runs.iter().find(|r| r.env.is_empty()).unwrap();
    const CACHE: &str = ".harnesstap/cache/agent-plugins";
    let deep = "[".repeat(300) + &"]".repeat(300);
    let write = |home: &str, path: &str, text: &str| {
        let path = std::path::Path::new(home).join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    let nothing = |_: &str| {};
    let wide = |home: &str| {
        let path = format!("{CACHE}/kit/1.0.0/skills/\u{e9}t\u{e9}/SKILL.md");
        write(home, &path, "No frontmatter.\n");
    };
    let nested = |home: &str| {
        write(home, &format!("{CACHE}/nicekit/1.0.0/plugin.json"), &deep);
        write(home, "proj/a/plugin.json", &deep);
    };
    let link = |home: &str| {
        std::os::unix::fs::symlink("/etc/hosts", format!("{home}/{CACHE}/nicekit/1.0.0/x"))
            .unwrap();
    };
    // Arguments, on a terminal, what is done to the HOME, and what stderr must hold.
    type Case<'a> = (&'a str, bool, &'a dyn Fn(&str), &'a str);
    let cases: [Case; 7] = [
        (
            "doctor kit",
            true,
            &nothing,
            "Package refused: MCP server up: ",
        ),
        (
            "diff kit ./kit",
            true,
            &nothing,
            "Package refused: MCP server up: ",
        ),
        (
            "doctor kit",
            false,
            &wide,
            "Package refused: MCP server up: ",
        ),
        ("doctor nicekit", false, &nested, "Package refused: "),
        (
            "doctor nowhere",
            false,
            &nested,
            "Plugin not found: nowhere",
        ),
        ("diff ./a ./b", false, &nested, "Package refused: "),
        ("doctor nicekit", false, &link, "Package refused: "),
    ];
    for (i, (args, tty, change, message)) in cases.into_iter().enumerate() {
        let run = ColoredStateRun {
            args: std::iter::once("plugin")
                .chain(args.split(' '))
                .map(str::to_owned)
                .collect(),
            ..model.clone()
        };
        let base = format!("/tmp/ht-cli-package-hold-rs/{i}");
        let (out, err, code) = on_state(state, &base, &run, tty, change);
        assert!(err.contains(message), "{args} (tty {tty}): {out}{err}");
        assert_eq!(code, 1, "{args}");
    }
}

/// `tests/fixtures/plugin-write-runs.json` (`make-plugin-write-fixtures.mjs`): the "Plugin not
/// found" refusal of `plugin edit`, `publish`, `cut`, `fork`, `rollback`, `diff`, `doctor <name>`
/// and `profile publish`, with no database, an empty one, a library (a profile, frozen and head
/// versions, a catalog plugin found by its slug, a non-ASCII name, package paths in the project)
/// and one with an installed package, for missing names, names it holds, `edit`'s checks before
/// its lookup, invalid formats and colors. An answered run must print and leave what the
/// original did; a run handed back must leave every file and row untouched.
#[test]
fn plugin_write_runs_match_the_original() {
    let fixtures: ProfileRuns =
        serde_json::from_str(&recorded(include_str!("fixtures/plugin-write-runs.json")))
            .expect("fixtures/plugin-write-runs.json");
    let version = package_version();
    let base = "/tmp/ht-cli-plugin-write-rs";
    let _ = std::fs::remove_dir_all(base);
    let (mut handed_back, mut failures) = (Vec::new(), Vec::new());
    for (i, run) in fixtures.runs.iter().enumerate() {
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        let home = real(&format!("{base}/{i}"));
        rebuild(&home, &fixtures.states[&run.state]);
        let before = harness_snapshot(&home);
        let mut host = InHomeWith {
            in_home: InHome {
                cwd: real(&format!("{home}/proj")),
                home: home.clone(),
            },
            env: &run.env,
        };
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &version);
        let after = harness_snapshot(&home);
        let env = if run.env.is_empty() {
            String::new()
        } else {
            format!(" {}", Value::Object(run.env.clone()))
        };
        let label = format!("[{}] {}{env}", run.state, run.args.join(" "));
        match outcome {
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
            } => {
                let got = (norm(&stdout, &home, true), norm(&stderr, &home, true), code);
                if got != (run.stdout.clone(), run.stderr.clone(), run.code) {
                    failures.push(format!(
                        "{label}\n  want ({}) {:?} {:?}\n  got  ({}) {:?} {:?}",
                        run.code, run.stdout, run.stderr, got.2, got.0, got.1
                    ));
                }
                let want = run.after.clone().map_or_else(|| before.clone(), sorted);
                if after != want {
                    failures.push(format!("{label} state\n  want {want}\n  got  {after}"));
                }
            }
            Outcome::Original => {
                if after != before {
                    failures.push(format!("{label} handed back after writing"));
                }
                handed_back.push(label);
            }
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
    let _ = std::fs::remove_dir_all(base);
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // A plugin the library holds (the original goes on to publish it), `publish plan`, colored
    // `ui.danger` lines and the runs where Node warns that `NO_COLOR` is ignored.
    assert_eq!(
        handed_back,
        [
            "[lib] plugin publish mine",
            "[lib] profile publish mine",
            "[lib] plugin publish stack",
            "[lib] profile publish stack",
            "[lib] plugin publish stack@1.0.0",
            "[lib] profile publish stack@1.0.0",
            "[lib] plugin publish stack@^1.0.0",
            "[lib] profile publish stack@^1.0.0",
            "[lib] plugin publish 01J0000000000000000PLUGMIN",
            "[lib] profile publish 01J0000000000000000PLUGMIN",
            "[lib] plugin publish café",
            "[lib] profile publish café",
            "[lib] plugin publish plan nope",
            "[lib] plugin publish nope {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[lib] plugin edit nope --add x {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[lib] plugin fork nope {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[lib] profile publish nope {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[pkg] plugin publish pkg",
            "[pkg] profile publish pkg",
        ]
    );
    assert_eq!(fixtures.runs.len() - handed_back.len(), 217, "answered");
}

/// `tests/fixtures/create-runs.json` (`make-create-fixtures.mjs`): `plugin create` without
/// `--from`, `profile create` without a source and `profile delete`'s refusals, with no
/// database, an empty one, a library (a plain plugin, a profile, two versions, a catalog copy,
/// a non-ASCII name), active profile pointers (a profile, a dangling name, a plain plugin,
/// `empty`, blank) and Claude Code files in HOME, for names to check, existing plugins,
/// `--on-conflict` values, the source flag checks, formats and colors. An answered run must
/// print and leave what the original did; a run handed back must leave every file and row
/// untouched.
#[test]
fn create_runs_match_the_original() {
    let fixtures: ProfileRuns = serde_json::from_str(&recorded(include_str!("fixtures/create-runs.json")))
        .expect("fixtures/create-runs.json");
    let version = package_version();
    let base = "/tmp/ht-cli-create-rs";
    let _ = std::fs::remove_dir_all(base);
    let (mut handed_back, mut failures) = (Vec::new(), Vec::new());
    for (i, run) in fixtures.runs.iter().enumerate() {
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        let home = real(&format!("{base}/{i}"));
        rebuild(&home, &fixtures.states[&run.state]);
        let before = harness_snapshot(&home);
        let mut host = InHomeWith {
            in_home: InHome {
                cwd: real(&format!("{home}/proj")),
                home: home.clone(),
            },
            env: &run.env,
        };
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &version);
        let after = harness_snapshot(&home);
        let env = if run.env.is_empty() {
            String::new()
        } else {
            format!(" {}", Value::Object(run.env.clone()))
        };
        let label = format!("[{}] {}{env}", run.state, run.args.join(" "));
        match outcome {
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
            } => {
                let got = (norm(&stdout, &home, true), norm(&stderr, &home, true), code);
                if got != (run.stdout.clone(), run.stderr.clone(), run.code) {
                    failures.push(format!(
                        "{label}\n  want ({}) {:?} {:?}\n  got  ({}) {:?} {:?}",
                        run.code, run.stdout, run.stderr, got.2, got.0, got.1
                    ));
                }
                let want = run.after.clone().map_or_else(|| before.clone(), sorted);
                if after != want {
                    failures.push(format!("{label} state\n  want {want}\n  got  {after}"));
                }
            }
            Outcome::Original => {
                if after != before {
                    failures.push(format!("{label} handed back after writing"));
                }
                handed_back.push(label);
            }
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
    let _ = std::fs::remove_dir_all(base);
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // `profile create --from` (a network checkout), the library sources (`--compose`,
    // `--from-home`, `--from-project`), `--use`, `--harness`, a
    // `profile delete` that finds its profile or has an invalid `--format` (thrown past the
    // action), Claude Code files in HOME and an active profile that is the one created or a
    // profile (the status dry-runs it), and the runs where Node
    // warns that `NO_COLOR` is ignored.
    assert_eq!(
        handed_back,
        [
            "[nodb] plugin create x {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[nodb] profile create fresh --harness claude-code",
            "[nodb] profile create fresh --compose",
            "[nodb] profile create fresh --compose --plugins mine",
            "[nodb] profile create fresh --from-home --on-conflict replace",
            "[nodb] profile create fresh --from-project .",
            "[nodb] profile create fresh --use",
            "[nodb] profile create fresh --use --format json",
            "[nodb] profile create fresh --from ./nowhere",
            "[nodb] profile create fresh {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[nodb] profile create fresh --no-color {\"NO_COLOR\":null,\"FORCE_COLOR\":\"3\"}",
            "[nodb] profile create empty {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[nodb] profile create fresh --format xml {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[nodb] profile create fresh --preview {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[nodb] profile delete nope --format xml",
            "[nodb] profile delete nope {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[lib] plugin create x {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[lib] plugin create mine {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[lib] profile create fresh --harness claude-code",
            "[lib] profile create fresh --compose",
            "[lib] profile create fresh --compose --plugins mine",
            "[lib] profile create fresh --from-home --on-conflict replace",
            "[lib] profile create fresh --from-project .",
            "[lib] profile create fresh --use",
            "[lib] profile create fresh --use --format json",
            "[lib] profile create fresh --from ./nowhere",
            "[lib] profile create fresh {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[lib] profile create fresh --no-color {\"NO_COLOR\":null,\"FORCE_COLOR\":\"3\"}",
            "[lib] profile create empty {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[lib] profile create fresh --format xml {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[lib] profile create fresh --preview {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[lib] profile create work {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[lib] profile create mine {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[lib] profile create stack --version 9.0.0 {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[lib] profile delete mine {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[lib] profile delete nope --format xml",
            "[lib] profile delete nope {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[lib] profile delete work",
            "[active] profile create fresh",
            "[active] profile create work",
            "[active] profile create mine",
            "[active] profile create fresh -y",
            "[dangling] profile create fresh",
            "[dangling] profile create fresh -y",
            "[untagged] profile create mine",
        ]
    );
    assert_eq!(fixtures.runs.len() - handed_back.len(), 238, "answered");
}

/// `tests/fixtures/history-runs.json` (`make-history-fixtures.mjs`): `history` and `plugin
/// from-project` with no database, an empty one, a library with a plugin, a tracked project
/// without and with snapshots, a git-origin project, harness files and a plugin source, for
/// paths, formats, names, `--harness`, an existing plugin and colors. An answered run must
/// print and leave what the original did; a run handed back must leave every file and row
/// untouched.
#[test]
fn history_runs_match_the_original() {
    let fixtures: ProfileRuns = serde_json::from_str(&recorded(include_str!("fixtures/history-runs.json")))
        .expect("fixtures/history-runs.json");
    let version = package_version();
    let base = "/tmp/ht-cli-history-rs";
    let _ = std::fs::remove_dir_all(base);
    let (mut handed_back, mut failures) = (Vec::new(), Vec::new());
    for (i, run) in fixtures.runs.iter().enumerate() {
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        let home = real(&format!("{base}/{i}"));
        rebuild(&home, &fixtures.states[&run.state]);
        let before = harness_snapshot(&home);
        let mut host = InHomeWith {
            in_home: InHome {
                cwd: real(&format!("{home}/proj")),
                home: home.clone(),
            },
            env: &run.env,
        };
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &version);
        let after = harness_snapshot(&home);
        let env = if run.env.is_empty() {
            String::new()
        } else {
            format!(" {}", Value::Object(run.env.clone()))
        };
        let label = format!("[{}] {}{env}", run.state, run.args.join(" "));
        match outcome {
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
            } => {
                let got = (norm(&stdout, &home, true), norm(&stderr, &home, true), code);
                if got != (run.stdout.clone(), run.stderr.clone(), run.code) {
                    failures.push(format!(
                        "{label}\n  want ({}) {:?} {:?}\n  got  ({}) {:?} {:?}",
                        run.code, run.stdout, run.stderr, got.2, got.0, got.1
                    ));
                }
                // Plugin imports carry `imported_at`, so their hashes change with the clock.
                let want = mask_imports(run.after.clone().unwrap_or_else(|| before.clone()));
                if mask_imports(after.clone()) != want {
                    failures.push(format!("{label} state\n  want {want}\n  got  {after}"));
                }
            }
            Outcome::Original => {
                if after != before {
                    failures.push(format!("{label} handed back after writing"));
                }
                handed_back.push(label);
            }
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
    let _ = std::fs::remove_dir_all(base);
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // A project to move to its git origin (`migratePathProjectToOrigin`), the human table of a project with
    // snapshots (`formatRelativeTime`), and the runs where Node
    // warns that `NO_COLOR` is ignored.
    assert_eq!(
        handed_back,
        [
            "[nodb] history . {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[nodb] plugin from-project x {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[tracked] history . {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[snaps] history . {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[origin] history",
            "[origin] history . --format json",
            "[origin] harness project status",
            "[origin] harness project status --format json",
            "[origin] harness project set --harnesses cursor,claude-code",
            "[origin] harness project set --harnesses bogus",
            "[originTree] scan .",
            "[originTree] status",
            "[originTree] status --check --format json",
            "[originTree] mirror",
            "[originTree] mirror --reference plugin",
            "[files] plugin from-project x {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[source] plugin from-project x {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[scanned] plugin from-project x {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
        ]
    );
    assert_eq!(fixtures.runs.len() - handed_back.len(), 126, "answered");
}

/// `tests/fixtures/apply-export-runs.json` (`make-apply-export-fixtures.mjs`): `apply` of plugin
/// export paths (`.zip`, `.ap.json`, `plugin.json`, a package folder) that are missing or that
/// `loadVerifiedPackageFiles` cannot read, and ones it reads, with no database, a library, and
/// colors. An answered run must print and leave what the original did; a run handed back must
/// leave every file and row untouched.
#[test]
fn apply_export_runs_match_the_original() {
    let fixtures: ProfileRuns =
        serde_json::from_str(&recorded(include_str!("fixtures/apply-export-runs.json")))
            .expect("fixtures/apply-export-runs.json");
    let version = package_version();
    let base = "/tmp/ht-cli-apply-export-rs";
    let _ = std::fs::remove_dir_all(base);
    let (mut handed_back, mut failures) = (Vec::new(), Vec::new());
    for (i, run) in fixtures.runs.iter().enumerate() {
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        let home = real(&format!("{base}/{i}"));
        rebuild(&home, &fixtures.states[&run.state]);
        let before = harness_snapshot(&home);
        let mut host = InHomeWith {
            in_home: InHome {
                cwd: real(&format!("{home}/proj")),
                home: home.clone(),
            },
            env: &run.env,
        };
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &version);
        let after = harness_snapshot(&home);
        let env = if run.env.is_empty() {
            String::new()
        } else {
            format!(" {}", Value::Object(run.env.clone()))
        };
        let label = format!("[{}] {}{env}", run.state, run.args.join(" "));
        match outcome {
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
            } => {
                let got = (norm(&stdout, &home, true), norm(&stderr, &home, true), code);
                if got != (run.stdout.clone(), run.stderr.clone(), run.code) {
                    failures.push(format!(
                        "{label}\n  want ({}) {:?} {:?}\n  got  ({}) {:?} {:?}",
                        run.code, run.stdout, run.stderr, got.2, got.0, got.1
                    ));
                }
                // Plugin imports carry `imported_at`, so their hashes change with the clock.
                let want = mask_imports(run.after.clone().unwrap_or_else(|| before.clone()));
                if mask_imports(after.clone()) != want {
                    failures.push(format!("{label} state\n  want {want}\n  got  {after}"));
                }
            }
            Outcome::Original => {
                if after != before {
                    failures.push(format!("{label} handed back after writing"));
                }
                handed_back.push(label);
            }
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
    let _ = std::fs::remove_dir_all(base);
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // A `.zip` that is not a zip archive (the zip reader's
    // errors are not checked against the original's).
    assert_eq!(
        handed_back,
        [
            "[files] apply ./dist/not-a.zip",
            "[files] apply ./dist/not-a.zip --format json",
        ]
    );
    assert_eq!(fixtures.runs.len() - handed_back.len(), 35, "answered");
}

/// On an interactive terminal (no `CI`, no `HARNESSTAP_NO_INTERACTIVE`; `NO_COLOR` set) `profile create` may
/// ask to enable the profile: it hands back with nothing written, unless `-y`,
/// `--no-interactive` or JSON keep the prompt off.
#[test]
fn profile_create_hands_back_where_it_may_prompt() {
    struct Tty(InHome);
    impl Host for Tty {
        fn var(&self, name: &str) -> Option<String> {
            match name {
                "CI" | "HARNESSTAP_NO_INTERACTIVE" | "FORCE_COLOR" => None,
                // Colors off: a colored terminal hands back every `ui` line anyway.
                "NO_COLOR" => Some("1".into()),
                "TERM" => Some("xterm-256color".into()),
                _ => self.0.var(name),
            }
        }
        fn stdout_is_tty(&self) -> bool {
            true
        }
        fn stdout_columns(&self) -> Option<u32> {
            Some(100)
        }
        fn stderr_is_tty(&self) -> bool {
            true
        }
        fn stdin_is_tty(&self) -> bool {
            true
        }
        fn cwd(&self) -> Option<String> {
            self.0.cwd()
        }
        fn profile_names(&mut self) -> ProfileNames {
            ProfileNames::Names(Vec::new())
        }
        fn telemetry_prologue(&mut self, _: &[String]) {}
    }
    let fixtures: ProfileRuns = serde_json::from_str(&recorded(include_str!("fixtures/create-runs.json")))
        .expect("fixtures/create-runs.json");
    let base = "/tmp/ht-cli-create-tty-rs";
    let _ = std::fs::remove_dir_all(base);
    // `plugin create --from` would prompt for its skills: it hands back before cloning.
    let cases: [(&[&str], bool); 6] = [
        (&["profile", "create", "fresh"], false),
        (&["profile", "create", "fresh", "-y"], true),
        (&["profile", "create", "fresh", "--no-interactive"], true),
        (&["profile", "create", "fresh", "--format", "json"], true),
        (&["plugin", "create", "x", "--from", "acme/skills"], false),
        (
            &["plugin", "create", "x", "--from", "acme/skills", "-y"],
            true,
        ),
    ];
    for (i, (args, answered)) in cases.into_iter().enumerate() {
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        let home = real(&format!("{base}/{i}"));
        rebuild(&home, &fixtures.states["lib"]);
        let before = harness_snapshot(&home);
        let in_home = InHome {
            cwd: real(&format!("{home}/proj")),
            home: home.clone(),
        };
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let outcome = cli_rs::run(&mut Tty(in_home), "dist/bin.js", &args, &package_version());
        assert_eq!(!matches!(outcome, Outcome::Original), answered, "{args:?}");
        if !answered {
            assert_eq!(harness_snapshot(&home), before, "{args:?} wrote");
        }
    }
    let _ = std::fs::remove_dir_all(base);
}

/// On a TTY, tables and the `show` panel hand back (sized to the terminal), and so does a
/// colored `status`; with telemetry on, a `show` that finds its profile hands back (the original
/// sends `plugin_used`). Each hand-back leaves files and rows as they were; JSON is still
/// answered.
#[test]
fn profile_runs_off_the_sandbox_hand_back_before_writing() {
    // A TTY is a colored terminal: no NO_COLOR, no FORCE_COLOR, a real TERM.
    struct Off(InHome, bool, bool);
    impl Host for Off {
        fn var(&self, name: &str) -> Option<String> {
            match name {
                "HARNESSTAP_TELEMETRY" if self.2 => Some("1".into()),
                "NO_COLOR" | "FORCE_COLOR" if self.1 => None,
                "TERM" if self.1 => Some("xterm-256color".into()),
                _ => self.0.var(name),
            }
        }
        fn stdout_is_tty(&self) -> bool {
            self.1
        }
        fn stdout_columns(&self) -> Option<u32> {
            Some(100)
        }
        fn stderr_is_tty(&self) -> bool {
            false
        }
        fn stdin_is_tty(&self) -> bool {
            self.1
        }
        fn cwd(&self) -> Option<String> {
            self.0.cwd()
        }
        fn profile_names(&mut self) -> ProfileNames {
            ProfileNames::Names(Vec::new())
        }
        fn telemetry_prologue(&mut self, _: &[String]) {}
    }
    let fixtures: ProfileRuns = serde_json::from_str(&recorded(include_str!("fixtures/profile-runs.json")))
        .expect("fixtures/profile-runs.json");
    let base = "/tmp/ht-cli-profile-hosts-rs";
    let _ = std::fs::remove_dir_all(base);
    // (state, argv, TTY rather than telemetry, answered)
    let cases: [(&str, &[&str], bool, bool); 9] = [
        ("nodb", &["profile", "list"], true, false),
        ("nodb", &["profile", "status"], true, false),
        // CI and HARNESSTAP_NO_INTERACTIVE keep the prompt off.
        ("nodb", &["profile", "show"], true, true),
        ("lib", &["profile", "list"], true, false),
        ("lib", &["profile", "list", "--format", "json"], true, true),
        ("lib", &["profile", "show", "work"], true, false),
        (
            "lib",
            &["profile", "show", "work", "--format", "json"],
            true,
            true,
        ),
        ("lib", &["profile", "show", "work"], false, false),
        (
            "lib",
            &["profile", "show", "nope", "--format", "json"],
            false,
            false,
        ),
    ];
    for (i, (state, args, tty, answered)) in cases.into_iter().enumerate() {
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        let home = real(&format!("{base}/{i}"));
        rebuild(&home, &fixtures.states[state]);
        let before = harness_snapshot(&home);
        let in_home = InHome {
            cwd: real(&format!("{home}/proj")),
            home: home.clone(),
        };
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let outcome = cli_rs::run(
            &mut Off(in_home, tty, !tty),
            "dist/bin.js",
            &args,
            &package_version(),
        );
        assert_eq!(
            !matches!(outcome, Outcome::Original),
            answered,
            "tty={tty} {args:?}"
        );
        if !answered {
            assert_eq!(harness_snapshot(&home), before, "tty={tty} {args:?} wrote");
        }
    }
    let _ = std::fs::remove_dir_all(base);
}

/// A host for `profile use`: which streams are terminals, and changes to the environment.
struct UseHost<'a> {
    in_home: InHome,
    tty: [bool; 3],
    env: &'a [(&'a str, Option<&'a str>)],
}

impl Host for UseHost<'_> {
    fn var(&self, name: &str) -> Option<String> {
        match self.env.iter().find(|(key, _)| *key == name) {
            Some((_, value)) => value.map(str::to_string),
            None => self.in_home.var(name),
        }
    }
    fn stdout_is_tty(&self) -> bool {
        self.tty[0]
    }
    fn stdout_columns(&self) -> Option<u32> {
        Some(100)
    }
    fn stderr_is_tty(&self) -> bool {
        self.tty[1]
    }
    fn stdin_is_tty(&self) -> bool {
        self.tty[2]
    }
    fn cwd(&self) -> Option<String> {
        self.in_home.cwd()
    }
    fn profile_names(&mut self) -> ProfileNames {
        ProfileNames::Names(Vec::new())
    }
    fn telemetry_prologue(&mut self, _: &[String]) {}
}

/// `profile use` writes the user's harness files: in every output mode, a run handed back to
/// the original leaves each file and row as it was.
#[test]
fn profile_use_hands_back_before_its_first_write() {
    const COLOR: &[(&str, Option<&str>)] = &[("NO_COLOR", None), ("FORCE_COLOR", Some("1"))];
    const TTY: &[(&str, Option<&str>)] = &[
        ("NO_COLOR", None),
        ("FORCE_COLOR", None),
        ("TERM", Some("xterm-256color")),
        ("CI", None),
        ("HARNESSTAP_NO_INTERACTIVE", None),
    ];
    const PLAIN_TTY: &[(&str, Option<&str>)] = &[
        ("NO_COLOR", Some("1")),
        ("FORCE_COLOR", None),
        ("TERM", Some("xterm-256color")),
        ("CI", None),
        ("HARNESSTAP_NO_INTERACTIVE", None),
    ];
    const TELEMETRY: &[(&str, Option<&str>)] = &[("HARNESSTAP_TELEMETRY", Some("1"))];
    type Mode<'a> = (
        &'a str,
        [bool; 3],
        &'a [(&'a str, Option<&'a str>)],
        &'a [&'a str],
    );
    let modes: [Mode; 9] = [
        ("piped", [false; 3], &[], &[]),
        ("color", [false; 3], COLOR, &[]),
        ("color json", [false; 3], COLOR, &["--format", "json"]),
        ("color off by flag", [false; 3], COLOR, &["--no-color"]),
        ("tty", [true; 3], TTY, &[]),
        ("tty json", [true; 3], TTY, &["--format", "json"]),
        ("plain tty", [true; 3], PLAIN_TTY, &[]),
        ("stdin tty", [false, false, true], TTY, &[]),
        ("telemetry", [false; 3], TELEMETRY, &[]),
    ];
    let fixtures: ProfileRuns = serde_json::from_str(&recorded(include_str!("fixtures/profile-runs.json")))
        .expect("fixtures/profile-runs.json");
    let base = "/tmp/ht-cli-use-modes-rs";
    let _ = std::fs::remove_dir_all(base);
    // One thread per mode. Per mode: the runs handed back after a write, then how many were
    // handed back, answered, answered after writing.
    let fixtures = &fixtures;
    let run_mode = move |m: usize, (mode, tty, env, extra): Mode| {
        let mut failures = Vec::new();
        let mut count = [0; 3];
        for (i, run) in fixtures.runs.iter().enumerate() {
            if !run.state.starts_with("go") || !run.env.is_empty() {
                continue;
            }
            let mut args = run.args.clone();
            if !args.iter().any(|a| a == "--format") || extra != ["--format", "json"] {
                args.extend(extra.iter().map(|a| a.to_string()));
            }
            std::fs::create_dir_all(format!("{base}/{m}-{i}/proj")).unwrap();
            let home = real(&format!("{base}/{m}-{i}"));
            rebuild(&home, &fixtures.states[&run.state]);
            let before = harness_snapshot(&home);
            let mut host = UseHost {
                in_home: InHome {
                    cwd: real(&format!("{home}/proj")),
                    home: home.clone(),
                },
                tty,
                env,
            };
            let outcome = cli_rs::run(&mut host, "dist/bin.js", &args, &package_version());
            let wrote = harness_snapshot(&home) != before;
            match outcome {
                Outcome::Original => {
                    count[0] += 1;
                    if wrote {
                        failures.push(format!("{mode}: [{}] {args:?}", run.state));
                    }
                }
                _ => {
                    count[1] += 1;
                    count[2] += usize::from(wrote);
                }
            }
        }
        (failures, count)
    };
    let done: Vec<(Vec<String>, [usize; 3])> = std::thread::scope(|scope| {
        let threads: Vec<_> = modes
            .into_iter()
            .enumerate()
            .map(|(m, mode)| scope.spawn(move || run_mode(m, mode)))
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let failures: Vec<String> = done.iter().flat_map(|(f, _)| f.clone()).collect();
    let counts: Vec<(&str, [usize; 3])> = modes
        .iter()
        .zip(&done)
        .map(|(m, (_, count))| (m.0, *count))
        .collect();
    assert!(
        failures.is_empty(),
        "handed back after a write: {failures:#?}"
    );
    let wrote = |mode: &str| counts.iter().find(|(m, _)| *m == mode).unwrap().1[2];
    // The modes that answer do write, so the check above covers real applies.
    for mode in [
        "piped",
        "color",
        "color json",
        "tty",
        "tty json",
        "plain tty",
        "stdin tty",
        "telemetry",
    ] {
        assert!(wrote(mode) > 10, "{mode}: {counts:?}");
    }
    let _ = std::fs::remove_dir_all(base);
}

/// A write that fails once others are on disk (a rule name longer than a file name may be) is
/// answered as a failure: handing it back would run the original over a half-written HOME.
#[test]
fn profile_use_that_fails_midway_is_not_handed_back() {
    let fixtures: ProfileRuns = serde_json::from_str(&recorded(include_str!("fixtures/profile-runs.json")))
        .expect("fixtures/profile-runs.json");
    let mut state = fixtures.states["go"].clone();
    let resource = state["tables"]["resources"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|r| r["id"] == "01J00000000000000000RESSTY")
        .unwrap();
    resource["name"] = json!("x".repeat(300));
    for format in [None, Some("json")] {
        let base = format!("/tmp/ht-cli-use-midway-rs-{}", format.unwrap_or("text"));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(format!("{base}/proj")).unwrap();
        let home = real(&base);
        rebuild(&home, &state);
        let before = harness_snapshot(&home);
        let mut host = UseHost {
            in_home: InHome {
                cwd: real(&format!("{home}/proj")),
                home: home.clone(),
            },
            tty: [false; 3],
            env: &[],
        };
        let mut args: Vec<String> = ["profile", "use", "work"].map(String::from).to_vec();
        args.extend(
            format
                .iter()
                .flat_map(|f| ["--format".into(), f.to_string()]),
        );
        match cli_rs::run(&mut host, "dist/bin.js", &args, &package_version()) {
            Outcome::Original => panic!("{args:?} handed back"),
            outcome => {
                let shown = format!("{outcome:?}");
                assert!(shown.contains("code: 1"), "{shown}");
                assert!(shown.contains("ENAMETOOLONG: name too long"), "{shown}");
            }
        }
        assert_ne!(
            harness_snapshot(&home),
            before,
            "{args:?} failed before writing"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}

/// `tests/fixtures/refusal-runs.json` (`make-refusal-fixtures.mjs`): the refusals of
/// `environment edit`, `create` and `use`, `plugin catalog register`, `plugin pull`,
/// `profile pull`, `profile use` and `use` before any write, network call or prompt, with no
/// database, an empty one, a library (plugins, a profile, environments whose ids share a
/// prefix), one with an installed package, and an `apm.yml` in the project, broken, or in a
/// parent folder, under colors and with telemetry on. An answered run must print and leave
/// what the original did; a run handed back must leave every file and row untouched.
#[test]
fn refusal_runs_match_the_original() {
    let fixtures: ProfileRuns = serde_json::from_str(&recorded(include_str!("fixtures/refusal-runs.json")))
        .expect("fixtures/refusal-runs.json");
    let handed_back = replay_runs_from_states(&fixtures, "/tmp/ht-cli-refusals-rs");
    // A profile the library holds, a registration or a pull that would write, the catalog
    // past a refused lookup, a message `failCaught` rewords, an invalid
    // `--format` or `--on-conflict` thrown past the action, the empty built-in profile, a
    // `--project` the original expands, an installed package, an `apm.yml` (found or broken),
    // a HarnessTap folder that exists or that the telemetry prologue may make, and the runs
    // where Node warns that `NO_COLOR` is ignored.
    assert_eq!(
        handed_back,
        [
            "[nodb] environment edit fatal: x --var A=1",
            "[nodb] environment create work --from-plugin UNIQUE constraint failed",
            "[nodb] environment use fatal: x",
            "[nodb] environment use nope {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[nodb] environment edit nope --var A=1 {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[nodb] plugin catalog register acme/default {\"HARNESSTAP_TELEMETRY\":\"1\"}",
            "[nodb] plugin catalog register a b {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[nodb] plugin catalog bindings nope --add a/b",
            "[nodb] plugin pull acme/library --format xml",
            "[nodb] plugin pull acme/library {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[nodb] profile pull acme/library {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[nodb] profile use  --project ~",
            "[nodb] profile use  --project  .",
            "[nodb] profile use empty --dry-run",
            "[nodb] profile use nope --dry-run --format xml",
            "[nodb] profile use fatal: x --dry-run",
            "[nodb] profile use nope --dry-run {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[nodb] profile use  {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[nodb] use --profile empty",
            "[nodb] use --format xml",
            "[nodb] use {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[empty] environment edit fatal: x --var A=1",
            "[empty] environment create work --from-plugin UNIQUE constraint failed",
            "[empty] environment use fatal: x",
            "[empty] environment use nope {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[empty] environment edit nope --var A=1 {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[empty] plugin catalog register a b {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[empty] profile use  --project ~",
            "[empty] profile use  --project  .",
            "[empty] profile use empty --dry-run",
            "[empty] profile use nope --dry-run --format xml",
            "[empty] profile use fatal: x --dry-run",
            "[empty] profile use nope --dry-run {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[empty] profile use  {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[empty] use --profile empty",
            "[empty] use --format xml",
            "[empty] use {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[lib] environment edit fatal: x --var A=1",
            "[lib] environment create work --from-plugin UNIQUE constraint failed",
            "[lib] environment use fatal: x",
            "[lib] environment use nope {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[lib] environment edit nope --var A=1 {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[lib] profile use  --project ~",
            "[lib] profile use  --project  .",
            "[lib] profile use empty --dry-run",
            "[lib] profile use nope --dry-run --format xml",
            "[lib] profile use fatal: x --dry-run",
            "[lib] profile use nope --dry-run {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[lib] profile use  {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[apm] profile use  --profile dev",
            "[apm] use",
            "[apm] use --list",
            "[apmbad] profile use ",
            "[apmbad] profile use  --profile dev",
            "[apmbad] use",
            "[apmbad] use --list",
            "[apmup] profile use  --profile dev",
            "[apmup] use",
            "[apmup] use --list",
        ]
    );
    assert_eq!(fixtures.runs.len() - handed_back.len(), 310, "answered");
}

/// `tests/fixtures/cluster-runs.json` (`make-cluster-fixtures.mjs`): `compile`, `add`,
/// `migrate export`, `migrate import`, `mirror` and `resource sync`, with no database, an empty
/// one, a library (a plugin and a scanned resource), an `apm.yml` with and without
/// dependencies, project harnesses (an empty list too), a global preference, detected harnesses
/// with and without resources, a plugin source, and workspace exports (a fresh library, a
/// plugin, an environment, an output that exists, a harness preference with an active profile
/// pointer), under colors. An answered run must print and leave what the original did (the project row and harnesses `mirror` records included); a run
/// handed back must leave every file and row untouched.
#[test]
fn cluster_runs_match_the_original() {
    let fixtures: ProfileRuns = serde_json::from_str(&recorded(include_str!("fixtures/cluster-runs.json")))
        .expect("fixtures/cluster-runs.json");
    let version = package_version();
    let base = "/tmp/ht-cli-clusters-rs";
    let _ = std::fs::remove_dir_all(base);
    make_repos(&fixtures.repos);
    let (mut handed_back, mut failures) = (Vec::new(), Vec::new());
    for (i, run) in fixtures.runs.iter().enumerate() {
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        let home = real(&format!("{base}/{i}"));
        rebuild(&home, &fixtures.states[&run.state]);
        let before = harness_snapshot(&home);
        let mut host = InHomeWith {
            in_home: InHome {
                cwd: real(&format!("{home}/proj")),
                home: home.clone(),
            },
            env: &run.env,
        };
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &version);
        let hashes = HASH_STATES.contains(&run.state.as_str());
        let after = without_clone_git(harness_snapshot(&home));
        let env = if run.env.is_empty() {
            String::new()
        } else {
            format!(" {}", Value::Object(run.env.clone()))
        };
        let label = format!("[{}] {}{env}", run.state, run.args.join(" "));
        match outcome {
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
            } => {
                let got = (norm(&stdout, &home, true), norm(&stderr, &home, true), code);
                if got != (run.stdout.clone(), run.stderr.clone(), run.code) {
                    failures.push(format!(
                        "{label}\n  want ({}) {:?} {:?}\n  got  ({}) {:?} {:?}",
                        run.code, run.stdout, run.stderr, got.2, got.0, got.1
                    ));
                }
                let want = run.after.clone().map_or_else(|| before.clone(), sorted);
                let (want, after) = if hashes {
                    (without_hashes(&want), without_hashes(&after))
                } else {
                    (want, after)
                };
                if after != want {
                    failures.push(format!("{label} state\n  want {want}\n  got  {after}"));
                }
                if hashes {
                    for problem in blob_invariants(&home) {
                        failures.push(format!("{label}: {problem}"));
                    }
                }
            }
            Outcome::Original => {
                if after != before {
                    failures.push(format!("{label} handed back after writing"));
                }
                handed_back.push(label);
            }
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
    let _ = std::fs::remove_dir_all(base);
    eprintln!("handed back:\n  {}", handed_back.join("\n  "));
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // The NO_COLOR warning runs, the wizard-free paths not ported (a found plugin, a resource
    // export, a workspace export of a library with plugins or environments, to an existing
    // output, a name starting with a dot or a path under `/`), an existing source or import file, an `add` that would
    // install (`--global`, `--harness`), print in color or meets a link, a `plugin create
    // --from` with `--exclude-category`, `--install --method copy`, another locale, color, a
    // category it does not read, a link in the checkout or where a link goes, a path or a Git
    // URL, a message `failCaught` rewords, an invalid `--format` thrown past the action, an
    // unknown harness, a reference with resources, a plugin source, a library with resources or
    // plugins, a selector other than a marketplace dependency, a marketplace that resolves, and
    // a colored run with a selector (its deprecation notices are themed).
    assert_eq!(
        handed_back,
        [
            "[nodb] compile {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[nodb] add .",
            "[nodb] add ../proj",
            "[nodb] add git@host:a/b",
            "[nodb] add fatal: x",
            "[nodb] add x {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[nodb] migrate export --plugin ,",
            "[nodb] migrate export x --resource skill:a",
            "[nodb] migrate export x --plugin nope --format xml",
            "[nodb] migrate export x --plugin nope {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[nodb] migrate import .",
            "[nodb] migrate import x --format xml",
            "[nodb] migrate import fatal: x",
            "[nodb] migrate import x {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[nodb] mirror . --from nope",
            "[nodb] mirror . --format xml",
            "[nodb] mirror . {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[nodb] resource sync --format xml",
            "[nodb] resource sync ",
            "[nodb] resource sync {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[nodb] resource sync formatter@cursor-public",
            "[nodb] resource sync formatter@claude-plugins-official",
            "[nodb] resource sync skill:formatter",
            "[nodb] resource sync formatter",
            "[nodb] resource sync plugin:",
            "[nodb] resource sync acme/tools",
            "[nodb] resource sync formatter@m {\"NO_COLOR\":null,\"FORCE_COLOR\":\"1\"}",
            "[nodb] resource sync formatter@m {\"NO_COLOR\":null,\"FORCE_COLOR\":\"3\"}",
            "[nodb] resource sync formatter@m {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[empty] migrate export --plugin ,",
            "[empty] migrate export x --resource skill:a",
            "[empty] migrate export x --plugin nope --format xml",
            "[empty] migrate export x --plugin nope {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[empty] migrate import .",
            "[empty] migrate import x --format xml",
            "[empty] migrate import fatal: x",
            "[empty] migrate import x {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[empty] mirror . --from nope",
            "[empty] mirror . --format xml",
            "[empty] mirror . {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[empty] resource sync --format xml",
            "[empty] resource sync ",
            "[empty] resource sync {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[empty] resource sync formatter@cursor-public",
            "[empty] resource sync formatter@claude-plugins-official",
            "[empty] resource sync skill:formatter",
            "[empty] resource sync formatter",
            "[empty] resource sync plugin:",
            "[empty] resource sync acme/tools",
            "[empty] resource sync formatter@m {\"NO_COLOR\":null,\"FORCE_COLOR\":\"1\"}",
            "[empty] resource sync formatter@m {\"NO_COLOR\":null,\"FORCE_COLOR\":\"3\"}",
            "[empty] resource sync formatter@m {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[lib] migrate export x --plugin mine",
            "[lib] resource sync",
            "[lib] resource sync --format json",
            "[lib] resource sync formatter@m",
            "[mkt] resource sync formatter@team-marketplace",
            "[claudemkt] resource sync formatter@other",
            "[claudemkt] resource sync formatter@m",
            "[legacymkt] resource sync formatter@m",
            "[plugin] resource sync formatter@m",
            "[git] add acme/linked --list",
            "[git] add acme/skills --harness cursor",
            "[git] add acme/skills --list {\"NO_COLOR\":null,\"FORCE_COLOR\":\"1\"}",
            "[git] add acme/skills --list {\"NO_COLOR\":null,\"FORCE_COLOR\":\"3\"}",
            "[git] add acme/skills --list {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[apm] compile {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[apm] add notes.txt",
            "[apm] migrate import notes.txt",
            "[apm] migrate import apm.yml",
            "[apmdeps] compile",
            "[apmdeps] compile --dry-run",
            "[projset] mirror . --from nope",
            "[projset] mirror . --format xml",
            "[projset] mirror . {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[gitcreate] plugin create x --from acme/linked",
            "[gitcreate] plugin create x --from fatal: x",
            "[gitcreate] plugin create x --from .",
            "[gitcreate] plugin create x --from git@host:a/b",
            "[gitcreate] plugin create x --from acme/plain {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[gitpref] add acme/clean --global --all -y --method copy",
            "[gitpref] add acme/proto --global --all -y",
            "[gitpref] add acme/linked --global --all -y",
            "[gitpref] add acme/clean --global --all -y {\"LANG\":\"de_DE.UTF-8\"}",
            "[gitpref] add acme/clean --global --all -y {\"NO_COLOR\":null,\"FORCE_COLOR\":\"1\"}",
            "[gitpref] add acme/clean --global --all -y {\"NO_COLOR\":null,\"FORCE_COLOR\":\"3\"}",
            "[gitpref] add acme/clean --global --all -y {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[gitsolo] add acme/clean --global --all -y --create-plugin solo",
            "[gitclash] add acme/clean --global --all -y",
            "[gitclash] add acme/clean --global --skill zed -y",
            "[gitlinkdir] add acme/clean --global --all -y",
            "[gitpcnone] plugin create x --from acme/clean --all --exclude-category tools",
            "[gitpcnone] plugin create x --from acme/clean --all --install --global --method copy",
            "[gitpcnone] plugin create x --from acme/proto --all",
            "[gitpcnone] plugin create x --from acme/linked --all",
            "[gitpcnone] plugin create x --from acme/clean --all {\"LANG\":\"de_DE.UTF-8\"}",
            "[gitpcnone] plugin create x --from acme/clean --all {\"NO_COLOR\":null,\"FORCE_COLOR\":\"1\"}",
            "[gitpcnone] plugin create x --from acme/clean --all {\"NO_COLOR\":null,\"FORCE_COLOR\":\"3\"}",
            "[gitpcnone] plugin create x --from acme/clean --all {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[gitpcclash] plugin create x --from acme/clean --all --install --global",
            "[wsnodb] migrate export .json",
            "[wsnodb] migrate export /s.tar.gz",
            "[wsnodb] migrate export s.tar.gz --format xml",
            "[wsnodb] migrate export s.tar.gz --plugin ",
            "[wsnodb] migrate export c.tar.gz {\"NO_COLOR\":\"1\",\"FORCE_COLOR\":\"3\"}",
            "[wsexists] migrate export ./s.tar.gz",
            "[wsexists] migrate export ./s.tar.gz --format json",
            "[wsplugin] migrate export ./s.tar.gz --include-plugins",
            "[wsplugin] migrate export s.json",
            "[wsenv] migrate export ./s.tar.gz",
            "[wsenv] migrate export s.json --include-plugins",
        ]
    );
}

/// The `add --global|--project` and `plugin create --from` import states, whose content hashes
/// carry the import time.
const HASH_STATES: [&str; 11] = [
    "gitnone",
    "gitpref",
    "gitdetect",
    "gitinstalled",
    "gitsolo",
    "gitclash",
    "gitlinkdir",
    "gitpcnone",
    "gitpcpref",
    "gitpcx",
    "gitpcclash",
];

/// The recorder's `withoutHashes`: the blobs as one sorted list of their contents, every sha256
/// hex `<hash>`. Idempotent, so it also takes the recorded `after`.
fn without_hashes(snapshot: &Value) -> Value {
    const BLOBS: &str = ".harnesstap/blobs/sha256/<blobs>";
    let blob = regex::Regex::new(r"^\.harnesstap/blobs/sha256/[0-9a-f]{2}/[0-9a-f]{64}$").unwrap();
    let dir = regex::Regex::new(r"^(\.harnesstap/blobs/sha256/)[0-9a-f]{2}/$").unwrap();
    let mut files = Map::new();
    let mut blobs: Vec<Value> = Vec::new();
    for (path, content) in snapshot["files"].as_object().unwrap() {
        if blob.is_match(path) {
            blobs.push(content.clone());
        } else if path == BLOBS {
            blobs.extend(content.as_array().unwrap().iter().cloned());
        } else {
            files.insert(dir.replace(path, "${1}<h2>/").into_owned(), content.clone());
        }
    }
    if !blobs.is_empty() {
        blobs.sort_by_key(|a| a.to_string());
        files.insert(BLOBS.to_owned(), Value::Array(blobs));
    }
    let text = json!({ "files": files, "tables": snapshot["tables"] }).to_string();
    let hex = regex::Regex::new(r"[0-9a-f]{64}").unwrap();
    let text = hex.replace_all(&text, "<hash>");
    let blob_ref = regex::Regex::new(r"sha256/[0-9a-f]{2}/<hash>").unwrap();
    sorted(serde_json::from_str(&blob_ref.replace_all(&text, "sha256/<h2>/<hash>")).unwrap())
}

/// What `without_hashes` cannot compare, checked on the run's own library: each resource's
/// `content_blob_ref` names a blob that exists, whose file name is its `content_hash` hex, whose
/// body is its content, and whose hash is `hashResourceBody` of the row.
fn blob_invariants(home: &str) -> Vec<String> {
    let db_path = format!("{home}/.harnesstap/harnesstap.db");
    if !Path::new(&db_path).exists() {
        return Vec::new();
    }
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT name, type, content, metadata, content_hash, content_blob_ref FROM resources",
        )
        .unwrap();
    let rows: Vec<(String, String, String, String, String, String)> = stmt
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut problems = Vec::new();
    for (name, kind, content, metadata, hash, blob_ref) in rows {
        let hex = hash.strip_prefix("sha256:").unwrap_or(&hash);
        if blob_ref.rsplit('/').next() != Some(hex) {
            problems.push(format!("{name}: blob {blob_ref} is not named {hash}"));
        }
        match std::fs::read_to_string(format!("{home}/.harnesstap/{blob_ref}")) {
            Ok(body) if body == content => {}
            Ok(_) => problems.push(format!("{name}: blob {blob_ref} is not its content")),
            Err(_) => problems.push(format!("{name}: blob {blob_ref} is missing")),
        }
        let metadata: Value = serde_json::from_str(&metadata).unwrap();
        let want =
            models_rs::services::resource_hash::hash_resource_body(&kind, &content, &metadata);
        if want != hash {
            problems.push(format!(
                "{name}: content_hash {hash}, hashResourceBody {want}"
            ));
        }
    }
    problems
}

/// Makes the recorder's git repositories under /tmp/ht-cli-add-repos.
fn make_repos(repos: &Map<String, Value>) {
    let root = "/tmp/ht-cli-add-repos";
    let _ = std::fs::remove_dir_all(root);
    for (name, files) in repos {
        let dir = format!("{root}/{name}.git");
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .envs([
                    ("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z"),
                    ("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z"),
                ])
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(["-c", "commit.gpgsign=false", "-C", &dir])
                .args(args)
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        let Some(files) = files.as_object() else {
            continue;
        };
        for (path, content) in files {
            let full = format!("{dir}/{path}");
            std::fs::create_dir_all(Path::new(&full).parent().unwrap()).unwrap();
            match content.as_str() {
                Some(text) => std::fs::write(&full, text).unwrap(),
                None => {
                    std::os::unix::fs::symlink(content["$link"].as_str().unwrap(), &full).unwrap()
                }
            }
        }
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "init"]);
    }
}

/// The recorder's snapshot keeps only the folder of a clone's `.git`.
fn without_clone_git(mut snapshot: Value) -> Value {
    let git = regex::Regex::new(r"^\.harnesstap/cache/sources/.*/\.git/.").unwrap();
    if let Some(files) = snapshot["files"].as_object_mut() {
        files.retain(|path, _| !git.is_match(path));
    }
    snapshot
}

/// A `mirror` of a project without a harness hands back on a terminal, and leaves no database
/// behind.
#[test]
fn mirror_on_a_tty_hands_back() {
    struct Tty(InHome);
    impl Host for Tty {
        fn var(&self, name: &str) -> Option<String> {
            self.0.var(name)
        }
        fn stdout_is_tty(&self) -> bool {
            true
        }
        fn stdout_columns(&self) -> Option<u32> {
            Some(100)
        }
        fn stderr_is_tty(&self) -> bool {
            false
        }
        fn stdin_is_tty(&self) -> bool {
            false
        }
        fn cwd(&self) -> Option<String> {
            self.0.cwd()
        }
        fn profile_names(&mut self) -> ProfileNames {
            ProfileNames::Names(Vec::new())
        }
        fn telemetry_prologue(&mut self, _: &[String]) {}
    }
    let base = "/tmp/ht-cli-mirror-tty-rs";
    let _ = std::fs::remove_dir_all(base);
    std::fs::create_dir_all(format!("{base}/proj")).unwrap();
    let home = real(base);
    let before = harness_snapshot(&home);
    let mut host = Tty(InHome {
        cwd: real(&format!("{home}/proj")),
        home: home.clone(),
    });
    let args = vec!["mirror".to_string(), ".".to_string()];
    let outcome = cli_rs::run(&mut host, "dist/bin.js", &args, &package_version());
    assert!(matches!(outcome, Outcome::Original));
    assert_eq!(harness_snapshot(&home), before);
    let _ = std::fs::remove_dir_all(base);
}

/// The fake `gh`, `open` and `xdg-open` of `make-small-fixtures.mjs`, in the folder its runs
/// name in `PATH`. A shell writes them, so no other test's child can hold one open for writing.
fn small_tools() {
    static MADE: std::sync::Once = std::sync::Once::new();
    MADE.call_once(|| {
        let script = r##"
            t=/tmp/ht-cli-small-tools
            rm -rf "$t" && mkdir -p "$t/none" "$t/gh" "$t/ghout" "$t/opener" || exit 1
            printf '#!/bin/sh\n[ "$*" = "auth token" ] && echo fake-gh-token\n' > "$t/gh/gh"
            printf '#!/bin/sh\nexit 1\n' > "$t/ghout/gh"
            printf '#!/bin/sh\nprintf %%s "$1" > "$HT_OPENED.part" && /bin/mv "$HT_OPENED.part" "$HT_OPENED"\n' > "$t/opener/xdg-open"
            cp "$t/opener/xdg-open" "$t/opener/open"
            chmod 755 "$t"/*/*
        "##;
        let made = std::process::Command::new("sh")
            .args(["-c", script])
            .status();
        assert!(made.unwrap().success());
    });
}

/// ADR-030: `doctor` answers for this binary, so its Node version and SQLite module are the only
/// two values that differ from the original's.
fn of_this_binary(args: &[String], output: &str) -> String {
    if args.first().is_none_or(|a| a != "doctor") {
        return output.to_owned();
    }
    let version = regex::Regex::new(r#""v\d+\.\d+\.\d+""#).unwrap();
    let output = version.replace(output, "null");
    let version = regex::Regex::new(r"v\d+\.\d+\.\d+").unwrap();
    version
        .replace(&output, "(not used)")
        .replacen("better-sqlite3", "rusqlite", 1)
}

/// `tests/fixtures/small-runs.json` (`make-small-fixtures.mjs`): `notifications`, `github status`
/// and `logout`, `auth logout`, `open` and `doctor`, with no database, a library in use, GitHub sessions
/// and cloud account stores (whole, expired, broken), for formats, refusals and colors. An
/// answered run must print and leave what the original did; a run handed back must leave every
/// file and row untouched.
#[test]
fn small_runs_match_the_original() {
    small_tools();
    let fixtures: ProfileRuns = serde_json::from_str(&recorded(include_str!("fixtures/small-runs.json")))
        .expect("fixtures/small-runs.json");
    let version = package_version();
    let base = "/tmp/ht-cli-small-rs";
    let _ = std::fs::remove_dir_all(base);
    let found = std::sync::Mutex::new((std::collections::BTreeMap::new(), Vec::new()));
    let next = std::sync::atomic::AtomicUsize::new(0);
    let one = |i: usize, run: &ProfileRun| {
        // Would ask GitHub for a new token.
        if run.state == "expiredRefresh"
            && run.args[0] == "github"
            && run.env.contains_key("HARNESSTAP_GITHUB_APP_CLIENT_SECRET")
        {
            return;
        }
        std::fs::create_dir_all(format!("{base}/{i}/proj")).unwrap();
        let home = real(&format!("{base}/{i}"));
        rebuild(&home, &fixtures.states[&run.state]);
        let before = harness_snapshot(&home);
        let mut host = InHomeWith {
            in_home: InHome {
                cwd: real(&format!("{home}/proj")),
                home: home.clone(),
            },
            env: &run.env,
        };
        let outcome = cli_rs::run(&mut host, "dist/bin.js", &run.args, &version);
        let after = harness_snapshot(&home);
        let mut found = found.lock().unwrap();
        let (handed_back, failures) = &mut *found;
        let label = format!(
            "[{}] {} {}",
            run.state,
            run.args.join(" "),
            Value::Object(run.env.clone())
        );
        // Values of another type: Rust names a time or a file it cannot use, or leaves the
        // value out, where the original printed or rewrote it. Nothing changes on disk.
        let command = run.args[..run.args.len().min(2)].join(" ");
        let differs = matches!(
            (run.state.as_str(), command.as_str()),
            ("sessionOdd", "github status")
                | ("accountsArray" | "accountsText", "auth logout")
                | ("odd", "notifications")
        );
        match outcome {
            Outcome::Answer { .. } | Outcome::Acted { .. } if differs => {
                if after != before {
                    failures.push(format!("{label} wrote"));
                }
            }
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
            } => {
                // macOS's opener has another name than the recorded one.
                let stderr = stderr.replace("spawn open ENOENT", "spawn xdg-open ENOENT");
                let got = (norm(&stdout, &home, true), norm(&stderr, &home, true), code);
                let stdout = of_this_binary(&run.args, &run.stdout);
                if got != (stdout.clone(), run.stderr.clone(), run.code) {
                    failures.push(format!(
                        "{label}\n  want ({}) {:?} {:?}\n  got  ({}) {:?} {:?}",
                        run.code, stdout, run.stderr, got.2, got.0, got.1
                    ));
                }
                let want = run.after.clone().map_or_else(|| before.clone(), sorted);
                if after != want {
                    failures.push(format!("{label} state\n  want {want}\n  got  {after}"));
                }
            }
            Outcome::Original => {
                if after != before {
                    failures.push(format!("{label} handed back after writing"));
                }
                *handed_back
                    .entry(format!("[{}] {command}", run.state))
                    .or_insert(0) += 1;
            }
        }
        std::fs::remove_dir_all(&home).unwrap();
    };
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()) {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(run) = fixtures.runs.get(i) else {
                        break;
                    };
                    one(i, run);
                }
            });
        }
    });
    let (handed_back, failures) = found.into_inner().unwrap();
    let _ = std::fs::remove_dir_all(base);
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(handed_back.is_empty(), "handed back: {handed_back:?}");
}

/// `tests/fixtures/completion-runs.json` (`make-completion-fixtures.mjs`): `__complete` for every
/// command, option and flag value on a library in use, edge cases with no library, an empty or
/// broken one, a tracked project and cloud accounts, and `init completion`. No run writes.
#[test]
fn completion_matches_the_original() {
    #[derive(serde::Deserialize)]
    struct State {
        files: std::collections::BTreeMap<String, String>,
        sql: Option<String>,
    }
    #[derive(serde::Deserialize)]
    struct Runs {
        tree: Vec<String>,
        states: std::collections::BTreeMap<String, State>,
        outputs: Vec<String>,
        /// State, argv, stdout and stderr in `outputs`, exit code.
        runs: Vec<(String, Vec<String>, usize, usize, u8)>,
    }
    let fixtures: Runs = serde_json::from_str(&recorded(include_str!("fixtures/completion-runs.json")))
        .expect("fixtures/completion-runs.json");
    let version = package_version();
    let base = "/tmp/ht-cli-completion-rs";
    let _ = std::fs::remove_dir_all(base);
    let (mut handed_back, mut failures) = (std::collections::BTreeMap::new(), Vec::new());
    for (state, State { files, sql }) in &fixtures.states {
        std::fs::create_dir_all(format!("{base}/{state}/proj")).unwrap();
        let home = real(&format!("{base}/{state}"));
        let tree = fixtures.tree.iter().map(|f| (format!("proj/{f}"), "x"));
        for (path, text) in tree.chain(files.iter().map(|(k, v)| (k.clone(), v.as_str()))) {
            let path = std::path::Path::new(&home).join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        std::os::unix::fs::symlink("nowhere", format!("{home}/proj/link-broken")).unwrap();
        std::os::unix::fs::symlink("sub", format!("{home}/proj/link-sub")).unwrap();
        if let Some(sql) = sql {
            std::fs::create_dir_all(format!("{home}/.harnesstap")).unwrap();
            let path = format!("{home}/.harnesstap/harnesstap.db");
            let db = rusqlite::Connection::open(path).unwrap();
            db_rs::schema::initialize_schema(&db, Default::default()).unwrap();
            db.execute_batch(&sql.replace("$HOME", &home)).unwrap();
        }
        // The snapshot reads the rows, which a broken database does not have.
        let snapshot = || match state.as_str() {
            "dbBroken" => {
                let path = format!("{home}/.harnesstap/harnesstap.db");
                json!(std::fs::read_to_string(path).unwrap())
            }
            _ => harness_snapshot(&home),
        };
        let before = snapshot();
        for (_, args, stdout, stderr, code) in fixtures.runs.iter().filter(|r| r.0 == *state) {
            let mut host = InHome {
                cwd: real(&format!("{home}/proj")),
                home: home.clone(),
            };
            let argv: Vec<String> = args.iter().map(|a| a.replace("$HOME", &home)).collect();
            let want = (
                fixtures.outputs[*stdout].clone(),
                fixtures.outputs[*stderr].clone(),
                *code,
            );
            match cli_rs::run(&mut host, "dist/bin.js", &argv, &version) {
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
                } => {
                    let hide = |text: String| text.replace(&home, "$HOME");
                    let got = (hide(stdout), hide(stderr), code);
                    if got != want {
                        failures.push(format!(
                            "[{state}] {args:?}\n  want {want:?}\n  got  {got:?}"
                        ));
                    }
                }
                Outcome::Original => {
                    handed_back
                        .entry(state.as_str())
                        .or_insert_with(Vec::new)
                        .push(args.last().unwrap().as_str());
                }
            }
        }
        assert_eq!(snapshot(), before, "[{state}] a run wrote");
    }
    let _ = std::fs::remove_dir_all(base);
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    let handed_back: Vec<_> = handed_back.iter().map(|(k, v)| (*k, v.len())).collect();
    // Accounts of another shape, a database or a snapshot Rust cannot read, `-v` on an error, and
    // catalog lookups over the network.
    assert_eq!(
        handed_back,
        [
            ("accountsArray", 23),
            ("dbBroken", 45),
            ("lib", 1),
            ("projectBadState", 3),
            ("signedIn", 10),
        ]
    );
}

/// ADR-025: bash is offered plain words only, and nothing where the other shells are handed back.
#[test]
fn completion_offers_bash_plain_words_only() {
    let base = "/tmp/ht-cli-completion-plain";
    let _ = std::fs::remove_dir_all(base);
    std::fs::create_dir_all(format!("{base}/proj")).unwrap();
    std::fs::create_dir_all(format!("{base}/.harnesstap")).unwrap();
    let home = real(base);
    let names = [
        "x-ok",
        "x-\u{e9}",
        "x-$(id)",
        "x-`id`",
        "x-;id",
        "x-&id",
        "x-|id",
        "x->f",
        "x-<f",
        "x-(id)",
        "x-!1",
        "x- --force",
        "x-*",
        "x-~",
        "x-'",
        "x-\"",
        "x-\\",
        "x-{a,b}",
        "x-#",
        "x-[a]",
        "x-\nid",
        "x-\u{1b}[A",
    ];
    for name in names {
        std::fs::write(format!("{home}/proj/{name}"), "").unwrap();
    }
    let db_path = format!("{home}/.harnesstap/harnesstap.db");
    let db = rusqlite::Connection::open(&db_path).unwrap();
    db_rs::schema::initialize_schema(&db, Default::default()).unwrap();
    for name in names {
        db.execute(
            "INSERT INTO environments (id, name, created_at, updated_at) VALUES (?1, ?1, '', '')",
            [name],
        )
        .unwrap();
    }
    drop(db);
    let complete = |shell: &str, line: &str| {
        let mut host = InHome {
            cwd: format!("{home}/proj"),
            home: home.clone(),
        };
        let argv = ["__complete", shell, "--", line].map(str::to_owned);
        match cli_rs::run(&mut host, "dist/bin.js", &argv, &package_version()) {
            Outcome::Answer { stdout, .. } | Outcome::Acted { stdout, .. } => Some(stdout),
            Outcome::Original => None,
        }
    };
    for line in ["ht environment show x-", "ht apply x-"] {
        for shell in ["bash", "sh"] {
            assert_eq!(
                complete(shell, line).as_deref(),
                Some("x-\u{e9}\nx-ok\n"),
                "{shell} {line}"
            );
        }
        for shell in ["zsh", "fish"] {
            let found = complete(shell, line).unwrap();
            assert!(found.contains("x-$(id)"), "{shell} {line}: {found:?}");
        }
    }
    std::fs::write(&db_path, "not a database").unwrap();
    assert_eq!(
        complete("bash", "ht environment show x-").as_deref(),
        Some("")
    );
    assert_eq!(complete("zsh", "ht environment show x-"), None);
    // Catalog names of a signed-in account.
    let accounts = json!({"default_account": "a", "accounts": {"a": {"accessToken": "fake"}}});
    let path = format!("{home}/.harnesstap/cloud-accounts.json");
    std::fs::write(path, accounts.to_string()).unwrap();
    assert_eq!(complete("bash", "ht plugin pull ").as_deref(), Some(""));
    assert_eq!(complete("zsh", "ht plugin pull "), None);
    // Runs handed back before the command is read.
    let env = json!({ "NO_COLOR": "1", "FORCE_COLOR": "1" });
    let colors = |shell: &str| {
        let mut host = InHomeWith {
            in_home: InHome {
                cwd: format!("{home}/proj"),
                home: home.clone(),
            },
            env: env.as_object().unwrap(),
        };
        let argv = ["__complete", shell, "--", "ht "].map(str::to_owned);
        cli_rs::run(&mut host, "dist/bin.js", &argv, &package_version())
    };
    let nothing = Outcome::Answer {
        stdout: String::new(),
        stderr: String::new(),
        code: 0,
    };
    assert_eq!(colors("bash"), nothing);
    assert_eq!(colors("zsh"), Outcome::Original);
    let settings = format!("{home}/.harnesstap/config.json");
    std::fs::write(settings, r#"{"a": "\ud800"}"#).unwrap();
    assert_eq!(complete("bash", "ht ").as_deref(), Some(""));
    assert_eq!(complete("zsh", "ht "), None);
    let _ = std::fs::remove_dir_all(base);
}

/// What the recordings do not show: the opener gets the real path, and the accounts file is for
/// its owner only.
#[test]
fn open_starts_the_opener_and_logout_keeps_the_store_private() {
    use std::os::unix::fs::PermissionsExt;
    small_tools();
    let base = "/tmp/ht-cli-small-effects-rs";
    let _ = std::fs::remove_dir_all(base);
    std::fs::create_dir_all(format!("{base}/proj")).unwrap();
    std::fs::create_dir_all(format!("{base}/.harnesstap")).unwrap();
    let home = real(base);
    let store = format!("{home}/.harnesstap/cloud-accounts.json");
    std::fs::write(&store, r#"{"default_account":"me","accounts":{"me":{}}}"#).unwrap();
    std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::os::unix::fs::symlink(format!("{home}/proj"), format!("{home}/link")).unwrap();
    let env = json!({ "PATH": "/tmp/ht-cli-small-tools/opener" });
    let run = |args: [&str; 2]| {
        let mut host = InHomeWith {
            in_home: InHome {
                cwd: home.clone(),
                home: home.clone(),
            },
            env: env.as_object().unwrap(),
        };
        let args = args.map(str::to_string);
        cli_rs::run(&mut host, "dist/bin.js", &args, &package_version())
    };
    assert!(matches!(
        run(["auth", "logout"]),
        Outcome::Acted { code: 0, .. }
    ));
    let mode = std::fs::metadata(&store).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let opened = format!("{home}/opened");
    // SAFETY: no other test reads or writes this variable; the opener inherits it.
    unsafe { std::env::set_var("HT_OPENED", &opened) };
    assert!(matches!(
        run(["open", "link"]),
        Outcome::Acted { code: 0, .. }
    ));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !std::path::Path::new(&opened).exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        std::fs::read_to_string(&opened).unwrap(),
        format!("{home}/proj")
    );
    let _ = std::fs::remove_dir_all(base);
}

/// A run of tests/fixtures/tty/<name>.json: run `run` of <name>-runs.json on a terminal.
#[derive(Deserialize)]
struct TtyRun {
    run: usize,
    /// Index in tty/settings.json.
    tty: usize,
    /// The original waited for an answer.
    #[serde(default)]
    prompted: bool,
    #[serde(default)]
    output: String,
    #[serde(default)]
    code: u8,
    /// "plain" when the run left what the piped run did; absent when it changed nothing.
    after: Option<Value>,
}

#[derive(Deserialize)]
struct TtySetting {
    columns: u32,
    env: Map<String, Value>,
}

/// The sandbox on a terminal of `columns` columns.
struct OnTerminal<'a> {
    inner: InHomeWith<'a>,
    columns: u32,
}

impl Host for OnTerminal<'_> {
    fn var(&self, name: &str) -> Option<String> {
        self.inner.var(name)
    }
    fn stdout_is_tty(&self) -> bool {
        true
    }
    fn stderr_is_tty(&self) -> bool {
        true
    }
    fn stdin_is_tty(&self) -> bool {
        true
    }
    fn stdout_columns(&self) -> Option<u32> {
        Some(self.columns)
    }
    fn cwd(&self) -> Option<String> {
        self.inner.cwd()
    }
    fn parent_id(&self) -> Option<u32> {
        self.inner.parent_id()
    }
    fn profile_names(&mut self) -> ProfileNames {
        ProfileNames::Names(Vec::new())
    }
    fn telemetry_prologue(&mut self, _: &[String]) {}
}

/// The last words of the notice a first run on a terminal starts with.
const TELEMETRY_NOTICE_END: &str = "in ~/.harnesstap/config.jsonc.\n";

macro_rules! tty_groups {
    ($($name:literal),* $(,)?) => {
        [$((
            $name,
            include_str!(concat!("fixtures/", $name, "-runs.json")),
            include_str!(concat!("fixtures/tty/", $name, ".json")),
        )),*]
    };
}

/// Where two outputs part, with what comes before it: a whole `scan --format json` says little.
fn first_difference(want: &(String, u8), got: &(String, u8)) -> String {
    let same = want
        .0
        .bytes()
        .zip(got.0.bytes())
        .take_while(|(a, b)| a == b);
    let at = same.count();
    let part = |text: &str| {
        let bytes = &text.as_bytes()[at.saturating_sub(200)..];
        String::from_utf8_lossy(&bytes[..bytes.len().min(600)]).into_owned()
    };
    format!(
        "at byte {at}\n  want {:?} {}\n  got  {:?} {}",
        part(&want.0),
        want.1,
        part(&got.0),
        got.1
    )
}

/// `tests/fixtures/tty/` (`make-tty-fixtures.mjs`): the runs of the other recordings on a real
/// terminal, in color, at four widths. An answered run must print and leave what the original
/// did; one the original prompts in must be handed back, with every file and row as it was.
/// Tables fit their columns to the paths in them, and macOS's /tmp is a longer path.
#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "the recorded paths are Linux's")]
fn tty_runs_match_the_original() {
    small_tools();
    let settings: Vec<TtySetting> =
        serde_json::from_str(&recorded(include_str!("fixtures/tty/settings.json"))).unwrap();
    let version = package_version();
    let base = "/tmp/ht-cli-tty";
    let _ = std::fs::remove_dir_all(base);
    std::fs::create_dir_all(base).unwrap();
    let mut counts = Vec::new();
    let failures = std::sync::Mutex::new(Vec::new());
    let handed_back =
        std::sync::Mutex::new(std::collections::BTreeMap::<String, (usize, usize)>::new());
    // `TTY_ONLY=small` replays one group.
    let only = std::env::var("TTY_ONLY").ok();
    for (name, plain, tty) in TTY_GROUPS {
        if only.as_deref().is_some_and(|only| only != name) {
            continue;
        }
        let source: Value = serde_json::from_str(plain).unwrap();
        let plain = source.get("runs").unwrap_or(&source).as_array().unwrap();
        let runs: Vec<TtyRun> = serde_json::from_str(tty).unwrap();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let answered = std::sync::atomic::AtomicUsize::new(0);
        let one = |i: usize| {
            let run = &runs[i];
            let recorded = &plain[run.run];
            let setting = &settings[run.tty];
            let state = recorded
                .get("before")
                .unwrap_or_else(|| &source["states"][recorded["state"].as_str().unwrap()]);
            let args: Vec<String> = serde_json::from_value(recorded["args"].clone()).unwrap();
            let mut env = setting.env.clone();
            if let Some(extra) = recorded.get("env").and_then(Value::as_object) {
                env.extend(extra.clone());
            }
            let home = format!("{base}/{i:05}");
            std::fs::create_dir_all(format!("{home}/proj")).unwrap();
            rebuild(&home, state);
            let before = harness_snapshot(&home);
            let mut host = OnTerminal {
                inner: InHomeWith {
                    in_home: InHome {
                        cwd: format!("{home}/proj"),
                        home: home.clone(),
                    },
                    env: &env,
                },
                columns: setting.columns,
            };
            let outcome = cli_rs::run(&mut host, "dist/bin.js", &args, &version);
            let after = harness_snapshot(&home);
            let at = format!("{name} {} tty {} {args:?}", run.run, run.tty);
            let fail = |text: String| failures.lock().unwrap().push(format!("[{at}] {text}"));
            let result = match outcome {
                Outcome::Original => None,
                Outcome::Answer {
                    stdout,
                    stderr,
                    code,
                } => Some((stdout + &stderr, code)),
                Outcome::Acted {
                    stdout,
                    stderr,
                    code,
                    order,
                } => {
                    let (mut out, mut err) = (stdout.as_str(), stderr.as_str());
                    let mut shown = String::new();
                    for (to_stderr, len) in order {
                        let from = if to_stderr { &mut err } else { &mut out };
                        let (write, rest) = from.split_at(len);
                        shown.push_str(write);
                        *from = rest;
                    }
                    assert!(out.is_empty() && err.is_empty(), "[{at}] {out:?} {err:?}");
                    Some((shown, code))
                }
            };
            match result {
                Some((output, code)) => {
                    answered.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let left = match &run.after {
                        None => &before,
                        Some(Value::String(_)) => &recorded["after"],
                        Some(own) => own,
                    };
                    // `Host::telemetry_prologue` prints the notice and keeps its state file
                    // (telemetry-rs tests both); this host does neither.
                    let telemetry = env.get("HARNESSTAP_TELEMETRY") == Some(&"1".into());
                    let mut own_part = left.clone();
                    if telemetry && let Some(files) = own_part["files"].as_object_mut() {
                        files.remove(".harnesstap/telemetry-state.json");
                    }
                    let left = &own_part;
                    let shown = |text: &str, state: &Value| {
                        mask_hashes(&mask_import_status_hashes(text), &import_hashes(state))
                    };
                    let got = (shown(&norm(&output, &home, true), &after), code);
                    let output = of_this_binary(&args, &run.output);
                    let output = match output.split_once(TELEMETRY_NOTICE_END) {
                        Some((notice, rest))
                            if telemetry && notice.starts_with("Anonymous usage telemetry") =>
                        {
                            rest
                        }
                        _ => &*output,
                    };
                    let want = (shown(output, left), run.code);
                    if run.prompted {
                        fail(format!("answered, but the original prompts: {got:?}"));
                    } else if got != want {
                        fail(first_difference(&want, &got));
                    }
                    let mask = |s: &Value| attachments_unordered(mask_imports(s.clone()));
                    if !run.prompted && mask(&after) != mask(left) {
                        fail("left other files or rows".to_string());
                    }
                }
                None => {
                    if after != before {
                        fail("handed back after writing".to_string());
                    }
                    if !run.prompted {
                        let words = args.iter().take_while(|a| !a.starts_with('-')).take(2);
                        let command = words.cloned().collect::<Vec<_>>().join(" ");
                        // Answered down a pipe: what is missing is only the terminal's part.
                        let mut piped = InHomeWith {
                            in_home: InHome {
                                cwd: format!("{home}/proj"),
                                home: home.clone(),
                            },
                            env: &env,
                        };
                        let piped = cli_rs::run(&mut piped, "dist/bin.js", &args, &version);
                        let mut handed_back = handed_back.lock().unwrap();
                        let counts = handed_back.entry(command).or_default();
                        counts.0 += 1;
                        if !matches!(piped, Outcome::Original) {
                            counts.1 += 1;
                            if std::env::var_os("TTY_GAPS").is_some() {
                                eprintln!(
                                    "GAP {at} {:?}",
                                    run.output.get(..300).unwrap_or(&run.output)
                                );
                            }
                        }
                    }
                }
            }
            std::fs::remove_dir_all(&home).unwrap();
        };
        std::thread::scope(|scope| {
            for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()) {
                scope.spawn(|| {
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= runs.len() {
                            break;
                        }
                        one(i);
                    }
                });
            }
        });
        let prompted = runs.iter().filter(|r| r.prompted).count();
        counts.push((name, answered.into_inner(), runs.len() - prompted));
    }
    let _ = std::fs::remove_dir_all(base);
    eprintln!("answered on a terminal: {counts:?}");
    eprintln!(
        "handed back, and of those answered down a pipe: {:?}",
        handed_back.into_inner().unwrap()
    );
    let mut failures = failures.into_inner().unwrap();
    failures.sort();
    let shown = failures.len().min(25);
    assert!(
        failures.is_empty(),
        "{} failures\n{}",
        failures.len(),
        failures[..shown].join("\n")
    );
}

const TTY_GROUPS: [(&str, &str, &str); 22] = tty_groups![
    "plugin",
    "environment",
    "marketplace",
    "profile",
    "resource",
    "status",
    "harness",
    "scan",
    "history",
    "init",
    "create",
    "plugin-write",
    "refusal",
    "apply",
    "manifest-apply",
    "apply-local",
    "status-tracked",
    "revert",
    "mirror",
    "small",
    "environment-write",
    "harness-sync",
];
