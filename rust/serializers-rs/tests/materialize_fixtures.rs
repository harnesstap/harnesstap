//! Replays `make-materialize-fixtures.mjs`: each scenario's live tree and library rows rebuilt at
//! the recorded HOME, then the conflict plan, `planMaterialization` (the resolver answering from
//! the recorded list), `materializeFiles` as a dry run and for a cancelled plan, and
//! `planMaterializationAcrossHarnesses`, each compared with what the original returned (errors as
//! `${name}: ${message}`), with the resolver asked about the same paths. Nothing here writes, so
//! the tree must be unchanged at the end of each scenario. A `Held:` error counts apart, at the
//! asserted number.

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use fs_layer_rs::js_bytes::from_base64;
use models_rs::Ctx;
use rusqlite::types::Value as Sql;
use serde_json::{Value, json};
use serializers_rs::HELD_PREFIX;
use serializers_rs::applier::ApplyResult;
use serializers_rs::materialize::{
    ConflictPolicy, MaterializeOptions, Plan, Resolution, file_contents_equivalent_for_drift,
    materialize_files, plan_materialization, plan_materialization_across_harnesses,
    plan_materialization_conflicts,
};
use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn build_tree(ops: &[Value]) {
    for op in ops {
        let path = op[1].as_str().unwrap();
        match op[0].as_str().unwrap() {
            "chmod" => fs::set_permissions(
                path,
                fs::Permissions::from_mode(op[2].as_u64().unwrap() as u32),
            )
            .unwrap(),
            kind => {
                fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
                match kind {
                    "file" => fs::write(path, from_base64(op[2].as_str().unwrap())).unwrap(),
                    "dir" => fs::create_dir_all(path).unwrap(),
                    "link" => std::os::unix::fs::symlink(op[2].as_str().unwrap(), path).unwrap(),
                    other => panic!("op {other}"),
                }
            }
        }
    }
}

/// Every entry under `dir` (links not followed) with its kind, mode and bytes or target.
fn snapshot(dir: &str, out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut names: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    names.sort();
    for path in names {
        let meta = fs::symlink_metadata(&path).unwrap();
        let p = path.to_string_lossy().into_owned();
        if meta.file_type().is_symlink() {
            out.push(format!("{p} -> {:?}", fs::read_link(&path).unwrap()));
        } else if meta.is_dir() {
            out.push(format!("{p}/ {:o}", meta.permissions().mode()));
            snapshot(&p, out);
        } else {
            out.push(format!(
                "{p} {:o} {:?}",
                meta.permissions().mode(),
                fs::read(&path).ok()
            ));
        }
    }
}

