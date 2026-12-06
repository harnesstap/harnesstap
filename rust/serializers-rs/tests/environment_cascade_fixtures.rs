//! Replays `make-environment-cascade-fixtures.mjs`: each scenario's library rows, environment
//! files, secret files and secret variables rebuilt at the recorded paths, then the four loaders
//! compared with what the original returned (as JSON text, so key order counts; errors as
//! `${name}: ${message}`).
//! A `Held:` error counts apart, at the asserted number. The pure helpers are compared after.

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use models_rs::{Clock, Ctx};
use rusqlite::types::Value as Sql;
use serde_json::Value;
use serializers_rs::HELD_PREFIX;
use serializers_rs::environment_cascade::{
    EnvironmentFragment, environment_resources_to_fragment, load_home_environment_fragment,
    load_plugin_default_fragments, load_project_active_environment_fragment,
    merge_resolved_environment_into_resources, resolve_environment_cascade,
    resolve_environment_cascade_for_apply,
};
use serializers_rs::js::JsResult;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

struct Now;
impl Clock for Now {
    fn now_iso(&self) -> String {
        "NOW".into()
    }
}

fn sql(v: &Value) -> Sql {
    match v {
        Value::Null => Sql::Null,
        Value::Number(n) => n
            .as_i64()
            .map_or_else(|| Sql::Real(n.as_f64().unwrap()), Sql::Integer),
        Value::String(s) => Sql::Text(s.clone()),
        other => panic!("column value {other}"),
    }
}

fn seed(db: &Db, rows: &Value) {
    for table in [
        "environments",
        "resources",
        "environment_resources",
        "environment_secret_refs",
        "plugins",
    ] {
        for row in rows
            .get(table)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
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
}

fn write(path: &str, content: &[u8]) {
    fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
    if content == b"<dir>" {
        fs::create_dir_all(path).unwrap();
    } else {
        fs::write(path, content).unwrap();
    }
}

fn fragment_in(v: &Value) -> EnvironmentFragment {
    let map = |k: &str| {
        v.get(k)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    };
    EnvironmentFragment {
        vars: map("vars"),
        secret_refs: map("secretRefs"),
    }
}

/// `{ ok }` or `{ err }` as recorded; `None` for a hold.
fn outcome(got: JsResult<Value>) -> Option<Value> {
    match got {
        Err(e) if e.starts_with(HELD_PREFIX) => {
            if std::env::var_os("SHOW_HELD").is_some() {
                eprintln!("HELD {e}");
            }
            None
        }
        Err(e) => Some(serde_json::json!({ "err": e })),
        Ok(v) => Some(serde_json::json!({ "ok": v })),
    }
}

#[test]
fn environment_cascade_matches_the_recording() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/environment-cascade.json"
    ))
    .unwrap();
    let fixture: Value = serde_json::from_str(&text).unwrap();
    let home = fixture["home"].as_str().unwrap();
    let project = fixture["project"].as_str().unwrap();
    let secrets = fixture["secrets"].as_str().unwrap();
    let db_home = format!("{home}/.harnesstap");
    let (mut matched, mut held) = (0, 0);
    for s in fixture["scenarios"].as_array().unwrap() {
        let at = s["name"].as_str().unwrap();
        let _ = fs::remove_dir_all(home);
        let _ = fs::remove_dir_all(secrets);
        fs::create_dir_all(project).unwrap();
        fs::create_dir_all(&db_home).unwrap();
        write(&format!("{secrets}/a"), b"s3cret\n");
        write(&format!("{secrets}/b"), b"two\n\n");
        write(&format!("{secrets}/c"), b"no newline");
        write(&format!("{secrets}/bin"), &[0xff, 0x41, 0x0a]);
        write(&format!("{secrets}/dir"), b"<dir>");
        for (base, ops) in [
            (db_home.clone(), &s["home"]),
            (format!("{project}/.harnesstap"), &s["project"]),
        ] {
            for op in ops.as_array().unwrap() {
                let path = format!("{base}/{}", op[0].as_str().unwrap());
                write(&path, op[1].as_str().unwrap().as_bytes());
            }
        }
        let mut vars: HashMap<String, String> = s["env"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
            .collect();
        vars.insert("HOME".into(), home.into());
        vars.insert("HARNESSTAP_HOME".into(), db_home.clone());
        let env = move |name: &str| vars.get(name).cloned();
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
        let db = Db::from_connection(conn, ":memory:");
        seed(&db, &s["rows"]);
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &Now,
            ids: &models_rs::UlidIds,
        };
        let configured: Vec<String> = s["configured"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        let calls = &s["calls"];
        let optional = |f: Option<EnvironmentFragment>| f.map_or(Value::Null, |f| f.to_value());
        let got = [
            ("home", load_home_environment_fragment(&ctx).map(optional)),
            (
                "project",
                load_project_active_environment_fragment(&ctx, project).map(optional),
            ),
            (
                "defaults",
                load_plugin_default_fragments(&ctx, &configured)
                    .map(|l| Value::Array(l.iter().map(EnvironmentFragment::to_value).collect())),
            ),
            (
                "apply",
                resolve_environment_cascade_for_apply(&ctx, &configured).map(|f| f.to_value()),
            ),
        ];
        for (name, got) in got {
            let recorded = &calls[name];
            // The keychain is only read on macOS, so the Linux recording's refusal is not this
            // machine's answer there.
            if cfg!(target_os = "macos")
                && recorded["err"]
                    .as_str()
                    .is_some_and(|e| e.contains("keychain"))
            {
                continue;
            }
            match outcome(got) {
                None => held += 1,
                Some(got) => {
                    assert_eq!(got.to_string(), recorded.to_string(), "{at} {name}");
                    matched += 1;
                }
            }
        }
    }
    let _ = fs::remove_dir_all(home);
    let _ = fs::remove_dir_all(secrets);
    eprintln!("{matched} matched, {held} held");
    // 18 keychain refusals are skipped on macOS.
    let expected = if cfg!(target_os = "macos") { 923 } else { 941 };
    assert_eq!((matched, held), (expected, 19), "counts");
}

