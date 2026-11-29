//! Replays the calls `make-fixtures.ts` recorded against the original's
//! apm-graph.ts and compares results, errors, the host calls and the database
//! they leave, with ULIDs renamed in order of appearance.
//!
//! `Stand` is the same host the recorder swaps in for the git fetch and the
//! package import. Both use the same fixed HOME, so paths compare as is.

use apm_import_rs::graph::{self, ApmGraphHost, FetchedApmGit, MaterializeOptions, PeekedIdentity};
use apm_import_rs::{ApmError, Result};
use apm_rs::dependencies::{ParsedApmDependency, parse_apm_dependency_entry};
use apm_rs::git_resolve::{ApmGitResolution, canonical_apm_repo_url};
use apm_rs::license::read_declared_license;
use apm_rs::path_containment::{has_parent_traversal_segment, is_contained_path};
use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use lockfile_rs::Lockfile;
use models_rs::{Clock, Ctx, Ids, iso_from_millis};
use plugin_model_rs::{CreatePluginInput, Plugin, create_plugin, get_plugin_by_name};
use rusqlite::Connection;
use rusqlite::types::Value as Sql;
use serde_json::{Map, Value, json};
use std::cell::{Cell, RefCell};
use std::fs;

struct StepClock(Cell<i64>);
impl Clock for StepClock {
    fn now_iso(&self) -> String {
        iso_from_millis(self.0.get())
    }
}

struct CountIds(Cell<u64>);
impl Ids for CountIds {
    fn ulid(&self) -> String {
        self.0.set(self.0.get() + 1);
        let n = u128::from(self.0.get()).wrapping_mul(0x9E37_79B9_7F4A_7C15_F39C_C060_5CED_C835);
        ulid::Ulid::from_parts(1_767_225_600_000 + self.0.get(), n).to_string()
    }
}

struct Stand {
    home: String,
    log: RefCell<Vec<String>>,
}

impl Stand {
    fn rel<'a>(&self, p: &'a str) -> &'a str {
        p.strip_prefix(&format!("{}/", self.home)).unwrap_or(p)
    }
    fn push(&self, entry: String) {
        self.log.borrow_mut().push(entry);
    }
}

fn read_name(root: &str, file: &str) -> Option<String> {
    let file = format!("{root}/{file}");
    if !fs::symlink_metadata(&file).is_ok_and(|m| m.is_file()) {
        return None;
    }
    let text = fs::read_to_string(&file).ok()?;
    let name = models_rs::js_trim(&text);
    (!name.is_empty()).then(|| name.to_owned())
}

fn upsert(ctx: &Ctx, name: &str) -> Result<Plugin> {
    if let Some(p) = get_plugin_by_name(ctx, name, None)? {
        return Ok(p);
    }
    Ok(create_plugin(
        ctx,
        &CreatePluginInput {
            name: name.to_owned(),
            version: Some("1.0.0".to_owned()),
            ..Default::default()
        },
    )?)
}

fn truthy(v: &Option<String>) -> Option<String> {
    v.clone().filter(|s| !s.is_empty())
}

impl ApmGraphHost for Stand {
    fn fetch_git(
        &self,
        dep: &ParsedApmDependency,
        harnesstap_dir: &str,
        update: bool,
        lock: Option<&Lockfile>,
    ) -> Result<FetchedApmGit> {
        self.push(format!(
            "fetch:{}|{}|{}|{}|{}",
            dep.origin_ref,
            dep.path.as_deref().unwrap_or(""),
            self.rel(harnesstap_dir),
            u8::from(update),
            lock.map_or("-", |l| l.root.as_str())
        ));
        if dep.origin_ref.contains("boom") {
            return Err(ApmError::new(
                "ApmGitResolveError",
                format!("git fetch failed for {}", dep.origin_ref),
            ));
        }
        let git_ref = truthy(&dep.git_ref);
        let tagged = git_ref.clone().filter(|r| r.starts_with('v'));
        Ok(FetchedApmGit {
            resolution: ApmGitResolution {
                name: dep.name.clone(),
                clone_url: dep.origin_ref.clone(),
                repo_url: canonical_apm_repo_url(&dep.origin_ref),
                commit: "a".repeat(40),
                resolved_ref: git_ref,
                constraint: tagged.clone(),
                resolved_tag: tagged,
                resolved_at: None,
                virtual_path: truthy(&dep.path),
                replayed: false,
            },
            checkout_root: format!("{}/co/{}", self.home, dep.name),
        })
    }

    fn git_checkout_package_root(
        &self,
        resolution: &ApmGitResolution,
        checkout_root: &str,
    ) -> Result<String> {
        let vp = resolution.virtual_path.as_deref().unwrap_or("");
        self.push(format!("root:{vp}"));
        Ok(if vp.is_empty() {
            checkout_root.to_owned()
        } else {
            format!("{checkout_root}/{vp}")
        })
    }

