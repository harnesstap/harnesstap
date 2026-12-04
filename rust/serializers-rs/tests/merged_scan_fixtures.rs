//! Replays the calls `make-merged-scan-fixtures.mjs` recorded against the original's
//! `scanProjectWithPluginSource` and `persistMergedProjectScan`, over each project rebuilt at the
//! same root and a fresh database seeded with the recorded rows, the clock pinned per call and
//! ids in creation order (as models-rs does). Every result or error and the `resources` and
//! `imported_snapshots` rows left compare, with ULIDs renamed in order of appearance. A held call
//! must leave the database as it found it; held calls count apart, at the asserted number.

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use models_rs::resource::{ConflictPolicy, Resource, UpsertResourceInput, create_resource};
use models_rs::{Clock, Ctx, Ids, iso_from_millis};
use regex::Regex;
use rusqlite::Connection;
use rusqlite::types::Value as Sql;
use serde_json::{Map, Value, json};
use serializers_rs::HELD_PREFIX;
use serializers_rs::scan_persist::{PersistScanOptions, persist_merged_project_scan};
use serializers_rs::scanner::{ScanResult, scan_project_with_plugin_source};
use std::cell::Cell;
use std::fs;
use std::path::Path;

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

fn build_tree(root: &str, ops: &[Value]) {
    let _ = fs::remove_dir_all(root);
    fs::create_dir_all(root).unwrap();
    for op in ops {
        assert_eq!(op[0], "file");
        let path = format!("{root}/{}", op[1].as_str().unwrap());
        fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
        fs::write(&path, op[2].as_str().unwrap()).unwrap();
    }
}

fn s<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn resource_input(v: &Value) -> UpsertResourceInput {
    let text = |k: &str| s(v, k).unwrap_or("").to_owned();
    UpsertResourceInput {
        resource_type: text("type"),
        name: text("name"),
        namespace: text("namespace"),
        description: text("description"),
        content: text("content"),
        metadata: v["metadata"].clone(),
        source: text("source"),
        origin_kind: text("origin_kind"),
        origin_ref: text("origin_ref"),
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

fn scan_json(list: &[ScanResult]) -> Value {
    list.iter()
        .map(|r| json!({ "platformId": r.platform_id, "resources": r.resources }))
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

fn call(ctx: &Ctx, root: &str, f: &str, a: &[Value]) -> Result<Value, String> {
    Ok(match f {
        "createResource" => {
            serde_json::to_value(create_resource(ctx, &resource_input(&a[0]))?).unwrap()
        }
        "scanProjectWithPluginSource" => {
            let (harness, plugin) = scan_project_with_plugin_source(ctx, root, a[0].as_str())?;
            json!({ "harness": scan_json(&harness), "plugin": plugin })
        }
        "persistMergedProjectScan" => {
            let o = a[1].as_object().map(|_| &a[1]);
            let options = PersistScanOptions {
                conflict_policy: policy(o.and_then(|o| s(o, "conflictPolicy"))),
                namespace: o.and_then(|o| s(o, "namespace")),
                origin_ref: o.and_then(|o| s(o, "originRef")),
            };
            let r = persist_merged_project_scan(ctx, root, a[0].as_str(), options)?;
            let h = &r.harness;
            json!({
                "harness": {
                    "resources": resources(&h.resources),
                    "resolved": resources(&h.resolved),
                    "importedCounts": h.imported_counts.iter().map(|(p, n)| json!([p, n])).collect::<Vec<_>>(),
                    "conflicts": h.conflicts.iter().map(|c| json!({
                        "platformId": c.platform_id,
                        "existing": c.existing,
                        "incoming": input_json(&c.incoming),
                    })).collect::<Vec<_>>(),
                },
                "plugin": {
                    "imports": r.scan_plugin,
                    "resources": resources(&r.plugin.resources),
                    "snapshots": r.plugin.snapshots,
                },
                "resources": resources(&r.resources),
                "scan": { "harness": scan_json(&r.scan_harness), "plugin": r.scan_plugin },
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

/// The port's error as the original's: `${name}: ${message}`, or the bare message where the
/// original threw a plain `Error` the port reports without its name (the models' SQLite errors).
fn error_matches(got: &str, want: &Value) -> bool {
    let (name, message) = (
        want["name"].as_str().unwrap(),
        want["message"].as_str().unwrap(),
    );
    got == format!("{name}: {message}") || (name == "Error" && got == message)
}

#[test]
fn replays_the_recorded_merged_scan_calls() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/merged-scan.json")).unwrap();
    let root = fixture["root"].as_str().unwrap();
    let base = 1_767_225_600_000_i64;
    assert_eq!(fixture["base"], iso_from_millis(base));
    let home = std::env::temp_dir().join(format!("merged-scan-{}", std::process::id()));
    let home = home.to_string_lossy().into_owned();
    let env = {
        let home = home.clone();
        move |k: &str| (k == "HARNESSTAP_HOME").then(|| home.clone())
    };
    let (mut checked, mut held, mut held_where_the_original_threw) = (0, 0, 0);
    let mut failures = Vec::new();
    for scenario in fixture["scenarios"].as_array().unwrap() {
        let name = scenario["name"].as_str().unwrap();
        build_tree(root, scenario["tree"].as_array().unwrap());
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
        let mut ok = true;
        let mut scenario_held = false;
        for (i, c) in scenario["calls"].as_array().unwrap().iter().enumerate() {
            let f = c["fn"].as_str().unwrap();
            if f != "createResource" {
                clock.0.set(base + i as i64 * 1000);
            }
            let before = dump(&db.conn);
            let result = call(&ctx, root, f, c["args"].as_array().unwrap());
            checked += 1;
            if let Err(e) = &result
                && e.starts_with(HELD_PREFIX)
            {
                held += 1;
                held_where_the_original_threw += usize::from(c.get("error").is_some());
                assert_eq!(dump(&db.conn), before, "{name} call {i} held after writing");
                scenario_held = true;
                break;
            }
            let matched = match (&result, c.get("error")) {
                (Err(got), Some(want)) => error_matches(got, want),
                (Ok(got), None) => normalize(got) == normalize(&c["result"]),
                _ => false,
            };
            if !matched {
                ok = false;
                if failures.len() < 4 {
                    failures.push(format!(
                        "{name} call {i} {f}\n  want {}\n  got  {result:?}",
                        c.get("error").unwrap_or(&c["result"])
                    ));
                }
                break;
            }
        }
        if ok && !scenario_held && normalize(&dump(&db.conn)) != normalize(&scenario["dump"]) {
            failures.push(format!("{name}: rows left differ"));
        }
    }
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(&home);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert_eq!((checked, held, held_where_the_original_threw), (2769, 7, 7));
}
