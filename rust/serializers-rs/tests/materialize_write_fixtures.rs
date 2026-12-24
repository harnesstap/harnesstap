//! Replays `make-materialize-write-fixtures.mjs`: each scenario's tree (and the outside folder)
//! and every database row rebuilt, then `materializeFiles` for real and
//! `removeStaleProjectDeployedFiles`, each compared with the original: the result or error, the
//! stderr lines, the whole tree under HOME and the outside folder (modes and bytes, the trash
//! included), every row, and how many ids were drawn. A `Held:` call counts apart, at the asserted
//! number, and must leave the tree and the rows as they were.

mod macos;

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use fs_layer_rs::js_bytes::{from_base64, to_base64};
use fs_layer_rs::safe_removal::{SafeFileRemovalOptions, SafeFileRemovalResult};
use macos::on_this_system;
use models_rs::{Clock, Ctx, Ids};
use rusqlite::types::Value as Sql;
use serde_json::{Map, Value, json};
use serializers_rs::HELD_PREFIX;
use serializers_rs::materialize::{
    ConflictPolicy, MaterializeOptions, Resolution, materialize_files,
    remove_stale_project_deployed_files,
};
use std::cell::Cell;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

struct FixedClock;
impl Clock for FixedClock {
    fn now_iso(&self) -> String {
        "2026-01-01T00:00:00.000Z".to_owned()
    }
}

/// The recorder's `ulid()`: `01J` and the count on 23 digits.
struct CountIds(Cell<u64>);
impl Ids for CountIds {
    fn ulid(&self) -> String {
        self.0.set(self.0.get() + 1);
        format!("01J{:023}", self.0.get())
    }
}

fn unlock_all(dir: &str) {
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return;
    };
    if !meta.is_dir() {
        return;
    }
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o755));
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        unlock_all(&entry.path().to_string_lossy());
    }
}

fn build(ops: &[Value]) {
    for op in ops {
        let path = op[1].as_str().unwrap();
        match op[0].as_str().unwrap() {
            "chmod" => fs::set_permissions(
                path,
                fs::Permissions::from_mode(op[2].as_u64().unwrap() as u32),
            )
            .unwrap(),
            kind => {
                fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
                match kind {
                    "file" => fs::write(path, from_base64(op[2].as_str().unwrap())).unwrap(),
                    "dir" => fs::create_dir_all(path).unwrap(),
                    "link" => std::os::unix::fs::symlink(op[2].as_str().unwrap(), path).unwrap(),
                    other => panic!("op {other}"),
                }
            }
        }
    }
}

/// Puts back recorded entries (the outside folder, the seeded blob files) under `base`.
fn build_entries(entries: &[Value], prefix: &str, base: &str) {
    for e in entries {
        let path = e["path"].as_str().unwrap().replacen(prefix, base, 1);
        if let Some(target) = e["link"].as_str() {
            std::os::unix::fs::symlink(target, &path).unwrap();
        } else if e["dir"].as_bool() == Some(true) {
            fs::create_dir_all(&path).unwrap();
        } else {
            fs::write(&path, from_base64(e["bytes"].as_str().unwrap())).unwrap();
        }
    }
}

fn utf16_sorted(mut names: Vec<String>) -> Vec<String> {
    names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    names
}

/// The recorder's `tree()`: every entry under `dir` (links not followed), as `prefix/...`.
fn walk(dir: &str, prefix: &str, out: &mut Vec<Value>) {
    let Ok(entries) = fs::read_dir(dir) else {
        out.push(json!({ "path": prefix, "unreadable": true }));
        return;
    };
    let names = utf16_sorted(
        entries
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect(),
    );
    for name in names {
        let full = format!("{dir}/{name}");
        let rel = format!("{prefix}/{name}");
        if rel.starts_with("~/.harnesstap/harnesstap.db") {
            continue;
        }
        let meta = fs::symlink_metadata(&full).unwrap();
        let mode = meta.permissions().mode() & 0o7777;
        if meta.file_type().is_symlink() {
            let target = fs::read_link(&full).unwrap();
            out.push(json!({ "path": rel, "link": target.to_string_lossy() }));
        } else if meta.is_dir() {
            out.push(json!({ "path": rel, "dir": true, "mode": mode }));
            walk(&full, &rel, out);
        } else {
            let bytes = fs::read(&full).ok().map(|b| to_base64(&b));
            out.push(json!({ "path": rel, "mode": mode, "bytes": bytes }));
        }
    }
}

fn tree(home: &str, outside: &str) -> Value {
    let mut out = Vec::new();
    walk(home, "~", &mut out);
    walk(outside, "<outside>", &mut out);
    Value::Array(out)
}

