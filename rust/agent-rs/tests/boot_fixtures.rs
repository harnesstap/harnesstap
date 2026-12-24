//! The sidecar boot (`agent_rs::boot::boot`) against the original's, recorded by
//! `tests/make-boot-fixtures.ts` on the HOMEs in `tests/boot-scenarios.ts`: what each boot
//! returns, the rows of every table and the files under `~/.harnesstap`, normalized the same way.

use std::path::Path;

use regex::Regex;
use serde_json::{Map, Value, json};

fn normalize(text: &str, home: &str) -> String {
    let ulid = Regex::new(r"\b[0-9A-HJKMNP-TV-Z]{26}\b").unwrap();
    let ts = Regex::new(r"\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}(?:\.\d+)?Z?").unwrap();
    let text = text.replace(home, "<HOME>");
    let text = ulid.replace_all(&text, "<id>");
    ts.replace_all(&text, "<ts>").into_owned()
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let mut names: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
    names.sort_by_key(|e| e.file_name());
    for entry in names {
        let path = entry.path();
        if path.is_dir() {
            walk(root, &path, out);
        } else {
            out.push(
                path.strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
}

fn dump_home(home: &str) -> Value {
    let dir = Path::new(home).join(".harnesstap");
    let mut files = Vec::new();
    if dir.exists() {
        walk(&dir, &dir, &mut files);
    }
    let mut texts = Map::new();
    for file in files.iter().filter(|f| f.ends_with(".json")) {
        let text = std::fs::read_to_string(dir.join(file)).unwrap();
        texts.insert(file.clone(), json!(normalize(&text, home)));
    }
    let db_file = Regex::new(r"^harnesstap\.db(-wal|-shm|-journal)?$").unwrap();
    files.retain(|f| !db_file.is_match(f));
    let mut tables = Map::new();
    let db_path = dir.join("harnesstap.db");
    if db_path.exists() {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let mut names = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .unwrap();
        let names: Vec<String> = names
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let order = Regex::new(r#""order":\d+"#).unwrap();
        for name in names {
            let mut statement = conn.prepare(&format!("SELECT * FROM \"{name}\"")).unwrap();
            let columns: Vec<String> = statement
                .column_names()
                .iter()
                .map(|c| (*c).to_owned())
                .collect();
            let mut rows: Vec<String> = statement
                .query_map([], |r| {
                    let mut row = Map::new();
                    for (i, column) in columns.iter().enumerate() {
                        let value = match r.get_ref(i)? {
                            rusqlite::types::ValueRef::Null => Value::Null,
                            rusqlite::types::ValueRef::Integer(n) => json!(n),
                            rusqlite::types::ValueRef::Real(f) => emit_rs::js::number_value(f),
                            rusqlite::types::ValueRef::Text(t) => {
                                json!(String::from_utf8_lossy(t))
                            }
                            rusqlite::types::ValueRef::Blob(_) => panic!("blob in {column}"),
                        };
                        row.insert(column.clone(), value);
                    }
                    let text = normalize(&emit_rs::json::stringify(&Value::Object(row), ""), home);
                    // Attachment order follows `ORDER BY updated_at DESC` over rows written in
                    // the same millisecond, so it changes between runs of the original.
                    Ok(if name == "plugin_resources" {
                        order.replace(&text, "\"order\":\"<n>\"").into_owned()
                    } else {
                        text
                    })
                })
                .unwrap()
                .map(Result::unwrap)
                .collect();
            rows.sort();
            tables.insert(name, json!(rows));
        }
    }
    json!({ "files": files, "texts": texts, "tables": tables })
}

fn write_files(home: &str, files: &[(&str, &str)]) {
    let _ = std::fs::remove_dir_all(home);
    for (path, text) in files {
        let path = Path::new(home).join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

/// `applyStep` in `boot-scenarios.ts`.
fn apply_step(home: &str, step: &Value) {
    let files: Vec<(&str, &str)> = step["files"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(path, text)| (path.as_str(), text.as_str().unwrap()))
        .collect();
    for (path, text) in files {
        let path = Path::new(home).join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    if let Some(sql) = step["sql"].as_array() {
        let conn =
            rusqlite::Connection::open(Path::new(home).join(".harnesstap/harnesstap.db")).unwrap();
        for statement in sql {
            conn.execute_batch(statement.as_str().unwrap()).unwrap();
        }
    }
}

fn boot(home: &str) -> Result<bool, String> {
    let env = |name: &str| match name {
        "HOME" => Some(home.to_owned()),
        "HARNESSTAP_TELEMETRY" => Some("0".to_owned()),
        _ => None,
    };
    agent_rs::boot::boot(&env)
}

#[test]
fn boots_match_the_original() {
    let text = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/boot.json"),
    )
    .unwrap();
    let fixtures: Map<String, Value> = serde_json::from_str(&text).unwrap();
    let mut failures = Vec::new();
    for (name, expected) in &fixtures {
        let home = format!("/tmp/ht-boot-{name}-rs{}", std::process::id());
        let files: Vec<(&str, &str)> = expected["files"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str().unwrap()))
            .collect();
        write_files(&home, &files);
        let steps = expected["between"].as_array().unwrap();
        let mut runs = Vec::new();
        for run in 0..=steps.len() {
            if run > 0 {
                apply_step(&home, &steps[run - 1]);
            }
            runs.push(match boot(&home) {
                Ok(first_run) => json!({ "firstRun": first_run }),
                Err(error) => json!({ "error": error }),
            });
        }
        let actual = json!({
            "files": expected["files"],
            "between": expected["between"],
            "runs": runs,
            "home": dump_home(&home),
        });
        let _ = std::fs::remove_dir_all(&home);
        if &actual != expected {
            if let Ok(dir) = std::env::var("BOOT_FIXTURE_DUMP") {
                std::fs::write(
                    format!("{dir}/{name}.expected.json"),
                    serde_json::to_string_pretty(expected).unwrap(),
                )
                .unwrap();
                std::fs::write(
                    format!("{dir}/{name}.actual.json"),
                    serde_json::to_string_pretty(&actual).unwrap(),
                )
                .unwrap();
            }
            failures.push(format!(
                "{name}:\n- {}\n+ {}",
                serde_json::to_string_pretty(expected).unwrap(),
                serde_json::to_string_pretty(&actual).unwrap()
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

#[test]
fn a_legacy_default_profile_is_renamed_and_stays_active() {
    let home = format!("/tmp/ht-boot-rs-legacy-{}", std::process::id());
    write_files(&home, &[]);
    assert_eq!(boot(&home), Ok(true));
    let db = Path::new(&home).join(".harnesstap/harnesstap.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute(
        "UPDATE plugins SET name = 'default' WHERE name = 'global default'",
        [],
    )
    .unwrap();
    drop(conn);
    let pointer = Path::new(&home).join(".harnesstap/active-profile.json");
    std::fs::write(&pointer, r#"{"name":"default"}"#).unwrap();
    assert_eq!(boot(&home), Ok(false));
    let conn = rusqlite::Connection::open(&db).unwrap();
    let names: String = conn
        .query_row("SELECT group_concat(name) FROM plugins", [], |r| r.get(0))
        .unwrap();
    assert_eq!(names, "global default");
    let active = std::fs::read_to_string(&pointer).unwrap();
    assert!(active.contains("\"global default\""), "{active}");
    let _ = std::fs::remove_dir_all(&home);
}
