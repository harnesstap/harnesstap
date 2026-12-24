//! Replays tests/fixtures/existing-roots.json, recorded from the original
//! `listExistingInstallRoots` by tests/make-existing-roots-fixtures.ts: each
//! case's home is rebuilt at its recorded path with a fresh database holding
//! its package cache entries.

mod common;

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use host_plugins_rs::install_root::{list_existing_install_roots, resolve_install_root};
use models_rs::{Clock, Ctx, Ids, iso_from_millis};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

const ROOT: &str = "/tmp/ht-existing-roots";

struct FixedClock;
impl Clock for FixedClock {
    fn now_iso(&self) -> String {
        iso_from_millis(1_767_225_600_000)
    }
}

struct FixedIds;
impl Ids for FixedIds {
    fn ulid(&self) -> String {
        "01JZZZZZZZZZZZZZZZZZZZZZZZ".to_owned()
    }
}

/// The same throw in the engine's wording; see tests/native_root_fixtures.rs.
fn same_not_iterable(got: &Value, want: &Value) -> bool {
    let not_iterable = |v: &Value| {
        v["error"]
            .as_str()
            .is_some_and(|e| e.ends_with(" is not iterable"))
    };
    not_iterable(got) && not_iterable(want)
}

/// Every folder and file gets the recorder's fixed mtime (see the recorder).
fn fix_times(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path).unwrap().flatten() {
            fix_times(&entry.path());
        }
    }
    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_767_225_600);
    fs::File::open(path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_accessed(time).set_modified(time))
        .unwrap();
}

/// The port's error is `${name}: ${message}`; the recorder kept the message.
fn recorded_message(e: &str) -> &str {
    if e.starts_with("Held: ") {
        return e;
    }
    e.strip_prefix("TypeError: ")
        .or_else(|| e.strip_prefix("Error: "))
        .unwrap_or_else(|| panic!("an error without its name: {e}"))
}

#[test]
fn replays_list_existing_install_roots() {
    if !common::case_sensitive("ht-existing_roots") {
        return;
    }
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/existing-roots.json")).unwrap();
    let cwd = fixture["cwd"].as_str().unwrap();
    let cases = fixture["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 1500);
    let _ = fs::remove_dir_all(ROOT);
    let conn = Connection::open_in_memory().unwrap();
    initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
    let db = Db::from_connection(conn, ":memory:");
    let mut bad = Vec::new();
    for (i, c) in cases.iter().enumerate() {
        fs::create_dir_all(cwd).unwrap();
        let home = c["home"].as_str().unwrap();
        let entries = c["entries"].as_array().unwrap();
        for e in entries.iter().filter(|e| e["kind"] == "dir") {
            fs::create_dir_all(e["path"].as_str().unwrap()).unwrap();
        }
        for e in entries.iter().filter(|e| e["kind"] != "dir") {
            let path = e["path"].as_str().unwrap();
            fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
            if e["kind"] == "file" {
                fs::write(path, e["text"].as_str().unwrap()).unwrap();
            } else {
                std::os::unix::fs::symlink(e["target"].as_str().unwrap(), path).unwrap();
            }
        }
        fix_times(Path::new(ROOT));
        db.exec("DELETE FROM package_cache_entries").unwrap();
        for (k, e) in c["dbEntries"].as_array().unwrap().iter().enumerate() {
            db.run(
                "INSERT INTO package_cache_entries (id, kind, resource_id, origin_ref, resolved_key, relative_path, content_fingerprint, created_at, updated_at) VALUES (?1, 'host_plugin', NULL, ?2, ?3, ?4, '', 't', 't')",
                [
                    format!("e{k}").as_str(),
                    e["origin_ref"].as_str().unwrap(),
                    e["resolved_key"].as_str().unwrap(),
                    e["relative_path"].as_str().unwrap(),
                ],
            )
            .unwrap();
        }
        let ht = format!("{home}/.ht");
        let env = move |k: &str| (k == "HARNESSTAP_HOME").then(|| ht.clone());
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &FixedClock,
            ids: &FixedIds,
        };
        let got = match list_existing_install_roots(&ctx, c["ref"].as_str().unwrap(), home, cwd) {
            Ok(roots) => json!(roots),
            Err(e) => json!({ "error": recorded_message(&e) }),
        };
        if got != c["out"] && !same_not_iterable(&got, &c["out"]) {
            bad.push(format!(
                "case {i} {}: want {}, got {got}",
                c["ref"], c["out"]
            ));
        }
        // `resolveInstallRoot` in its default mode is the first of the list.
        let first = match resolve_install_root(&ctx, c["ref"].as_str().unwrap(), home, cwd) {
            Ok(root) => json!(root),
            Err(e) => json!({ "error": recorded_message(&e) }),
        };
        let want_first = match c["out"].as_array() {
            Some(roots) => roots.first().cloned().unwrap_or(Value::Null),
            None => c["out"].clone(),
        };
        if first != want_first && !same_not_iterable(&first, &want_first) {
            bad.push(format!(
                "case {i} first {}: want {want_first}, got {first}",
                c["ref"]
            ));
        }
        let _ = fs::remove_dir_all(ROOT);
    }
    assert!(bad.is_empty(), "{} bad:\n{}", bad.len(), bad.join("\n"));
}
