//! Replays the calls `make-scanner-fixtures.mjs` recorded against the original's `scanner.ts`
//! (with `scanner-ignore.ts`, `scan-dedup.ts` and `dropPluginTranslatedResources`) over trees
//! rebuilt at the same root, with the recorded `plugin_pin_materializations` rows in a database.
//! Results compare as `JSON.stringify` prints them, errors as `${name}: ${message}`, and the
//! `console.warn` lines `scanHomeDefaults` prints compare too. A held call (the port refuses
//! what it cannot match) counts apart and must stay at the asserted number.

mod macos;

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use macos::on_this_system;
use models_rs::{Ctx, SystemClock, UlidIds};
use rusqlite::Connection;
use serde_json::Value;
use serializers_rs::HELD_PREFIX;
use serializers_rs::scanner::{
    ScanResult, detect_home_platforms, drop_harness_skills_duplicating_plugin_source,
    has_plugin_source_layout, has_shared_project_instruction_files,
    has_shared_project_resource_files, is_plugin_source_path, load_scan_ignore, scan_home_defaults,
    scan_project,
};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

fn build_tree(root: &str, ops: &[Value]) {
    let _ = fs::remove_dir_all(root);
    fs::create_dir_all(root).unwrap();
    for op in ops {
        let path = format!("{root}/{}", op[1].as_str().unwrap());
        let parent = || fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
        match op[0].as_str().unwrap() {
            "dir" => fs::create_dir_all(&path).unwrap(),
            "file" => {
                parent();
                fs::write(&path, op[2].as_str().unwrap()).unwrap();
            }
            "link" => {
                parent();
                symlink(op[2].as_str().unwrap(), &path).unwrap();
            }
            "chmod" => fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap(),
            other => panic!("unknown op {other}"),
        }
    }
}

/// Make what `chmod` locked removable again.
fn restore(root: &str, ops: &[Value]) {
    for op in ops.iter().filter(|op| op[0] == "chmod") {
        let path = format!("{root}/{}", op[1].as_str().unwrap());
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn seed_pins(db: &Db, root: &str, rows: &[Value]) {
    db.exec("DELETE FROM plugin_pin_materializations").unwrap();
    for (i, row) in rows.iter().enumerate() {
        let s = |k: usize| row[k].as_str().unwrap();
        db.run(
            "INSERT OR IGNORE INTO plugin_pin_materializations (id, scope, root_path, relative_path, origin_ref, resource_type, resource_name, plugin_pin_resource_id, created_at, updated_at)
             VALUES (?1, 'project', ?2, ?3, 'p@m', ?4, ?5, NULL, 'x', 'x')",
            [format!("pin{i}").as_str(), root, s(0), s(1), s(2)],
        )
        .unwrap();
    }
}

fn to_value<T: serde::Serialize>(v: T) -> Value {
    serde_json::to_value(v).unwrap()
}

fn scan_results(v: &Value) -> Vec<ScanResult> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|r| ScanResult {
            platform_id: r["platformId"].as_str().unwrap().to_owned(),
            resources: r["resources"].as_array().unwrap().clone(),
        })
        .collect()
}

/// The call's result and the warnings it printed.
fn call(ctx: &Ctx, root: &str, f: &str, a: &[Value]) -> (Result<Value, String>, Vec<String>) {
    let filter = a.first().and_then(Value::as_str);
    let mut warns = Vec::new();
    let result = match f {
        "detectHomePlatforms" => detect_home_platforms(root).map(to_value),
        "scanProject" => scan_project(ctx, root, filter).map(to_value),
        "scanHomeDefaults" => scan_home_defaults(ctx, filter, root).map(|(r, w)| {
            warns = w;
            to_value(r)
        }),
        "hasSharedProjectInstructionFiles" => {
            has_shared_project_instruction_files(root).map(Value::from)
        }
        "hasPluginSourceLayout" => Ok(Value::from(has_plugin_source_layout(root))),
        "hasSharedProjectResourceFiles" => has_shared_project_resource_files(root).map(Value::from),
        "isPluginSourcePath" => {
            let rel = a[0].as_str().unwrap();
            let path = if rel.is_empty() {
                root.to_owned()
            } else {
                format!("{root}/{rel}")
            };
            Ok(Value::from(is_plugin_source_path(&path)))
        }
        "ignores" => load_scan_ignore(root).map(|ignore| {
            a[0].as_array()
                .unwrap()
                .iter()
                .map(|s| Value::from(ignore.ignores(s.as_str().unwrap())))
                .collect()
        }),
        other => panic!("unknown call {other}"),
    };
    (result, warns)
}