fn unlock(root: &str) {
    for p in [format!("{root}/locked"), format!("{root}/unreadable.md")] {
        let _ = fs::set_permissions(p, fs::Permissions::from_mode(0o755));
    }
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
        "resource_materializations",
        "imported_snapshots",
        "imported_snapshot_installs",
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

fn resolution(s: &str) -> Resolution {
    match s {
        "replace" => Resolution::Replace,
        "skip" => Resolution::Skip,
        _ => Resolution::Cancel,
    }
}

fn plan_out(plan: &Plan) -> Value {
    json!({
        "cancelled": plan.cancelled,
        "conflicts": plan.conflicts.iter().map(|c| c.to_value()).collect::<Vec<_>>(),
        "decisions": plan.decisions.iter().map(|(p, d)| json!([p, d.as_str()])).collect::<Vec<_>>(),
    })
}

/// Compares one call: `Ok` with the recorded value, an error with the recorded error, a hold
/// counted apart. Returns whether it was held.
fn check(at: &str, what: &str, got: Result<Value, String>, recorded: &Value) -> bool {
    match got {
        Err(e) if e.starts_with(HELD_PREFIX) => {
            if std::env::var_os("SHOW_HELD").is_some() {
                eprintln!("HELD {at} {what}: {e}");
            }
            true
        }
        Err(e) => {
            assert_eq!(
                Some(e.as_str()),
                recorded["error"].as_str(),
                "{at}: {what} error"
            );
            false
        }
        Ok(v) => {
            assert_eq!(v, recorded["ok"], "{at}: {what}");
            false
        }
    }
}

#[test]
fn materialization_plan_matches_the_recording() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/materialize.json"
    ))
    .unwrap();
    let fixture: Value = serde_json::from_str(&text).unwrap();
    let home = fixture["home"].as_str().unwrap();
    let outside = fixture["outside"].as_str().unwrap();
    let db_home = format!("{home}/.harnesstap");
    let env_home = home.to_owned();
    let env_db = db_home.clone();
    let env = move |name: &str| match name {
        "HOME" => Some(env_home.clone()),
        "HARNESSTAP_HOME" => Some(env_db.clone()),
        _ => None,
    };
    let (mut calls, mut errors, mut held, mut cancelled_runs) = (0, 0, 0, 0);
    for s in fixture["scenarios"].as_array().unwrap() {
        let at = s["name"].as_str().unwrap();
        let root = s["root"].as_str().unwrap();
        unlock(home);
        unlock(&format!("{home}/proj"));
        let _ = fs::remove_dir_all(home);
        let _ = fs::remove_dir_all(outside);
        fs::create_dir_all(&db_home).unwrap();
        fs::create_dir_all(outside).unwrap();
        fs::write(format!("{outside}/file.md"), "Hello\n").unwrap();
        fs::create_dir_all(root).unwrap();
        build_tree(s["tree"].as_array().unwrap());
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
        let mut before = Vec::new();
        snapshot(home, &mut before);

        let o = &s["options"];
        let policy = o["policy"].as_str().map(|p| match p {
            "prompt" => ConflictPolicy::Prompt,
            "replace" => ConflictPolicy::Replace,
            "skip" => ConflictPolicy::Skip,
            _ => ConflictPolicy::Cancel,
        });
        let answers: Option<Vec<Resolution>> = o["answers"]
            .as_array()
            .map(|a| a.iter().map(|x| resolution(x.as_str().unwrap())).collect());
        let current = o["currentSnapshotId"].as_str();
        let replace_owned: Vec<String> = o["replaceOwnedSnapshotIds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap().to_owned())
            .collect();
        let asked: RefCell<Vec<Vec<String>>> = RefCell::new(Vec::new());
        // One resolver per call, as the recorder made one per call.
        let run = |f: &mut dyn FnMut(&mut MaterializeOptions) -> Result<Value, String>| {
            asked.borrow_mut().push(Vec::new());
            let mut i = 0;
            let mut resolver = |c: &serializers_rs::materialize::Conflict| {
                asked.borrow_mut().last_mut().unwrap().push(c.path.clone());
                let a = answers.as_ref().unwrap();
                let d = a[i % a.len()];
                i += 1;
                d
            };
            let mut options = MaterializeOptions {
                conflict_policy: policy,
                conflict_resolver: answers
                    .as_ref()
                    .map(|_| &mut resolver as &mut dyn FnMut(&_) -> Resolution),
                current_snapshot_id: current,
                replace_owned_snapshot_ids: &replace_owned,
                dry_run: false,
            };
            f(&mut options)
        };
        let files = s["files"].as_array().unwrap();

        let got = plan_materialization_conflicts(&ctx, files, root)
            .map(|c| Value::Array(c.iter().map(|c| c.to_value()).collect()));
        held += usize::from(check(at, "conflicts", got, &s["conflicts"]));
        let mut plan = None;
        let got = run(&mut |options| {
            let p = plan_materialization(&ctx, files, root, options)?;
            let out = plan_out(&p);
            plan = Some(p);
            Ok(out)
        });
        held += usize::from(check(at, "plan", got, &s["plan"]));
        let got = run(&mut |options| {
            options.dry_run = true;
            materialize_files(&ctx, files, root, options, None).map(|r| r.to_value())
        });
        held += usize::from(check(at, "dry run", got, &s["dry"]));
        if let Some(recorded) = s["cancelled"].as_object() {
            let plan = plan.clone().unwrap();
            let got = run(&mut |options| {
                materialize_files(&ctx, files, root, options, Some(plan.clone()))
                    .map(|r| r.to_value())
            });
            held += usize::from(check(at, "cancelled with plan", got, &recorded["withPlan"]));
            let got = run(&mut |options| {
                materialize_files(&ctx, files, root, options, None).map(|r| r.to_value())
            });
            held += usize::from(check(at, "cancelled", got, &recorded["fresh"]));
            cancelled_runs += 1;
        } else {
            assert!(
                plan.as_ref().is_none_or(|p| !p.cancelled),
                "{at}: cancelled here, not in the recording"
            );
        }
        let results: Vec<ApplyResult> = s["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| ApplyResult {
                platform_id: r["platformId"].as_str().unwrap().to_owned(),
                files: r["files"].as_array().unwrap().clone(),
                surface_warnings: Vec::new(),
            })
            .collect();
        let got = run(&mut |options| {
            plan_materialization_across_harnesses(&ctx, &results, root, options)
                .map(|p| plan_out(&p))
        });
        held += usize::from(check(at, "across harnesses", got, &s["across"]));
        assert_eq!(
            serde_json::to_value(asked.into_inner()).unwrap(),
            s["asked"],
            "{at}: resolver calls"
        );
        for k in ["conflicts", "plan", "dry", "across"] {
            calls += 1;
            errors += usize::from(s[k].get("error").is_some());
        }
        let mut after = Vec::new();
        snapshot(home, &mut after);
        assert_eq!(before, after, "{at}: the tree changed");
    }
    unlock(home);
    unlock(&format!("{home}/proj"));
    let _ = fs::remove_dir_all(home);
    let _ = fs::remove_dir_all(outside);
    eprintln!(
        "{calls} calls ({errors} recorded errors), {cancelled_runs} cancelled runs, {held} held"
    );
    assert_eq!(
        (calls, errors, cancelled_runs, held),
        (1600, 212, 127, 0),
        "counts"
    );
}

