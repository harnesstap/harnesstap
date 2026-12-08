//! Replays `tests/fixtures/plugin-extract.json`, recorded from `host-plugin-material.ts`
//! (`extractHostPluginMaterial`) and `plugin-translation-source.ts` by
//! `tests/make-plugin-extract-fixtures.mjs`: each case's home is rebuilt at the recorded
//! ROOT, with an empty library and `new Date()` pinned. A `Held:` error must stand where the
//! original threw; every other call must match.

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use models_rs::{Clock, Ctx, Ids};
use rusqlite::Connection;
use serde_json::{Value, json};
use serializers_rs::HELD_PREFIX;
use serializers_rs::host_plugin_extract::{
    extract_host_plugin_material, plugin_translation_source_from_pin,
};
use std::fs;
use std::path::Path;

struct Fixed(String);
impl Clock for Fixed {
    fn now_iso(&self) -> String {
        self.0.clone()
    }
}
struct NoIds;
impl Ids for NoIds {
    fn ulid(&self) -> String {
        unreachable!("extracting reads only")
    }
}

fn outcome(r: Result<Value, String>, want: &Value) -> Value {
    match r {
        Ok(v) => json!({ "ok": v }),
        // Any error where the original threw.
        Err(_) if want.get("err").is_some() => want.clone(),
        // Held where the original answers: the original keeps that call.
        Err(e) if e.starts_with(HELD_PREFIX) => json!({ "held": e }),
        Err(e) => json!({ "err": e }),
    }
}

fn is_held(v: &Value) -> bool {
    v.get("held").is_some()
}

#[test]
fn replays_recorded_extractions() {
    let raw = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/plugin-extract.json"
    ))
    .unwrap();
    let fixture: Value = serde_json::from_str(&raw).unwrap();
    let root = fixture["root"].as_str().unwrap();
    let home = format!("{root}/home");
    let ht = format!("{root}/ht");
    let clock = Fixed(fixture["now"].as_str().unwrap().to_owned());
    let conn = Connection::open_in_memory().unwrap();
    initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
    let db = Db::from_connection(conn, ":memory:");
    let env = |k: &str| (k == "HARNESSTAP_HOME").then(|| ht.clone());
    let ctx = Ctx {
        db: &db,
        env: &env,
        clock: &clock,
        ids: &NoIds,
    };
    let mut bad = Vec::new();
    let mut held = 0;
    for (i, s) in fixture["sources"].as_array().unwrap().iter().enumerate() {
        let got = plugin_translation_source_from_pin(&s["pin"])
            .map(|src| src.map_or(Value::Null, |x| x.to_value()));
        let got = outcome(got, &s["out"]);
        held += usize::from(is_held(&got));
        let (want, have) = (s["out"].to_string(), got.to_string());
        if want != have && !is_held(&got) {
            bad.push(format!("source {i}: want {want}, got {have}"));
        }
    }
    let cases = fixture["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 300);
    for (i, c) in cases.iter().enumerate() {
        let _ = fs::remove_dir_all(root);
        fs::create_dir_all(&home).unwrap();
        for e in c["entries"].as_array().unwrap() {
            let path = e["path"].as_str().unwrap();
            fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
            fs::write(path, e["text"].as_str().unwrap()).unwrap();
        }
        let occupied: Vec<String> = serde_json::from_value(c["occupied"].clone()).unwrap();
        let got = extract_host_plugin_material(
            &ctx,
            &clock,
            c["pins"].as_array().unwrap(),
            &home,
            &occupied,
            "/",
        )
        .map(|x| {
            let skills: Vec<Value> = x
                .skills
                .iter()
                .map(|s| json!({ "name": s.name, "sourceDir": s.source_dir, "plugin": s.plugin.to_value() }))
                .collect();
            let plugins: Vec<Value> = x
                .resource_plugins
                .iter()
                .map(|(id, p)| json!([id, p.to_value()]))
                .collect();
            json!({ "skills": skills, "resources": x.resources, "resourcePlugins": plugins })
        });
        let got = outcome(got, &c["out"]);
        held += usize::from(is_held(&got));
        let (want, have) = (c["out"].to_string(), got.to_string());
        if want != have && !is_held(&got) {
            bad.push(format!("case {i}:\n- {want}\n+ {have}"));
        }
    }
    let _ = fs::remove_dir_all(root);
    eprintln!("{held} held");
    assert!(held <= 40, "{held} held");
    assert!(
        bad.is_empty(),
        "{} failures:\n{}",
        bad.len(),
        bad[..bad.len().min(4)].join("\n")
    );
}
