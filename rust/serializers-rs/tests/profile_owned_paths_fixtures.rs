//! Replays `make-profile-owned-paths-fixtures.ts`: the recorded library seeded into a fresh
//! database at the recorded HOME, then `profile_owned_paths` for each recorded selector, root,
//! harness list and target, compared with the original's paths (in `Set` order) or error message.
//! A `Held:` error counts apart, at the asserted number.

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use models_rs::Ctx;
use serde_json::{Value, json};
use serializers_rs::HELD_PREFIX;
use serializers_rs::base::SerializerTarget;
use serializers_rs::profile_owned_paths::profile_owned_paths;
use std::fs;

#[test]
fn profile_owned_paths_matches_the_recording() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/profile-owned-paths.json"
    ))
    .unwrap();
    let fixture: Value = serde_json::from_str(&text).unwrap();
    let home = fixture["home"].as_str().unwrap().to_owned();
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(format!("{home}/proj")).unwrap();
    // The serializers read home files through the process HOME.
    unsafe { std::env::set_var("HOME", &home) };
    let db_home = format!("{home}/.harnesstap");
    let env_home = home.clone();
    let env = move |name: &str| match name {
        "HOME" => Some(env_home.clone()),
        "HARNESSTAP_HOME" => Some(db_home.clone()),
        _ => None,
    };
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
    conn.execute_batch(fixture["seed"].as_str().unwrap())
        .unwrap();
    let db = Db::from_connection(conn, ":memory:");
    let ctx = Ctx {
        db: &db,
        env: &env,
        clock: &models_rs::SystemClock,
        ids: &models_rs::UlidIds,
    };
    let (mut matched, mut held) = (0, 0);
    for call in fixture["calls"].as_array().unwrap() {
        let platforms: Vec<String> = call["platforms"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_str().unwrap().to_owned())
            .collect();
        let target = match call["target"].as_str() {
            Some("global") => SerializerTarget::Global,
            _ => SerializerTarget::Project,
        };
        let got = match profile_owned_paths(
            &ctx,
            call["selector"].as_str().unwrap(),
            call["root"].as_str().unwrap(),
            &platforms,
            target,
        ) {
            Err(e) if e.starts_with(HELD_PREFIX) => {
                if std::env::var_os("SHOW_HELD").is_some() {
                    eprintln!("HELD {} {platforms:?} {e}", call["selector"]);
                }
                held += 1;
                continue;
            }
            Ok(paths) => json!({ "ok": paths }),
            Err(e) => json!({ "err": e }),
        };
        assert_eq!(got, call["out"], "{call}");
        matched += 1;
    }
    let _ = fs::remove_dir_all(&home);
    assert_eq!((matched, held), (150, 42));
}
