//! Replays `make-installed-packages-fixtures.mjs`: each home folder and library rebuilt, then
//! `generate_files`, compared with what the original's `generateFiles` returned. Where the
//! original made a plugin data folder, the port must hold and make nothing.

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use models_rs::Ctx;
use rusqlite::types::Value as Sql;
use serde_json::Value;
use serializers_rs::HELD_PREFIX;
use serializers_rs::applier::{GenerateFilesOptions, generate_files};
use serializers_rs::base::SerializerTarget;
use std::fs;
use std::path::Path;

fn sql(v: &Value) -> Sql {
    match v {
        Value::Null => Sql::Null,
        Value::Number(n) => Sql::Integer(n.as_i64().unwrap()),
        Value::String(s) => Sql::Text(s.clone()),
        other => panic!("column value {other}"),
    }
}

fn seed(db: &Db, rows: &Value) {
    for table in [
        "resources",
        "plugins",
        "plugin_resources",
        "plugin_install_files",
        "plugin_data_dirs",
    ] {
        for row in rows[table].as_array().into_iter().flatten() {
            let row = row.as_object().unwrap();
            let columns: Vec<String> = row.keys().map(|k| format!("\"{k}\"")).collect();
            let insert = format!(
                "INSERT INTO {table} ({}) VALUES ({})",
                columns.join(", "),
                vec!["?"; row.len()].join(", ")
            );
            db.conn
                .execute(&insert, rusqlite::params_from_iter(row.values().map(sql)))
                .unwrap();
        }
    }
}

#[test]
fn generate_files_with_plugins_installed_matches_the_recording() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/installed-packages.json"
    );
    let fixture: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    let home = fixture["home"].as_str().unwrap();
    // The serializers read `~/.claude.json` and other home files through the process HOME.
    unsafe { std::env::set_var("HOME", home) };
    let env = |name: &str| match name {
        "HOME" => Some(home.to_owned()),
        "HARNESSTAP_HOME" => Some(format!("{home}/.harnesstap")),
        _ => None,
    };
    let (mut matched, mut held) = (0, 0);
    for (at, s) in fixture["scenarios"].as_array().unwrap().iter().enumerate() {
        let _ = fs::remove_dir_all(home);
        fs::create_dir_all(format!("{home}/proj")).unwrap();
        fs::create_dir_all(format!("{home}/.harnesstap")).unwrap();
        for entry in s["tree"].as_array().unwrap() {
            let path = format!("{home}/{}", entry[0].as_str().unwrap());
            match entry[1].as_str() {
                Some(content) => {
                    fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
                    fs::write(&path, content).unwrap();
                }
                None => fs::create_dir_all(&path).unwrap(),
            }
        }
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
        let db = Db::from_connection(conn, ":memory:");
        seed(&db, &s["rows"]);
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &models_rs::SystemClock,
            ids: &models_rs::UlidIds,
        };
        let options = GenerateFilesOptions {
            target: Some(if s["target"] == "global" {
                SerializerTarget::Global
            } else {
                SerializerTarget::Project
            }),
            ..Default::default()
        };
        let platforms: Vec<String> = serde_json::from_value(s["platforms"].clone()).unwrap();
        let got = generate_files(
            &ctx,
            s["resources"].as_array().unwrap(),
            &platforms,
            s["root"].as_str().unwrap(),
            &options,
        );
        let made = s["made"].as_array().unwrap();
        if made.is_empty() {
            let got = got.unwrap_or_else(|e| panic!("scenario {at}: {e}"));
            let got: Vec<Value> = got.iter().map(|r| r.to_value()).collect();
            assert_eq!(Value::Array(got), s["result"]["ok"], "scenario {at}");
            matched += 1;
        } else {
            assert!(
                got.is_err_and(|e| e.starts_with(HELD_PREFIX)),
                "scenario {at}: the original made {made:?}"
            );
            for name in made {
                let path = format!("{home}/.harnesstap/plugin-data/{}", name.as_str().unwrap());
                assert!(!Path::new(&path).exists(), "scenario {at}: made {path}");
            }
            held += 1;
        }
    }
    let _ = fs::remove_dir_all(home);
    eprintln!("{matched} matched, {held} held");
    assert_eq!(matched + held, 240);
    assert!(matched > 200, "{matched} matched");
}