fn sql(v: &Value) -> Sql {
    match v {
        Value::Null => Sql::Null,
        Value::Bool(b) => Sql::Integer(i64::from(*b)),
        Value::Number(n) => n
            .as_i64()
            .map_or_else(|| Sql::Real(n.as_f64().unwrap()), Sql::Integer),
        Value::String(s) => Sql::Text(s.clone()),
        Value::Object(o) => Sql::Blob(from_base64(o["blob"].as_str().unwrap())),
        other => panic!("column value {other}"),
    }
}

fn seed(db: &Db, rows: &Value) {
    // Tables come by name, children before their parents.
    db.conn.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
    for (table, list) in rows.as_object().unwrap() {
        if table == "schema_version" {
            continue;
        }
        for row in list.as_array().unwrap() {
            let row = row.as_object().unwrap();
            let columns: Vec<String> = row.keys().map(|k| format!("\"{k}\"")).collect();
            let marks = vec!["?"; row.len()].join(", ");
            db.conn
                .execute(
                    &format!(
                        "INSERT INTO \"{table}\" ({}) VALUES ({marks})",
                        columns.join(", ")
                    ),
                    rusqlite::params_from_iter(row.values().map(sql)),
                )
                .unwrap();
        }
    }
    db.conn.execute_batch("PRAGMA foreign_keys = ON").unwrap();
}

