//! Replays `make-profile-dry-run-fixtures.mjs`: each home and every database row rebuilt, then
//! the dry run of a profile's global apply, compared with the original's result or error and
//! stderr lines. It must write nothing. A held call counts apart, at the asserted number.

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use fs_layer_rs::js_bytes::from_base64;
use fs_layer_rs::safe_removal::SafeRemovalSkip;
use models_rs::{Clock, Ctx, Ids};
use rusqlite::types::Value as Sql;
use serde_json::{Value, json};
use serializers_rs::materialize::ConflictPolicy;
use serializers_rs::profile_apply::{
    ProfileApplyError, ProfileDryRun, ProfileDryRunOptions, dry_run_profile,
};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

struct FixedClock;
impl Clock for FixedClock {
    fn now_iso(&self) -> String {
        "2026-01-01T00:00:00.000Z".to_owned()
    }
}

struct NewIds;
impl Ids for NewIds {
    fn ulid(&self) -> String {
        ulid::Ulid::new().to_string()
    }
}

fn files(home: &str, rel: &str, out: &mut BTreeMap<String, String>) {
    for entry in fs::read_dir(format!("{home}/{rel}")).unwrap().flatten() {
        let child = format!("{rel}{}", entry.file_name().to_string_lossy());
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            files(home, &format!("{child}/"), out);
        } else if kind.is_symlink() {
            let target = fs::read_link(entry.path()).unwrap();
            out.insert(child, format!("-> {}", target.display()));
        } else {
            out.insert(child, fs::read_to_string(entry.path()).unwrap());
        }
    }
}

fn snapshot(home: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    files(home, "", &mut out);
    out
}

fn sql(v: &Value) -> Sql {
    match v {
        Value::Number(n) => n
            .as_i64()
            .map_or_else(|| Sql::Real(n.as_f64().unwrap()), Sql::Integer),
        Value::String(s) => Sql::Text(s.clone()),
        Value::Object(o) => Sql::Blob(from_base64(o["blob"].as_str().unwrap())),
        other => panic!("column value {other}"),
    }
}

fn seed(conn: &rusqlite::Connection, rows: &Value) {
    conn.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
    for (table, list) in rows.as_object().unwrap() {
        for row in list.as_array().unwrap() {
            let row = row.as_object().unwrap();
            let columns: Vec<String> = row.keys().map(|k| format!("\"{k}\"")).collect();
            conn.execute(
                &format!(
                    "INSERT OR REPLACE INTO \"{table}\" ({}) VALUES ({})",
                    columns.join(", "),
                    vec!["?"; row.len()].join(", ")
                ),
                rusqlite::params_from_iter(row.values().map(sql)),
            )
            .unwrap();
        }
    }
}

/// The trash folder is named after a fresh id.
fn without_id(backup: &str) -> String {
    let (folder, id) = backup.rsplit_once('/').unwrap();
    assert_eq!(id.len(), 26, "{backup}");
    folder.to_owned()
}

/// Numbers as `JSON.stringify` writes them: `0.0` is `0`.
fn js_numbers(v: Value) -> Value {
    match v {
        Value::Number(n) => match n.as_f64() {
            Some(f) if f.fract() == 0.0 => json!(f as i64),
            _ => Value::Number(n),
        },
        Value::Array(list) => list.into_iter().map(js_numbers).collect(),
        Value::Object(map) => {
            Value::Object(map.into_iter().map(|(k, v)| (k, js_numbers(v))).collect())
        }
        other => other,
    }
}

fn run_value(run: &ProfileDryRun) -> Value {
    let expected: Vec<Value> = run
        .expected_files
        .iter()
        .map(|f| {
            let mut o = json!({ "path": f["path"], "content": f["content"] });
            if f["encoding"] == "base64" {
                o["encoding"] = json!("base64");
            }
            o
        })
        .collect();
    let removals = &run.removal.removals;
    let mut o = json!({
        "profile_name": run.profile_name,
        "profile_plugin_id": run.profile_plugin_id,
        "configured_plugin_ids": run.configured_plugin_ids,
        "harnesses": run.harnesses,
        "dry_run": true,
        "cancelled": run.cancelled,
        "files": run.files,
        "written_files": run.written_files,
        "skipped_files": run.skipped_files,
        "conflicts": run.conflicts,
        "expected_files": expected,
        "resolution": js_numbers(json!(run.resolution)),
        "removals": {
            "owned_unmodified": removals.owned_unmodified,
            "owned_modified": removals.owned_modified,
            "unmanaged": removals.unmanaged,
        },
    });
    if let Some(name) = &run.default_environment_name {
        o["default_environment_name"] = json!(name);
    }
    if !run.removal.removed_files.is_empty() {
        o["removed_files"] = json!(run.removal.removed_files);
    }
    if !run.removal.skipped_removals.is_empty() {
        o["skipped_removals"] = run
            .removal
            .skipped_removals
            .iter()
            .map(SafeRemovalSkip::to_value)
            .collect();
    }
    if let Some(backup) = &run.removal.removal_backup {
        o["removal_backup"] = json!(without_id(backup));
    }
    o
}