#[test]
fn file_contents_drift_matches_the_recording() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/materialize.json"
    ))
    .unwrap();
    let fixture: Value = serde_json::from_str(&text).unwrap();
    let mut held = 0;
    for u in fixture["units"].as_array().unwrap() {
        let (path, current, expected) = (
            u[0].as_str().unwrap(),
            u[1].as_str().unwrap(),
            u[2].as_str().unwrap(),
        );
        let got = Ok(Value::Bool(file_contents_equivalent_for_drift(
            path, current, expected,
        )));
        held += usize::from(check("unit", &format!("{u}"), got, &u[3]));
    }
    eprintln!("{held} held");
    assert_eq!(held, 0, "held");
}

/// A plan with nothing to cancel would write: held, and nothing is written.
#[test]
fn a_real_write_is_held() {
    let root = std::env::temp_dir().join(format!("ht-materialize-held-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let root = root.to_string_lossy().into_owned();
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
    let db = Db::from_connection(conn, ":memory:");
    let env = |_: &str| None;
    let ctx = Ctx {
        db: &db,
        env: &env,
        clock: &models_rs::SystemClock,
        ids: &models_rs::UlidIds,
    };
    let files = [json!({ "path": "AGENTS.md", "content": "x\n" })];
    let got = materialize_files(
        &ctx,
        &files,
        &root,
        &mut MaterializeOptions::default(),
        None,
    );
    assert_eq!(
        got.unwrap_err(),
        format!("{HELD_PREFIX}materializeFiles would write files; the writes are not ported yet")
    );
    assert!(!Path::new(&root).join("AGENTS.md").exists());
    let _ = fs::remove_dir_all(&root);
}