/// The recorder's `dump()`: every non-empty table by name, rows by rowid.
fn dump(db: &Db) -> Value {
    let mut out = Map::new();
    let tables: Vec<String> = {
        let mut st = db
            .conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .unwrap();
        st.query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    for table in tables {
        let mut st = db
            .conn
            .prepare(&format!("SELECT * FROM \"{table}\" ORDER BY rowid"))
            .unwrap();
        let names: Vec<String> = st.column_names().iter().map(|s| (*s).to_owned()).collect();
        let rows: Vec<Value> = st
            .query_map([], |r| {
                let mut o = Map::new();
                for (i, name) in names.iter().enumerate() {
                    let v = match r.get::<_, Sql>(i)? {
                        Sql::Null => Value::Null,
                        Sql::Integer(n) => json!(n),
                        Sql::Real(f) if f.fract() == 0.0 && f.abs() < 9e15 => json!(f as i64),
                        Sql::Real(f) => json!(f),
                        Sql::Text(s) => json!(s),
                        Sql::Blob(b) => json!({ "blob": to_base64(&b) }),
                    };
                    o.insert(name.clone(), v);
                }
                Ok(Value::Object(o))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        if !rows.is_empty() {
            out.insert(table, Value::Array(rows));
        }
    }
    Value::Object(out)
}

fn removal_value(r: &SafeFileRemovalResult) -> Value {
    let mut o = json!({
        "applyId": r.apply_id,
        "backupDir": r.backup_dir,
        "removed": r.removed,
        "skipped": r.skipped.iter().map(|s| s.to_value()).collect::<Vec<_>>(),
        "warnings": r.warnings,
    });
    if let Some(f) = &r.forced {
        o["forced"] = f
            .iter()
            .map(|f| json!({ "path": f.path, "reason": f.reason.as_str() }))
            .collect();
    }
    o
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn apply_writes_match_the_recording() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/materialize-write.json"
    ))
    .unwrap();
    let fixture = on_this_system(serde_json::from_str(&text).unwrap(), "materialize-write");
    let home = fixture["home"].as_str().unwrap();
    let outside = fixture["outside"].as_str().unwrap();
    let db_home = format!("{home}/.harnesstap");
    let (env_home, env_db) = (home.to_owned(), db_home.clone());
    let env = move |name: &str| match name {
        "HOME" => Some(env_home.clone()),
        "HARNESSTAP_HOME" => Some(env_db.clone()),
        _ => None,
    };
    let (mut written, mut errors, mut held, mut removals) = (0, 0, 0, 0);
    for s in fixture["scenarios"].as_array().unwrap() {
        let at = s["name"].as_str().unwrap();
        let root = s["root"].as_str().unwrap();
        unlock_all(home);
        unlock_all(outside);
        let _ = fs::remove_dir_all(home);
        let _ = fs::remove_dir_all(outside);
        fs::create_dir_all(&db_home).unwrap();
        fs::create_dir_all(outside).unwrap();
        build_entries(s["outsideStart"].as_array().unwrap(), "<outside>", outside);
        build_entries(s["blobs"].as_array().unwrap(), "~", home);
        fs::create_dir_all(root).unwrap();
        build(s["tree"].as_array().unwrap());
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
        let db = Db::from_connection(conn, ":memory:");
        seed(&db, &s["rowsBefore"]);
        let ids = CountIds(Cell::new(s["ulidStart"].as_u64().unwrap()));
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &FixedClock,
            ids: &ids,
        };
        let before_tree = tree(home, outside);
        let before_rows = dump(&db);

        let o = &s["options"];
        let policy = match o["policy"].as_str().unwrap() {
            "prompt" => ConflictPolicy::Prompt,
            "skip" => ConflictPolicy::Skip,
            _ => ConflictPolicy::Replace,
        };
        let answers: Option<Vec<Resolution>> = o["answers"].as_array().map(|a| {
            a.iter()
                .map(|x| match x.as_str().unwrap() {
                    "replace" => Resolution::Replace,
                    _ => Resolution::Skip,
                })
                .collect()
        });
        let mut i = 0;
        let mut resolver = |_: &serializers_rs::materialize::Conflict| {
            let a = answers.as_ref().unwrap();
            let d = a[i % a.len()];
            i += 1;
            d
        };
        let mut options = MaterializeOptions {
            conflict_policy: Some(policy),
            conflict_resolver: answers
                .as_ref()
                .map(|_| &mut resolver as &mut dyn FnMut(&_) -> Resolution),
            ..MaterializeOptions::default()
        };
        let files = s["files"].as_array().unwrap();
        let got = materialize_files(&ctx, files, root, &mut options, None);
        let recorded = &s["materialized"];
        match got {
            Err(e) if e.starts_with(HELD_PREFIX) => {
                if std::env::var_os("SHOW_HELD").is_some() {
                    eprintln!("HELD {at}: {e}");
                }
                held += 1;
                assert_eq!(
                    tree(home, outside),
                    before_tree,
                    "{at}: held, but the tree changed"
                );
                assert_eq!(dump(&db), before_rows, "{at}: held, but the rows changed");
                continue;
            }
            Err(e) => {
                assert_eq!(Some(e.as_str()), recorded["error"].as_str(), "{at}: error");
                errors += 1;
            }
            Ok(r) => {
                assert_eq!(r.to_value(), recorded["ok"], "{at}: result");
                written += r.written_files.len();
            }
        }
        assert_eq!(
            Value::from(options.stderr.clone()),
            recorded["stderr"],
            "{at}: stderr"
        );
        let after = &s["afterMaterialize"];
        assert_eq!(
            tree(home, outside),
            after["tree"],
            "{at}: tree after the writes"
        );
        let rows_after = if after["rows"].is_null() {
            &s["rowsBefore"]
        } else {
            &after["rows"]
        };
        assert_eq!(dump(&db), *rows_after, "{at}: rows after the writes");
        assert_eq!(
            ids.0.get(),
            after["ulids"].as_u64().unwrap(),
            "{at}: ids drawn"
        );

        let ro = &s["removalOptions"];
        let removal_options = SafeFileRemovalOptions {
            apply_id: ro["applyId"].as_str().map(str::to_owned),
            snapshot_id: ro["snapshotId"].as_str().map(str::to_owned),
            force_remove: ro["forceRemove"].as_bool().unwrap_or(false),
            ..SafeFileRemovalOptions::default()
        };
        let got = remove_stale_project_deployed_files(
            &ctx,
            root,
            &strings(&s["previous"]),
            &strings(&s["desired"]),
            &removal_options,
        );
        match got {
            Ok(r) => assert_eq!(removal_value(&r), s["removed"]["ok"], "{at}: removal"),
            Err(e) => assert_eq!(
                Some(e.as_str()),
                s["removed"]["error"].as_str(),
                "{at}: removal error"
            ),
        }
        removals += 1;
        let after2 = &s["afterRemoval"];
        let tree_after = if after2["tree"].is_null() {
            &after["tree"]
        } else {
            &after2["tree"]
        };
        assert_eq!(
            tree(home, outside),
            *tree_after,
            "{at}: tree after the removal"
        );
        let rows_after2 = if after2["rows"].is_null() {
            rows_after
        } else {
            &after2["rows"]
        };
        assert_eq!(dump(&db), *rows_after2, "{at}: rows after the removal");
        assert_eq!(
            ids.0.get(),
            after2["ulids"].as_u64().unwrap(),
            "{at}: ids drawn"
        );
    }
    unlock_all(home);
    unlock_all(outside);
    let _ = fs::remove_dir_all(home);
    let _ = fs::remove_dir_all(outside);
    eprintln!("{written} files written, {errors} errors, {held} held, {removals} removals");
    assert_eq!(
        (written, errors, held, removals),
        if cfg!(target_os = "macos") {
            (729, 72, 19, 301)
        } else {
            (761, 70, 38, 282)
        },
        "counts"
    );
}