#[test]
fn environment_helpers_match_the_recording() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/environment-cascade.json"
    ))
    .unwrap();
    let fixture: Value = serde_json::from_str(&text).unwrap();
    let units = &fixture["units"];
    for c in units["cascade"].as_array().unwrap() {
        let home = c[0].get("home").map(fragment_in);
        let defaults: Vec<EnvironmentFragment> = c[0]["pluginDefaults"]
            .as_array()
            .unwrap()
            .iter()
            .map(fragment_in)
            .collect();
        let got = resolve_environment_cascade(home.as_ref(), &defaults);
        assert_eq!(
            got.to_value().to_string(),
            c[1].to_string(),
            "cascade {}",
            c[0]
        );
    }
    for c in units["toFragment"].as_array().unwrap() {
        let refs: Vec<(String, String, String)> = c[1]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                let f = |k: &str| r[k].as_str().unwrap().to_owned();
                (f("key"), f("provider"), f("ref"))
            })
            .collect();
        let got = environment_resources_to_fragment(c[0].as_array().unwrap(), &refs).unwrap();
        assert_eq!(
            got.to_value().to_string(),
            c[2].to_string(),
            "toFragment {}",
            c[0]
        );
    }
    let db = Db::from_connection(rusqlite::Connection::open_in_memory().unwrap(), ":memory:");
    let env = |_: &str| None;
    let ctx = Ctx {
        db: &db,
        env: &env,
        clock: &Now,
        ids: &models_rs::UlidIds,
    };
    for c in units["merge"].as_array().unwrap() {
        let got = merge_resolved_environment_into_resources(&ctx, c[0].as_array().unwrap(), &c[1])
            .unwrap();
        assert_eq!(
            Value::Array(got).to_string(),
            c[2].to_string(),
            "merge {}",
            c[0]
        );
    }
}
