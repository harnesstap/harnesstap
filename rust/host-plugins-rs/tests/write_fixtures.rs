//! Replays the cases `make-write-fixtures.ts` recorded against the fixed
//! `writeInstalledPluginRecord`: the file left behind, the refusal message and
//! the removal backups, under the same HOME.

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use fs_layer_rs::js_bytes::to_base64;
use host_plugins_rs::claude_installed_write::{
    WriteOptions, merge_installed_plugin_record_content, write_installed_plugin_record,
};
use models_rs::apply_removal_backup::list_apply_removal_backups;
use models_rs::{Clock, Ctx, Ids, iso_from_millis};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::cell::Cell;
use std::fs;

struct FixedClock;
impl Clock for FixedClock {
    fn now_iso(&self) -> String {
        iso_from_millis(1_767_225_600_000)
    }
}

struct CountIds(Cell<u64>);
impl Ids for CountIds {
    fn ulid(&self) -> String {
        self.0.set(self.0.get() + 1);
        ulid::Ulid::from_parts(1_767_225_600_000 + self.0.get(), 7).to_string()
    }
}

#[test]
fn replays_the_recorded_installed_record_writes() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/installed-write.json"
    ))
    .unwrap();
    let fixture: Value = serde_json::from_str(&text).unwrap();
    let home = fixture["home"].as_str().unwrap().to_owned();
    let ht = format!("{home}/.ht");
    let path = format!("{home}/.claude/plugins/installed_plugins.json");
    let env = {
        let ht = ht.clone();
        move |k: &str| (k == "HARNESSTAP_HOME").then(|| ht.clone())
    };
    let mut failures = Vec::new();
    let cases = fixture["cases"].as_array().unwrap();
    for (i, case) in cases.iter().enumerate() {
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&ht).unwrap();
        match &case["before"] {
            Value::Null => {}
            Value::String(text) => {
                fs::create_dir_all(format!("{home}/.claude/plugins")).unwrap();
                fs::write(&path, text).unwrap();
            }
            _ => fs::create_dir_all(&path).unwrap(),
        }
        let conn = Connection::open_in_memory().unwrap();
        initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
        let db = Db::from_connection(conn, ":memory:");
        let ids = CountIds(Cell::new(0));
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &FixedClock,
            ids: &ids,
        };
        let apply_id = case["applyId"].as_str().unwrap();
        let result = write_installed_plugin_record(
            &ctx,
            &home,
            case["ref"].as_str().unwrap(),
            case["record"].as_object().unwrap(),
            WriteOptions {
                apply_id: Some(apply_id),
                snapshot_id: case["snapshotId"].as_str(),
            },
        );
        let after = match fs::metadata(&path) {
            Ok(m) if m.is_dir() => json!("<dir>"),
            Ok(_) => json!(fs::read_to_string(&path).unwrap()),
            Err(_) => Value::Null,
        };
        let backups: Vec<Value> = list_apply_removal_backups(&ctx, Some(apply_id), None)
            .unwrap()
            .iter()
            .map(|b| {
                json!({
                    "relative_path": b.relative_path,
                    "snapshot_id": b.snapshot_id,
                    "content": to_base64(&b.content(&ctx).unwrap()),
                    "mode": b.mode,
                    "in_trash": b.in_trash,
                })
            })
            .collect();
        let got = json!({
            "error": result.err(),
            "after": after,
            "backups": backups,
        });
        let want = json!({
            "error": case.get("error").cloned().unwrap_or(Value::Null),
            "after": case["after"],
            "backups": case["backups"],
        });
        if got != want {
            failures.push(format!(
                "case {i} {}\n  want {want}\n  got  {got}",
                case["before"]
            ));
        }
    }
    let _ = fs::remove_dir_all(&home);
    assert_eq!(cases.len(), 400);
    assert!(
        failures.is_empty(),
        "{} of {} differ:\n{}",
        failures.len(),
        cases.len(),
        failures[..failures.len().min(8)].join("\n")
    );
}

#[test]
fn replays_the_recorded_registry_merges() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/installed-write.json"
    ))
    .unwrap();
    let fixture: Value = serde_json::from_str(&text).unwrap();
    let merges = fixture["merges"].as_array().unwrap();
    let mut failures = Vec::new();
    for (i, case) in merges.iter().enumerate() {
        let got = match merge_installed_plugin_record_content(
            case["raw"].as_str(),
            case["ref"].as_str().unwrap(),
            case["record"].as_object().unwrap(),
            "/label/installed_plugins.json",
        ) {
            Ok(text) => json!({ "result": text }),
            Err(e) => json!({ "error": e }),
        };
        let want = match case.get("error") {
            Some(e) => json!({ "error": e }),
            None => json!({ "result": case["result"] }),
        };
        if got != want {
            failures.push(format!(
                "merge {i} {}\n  want {want}\n  got  {got}",
                case["raw"]
            ));
        }
    }
    assert_eq!(merges.len(), 400);
    assert!(
        failures.is_empty(),
        "{} of {} differ:\n{}",
        failures.len(),
        merges.len(),
        failures[..failures.len().min(8)].join("\n")
    );
}