/// A plan made before a folder above the Cursor local plugins became a link out of the root: the
/// prune would remove the stale file through that link (the original does, when it is owned), so
/// the call is held and nothing is written or removed.
#[test]
fn a_cursor_prune_through_a_folder_link_is_held() {
    let base = std::env::temp_dir().join(format!("ht-mw-cursor-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let root = base.join("root");
    let outside = base.join("outside");
    fs::create_dir_all(outside.join("cursor/plugins/local/demo")).unwrap();
    fs::write(
        outside.join("cursor/plugins/local/demo/stale.md"),
        "stale\n",
    )
    .unwrap();
    fs::create_dir_all(&root).unwrap();
    std::os::unix::fs::symlink(outside.join("cursor"), root.join(".cursor")).unwrap();
    let root = root.to_string_lossy().into_owned();
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
    let db = Db::from_connection(conn, ":memory:");
    let home = base.to_string_lossy().into_owned();
    let env = move |name: &str| (name == "HOME").then(|| home.clone());
    let ids = CountIds(Cell::new(0));
    let ctx = Ctx {
        db: &db,
        env: &env,
        clock: &FixedClock,
        ids: &ids,
    };
    let sidecar = ".cursor/plugins/local/demo/.harnesstap-plugin.json";
    let files = [
        json!({ "path": sidecar, "content": "{\"schema\":\"urn:harnesstap:cursor-local-plugin:v1\",\"origin_ref\":\"demo@mkt\"}" }),
        json!({ "path": "AGENTS.md", "content": "x\n" }),
    ];
    let plan = serializers_rs::materialize::Plan {
        cancelled: false,
        conflicts: Vec::new(),
        decisions: vec![(sidecar.to_owned(), Resolution::Skip)],
    };
    let got = materialize_files(
        &ctx,
        &files,
        &root,
        &mut MaterializeOptions::default(),
        Some(plan),
    );
    let e = got.unwrap_err();
    assert!(
        e.starts_with(&format!(
            "{HELD_PREFIX}The Cursor local plugin prune would remove .cursor/plugins/local/demo/stale.md"
        )),
        "{e}"
    );
    assert!(outside.join("cursor/plugins/local/demo/stale.md").exists());
    assert!(!Path::new(&root).join("AGENTS.md").exists());
    assert_eq!(ids.0.get(), 0);
    let _ = fs::remove_dir_all(&base);
}

/// A Claude settings file `JSON.parse` reads and `serde_json` refuses (a lone surrogate): the
/// keys recorded after the write would count the user's own as ours, so the call is held before
/// anything is written. The same file without it is written.
#[test]
fn a_claude_settings_file_only_json_parse_reads_is_held() {
    for (i, (extra, held)) in [("", false), (",\"x\":\"\\ud800\"", true)]
        .into_iter()
        .enumerate()
    {
        let base = std::env::temp_dir().join(format!("ht-mw-settings-{}-{i}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("root");
        fs::create_dir_all(root.join(".claude")).unwrap();
        let before = format!("{{\"enabledPlugins\":{{\"mine@x\":true}}{extra}}}");
        fs::write(root.join(".claude/settings.json"), &before).unwrap();
        let root = root.to_string_lossy().into_owned();
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
        let db = Db::from_connection(conn, ":memory:");
        let home = base.to_string_lossy().into_owned();
        let env = move |name: &str| (name == "HOME").then(|| home.clone());
        let ids = CountIds(Cell::new(0));
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &FixedClock,
            ids: &ids,
        };
        let settings = ".claude/settings.json";
        let files = [
            json!({ "path": settings, "content": "{\"enabledPlugins\":{\"mine@x\":true,\"ours@y\":true}}\n" }),
            json!({ "path": "AGENTS.md", "content": "x\n" }),
        ];
        let plan = serializers_rs::materialize::Plan {
            cancelled: false,
            conflicts: Vec::new(),
            decisions: vec![(settings.to_owned(), Resolution::Replace)],
        };
        let got = materialize_files(
            &ctx,
            &files,
            &root,
            &mut MaterializeOptions::default(),
            Some(plan),
        );
        if held {
            let e = got.unwrap_err();
            assert!(e.starts_with(HELD_PREFIX), "{e}");
            assert_eq!(
                fs::read_to_string(Path::new(&root).join(settings)).unwrap(),
                before
            );
            assert!(!Path::new(&root).join("AGENTS.md").exists());
        } else {
            assert!(got.is_ok(), "{:?}", got.err());
            assert!(Path::new(&root).join("AGENTS.md").exists());
        }
        let _ = fs::remove_dir_all(&base);
    }
}
