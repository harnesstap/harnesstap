//! Replays the calls `make-scan-persist-fixtures.ts` recorded against the persisting half of the
//! original's `scanner.ts`, each scenario on a fresh database with the clock pinned per call and
//! ids in creation order (as models-rs does), and compares every result or error and the
//! `resources` and `imported_snapshots` rows left, with ULIDs renamed in order of appearance.

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use models_rs::resource::{ConflictPolicy, Resource, UpsertResourceInput, create_resource};
use models_rs::{Clock, Ctx, Ids, iso_from_millis};
use regex::Regex;
use rusqlite::Connection;
use rusqlite::types::Value as Sql;
use serde_json::{Map, Value, json};
use serializers_rs::HELD_PREFIX;
use serializers_rs::scan_persist::{
    PersistScanOptions, ScanConflict, apply_scan_conflicts, persist_plugin_source_scan_results,
    persist_scan_results, reconcile_local_snapshot_scan,
};
use serializers_rs::scanner::ScanResult;
use std::cell::Cell;
use std::collections::HashMap;

struct StepClock(Cell<i64>);
impl Clock for StepClock {
    fn now_iso(&self) -> String {
        iso_from_millis(self.0.get())
    }
}

/// Ids that sort in creation order, like the original's time-based ULIDs.
struct CountIds(Cell<u64>);
impl Ids for CountIds {
    fn ulid(&self) -> String {
        self.0.set(self.0.get() + 1);
        let n = u128::from(self.0.get()).wrapping_mul(0x9E37_79B9_7F4A_7C15_F39C_C060_5CED_C835);
        ulid::Ulid::from_parts(1_767_225_600_000 + self.0.get(), n).to_string()
    }
}

fn s<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn resource_input(v: &Value) -> UpsertResourceInput {
    let text = |k: &str, d: &str| s(v, k).unwrap_or(d).to_owned();
    UpsertResourceInput {
        resource_type: text("type", ""),
        name: text("name", ""),
        namespace: text("namespace", ""),
        description: text("description", ""),
        content: text("content", ""),
        metadata: v["metadata"].clone(),
        source: text("source", ""),
        origin_kind: text("origin_kind", "manual"),
        origin_ref: text("origin_ref", ""),
    }
}

fn input_json(i: &UpsertResourceInput) -> Value {
    json!({
        "type": i.resource_type,
        "name": i.name,
        "namespace": i.namespace,
        "description": i.description,
        "content": i.content,
        "metadata": i.metadata,
        "source": i.source,
        "origin_kind": i.origin_kind,
        "origin_ref": i.origin_ref,
    })
}

fn resources(list: &[Resource]) -> Value {
    serde_json::to_value(list).unwrap()
}

fn scan_results(v: &Value) -> Vec<ScanResult> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|r| ScanResult {
            platform_id: r["platformId"].as_str().unwrap().to_owned(),
            resources: r["resources"].as_array().unwrap().clone(),
        })
        .collect()
}

fn policy(v: Option<&str>) -> Option<ConflictPolicy> {
    v.map(|p| match p {
        "prompt" => ConflictPolicy::Prompt,
        "skip" => ConflictPolicy::Skip,
        "overwrite" => ConflictPolicy::Overwrite,
        "fail" => ConflictPolicy::Fail,
        other => panic!("policy {other}"),
    })
}

fn call(
    ctx: &Ctx,
    f: &str,
    a: &[Value],
    conflicts: &mut HashMap<usize, Vec<ScanConflict>>,
    at: usize,
) -> Result<Value, String> {
    Ok(match f {
        "createResource" => {
            serde_json::to_value(create_resource(ctx, &resource_input(&a[0]))?).unwrap()
        }
        "persistScanResults" => {
            let o = a.get(1).filter(|o| o.is_object());
            let options = PersistScanOptions {
                conflict_policy: policy(o.and_then(|o| s(o, "conflictPolicy"))),
                namespace: o.and_then(|o| s(o, "namespace")),
                origin_ref: o.and_then(|o| s(o, "originRef")),
            };
            let r = persist_scan_results(ctx, &scan_results(&a[0]), options)?;
            let out = json!({
                "resources": resources(&r.resources),
                "resolved": resources(&r.resolved),
                "importedCounts": r.imported_counts.iter().map(|(p, n)| json!([p, n])).collect::<Vec<_>>(),
                "conflicts": r.conflicts.iter().map(|c| json!({
                    "platformId": c.platform_id,
                    "existing": c.existing,
                    "incoming": input_json(&c.incoming),
                })).collect::<Vec<_>>(),
            });
            conflicts.insert(at, r.conflicts);
            out
        }
        "reconcileLocalSnapshotScan" => resources(&reconcile_local_snapshot_scan(
            ctx,
            a[0].as_str().unwrap(),
            &scan_results(&a[1]),
            a.get(2).and_then(Value::as_str).unwrap_or(""),
        )?),
        "applyScanConflicts" => {
            let from = a[0]["$ref"][0].as_u64().unwrap() as usize;
            let list = conflicts.get(&from).cloned().unwrap_or_default();
            resources(&apply_scan_conflicts(ctx, &list, a[1] == "overwrite")?)
        }
        "persistPluginSourceScanResults" => {
            let imports = a[0].as_array().unwrap();
            let r = persist_plugin_source_scan_results(ctx, imports)?;
            json!({
                "imports": imports,
                "resources": resources(&r.resources),
                "snapshots": r.snapshots,
            })
        }
        other => panic!("unknown call {other}"),
    })
}