#[test]
fn plans_what_the_original_plans() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/profile-dry-run.json")).unwrap();
    let home = fixture["home"].as_str().unwrap();
    let env = |name: &str| match name {
        "HOME" => Some(home.to_owned()),
        "HARNESSTAP_HOME" => Some(format!("{home}/.harnesstap")),
        _ => None,
    };
    let mut counts = BTreeMap::new();
    for (i, c) in fixture["cases"].as_array().unwrap().iter().enumerate() {
        let _ = fs::remove_dir_all(home);
        fs::create_dir_all(format!("{home}/.harnesstap")).unwrap();
        for entry in c["tree"].as_array().unwrap() {
            let path = format!("{home}/{}", entry["path"].as_str().unwrap());
            fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
            match entry["link"].as_str() {
                Some(target) => std::os::unix::fs::symlink(target, &path).unwrap(),
                None => fs::write(&path, entry["text"].as_str().unwrap()).unwrap(),
            }
        }
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
        seed(&conn, &c["rows"]);
        let db = Db::from_connection(conn, ":memory:");
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &FixedClock,
            ids: &NewIds,
        };
        let o = &c["options"];
        let flag = |key: &str| o[key].as_bool();
        let options = ProfileDryRunOptions {
            harness: o["harness"].as_str(),
            conflict_policy: match o["conflictPolicy"].as_str().unwrap() {
                "replace" => ConflictPolicy::Replace,
                "skip" => ConflictPolicy::Skip,
                "cancel" => ConflictPolicy::Cancel,
                other => panic!("policy {other}"),
            },
            pull: flag("pull"),
            any_plugin: flag("recordActiveProfile") == Some(false),
            force_unicode: flag("forceUnicode").unwrap_or(false),
            force_remove: flag("forceRemove").unwrap_or(false),
            pin_skill_emits: flag("pinSkillEmits"),
            merge_live_skill_markdown: flag("mergeLiveSkillMarkdown"),
            plan_plugin_folders: flag("planPluginFolders").unwrap_or(false),
            cwd: "/tmp",
        };
        let before = snapshot(home);
        let got = dry_run_profile(&ctx, c["selector"].as_str().unwrap(), &options);
        assert_eq!(snapshot(home), before, "case {i} wrote");
        let mut want = c["out"].clone();
        let kind = match got {
            Err(ProfileApplyError::Held(why)) => {
                assert!(why.starts_with("Held: "), "case {i}: {why}");
                format!("held: {}", why.trim_start_matches("Held: "))
            }
            Err(ProfileApplyError::Thrown {
                name,
                message,
                hints,
            }) => {
                let mut error = json!({ "name": name, "message": message });
                if !hints.is_empty() {
                    error["hints"] = json!(hints);
                }
                assert_eq!(error, want["error"], "case {i}");
                "thrown".to_owned()
            }
            Ok(run) => {
                if let Some(backup) = want["ok"]["removal_backup"].as_str() {
                    want["ok"]["removal_backup"] = json!(without_id(backup));
                }
                let got = run_value(&run);
                assert!(want["ok"].is_object(), "case {i}: {}", want["error"]);
                for (key, value) in want["ok"].as_object().unwrap() {
                    assert_eq!(&got[key], value, "case {i} {key}");
                }
                assert_eq!(got, want["ok"], "case {i}");
                assert_eq!(json!(run.warnings), want["stderr"], "case {i} stderr");
                "ran".to_owned()
            }
        };
        *counts.entry(kind).or_insert(0) += 1;
    }
    let _ = fs::remove_dir_all(home);
    assert_eq!(
        counts.into_iter().collect::<Vec<_>>(),
        [
            (
                "held: applying a profile that pins host plugins".to_owned(),
                4
            ),
            ("ran".to_owned(), 72),
            ("thrown".to_owned(), 34),
        ]
    );
}
