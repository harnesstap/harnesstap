//! `src/services/audit.ts`, recorded by `make-audit-fixtures.ts`: `auditProject` on project
//! trees under every option. Every answer must be the original's (findings, severities,
//! integrity issues, policy, stripped files, exit code, error text) and every `--strip` write
//! the bytes it wrote; a held run is one the original must answer.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use apm_rs::audit::{AuditError, AuditOptions, AuditResult, audit_project};
use apm_rs::policy::Evaluation;
use apm_rs::unicode_scan::summarize_unicode_findings;
use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use models_rs::{Clock, Ctx, Ids};
use rusqlite::Connection;
use serde_json::{Map, Value, json};

struct NoClock;
impl Clock for NoClock {
    fn now_iso(&self) -> String {
        unreachable!("the audit only reads")
    }
}

struct NoIds;
impl Ids for NoIds {
    fn ulid(&self) -> String {
        unreachable!("the audit only reads")
    }
}

fn fixture() -> Value {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/audit.json"
    ))
    .unwrap();
    serde_json::from_str(&text).unwrap()
}

fn policy_json(p: &Evaluation) -> Value {
    let mut v = serde_json::to_value(p).unwrap();
    let violations = p
        .violations
        .iter()
        .map(|v| {
            let mut o = Map::new();
            o.insert("code".into(), json!(v.code));
            if let Some(s) = &v.subject {
                o.insert("subject".into(), json!(s));
            }
            o.insert("message".into(), json!(v.message));
            Value::Object(o)
        })
        .collect();
    v["violations"] = Value::Array(violations);
    v
}

/// The `AuditResult` object, keys in the original's order.
fn result_json(r: &AuditResult) -> Value {
    let [critical, warning, info] = summarize_unicode_findings(&r.findings);
    let findings: Vec<Value> = r
        .findings
        .iter()
        .map(|f| {
            json!({
                "file": f.file, "line": f.line, "column": f.column, "codepoint": f.codepoint,
                "severity": f.severity.as_str(), "category": f.category, "description": f.description,
            })
        })
        .collect();
    let issues: Vec<Value> = r
        .issues
        .iter()
        .map(|i| {
            let mut o = Map::new();
            o.insert("kind".into(), json!(i.kind.as_str()));
            o.insert("path".into(), json!(i.path));
            if let Some(e) = &i.expected {
                o.insert("expected".into(), json!(e));
            }
            if let Some(a) = &i.actual {
                o.insert("actual".into(), json!(a));
            }
            Value::Object(o)
        })
        .collect();
    let stripped: Vec<Value> = r
        .stripped
        .iter()
        .map(|(p, n)| json!({ "path": p, "removed": n }))
        .collect();
    json!({
        "findings": findings,
        "summary": { "critical": critical, "warning": warning, "info": info },
        "integrity": { "ok": r.integrity_ok, "issues": issues },
        "policy": policy_json(&r.policy),
        "stripped": stripped,
        "scannedFiles": r.scanned_files,
        "exitCode": r.exit_code,
    })
}