#[test]
fn replays_the_recorded_scanner_calls() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/scanner.json"
    ))
    .unwrap();
    let fixture = on_this_system(serde_json::from_str(&text).unwrap(), "scanner");
    let root = fixture["root"].as_str().unwrap();
    let conn = Connection::open_in_memory().unwrap();
    initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
    let db = Db::from_connection(conn, ":memory:");
    let env = |_: &str| None;
    let ctx = Ctx {
        db: &db,
        env: &env,
        clock: &SystemClock,
        ids: &UlidIds,
    };
    let (mut checked, mut held, mut warned, mut pinned, mut failures) = (0, 0, 0, 0, Vec::new());
    for (n, scenario) in fixture["scenarios"].as_array().unwrap().iter().enumerate() {
        let tree = scenario["tree"].as_array().unwrap();
        build_tree(root, tree);
        let pins = scenario["pins"].as_array().unwrap();
        pinned += usize::from(!pins.is_empty());
        seed_pins(&db, root, pins);
        for c in scenario["calls"].as_array().unwrap() {
            let f = c["fn"].as_str().unwrap();
            let (got, warns) = call(&ctx, root, f, c["args"].as_array().unwrap());
            checked += 1;
            if let Err(e) = &got
                && e.starts_with(HELD_PREFIX)
            {
                // the serializers hold YAML their parser may read where the original's fails
                assert!(e.contains("unsupported YAML"), "{e}");
                held += 1;
                continue;
            }
            let want = match c.get("error") {
                Some(e) => Err(e.as_str().unwrap().to_owned()),
                None => Ok(emit_rs::json::stringify(&c["result"], "")),
            };
            let want_warns: Vec<String> = c
                .get("warns")
                .map(|w| serde_json::from_value(w.clone()).unwrap())
                .unwrap_or_default();
            warned += usize::from(!want_warns.is_empty());
            let got = (got.map(|v| emit_rs::json::stringify(&v, "")), warns);
            let want = (want, want_warns);
            if got != want && failures.len() < 8 {
                failures.push(format!(
                    "scenario {n} {f} {}\n  want {want:?}\n  got  {got:?}",
                    c["args"]
                ));
            }
        }
        restore(root, tree);
    }
    let _ = fs::remove_dir_all(root);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert_eq!(checked, 3960);
    assert_eq!(held, 29, "held calls");
    assert_eq!(warned, 21, "calls that warned");
    assert!(pinned > 50, "{pinned} scenarios with pin rows");
}

#[test]
fn replays_the_recorded_dedup_cases() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/scanner.json"
    ))
    .unwrap();
    let fixture = on_this_system(serde_json::from_str(&text).unwrap(), "scanner");
    let cases = fixture["dedup"].as_array().unwrap();
    let mut dropped = 0;
    for (n, c) in cases.iter().enumerate() {
        let harness = scan_results(&c["harness"]);
        let before: usize = harness.iter().map(|r| r.resources.len()).sum();
        let got =
            drop_harness_skills_duplicating_plugin_source(harness, c["plugin"].as_array().unwrap())
                .map(|r| emit_rs::json::stringify(&to_value(&r), ""));
        let after = got
            .as_ref()
            .map(|s| serde_json::from_str::<Value>(s).unwrap())
            .map(|v| {
                scan_results(&v)
                    .iter()
                    .map(|r| r.resources.len())
                    .sum::<usize>()
            });
        dropped += usize::from(after.is_ok_and(|a| a < before));
        let want = match c.get("error") {
            Some(e) => Err(e.as_str().unwrap().to_owned()),
            None => Ok(emit_rs::json::stringify(&c["result"], "")),
        };
        assert_eq!(got, want, "dedup case {n}");
    }
    assert_eq!(cases.len(), 300);
    assert!(dropped > 30, "{dropped} cases dropped a skill");
}
