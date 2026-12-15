//! Replays `make-profile-apply-fixtures.mjs`: each home and every database row rebuilt, then
//! the dry run of a profile's global apply, compared with the original's result or error and
//! stderr lines. It must write nothing. Then the apply for real: what it returns and prints, and
//! every file and row added, changed or deleted, the ids it drew numbered as they appear. A held
//! call counts apart, at the asserted number, and must write nothing either.

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use fs_layer_rs::js_bytes::{from_base64, to_base64};
use fs_layer_rs::safe_removal::SafeRemovalSkip;
use models_rs::{Clock, Ctx, Ids};
use rusqlite::types::Value as Sql;
use serde_json::{Value, json};
use serializers_rs::materialize::ConflictPolicy;
use serializers_rs::profile_apply::{
    ProfileApply, ProfileApplyError, ProfileApplyOptions, apply_profile, dry_run_profile,
};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

struct FixedClock;
impl Clock for FixedClock {
    fn now_iso(&self) -> String {
        "2027-01-01T00:00:00.000Z".to_owned()
    }
}

struct NewIds;
impl Ids for NewIds {
    fn ulid(&self) -> String {
        ulid::Ulid::new().to_string()
    }
}

/// The recorder's `tree()`.
///
/// `linked` holds the first path of each file with hard links.
fn walk(home: &str, rel: &str, linked: &mut HashMap<u64, String>, out: &mut Vec<Value>) {
    let mut names: Vec<String> = fs::read_dir(format!("{home}/{rel}"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    for name in names {
        let child = format!("{rel}{name}");
        let full = format!("{home}/{child}");
        let meta = fs::symlink_metadata(&full).unwrap();
        let kind = meta.file_type();
        if kind.is_symlink() {
            let target = fs::read_link(&full).unwrap();
            out.push(json!({ "path": child, "link": target.to_string_lossy() }));
        } else if kind.is_dir() {
            walk(home, &format!("{child}/"), linked, out);
        } else if let Some(first) = linked.get(&meta.ino()) {
            out.push(json!({ "path": child, "same": first }));
        } else {
            if meta.nlink() > 1 {
                linked.insert(meta.ino(), child.clone());
            }
            out.push(json!({ "path": child, "text": fs::read_to_string(&full).unwrap() }));
        }
    }
}

fn tree(home: &str) -> Vec<Value> {
    let mut out = Vec::new();
    walk(home, "", &mut HashMap::new(), &mut out);
    out
}

/// Every row as the recorder lists them: `{ table, row }`, without null columns.
fn rows(conn: &rusqlite::Connection) -> Vec<Value> {
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut out = Vec::new();
    for table in tables.iter().filter(|t| *t != "schema_version") {
        let mut st = conn
            .prepare(&format!("SELECT * FROM \"{table}\" ORDER BY rowid"))
            .unwrap();
        let names: Vec<String> = st.column_names().iter().map(|s| (*s).to_owned()).collect();
        let list = st
            .query_map([], |r| {
                let mut row = serde_json::Map::new();
                for (i, name) in names.iter().enumerate() {
                    let v = match r.get::<_, Sql>(i)? {
                        Sql::Null => continue,
                        Sql::Integer(n) => json!(n),
                        Sql::Real(f) => js_numbers(json!(f)),
                        Sql::Text(s) => json!(s),
                        Sql::Blob(b) => json!({ "blob": to_base64(&b) }),
                    };
                    row.insert(name.clone(), v);
                }
                Ok(json!({ "table": table, "row": row }))
            })
            .unwrap();
        out.extend(list.map(Result::unwrap));
    }
    out
}

/// The entries of `a` that `b` lacks.
fn minus(a: &[Value], b: &[Value]) -> Vec<Value> {
    let had: std::collections::HashSet<String> = b.iter().map(Value::to_string).collect();
    a.iter()
        .filter(|v| !had.contains(&v.to_string()))
        .cloned()
        .collect()
}

/// Ids the run drew, numbered in the order they appear.
fn numbered(value: &Value, before: &str) -> Value {
    let text = value.to_string();
    let is_id = |s: &[u8]| {
        s.starts_with(b"01")
            && s[2..]
                .iter()
                .all(|b| b.is_ascii_digit() || (b.is_ascii_uppercase() && !b"ILOU".contains(b)))
    };
    let mut names: Vec<String> = Vec::new();
    let mut out = String::new();
    let mut i = 0;
    while i < text.len() {
        if let Some(id) = text.as_bytes().get(i..i + 26).filter(|s| is_id(s)) {
            let id = std::str::from_utf8(id).unwrap();
            if before.contains(id) {
                out.push_str(id);
            } else {
                let n = names.iter().position(|x| x == id).unwrap_or_else(|| {
                    names.push(id.to_owned());
                    names.len() - 1
                });
                out.push_str(&format!("new-{}", n + 1));
            }
            i += 26;
        } else {
            let c = text[i..].chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
        }
    }
    serde_json::from_str(&out).unwrap()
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

fn error_value(name: &str, message: &str, hints: &[String]) -> Value {
    let mut error = json!({ "name": name, "message": message });
    if !hints.is_empty() {
        error["hints"] = json!(hints);
    }
    error
}

fn run_value(run: &ProfileApply, dry_run: bool) -> Value {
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
    let mut o = json!({
        "profile_name": run.profile_name,
        "profile_plugin_id": run.profile_plugin_id,
        "configured_plugin_ids": run.configured_plugin_ids,
        "harnesses": run.harnesses,
        "dry_run": dry_run,
        "cancelled": run.cancelled,
        "files": run.files,
        "written_files": run.written_files,
        "skipped_files": run.skipped_files,
        "conflicts": run.conflicts,
        "resolution": js_numbers(json!(run.resolution)),
    });
    if dry_run {
        o["expected_files"] = json!(expected);
    }
    if let Some(id) = &run.snapshot_id {
        o["snapshot_id"] = json!(id);
    }
    if let Some(name) = &run.default_environment_name {
        o["default_environment_name"] = json!(name);
    }
    let Some(removal) = &run.removal else {
        return o;
    };
    let removals = &removal.removals;
    o["removals"] = json!({
        "owned_unmodified": removals.owned_unmodified,
        "owned_modified": removals.owned_modified,
        "unmanaged": removals.unmanaged,
    });
    if !removal.removed_files.is_empty() {
        o["removed_files"] = json!(removal.removed_files);
    }
    if !removal.skipped_removals.is_empty() {
        o["skipped_removals"] = removal
            .skipped_removals
            .iter()
            .map(SafeRemovalSkip::to_value)
            .collect();
    }
    if let Some(backup) = &removal.removal_backup {
        o["removal_backup"] = json!(if dry_run {
            without_id(backup)
        } else {
            backup.clone()
        });
    }
    o
}

#[test]
fn plans_and_applies_as_the_original() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/profile-apply.json")).unwrap();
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
            if let Some(target) = entry["link"].as_str() {
                std::os::unix::fs::symlink(target, &path).unwrap();
            } else if let Some(first) = entry["same"].as_str() {
                fs::hard_link(format!("{home}/{first}"), &path).unwrap();
            } else {
                fs::write(&path, entry["text"].as_str().unwrap()).unwrap();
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
        let options = ProfileApplyOptions {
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
        let before = tree(home);
        let mut warnings = Vec::new();
        let got = dry_run_profile(
            &ctx,
            c["selector"].as_str().unwrap(),
            &options,
            &mut warnings,
        );
        assert_eq!(tree(home), before, "case {i} wrote");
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
                let error = error_value(&name, &message, &hints);
                assert_eq!(error, want["error"], "case {i}");
                assert_eq!(json!(warnings), want["stderr"], "case {i} stderr");
                "thrown".to_owned()
            }
            Ok(run) => {
                if let Some(backup) = want["ok"]["removal_backup"].as_str() {
                    want["ok"]["removal_backup"] = json!(without_id(backup));
                }
                let got = run_value(&run, true);
                assert!(want["ok"].is_object(), "case {i}: {}", want["error"]);
                for (key, value) in want["ok"].as_object().unwrap() {
                    assert_eq!(&got[key], value, "case {i} {key}");
                }
                assert_eq!(got, want["ok"], "case {i}");
                assert_eq!(json!(warnings), want["stderr"], "case {i} stderr");
                "ran".to_owned()
            }
        };
        *counts.entry(kind).or_insert(0) += 1;

        let rows_before = rows(&db.conn);
        let mut warnings = Vec::new();
        let got = apply_profile(
            &ctx,
            c["selector"].as_str().unwrap(),
            &options,
            &mut warnings,
        );
        let mut real = json!({});
        match got {
            Err(ProfileApplyError::Held(why)) => {
                assert_eq!(tree(home), before, "case {i} wrote, then held: {why}");
                assert_eq!(
                    rows(&db.conn),
                    rows_before,
                    "case {i} wrote rows, then held"
                );
                *counts.entry(format!("real held: {why}")).or_insert(0) += 1;
                continue;
            }
            Err(ProfileApplyError::Thrown {
                name,
                message,
                hints,
            }) => real["error"] = error_value(&name, &message, &hints),
            Ok(run) => {
                real["ok"] = run_value(&run, false);
                real["stdout"] = json!(run.removal_notice.iter().collect::<Vec<_>>());
            }
        }
        real["stderr"] = json!(warnings);
        let (tree_after, rows_after) = (tree(home), rows(&db.conn));
        real["rows"] = json!(minus(&rows_after, &rows_before));
        real["goneRows"] = json!(minus(&rows_before, &rows_after));
        real["added"] = json!(minus(&tree_after, &before));
        real["gone"] = json!(minus(&before, &tree_after));
        let known = format!("{}{}", c["tree"], c["rows"]);
        let mut real = numbered(&real, &known);
        // Two trash folders named in the same millisecond come in any order.
        let mut want = c["real"].clone();
        for files in [&mut real["added"], &mut want["added"]] {
            files
                .as_array_mut()
                .unwrap()
                .sort_by_key(|f| f["path"].to_string());
        }
        for (key, value) in want.as_object().unwrap() {
            let same = &real[key] == value || (value == &json!([]) && real[key].is_null());
            if let (false, Some(a), Some(b)) = (same, real[key].as_array(), value.as_array()) {
                let (more, less) = (minus(a, b), minus(b, a));
                panic!(
                    "case {i} real {key}\n  extra {}\n  missing {}",
                    json!(more),
                    json!(less)
                );
            }
            assert!(
                same,
                "case {i} real {key}\n  got {}\n want {value}",
                real[key]
            );
        }
        *counts.entry("real".to_owned()).or_insert(0) += 1;
    }
    let _ = fs::remove_dir_all(home);
    assert_eq!(
        counts.into_iter().collect::<Vec<_>>(),
        [
            (
                "held: applying a profile that pins host plugins".to_owned(),
                2
            ),
            ("ran".to_owned(), 75),
            ("real".to_owned(), 108),
            (
                "real held: Held: applying a profile that pins host plugins".to_owned(),
                2
            ),
            ("thrown".to_owned(), 33),
        ]
    );
}
