//! Replays tests/fixtures/canonical-root.json, recorded from the original
//! `resolveCanonicalHostPluginRoot` by tests/make-canonical-root-fixtures.ts:
//! each case starts from a fresh database and folder at the recorded path.

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use host_plugins_rs::install_root::resolve_canonical_host_plugin_root;
use models_rs::{Clock, Ctx, Ids, iso_from_millis};
use rusqlite::Connection;
use serde_json::Value;
use std::fs;
use std::path::Path;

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
fn replays_resolve_canonical_host_plugin_root() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/canonical-root.json")).unwrap();
    let home = fixture["home"].as_str().unwrap().to_owned();
    let ht = format!("{home}/.ht");
    let env = {
        let ht = ht.clone();
        move |k: &str| (k == "HARNESSTAP_HOME").then(|| ht.clone())
    };
    let cases = fixture["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 800);
    let conn = Connection::open_in_memory().unwrap();
    initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
    let db = Db::from_connection(conn, ":memory:");
    let mut bad = Vec::new();
    for (i, c) in cases.iter().enumerate() {
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&ht).unwrap();
        for dir in c["dirs"].as_array().unwrap() {
            fs::create_dir_all(dir.as_str().unwrap()).unwrap();
        }
        for f in c["files"].as_array().unwrap() {
            let path = f["path"].as_str().unwrap();
            fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
            fs::write(path, f["text"].as_str().unwrap()).unwrap();
        }
        db.exec("DELETE FROM package_cache_entries").unwrap();
        if let Some(e) = c["entry"].as_object() {
            db.run(
                "INSERT INTO package_cache_entries (id, kind, resource_id, origin_ref, resolved_key, relative_path, content_fingerprint, created_at, updated_at) VALUES ('e', 'host_plugin', NULL, ?1, ?2, ?3, '', 't', 't')",
                [
                    e["origin_ref"].as_str().unwrap(),
                    e["resolved_key"].as_str().unwrap(),
                    e["relative_path"].as_str().unwrap(),
                ],
            )
            .unwrap();
        }
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &FixedClock,
            ids: &FixedIds,
        };
        let got = match resolve_canonical_host_plugin_root(
            &ctx,
            &ht,
            c["originRef"].as_str().unwrap(),
            c["version"].as_str(),
        ) {
            Ok(Some(path)) => Value::String(path),
            Ok(None) => Value::Null,
            Err(e) => serde_json::json!({ "error": recorded_message(&e) }),
        };
        if got != c["out"] {
            bad.push(format!("case {i}: want {}, got {got}", c["out"]));
        }
    }
    let _ = fs::remove_dir_all(&home);
    assert!(bad.is_empty(), "{} bad:\n{}", bad.len(), bad.join("\n"));
}