    fn peek_package_identity(&self, package_root: &str) -> PeekedIdentity {
        self.push(format!("peek:{}", self.rel(package_root)));
        PeekedIdentity {
            name: read_name(package_root, "NAME"),
            version: None,
        }
    }

    fn import_git_checkout(
        &self,
        ctx: &Ctx,
        fetched: &FetchedApmGit,
        allow_empty: bool,
    ) -> Result<(Plugin, ApmGitResolution)> {
        let r = &fetched.resolution;
        self.push(format!("importGit:{}:{allow_empty}", r.name));
        if r.name.contains("noimport") {
            return Err(format!("cannot import {}", r.name).into());
        }
        let root = match truthy(&r.virtual_path) {
            Some(vp) => format!("{}/{vp}", fetched.checkout_root),
            None => fetched.checkout_root.clone(),
        };
        let name = read_name(&root, "IMPORTNAME")
            .or_else(|| read_name(&root, "NAME"))
            .unwrap_or_else(|| r.name.clone());
        Ok((upsert(ctx, &name)?, r.clone()))
    }

    fn import_local_package(
        &self,
        ctx: &Ctx,
        package_root: &str,
        name: &str,
        origin_ref: &str,
        allow_empty: bool,
    ) -> Result<Plugin> {
        self.push(format!("importLocal:{name}:{origin_ref}:{allow_empty}"));
        if name.contains("noimport") {
            return Err(format!("cannot import {name}").into());
        }
        let found =
            read_name(package_root, "IMPORTNAME").or_else(|| read_name(package_root, "NAME"));
        upsert(ctx, &found.unwrap_or_else(|| name.to_owned()))
    }
}

fn error_value(e: &ApmError) -> Value {
    json!({ "error": { "name": e.name, "message": e.message } })
}

fn materialize(ctx: &Ctx, host: &Stand, a: &[Value]) -> Value {
    let root = format!("{}/{}", host.home, a[0].as_str().unwrap());
    let parsed: std::result::Result<Vec<ParsedApmDependency>, String> = a[1]
        .as_array()
        .unwrap()
        .iter()
        .map(parse_apm_dependency_entry)
        .collect();
    let deps = match parsed {
        Ok(d) => d,
        Err(m) => return error_value(&ApmError::new("Error", m)),
    };
    let options = a.get(2).cloned().unwrap_or(Value::Null);
    let custom = options["harnesstapDir"]
        .as_str()
        .map(|d| format!("{}/{d}", host.home));
    let r = graph::materialize_apm_dependency_graph(
        ctx,
        host,
        &root,
        &deps,
        MaterializeOptions {
            update: options["update"].as_bool().unwrap_or(false),
            harnesstap_dir: custom.as_deref(),
        },
    );
    match r {
        Ok(r) => json!({ "result": {
            "imported": serde_json::to_value(&r.imported).unwrap(),
            "gitLocks": serde_json::to_value(&r.git_locks).unwrap(),
        } }),
        Err(e) => error_value(&e),
    }
}

fn call(ctx: &Ctx, host: &Stand, f: &str, a: &[Value]) -> std::result::Result<Value, String> {
    let s = |i: usize| a[i].as_str().unwrap();
    let path = |i: usize| format!("{}/{}", host.home, s(i));
    Ok(match f {
        "materialize" => materialize(ctx, host, a),
        "identity" => match parse_apm_dependency_entry(&a[0]) {
            Err(m) => error_value(&ApmError::new("Error", m)),
            Ok(dep) => match graph::apm_dependency_identity(ctx, &dep, &path(1)) {
                Ok(v) => json!({ "result": v }),
                Err(e) => error_value(&e),
            },
        },
        "gitDependencyKey" => json!(graph::git_dependency_key(
            s(0),
            a.get(1).and_then(Value::as_str)
        )),
        "readDeclaredLicense" => {
            let p = if s(0).starts_with('/') {
                s(0).to_owned()
            } else {
                path(0)
            };
            json!(read_declared_license(&p))
        }
        "isContainedPath" => json!(is_contained_path(s(0), s(1))),
        "hasParentTraversalSegment" => json!(has_parent_traversal_segment(s(0))),
        "createPlugin" => serde_json::to_value(create_plugin(
            ctx,
            &CreatePluginInput {
                name: s(0).to_owned(),
                version: Some(s(1).to_owned()),
                ..Default::default()
            },
        )?)
        .unwrap(),
        "__hostLog" => json!(host.log.borrow_mut().drain(..).collect::<Vec<_>>()),
        "__mkdir" => {
            fs::create_dir_all(path(0)).unwrap();
            Value::Null
        }
        "__writeFile" => {
            let p = path(0);
            fs::create_dir_all(std::path::Path::new(&p).parent().unwrap()).unwrap();
            fs::write(&p, s(1)).unwrap();
            Value::Null
        }
        "__symlink" => {
            std::os::unix::fs::symlink(s(0), path(1)).unwrap();
            Value::Null
        }
        "__query" => {
            let mut stmt = ctx.db.conn.prepare(s(0)).unwrap();
            let n = stmt.column_count();
            let rows: Vec<Value> = stmt
                .query_map([], |row| {
                    (0..n)
                        .map(|i| Ok(sql_value(row.get::<_, Sql>(i)?)))
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map(Value::Array)
                })
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            Value::Array(rows)
        }
        other => panic!("unknown fn {other}"),
    })
}

