//! `pluginIntegrity` and `lockfileFromResolution` on the real plugin model, recorded by
//! `make-model-lookup-fixtures.ts` against a real database: `ModelLookup` must read
//! the same plugins, resources and origin locators the original did.

use apm_rs::plugin_lookup::ModelLookup;
use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use lockfile_rs::{Lockfile, LockfileExtras, lockfile_from_resolution, plugin_integrity};
use models_rs::{Clock, Ctx, Ids};
use resolve_rs::types::ResolutionResult;
use rusqlite::Connection;
use serde_json::{Map, Value};

struct NoClock;
impl Clock for NoClock {
    fn now_iso(&self) -> String {
        unreachable!("the lookup only reads")
    }
}

struct NoIds;
impl Ids for NoIds {
    fn ulid(&self) -> String {
        unreachable!("the lookup only reads")
    }
}

fn opt(out: &mut Map<String, Value>, key: &str, v: &Option<String>) {
    if let Some(v) = v {
        out.insert(key.into(), v.clone().into());
    }
}

/// The `Lockfile` object as `JSON.stringify` saw it.
fn lock_json(lock: &Lockfile) -> Value {
    assert!(
        lock.mcp_servers.is_none(),
        "the scenarios record no MCP resources"
    );
    let plugins: Vec<Value> = lock
        .plugins
        .iter()
        .map(|e| {
            let mut out = Map::new();
            out.insert("name".into(), e.name.clone().into());
            out.insert("version".into(), e.version.clone().into());
            out.insert("source".into(), e.source.as_str().into());
            out.insert("integrity".into(), e.integrity.clone().into());
            out.insert("depth".into(), emit_rs::js::number_value(e.depth));
            out.insert("path".into(), e.path.clone().into());
            opt(&mut out, "repo_url", &e.repo_url);
            opt(&mut out, "resolved_commit", &e.resolved_commit);
            opt(&mut out, "resolved_ref", &e.resolved_ref);
            opt(&mut out, "constraint", &e.constraint);
            opt(&mut out, "resolved_tag", &e.resolved_tag);
            opt(&mut out, "virtual_path", &e.virtual_path);
            opt(&mut out, "content_hash", &e.content_hash);
            opt(
                &mut out,
                "exec_status",
                &e.exec_status.map(|s| s.as_str().to_owned()),
            );
            opt(&mut out, "declared_license", &e.declared_license);
            Value::Object(out)
        })
        .collect();
    let mut out = Map::new();
    out.insert("root".into(), lock.root.clone().into());
    out.insert("resolved_at".into(), lock.resolved_at.clone().into());
    out.insert(
        "resource_map_hash".into(),
        lock.resource_map_hash.clone().into(),
    );
    out.insert("plugins".into(), plugins.into());
    opt(&mut out, "environment", &lock.environment);
    Value::Object(out)
}

#[test]
fn model_lookup_matches_the_recording() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/model-lookup.json"
    ))
    .unwrap();
    let scenarios: Vec<Value> = serde_json::from_str(&text).unwrap();
    let env = |_: &str| None;
    let (mut integrity, mut locks, mut git) = (0, 0, 0);
    for (i, s) in scenarios.iter().enumerate() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON").unwrap();
        initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
        for statement in s["sql"].as_array().unwrap() {
            conn.execute_batch(statement.as_str().unwrap()).unwrap();
        }
        let db = Db::from_connection(conn, ":memory:");
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &NoClock,
            ids: &NoIds,
        };
        let lookup = ModelLookup { ctx: &ctx };
        for (j, call) in s["calls"].as_array().unwrap().iter().enumerate() {
            let at = format!("scenario {i} call {j}");
            assert!(
                call.get("err").is_none(),
                "{at}: the recording has no errors"
            );
            match call["fn"].as_str().unwrap() {
                "pluginIntegrity" => {
                    let id = call["args"][0].as_str().unwrap();
                    let got = plugin_integrity(&lookup, id).unwrap();
                    assert_eq!(Value::from(got), call["ok"], "{at}: {id}");
                    integrity += 1;
                }
                "lockfileFromResolution" => {
                    let result: ResolutionResult =
                        serde_json::from_value(call["args"][0].clone()).unwrap();
                    let extras = match call["args"].get(1) {
                        Some(v) => serde_json::from_value(v.clone()).unwrap(),
                        None => LockfileExtras::default(),
                    };
                    let now = call["now"].as_str().unwrap();
                    let lock = lockfile_from_resolution(&result, &extras, &lookup, now).unwrap();
                    git += lock.plugins.iter().filter(|p| p.repo_url.is_some()).count();
                    assert_eq!(lock_json(&lock), call["ok"], "{at}");
                    locks += 1;
                }
                other => panic!("{at}: unknown call {other}"),
            }
        }
    }
    assert_eq!((integrity, locks, git), (618, 150, 153));
}
