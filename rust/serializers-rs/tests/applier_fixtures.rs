//! Replays `make-applier-fixtures.mjs`: each scenario's live tree, settings and library rows
//! rebuilt at the recorded HOME, then `generate_files` with the recorded resources, harnesses and
//! options, compared with what the original's `generateFiles` returned (results exactly, errors
//! as `${name}: ${message}`). A `Held:` error counts apart, at the asserted number.

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use models_rs::Ctx;
use rusqlite::types::Value as Sql;
use serde_json::Value;
use serializers_rs::HELD_PREFIX;
use serializers_rs::applier::{ApplyResult, GenerateFilesOptions, generate_files};
use serializers_rs::base::SerializerTarget;
use serializers_rs::shared_emit_paths::{
    merge_shared_instruction_emits, normalize_skill_dir, parse_skill_emit_path,
    pin_skill_emits_to_existing_live_paths, shared_skill_dir_rank, skill_consume_dirs,
};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

fn build_tree(root: &str, ops: &[Value]) {
    for op in ops {
        let path = format!("{root}/{}", op[1].as_str().unwrap());
        fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
        match op[0].as_str().unwrap() {
            "file" => fs::write(&path, op[2].as_str().unwrap()).unwrap(),
            "bytes" => {
                let bytes: Vec<u8> = op[2]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|b| b.as_u64().unwrap() as u8)
                    .collect();
                fs::write(&path, bytes).unwrap();
            }
            "link" => std::os::unix::fs::symlink(op[2].as_str().unwrap(), &path).unwrap(),
            other => panic!("op {other}"),
        }
    }
}

fn results_in(v: &Value) -> Vec<ApplyResult> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|r| ApplyResult {
            platform_id: r["platformId"].as_str().unwrap().to_owned(),
            files: r["files"].as_array().unwrap().clone(),
            surface_warnings: Vec::new(),
        })
        .collect()
}

fn results_out(results: Vec<ApplyResult>) -> Value {
    Value::Array(results.iter().map(ApplyResult::to_value).collect())
}

fn target(name: Option<&str>) -> SerializerTarget {
    if name == Some("global") {
        SerializerTarget::Global
    } else {
        SerializerTarget::Project
    }
}

fn placements(pairs: &Value) -> Option<HashMap<String, Vec<String>>> {
    pairs.as_array().map(|pairs| {
        pairs
            .iter()
            .map(|p| {
                (
                    p[0].as_str().unwrap().to_owned(),
                    p[1].as_array()
                        .unwrap()
                        .iter()
                        .map(|d| d.as_str().unwrap().to_owned())
                        .collect(),
                )
            })
            .collect()
    })
}

fn sql(v: &Value) -> Sql {
    match v {
        Value::Null => Sql::Null,
        Value::Bool(b) => Sql::Integer(i64::from(*b)),
        Value::Number(n) => n
            .as_i64()
            .map_or_else(|| Sql::Real(n.as_f64().unwrap()), Sql::Integer),
        Value::String(s) => Sql::Text(s.clone()),
        other => panic!("column value {other}"),
    }
}

fn seed(db: &Db, rows: &Value) {
    for table in [
        "resources",
        "plugins",
        "plugin_resources",
        "resource_materializations",
        "preexisting_paths",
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
            let values: Vec<Sql> = row.values().map(sql).collect();
            db.conn
                .execute(
                    &format!(
                        "INSERT INTO \"{table}\" ({}) VALUES ({marks})",
                        columns.join(", ")
                    ),
                    rusqlite::params_from_iter(values),
                )
                .unwrap();
        }
    }
}

