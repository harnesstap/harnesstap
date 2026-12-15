//! Replays importApPackageFiles as recorded by tests/make-import-fixtures.mjs: after each
//! import, the result or error, every library row and every file. A held import must leave
//! both as they were, blobs aside.

#![cfg(unix)]

use apm_bundle_rs::ap_import::{ImportApPackageOptions, import_ap_package_files};
use apm_bundle_rs::{ApEncoding, ApPackageFile, ApPackageFiles, BundleError};
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use models_rs::{Ctx, SystemClock, UlidIds};
use plugin_model_rs::{delete_plugin, get_plugin_by_name, update_plugin_published_identity};
use rusqlite::types::ValueRef;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

fn package(value: &Value) -> ApPackageFiles {
    let text = |v: &Value| v.as_str().unwrap().to_owned();
    let files = value.as_array().unwrap().iter();
    files
        .map(|f| {
            let encoding = match f[1].as_str() {
                Some("base64") => ApEncoding::Base64,
                _ => ApEncoding::Utf8,
            };
            let content = text(&f[2]);
            (text(&f[0]), ApPackageFile { encoding, content })
        })
        .collect()
}

fn rows(ctx: &Ctx) -> Value {
    let conn = &ctx.db.conn;
    let mut names = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
        .unwrap();
    let names: Vec<String> = names
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut out = Map::new();
    for name in names {
        let mut statement = conn.prepare(&format!("SELECT * FROM \"{name}\"")).unwrap();
        let columns = statement.column_count();
        let found: Vec<Value> = statement
            .query_map([], |r| {
                (0..columns)
                    .map(|i| {
                        Ok(match r.get_ref(i)? {
                            ValueRef::Null => Value::Null,
                            ValueRef::Integer(n) => json!(n),
                            ValueRef::Real(n) => json!(n),
                            ValueRef::Text(t) => json!(std::str::from_utf8(t).unwrap()),
                            ValueRef::Blob(b) => json!(b),
                        })
                    })
                    .collect()
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        if !found.is_empty() {
            out.insert(name, Value::Array(found));
        }
    }
    Value::Object(out)
}

fn tree(home: &Path, relative: &str, out: &mut Vec<Value>) {
    let mut names: Vec<String> = std::fs::read_dir(home.join(relative))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort_by(|a, b| apm_bundle_rs::utf16_cmp(a, b));
    for name in names {
        let path = if relative.is_empty() {
            name
        } else {
            format!("{relative}/{name}")
        };
        let full = home.join(&path);
        let meta = std::fs::symlink_metadata(&full).unwrap();
        let mode = format!("{:o}", meta.permissions().mode() & 0o7777);
        if meta.is_symlink() {
            let target = std::fs::read_link(&full).unwrap();
            out.push(json!([path, "link", target.to_str().unwrap()]));
        } else if meta.is_dir() {
            out.push(json!([path, "folder", mode]));
            tree(home, &path, out);
        } else {
            let bytes = fs_layer_rs::js_bytes::to_base64(&std::fs::read(&full).unwrap());
            out.push(json!([path, mode, bytes]));
        }
    }
}

/// ULIDs by order of appearance, and no clock, as the recorder prints them.
fn plain(value: &Value) -> String {
    fn walk(value: &mut Value, ids: &mut HashMap<String, usize>) {
        match value {
            Value::String(s) => {
                let is_id = |s: &str| {
                    s.len() == 26
                        && s.starts_with(|c: char| ('0'..='7').contains(&c))
                        && s.bytes()
                            .all(|b| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&b))
                };
                let is_time =
                    |s: &str| s.len() == 24 && s.ends_with('Z') && s.get(10..11) == Some("T");
                if is_id(s) {
                    let next = ids.len();
                    *s = format!("#{}", ids.entry(s.clone()).or_insert(next));
                } else if is_time(s) {
                    *s = "<time>".into();
                } else if s.starts_with('{') && s.contains("T00:00:00.000Z") {
                    *s = s.replace("2024-01-02T00:00:00.000Z", "<time>");
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|v| walk(v, ids)),
            Value::Object(map) => map.values_mut().for_each(|v| walk(v, ids)),
            _ => {}
        }
    }
    let mut value = value.clone();
    walk(&mut value, &mut HashMap::new());
    emit_rs::json::stringify(&value, " ")
}

/// The first line where two printed values differ.
fn difference(got: &str, want: &str) -> String {
    let (mut got, mut want) = (got.lines(), want.lines());
    loop {
        match (got.next(), want.next()) {
            (None, None) => return "no difference".into(),
            (g, w) if g != w => return format!("got {g:?}\n  want {w:?}"),
            _ => {}
        }
    }
}

struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn library() -> db_rs::connection::Db {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON").unwrap();
    initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
    db_rs::connection::Db::from_connection(conn, ":memory:")
}

#[test]
fn a_caller_can_roll_an_import_back() {
    let home = Home(std::env::temp_dir().join(format!("ht-pkg-undo-{}", std::process::id())));
    std::fs::create_dir_all(home.0.join("cache")).unwrap();
    let home_text = home.0.to_str().unwrap().to_owned();
    let env = move |key: &str| (key == "HARNESSTAP_HOME").then(|| home_text.clone());
    let db = library();
    let ctx = Ctx {
        db: &db,
        env: &env,
        clock: &SystemClock,
        ids: &UlidIds,
    };
    let before = rows(&ctx);
    let files = package(&json!([
        [
            "plugin.json",
            "utf8",
            r#"{"name":"demo","version":"1.0.0"}"#
        ],
        ["bin/tool", "utf8", "x"]
    ]));
    let caller = db.conn.unchecked_transaction().unwrap();
    let imported = import_ap_package_files(&ctx, &files, &ImportApPackageOptions::default());
    let imported = imported.unwrap();
    assert!(
        home.0
            .join("cache/agent-plugins/demo/1.0.0/bin/tool")
            .is_file()
    );
    imported.created.undo();
    drop(caller);
    assert_eq!(rows(&ctx), before);
    let mut left = Vec::new();
    tree(&home.0, "", &mut left);
    assert_eq!(left, [json!(["cache", "folder", "755"])]);
}

#[test]
fn imports_match_the_original() {
    let scenarios: Value = serde_json::from_str(include_str!("fixtures/import.json")).unwrap();
    let scenarios = scenarios.as_array().unwrap();
    let work = Home(std::env::temp_dir().join(format!("ht-pkg-import-{}", std::process::id())));
    let mut failures = Vec::new();
    let (mut imports, mut errors, mut holds) = (0, 0, 0);
    for (index, scenario) in scenarios.iter().enumerate() {
        let name = scenario["name"].as_str().unwrap();
        let home = work.0.join(index.to_string());
        std::fs::create_dir_all(&home).unwrap();
        let home_text = home.to_str().unwrap().to_owned();
        let env = move |key: &str| (key == "HARNESSTAP_HOME").then(|| home_text.clone());
        let db = library();
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &SystemClock,
            ids: &UlidIds,
        };
        let state = |blobs: bool| {
            let mut files = Vec::new();
            tree(&home, "", &mut files);
            files.retain(|f| blobs || !f[0].as_str().unwrap().starts_with("blobs"));
            (rows(&ctx), Value::Array(files))
        };
        for step in scenario["steps"].as_array().unwrap() {
            let text = |key: &str| step[key].as_str().unwrap_or_default();
            let path = home.join(text("path"));
            if matches!(text("op"), "write" | "link") {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            }
            match text("op") {
                "write" => std::fs::write(&path, text("content")).unwrap(),
                "link" => symlink(text("target"), &path).unwrap(),
                "folder" => std::fs::create_dir_all(&path).unwrap(),
                "remove" => std::fs::remove_dir_all(&path).unwrap(),
                "deletePlugin" => {
                    let plugin = get_plugin_by_name(&ctx, text("name"), None).unwrap();
                    assert!(delete_plugin(&ctx, &plugin.unwrap().id).unwrap());
                }
                "publish" => {
                    let plugin = get_plugin_by_name(&ctx, text("name"), None).unwrap();
                    update_plugin_published_identity(
                        &ctx,
                        &plugin.unwrap().id,
                        "acme",
                        "cat",
                        None,
                    )
                    .unwrap();
                }
                "environment" => {
                    models_rs::environment::create_environment(&ctx, text("name"), None).unwrap();
                }
                "import" => {
                    let options = ImportApPackageOptions {
                        rename: step["opts"]["as"].as_str(),
                        origin: step["opts"]["origin"].as_str(),
                        skip_install: step["opts"]["installPackage"] == false,
                    };
                    let before = state(false);
                    let got = import_ap_package_files(&ctx, &package(&step["files"]), &options);
                    assert!(db.conn.is_autocommit(), "{name}: a transaction stays open");
                    imports += 1;
                    let mut after = Map::new();
                    match got {
                        Ok(imported) => {
                            after.insert("plugin".into(), json!(imported.plugin));
                        }
                        Err(BundleError::Held(reason)) => {
                            holds += 1;
                            if !step["held"].is_string() {
                                failures.push(format!("{name}: held ({reason})"));
                            } else if state(false) != before {
                                failures.push(format!("{name}: the hold left something behind"));
                            }
                            continue;
                        }
                        Err(e) => {
                            errors += 1;
                            after.insert("error".into(), json!(e.message()));
                        }
                    }
                    let (rows, tree) = state(true);
                    after.insert("rows".into(), rows);
                    after.insert("tree".into(), tree);
                    let (got, want) = (plain(&Value::Object(after)), plain(&step["after"]));
                    if got != want {
                        failures.push(format!("{name}:\n  {}", difference(&got, &want)));
                    }
                }
                op => panic!("unknown step {op}"),
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_eq!((scenarios.len(), imports, errors, holds), (57, 78, 6, 11));
}