fn sql_value(v: Sql) -> Value {
    match v {
        Sql::Null => Value::Null,
        Sql::Integer(n) => json!(n),
        Sql::Real(f) => json!(f),
        Sql::Text(t) => json!(t),
        Sql::Blob(_) => json!("<blob>"),
    }
}

fn dump(conn: &Connection) -> Value {
    let mut out = Map::new();
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    for name in tables.into_iter().filter(|n| n != "schema_version") {
        let mut stmt = conn
            .prepare(&format!("SELECT * FROM \"{name}\" ORDER BY rowid"))
            .unwrap();
        let cols: Vec<String> = stmt.column_names().iter().map(|c| c.to_string()).collect();
        let rows: Vec<Value> = stmt
            .query_map([], |row| {
                let mut m = Map::new();
                for (i, c) in cols.iter().enumerate() {
                    m.insert(c.clone(), sql_value(row.get::<_, Sql>(i)?));
                }
                Ok(Value::Object(m))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        if !rows.is_empty() {
            out.insert(name, Value::Array(rows));
        }
    }
    Value::Object(out)
}

/// Sorted keys, then ULIDs renamed `<id1>`, `<id2>` in order of appearance.
fn normalize(v: &Value) -> String {
    fn sort(v: &Value) -> Value {
        match v {
            Value::Object(o) => {
                let mut keys: Vec<&String> = o.keys().collect();
                keys.sort();
                Value::Object(keys.into_iter().map(|k| (k.clone(), sort(&o[k]))).collect())
            }
            Value::Array(a) => Value::Array(a.iter().map(sort).collect()),
            other => other.clone(),
        }
    }
    let text = sort(v).to_string();
    let re = regex::Regex::new(r"\b[0-9A-HJKMNP-TV-Z]{26}\b").unwrap();
    let mut seen: Vec<String> = Vec::new();
    re.replace_all(&text, |c: &regex::Captures| {
        let id = c[0].to_owned();
        let n = seen.iter().position(|x| *x == id).unwrap_or_else(|| {
            seen.push(id);
            seen.len() - 1
        });
        format!("<id{}>", n + 1)
    })
    .into_owned()
}

#[test]
fn apm_graph_matches_the_original() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/apm-import.json")).unwrap();
    let home = fixture["home"].as_str().unwrap().to_owned();
    let base = 1_767_225_600_000_i64;
    let mut failures = Vec::new();
    let mut calls = 0;
    for scenario in fixture["scenarios"].as_array().unwrap() {
        let name = scenario["name"].as_str().unwrap();
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        let env = {
            let home = home.clone();
            move |k: &str| matches!(k, "HARNESSTAP_HOME" | "HOME").then(|| home.clone())
        };
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON").unwrap();
        initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
        let db = Db::from_connection(conn, ":memory:");
        let clock = StepClock(Cell::new(base));
        let ids = CountIds(Cell::new(0));
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &clock,
            ids: &ids,
        };
        let host = Stand {
            home: home.clone(),
            log: RefCell::new(Vec::new()),
        };
        let mut actual_calls = Vec::new();
        let mut expected_calls = Vec::new();
        for (i, c) in scenario["calls"].as_array().unwrap().iter().enumerate() {
            calls += 1;
            clock.0.set(base + i as i64 * 1000);
            let f = c["fn"].as_str().unwrap();
            let mut actual = json!({ "i": i, "fn": f });
            match call(&ctx, &host, f, c["args"].as_array().unwrap()) {
                Ok(v) => actual["result"] = v,
                Err(e) => actual["error"] = json!(e),
            }
            let mut expected = json!({ "i": i, "fn": f });
            if let Some(e) = c.get("error") {
                expected["error"] = e.clone();
            } else {
                expected["result"] = c["result"].clone();
            }
            actual_calls.push(actual);
            expected_calls.push(expected);
        }
        for (a, e) in actual_calls.iter().zip(&expected_calls) {
            if normalize(a) != normalize(e) {
                failures.push(format!("{name}:\n  actual:   {a}\n  expected: {e}"));
                break;
            }
        }
        let actual = normalize(&json!({ "calls": actual_calls, "dump": dump(&db.conn) }));
        let expected = normalize(&json!({ "calls": expected_calls, "dump": scenario["dump"] }));
        if actual != expected && !failures.iter().any(|f| f.starts_with(&format!("{name}:"))) {
            failures.push(format!(
                "{name}: database differs\n  actual:   {actual}\n  expected: {expected}"
            ));
        }
    }
    let _ = fs::remove_dir_all(&home);
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    assert!(calls > 100, "{calls} calls");
}