fn dump(conn: &Connection) -> Value {
    let mut out = Map::new();
    for name in ["resources", "imported_snapshots"] {
        let mut stmt = conn
            .prepare(&format!("SELECT * FROM \"{name}\" ORDER BY rowid"))
            .unwrap();
        let cols: Vec<String> = stmt.column_names().iter().map(|c| c.to_string()).collect();
        let rows: Vec<Value> = stmt
            .query_map([], |row| {
                let mut m = Map::new();
                for (i, c) in cols.iter().enumerate() {
                    let v = match row.get::<_, Sql>(i)? {
                        Sql::Null => Value::Null,
                        Sql::Integer(n) => json!(n),
                        Sql::Real(f) => json!(f),
                        Sql::Text(t) => json!(t),
                        Sql::Blob(_) => panic!("blob column"),
                    };
                    m.insert(c.clone(), v);
                }
                Ok(Value::Object(m))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        if !rows.is_empty() {
            out.insert(name.into(), Value::Array(rows));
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
    let re = Regex::new(r"\b[0-9A-HJKMNP-TV-Z]{26}\b").unwrap();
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
fn replays_the_recorded_scan_persist_calls() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/scan-persist.json")).unwrap();
    let base = 1_767_225_600_000_i64;
    let home = std::env::temp_dir().join(format!("scan-persist-{}", std::process::id()));
    let home = home.to_string_lossy().into_owned();
    let env = {
        let home = home.clone();
        move |k: &str| (k == "HARNESSTAP_HOME").then(|| home.clone())
    };
    let (mut checked, mut held, mut failures) = (0, 0, Vec::new());
    let mut counts: HashMap<String, usize> = HashMap::new();
    for scenario in fixture["scenarios"].as_array().unwrap() {
        let name = scenario["name"].as_str().unwrap();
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
        let mut conflicts = HashMap::new();
        let (mut got, mut want) = (Vec::new(), Vec::new());
        let mut scenario_held = false;
        for (i, c) in scenario["calls"].as_array().unwrap().iter().enumerate() {
            clock.0.set(base + i as i64 * 1000);
            let f = c["fn"].as_str().unwrap();
            let result = call(&ctx, f, c["args"].as_array().unwrap(), &mut conflicts, i);
            checked += 1;
            if let Err(e) = &result
                && e.starts_with(HELD_PREFIX)
            {
                held += 1;
                scenario_held = true;
                break;
            }
            *counts.entry(f.to_owned()).or_default() += 1;
            got.push(match result {
                Ok(v) => json!({ "fn": f, "result": v }),
                Err(e) => json!({ "fn": f, "error": e }),
            });
            want.push(match c.get("error") {
                Some(e) => json!({ "fn": f, "error": e }),
                None => json!({ "fn": f, "result": c["result"] }),
            });
        }
        if scenario_held {
            continue;
        }
        let got = normalize(&json!({ "calls": got, "dump": dump(&db.conn) }));
        let want = normalize(&json!({ "calls": want, "dump": scenario["dump"] }));
        if got != want && failures.len() < 4 {
            failures.push(format!("{name}\n  want {want}\n  got  {got}"));
        }
    }
    let _ = std::fs::remove_dir_all(&home);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert_eq!(held, 0, "held calls");
    assert_eq!(checked, 2881);
    for (f, n) in [
        ("createResource", 1734),
        ("persistScanResults", 477),
        ("applyScanConflicts", 198),
        ("reconcileLocalSnapshotScan", 234),
        ("persistPluginSourceScanResults", 238),
    ] {
        assert_eq!(counts[f], n, "{f}");
    }
}