/// Every regular file under `root`, as bytes.
fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let p = entry.unwrap().path();
            let meta = fs::symlink_metadata(&p).unwrap();
            if meta.is_dir() {
                walk(root, &p, out);
            } else if meta.is_file() {
                let rel = p.strip_prefix(root).unwrap().to_str().unwrap().to_owned();
                out.insert(rel, fs::read(&p).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

#[derive(Debug, Default, PartialEq)]
struct Counts {
    answered: usize,
    written: usize,
    usage: usize,
    thrown: usize,
    /// Held where the original failed too.
    held_failed: usize,
    /// Held where the original answered.
    held_answered: usize,
}

#[test]
fn audits_match_the_recording() {
    let base = common::scratch("audit");
    let root = base.join("project");
    let ht = base.join("home/.harnesstap");
    let (base_s, root_s, ht_s) = (
        base.to_str().unwrap().to_owned(),
        root.to_str().unwrap().to_owned(),
        ht.to_str().unwrap().to_owned(),
    );
    let real = fs::canonicalize(&base)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let norm = |s: &str| s.replace(&real, "[BASE]").replace(&base_s, "[BASE]");
    let env = |_: &str| None;
    let mut n = Counts::default();
    let mut held = BTreeMap::<String, usize>::new();
    for (i, case) in fixture()["cases"].as_array().unwrap().iter().enumerate() {
        for (j, run) in case["runs"].as_array().unwrap().iter().enumerate() {
            let at = format!("case {i} run {j}");
            let _ = fs::remove_dir_all(&base);
            fs::create_dir_all(&root).unwrap();
            fs::create_dir_all(&ht).unwrap();
            common::materialize(&root, case["entries"].as_array().unwrap());
            let conn = Connection::open_in_memory().unwrap();
            conn.execute_batch("PRAGMA foreign_keys = ON").unwrap();
            initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
            for statement in case["sql"].as_array().unwrap() {
                conn.execute_batch(statement.as_str().unwrap()).unwrap();
            }
            let db = Db::from_connection(conn, ":memory:");
            let model = Ctx {
                db: &db,
                env: &env,
                clock: &NoClock,
                ids: &NoIds,
            };

            let o = &run["options"];
            let text = |k: &str| o[k].as_str().map(|s| s.replace("[BASE]", &base_s));
            let flag = |k: &str| o[k].as_bool().unwrap_or(false);
            let (file, policy) = (text("file"), text("policy"));
            // `options.file ? …`: the CLI passes an empty value as none.
            let options = AuditOptions {
                project_root: &root_s,
                file: file.as_deref().filter(|s| !s.is_empty()),
                ci: flag("ci"),
                strip: flag("strip"),
                dry_run: flag("dryRun"),
                policy: policy.as_deref().filter(|s| !s.is_empty()),
                require_policy: flag("requirePolicy"),
            };
            let before = snapshot(&root);
            let got = audit_project(&options, &ht_s, Some(&model), &root_s);
            let err = &run["err"];
            match got {
                Ok(r) => {
                    assert!(err.is_null(), "{at}: answered, original threw {err}");
                    let got = norm(&result_json(&r).to_string());
                    assert_eq!(got, run["ok"].to_string(), "{at}");
                    for (path, text) in &r.writes {
                        fs::write(path, text).unwrap();
                    }
                    let after = snapshot(&root);
                    let written: Map<String, Value> = after
                        .into_iter()
                        .filter(|(k, v)| before.get(k) != Some(v))
                        .map(|(k, v)| (k, json!(v)))
                        .collect();
                    assert_eq!(Value::Object(written), run["written"], "{at}: written");
                    n.answered += 1;
                    n.written += usize::from(!r.writes.is_empty());
                }
                Err(AuditError::Usage(m)) => {
                    assert_eq!(err["name"], "AuditUsageError", "{at}: {m}");
                    assert_eq!(norm(&m), err["message"], "{at}");
                    n.usage += 1;
                }
                Err(AuditError::Thrown(m)) => {
                    assert!(
                        !err.is_null() && err["name"] != "AuditUsageError",
                        "{at}: threw {m}"
                    );
                    assert_eq!(norm(&m), err["message"], "{at}");
                    n.thrown += 1;
                }
                Err(AuditError::Held(reason)) => {
                    let side = if err.is_null() { "answered" } else { "failed" };
                    let key = format!(
                        "{side}: {}",
                        norm(&reason).chars().take(60).collect::<String>()
                    );
                    *held.entry(key).or_default() += 1;
                    if err.is_null() {
                        n.held_answered += 1;
                    } else {
                        n.held_failed += 1;
                    }
                }
            }
            assert_eq!(snapshot(&root).len(), before.len(), "{at}: files added");
        }
    }
    let _ = fs::remove_dir_all(&base);
    eprintln!("held: {held:#?}");
    assert_eq!(
        n,
        Counts {
            answered: 652,
            written: 58,
            usage: 335,
            thrown: 177,
            held_failed: 157,
            held_answered: 29,
        }
    );
}