#[test]
fn generate_files_matches_the_recording() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/applier.json"
    ))
    .unwrap();
    let fixture: Value = serde_json::from_str(&text).unwrap();
    let home = fixture["home"].as_str().unwrap();
    let outside = fixture["outside"].as_str().unwrap();
    let src = fixture["src"].as_str().unwrap();
    let db_home = format!("{home}/.harnesstap");
    // The serializers read `~/.claude.json` and other home files through the process HOME.
    unsafe { std::env::set_var("HOME", home) };
    let env_home = home.to_owned();
    let env_db = db_home.clone();
    let env = move |name: &str| match name {
        "HOME" => Some(env_home.clone()),
        "HARNESSTAP_HOME" => Some(env_db.clone()),
        _ => None,
    };
    let (mut matched, mut errors, mut held, mut files, mut pins) = (0, 0, 0, 0, 0);
    for s in fixture["scenarios"].as_array().unwrap() {
        let at = s["name"].as_str().unwrap();
        let _ = fs::remove_dir_all(home);
        let _ = fs::remove_dir_all(outside);
        let _ = fs::remove_dir_all(src);
        fs::create_dir_all(src).unwrap();
        build_tree(src, s["srcTree"].as_array().unwrap());
        fs::create_dir_all(outside).unwrap();
        fs::write(format!("{outside}/SKILL.md"), "outside\n").unwrap();
        fs::create_dir_all(format!("{home}/proj")).unwrap();
        fs::create_dir_all(&db_home).unwrap();
        let root = s["root"].as_str().unwrap();
        build_tree(root, s["tree"].as_array().unwrap());
        if !s["settings"].is_null() {
            fs::write(format!("{db_home}/config.json"), s["settings"].to_string()).unwrap();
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

        let o = &s["options"];
        let str_opt = |k: &str| o.get(k).and_then(Value::as_str);
        let bool_opt = |k: &str| o.get(k).and_then(Value::as_bool);
        let recorded_placements = o.get("previousManagedPlacements").and_then(placements);
        let options = GenerateFilesOptions {
            target: Some(if str_opt("target") == Some("global") {
                SerializerTarget::Global
            } else {
                SerializerTarget::Project
            }),
            claude_config: o.get("claudeConfig"),
            resolved_environment: o.get("resolvedEnvironment"),
            skill_cursor_mode: str_opt("skillCursorMode"),
            skill_source_root: str_opt("skillSourceRoot"),
            merge_live_skill_markdown: bool_opt("mergeLiveSkillMarkdown"),
            previous_managed_placements: recorded_placements.as_ref(),
            pin_skill_emits: bool_opt("pinSkillEmits"),
            replaces_harnesstap_registrations: bool_opt("replacesHarnessTapRegistrations"),
            // Turns on the ported installed-package lookup for MCP servers.
            cwd: Some(env!("CARGO_MANIFEST_DIR")),
        };
        let platforms: Vec<String> = s["platforms"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_str().unwrap().to_owned())
            .collect();
        let resources = s["resources"].as_array().unwrap();
        match generate_files(&ctx, resources, &platforms, root, &options) {
            Err(e) if e.starts_with(HELD_PREFIX) => {
                if std::env::var_os("SHOW_HELD").is_some() {
                    eprintln!("HELD {}", e);
                }
                held += 1;
            }
            Err(e) => {
                assert_eq!(Some(e.as_str()), s["result"]["err"].as_str(), "{at}: error");
                errors += 1;
            }
            Ok(results) => {
                let got: Vec<Value> = results.iter().map(|r| r.to_value()).collect();
                assert_eq!(Value::Array(got), s["result"]["ok"], "{at}: results");
                files += results.iter().map(|r| r.files.len()).sum::<usize>();
                matched += 1;
            }
        }
        let pin = &s["pin"];
        let previous = placements(&pin["previous"]);
        let got = pin_skill_emits_to_existing_live_paths(
            &ctx,
            root,
            results_in(&pin["results"]),
            &platforms,
            target(s["target"].as_str()),
            previous.as_ref(),
        );
        assert_eq!(
            results_out(got),
            pin["out"]["ok"],
            "{at}: pinSkillEmitsToExistingLivePaths"
        );
        pins += 1;
    }
    let _ = fs::remove_dir_all(home);
    let _ = fs::remove_dir_all(outside);
    let _ = fs::remove_dir_all(src);
    eprintln!(
        "{matched} matched ({files} files), {errors} errors matched, {held} held, {pins} pins"
    );
    assert_eq!(pins, 363);
    assert_eq!((matched, errors, held), (295, 48, 20), "counts");
}

#[test]
fn shared_emit_helpers_match_the_recording() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/applier.json"
    ))
    .unwrap();
    let fixture: Value = serde_json::from_str(&text).unwrap();
    let units = &fixture["units"];
    for c in units["consume"].as_array().unwrap() {
        let got = skill_consume_dirs(c[0].as_str().unwrap(), target(c[1].as_str()));
        assert_eq!(
            serde_json::to_value(got).unwrap(),
            c[2],
            "skillConsumeDirs {c}"
        );
    }
    for c in units["rank"].as_array().unwrap() {
        assert_eq!(
            Value::from(shared_skill_dir_rank(c[0].as_str().unwrap())),
            c[1],
            "rank {c}"
        );
    }
    for c in units["normalize"].as_array().unwrap() {
        assert_eq!(
            serde_json::to_value(normalize_skill_dir(c[0].as_str())).unwrap(),
            c[1],
            "normalize {c}"
        );
    }
    for c in units["parse"].as_array().unwrap() {
        let got = parse_skill_emit_path(c[0].as_str().unwrap()).map(
            |p| serde_json::json!({ "skillsDir": p.skills_dir, "name": p.name, "rest": p.rest }),
        );
        assert_eq!(serde_json::to_value(got).unwrap(), c[1], "parse {c}");
    }
    let merges = units["merge"].as_array().unwrap();
    for c in merges {
        let got = merge_shared_instruction_emits(results_in(&c[0])).unwrap();
        assert_eq!(results_out(got), c[1], "merge {}", c[0]);
    }
    assert_eq!(merges.len(), 300);
}
