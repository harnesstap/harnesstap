//! Replays tests/fixtures/apply-resolve.json, recorded under Node on Linux
//! (tests/make-apply-resolve-fixtures.mjs): the apply roots, resolution and plugin pins over random
//! libraries, the harness targets over project trees, the conflict policy and the install scope.

use std::collections::HashMap;

use cli_rs::apply_resolve::{
    ApplyError, PluginConstraintPin, RootSelectors, collect_plugin_pins_for_prepare,
    prepare_plugin_pins_for_apply, resolve_apply_conflict_policy, resolve_apply_harness_targets,
    resolve_apply_plugins, resolve_apply_root_selectors, resolve_plugin_install_scope,
};
use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use models_rs::{Ctx, SystemClock, UlidIds};
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/apply-resolve.json")).expect("fixture")
}

/// Whole floats as integers, as `JSON.stringify` writes them.
fn ints(v: Value) -> Value {
    match v {
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() && f.fract() == 0.0 && f.abs() < 9e15 => json!(f as i64),
            _ => Value::Number(n),
        },
        Value::Array(a) => Value::Array(a.into_iter().map(ints).collect()),
        Value::Object(m) => Value::Object(m.into_iter().map(|(k, v)| (k, ints(v))).collect()),
        other => other,
    }
}

fn db(sql: &str) -> Db {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
    // The dump lists tables by name, not in foreign key order.
    conn.execute_batch(&format!(
        "PRAGMA foreign_keys = OFF;\n{sql}\nPRAGMA foreign_keys = ON;"
    ))
    .unwrap();
    Db::from_connection(conn, ":memory:")
}

fn with_ctx<T>(db: &Db, home: &str, f: impl FnOnce(&Ctx) -> T) -> T {
    let harnesstap = format!("{home}/.harnesstap");
    let env = move |name: &str| match name {
        "HOME" => Some(home.to_owned()),
        "HARNESSTAP_HOME" => Some(harnesstap.clone()),
        _ => None,
    };
    f(&Ctx {
        db,
        env: &env,
        clock: &SystemClock,
        ids: &UlidIds,
    })
}

fn thrown(e: &ApplyError) -> Option<Value> {
    match e {
        ApplyError::Thrown {
            name,
            message,
            hints,
        } => Some(json!({ "name": name, "message": message, "hints": hints })),
        ApplyError::Held(_) => None,
    }
}

fn error_of(v: &Value) -> Value {
    json!({ "name": v["name"], "message": v["message"], "hints": v["hints"] })
}

fn pins_of(v: &Value) -> Vec<PluginConstraintPin> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|p| PluginConstraintPin {
            reference: p["ref"].as_str().unwrap().to_owned(),
            version_constraint: p["version_constraint"].as_str().unwrap().to_owned(),
        })
        .collect()
}

/// The synthesized root of several selectors has a fresh id and name (a timestamp and random
/// letters) on each side.
fn without_ephemeral_root(mut v: Value) -> Value {
    if v["resolution"]["root"]["ephemeral"] == json!(true) {
        let id = v["resolution"]["root"]["pluginId"]
            .as_str()
            .unwrap()
            .to_owned();
        v = serde_json::from_str(&v.to_string().replace(&id, "<root>")).unwrap();
    }
    let name = regex::Regex::new(r"__ht_ephemeral_root__[0-9]+_[a-z0-9]+").unwrap();
    serde_json::from_str(&name.replace_all(&v.to_string(), "<root name>")).unwrap()
}

#[derive(Default, Debug, PartialEq)]
struct Counts {
    roots: usize,
    roots_error: usize,
    roots_held: usize,
    plugins: usize,
    plugins_error: usize,
    as_written: usize,
    pins: usize,
    bare: usize,
    prepare: usize,
}

/// Resolution, then the pins and their validation, as the recorder ran them in one `try`.
fn applied(ctx: &Ctx, sql: &str, roots: RootSelectors, call: &Value, counts: &mut Counts) {
    let locked: Option<HashMap<String, String>> = call.get("locked").map(|l| {
        l.as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
            .collect()
    });
    let run = || -> Result<Value, ApplyError> {
        let plugins = resolve_apply_plugins(ctx, roots, locked.as_ref())?;
        let mut out = json!({ "plugins": without_ephemeral_root(ints(serde_json::to_value(&plugins).unwrap())) });
        let pins = collect_plugin_pins_for_prepare(ctx, &plugins.configured_plugin_ids)?;
        out["pins"] = serde_json::to_value(&pins).unwrap();
        out["issues"] =
            serde_json::to_value(prepare_plugin_pins_for_apply(ctx, &pins, None, true)?).unwrap();
        if pins.is_empty() && plugins.claude.is_none() {
            out["bareIssues"] =
                serde_json::to_value(prepare_plugin_pins_for_apply(ctx, &pins, None, false)?)
                    .unwrap();
        }
        Ok(out)
    };
    // A version that is no semver is asked for as written, where the original refuses it (ADR-033).
    let refused = call["pluginsError"]["message"]
        .as_str()
        .and_then(|m| m.strip_prefix("Invalid version constraint: "));
    let result = run();
    if refused.is_some_and(|v| sql.contains(&format!("'{v}'"))) {
        let same = matches!(&result, Err(e) if thrown(e).is_some_and(|got| {
            without_ephemeral_root(got) == without_ephemeral_root(error_of(&call["pluginsError"]))
        }));
        if !same {
            counts.as_written += 1;
            return;
        }
    }
    match result {
        Ok(got) => {
            let names = &call["names"];
            assert!(
                call.get("pluginsError").is_none(),
                "{names}: the original failed: {}",
                call["pluginsError"]
            );
            assert_eq!(
                got["plugins"],
                without_ephemeral_root(call["plugins"].clone()),
                "{names}"
            );
            assert_eq!(got["pins"], call["pins"], "{names}");
            assert_eq!(got["issues"], call["issues"], "{names}");
            assert_eq!(got.get("bareIssues"), call.get("bareIssues"), "{names}");
            counts.plugins += 1;
            counts.pins += usize::from(!call["pins"].as_array().unwrap().is_empty());
            counts.bare += usize::from(call.get("bareIssues").is_some());
        }
        Err(e) => {
            let got = thrown(&e).unwrap_or_else(|| panic!("{}: held: {e:?}", call["names"]));
            assert_eq!(
                without_ephemeral_root(got),
                without_ephemeral_root(error_of(&call["pluginsError"])),
                "{}",
                call["names"]
            );
            counts.plugins_error += 1;
        }
    }
}

#[test]
fn apply_resolution_matches_the_original() {
    let fixture = fixture();
    let home = fixture["home"].as_str().unwrap();
    let mut counts = Counts::default();
    for scenario in fixture["scenarios"].as_array().unwrap() {
        let sql = scenario["sql"].as_str().unwrap();
        for call in scenario["calls"].as_array().unwrap() {
            let names: Vec<String> = serde_json::from_value(call["names"].clone()).unwrap();
            let db = db(sql);
            with_ctx(&db, home, |ctx| {
                match resolve_apply_root_selectors(ctx, &names, false, None, None) {
                    Ok(roots) => {
                        assert_eq!(
                            serde_json::to_value(&roots).unwrap(),
                            call["roots"],
                            "{names:?}"
                        );
                        counts.roots += 1;
                        applied(ctx, sql, roots, call, &mut counts);
                    }
                    Err(ApplyError::Held(_)) => {
                        // Held only where the original failed (the network is refused here).
                        assert!(
                            call.get("rootsError").is_some(),
                            "{names:?}: held, the original resolved"
                        );
                        counts.roots_held += 1;
                    }
                    Err(e) => {
                        assert_eq!(thrown(&e), Some(error_of(&call["rootsError"])), "{names:?}");
                        counts.roots_error += 1;
                    }
                }
            });
        }
        let prepare = &scenario["prepare"];
        let db = db(sql);
        with_ctx(&db, home, |ctx| {
            let ids: Vec<String> = serde_json::from_value(prepare["ids"].clone()).unwrap();
            let pins = collect_plugin_pins_for_prepare(ctx, &ids).unwrap();
            assert_eq!(serde_json::to_value(&pins).unwrap(), prepare["pins"]);
            match prepare_plugin_pins_for_apply(ctx, &pins_of(&prepare["pins"]), None, true) {
                Ok(issues) => {
                    // The original finds a version that is no semver different from itself (ADR-033).
                    let mut want = prepare["issues"].clone();
                    want.as_array_mut()
                        .unwrap()
                        .retain(|i| i["constraint"] != i["installed"]);
                    assert_eq!(serde_json::to_value(issues).unwrap(), want);
                }
                Err(e) => assert_eq!(thrown(&e), Some(error_of(&prepare["error"]))),
            }
            counts.prepare += 1;
        });
    }
    assert_eq!(
        counts,
        Counts {
            roots: 1328,
            roots_error: 164,
            roots_held: 490,
            plugins: 390,
            plugins_error: 853,
            as_written: 85,
            pins: 13,
            bare: 231,
            prepare: 80,
        }
    );
}

#[test]
fn preparing_pins_that_would_sync_is_held() {
    let db = db("");
    with_ctx(&db, "/tmp/ht-apply-resolve-held", |ctx| {
        let pin = PluginConstraintPin {
            reference: "tool@mk".into(),
            version_constraint: "^1".into(),
        };
        let held = |r: Result<_, ApplyError>| matches!(r, Err(ApplyError::Held(m)) if m.starts_with("Held:"));
        assert!(held(prepare_plugin_pins_for_apply(
            ctx,
            std::slice::from_ref(&pin),
            None,
            false
        )));
        assert!(held(prepare_plugin_pins_for_apply(
            ctx,
            &[],
            Some(&json!({})),
            false
        )));
        assert!(prepare_plugin_pins_for_apply(ctx, &[pin], Some(&json!({})), true).is_ok());
    });
}

#[test]
fn harness_targets_match_the_original() {
    let fixture = fixture();
    let home = fixture["home"].as_str().unwrap();
    let proj = fixture["proj"].as_str().unwrap();
    let (mut matched, mut errors, mut held) = (0, 0, 0);
    for call in fixture["targets"].as_array().unwrap() {
        let tree = call["tree"].as_str().unwrap();
        let root = format!("{proj}/{tree}");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for (path, content) in fixture["trees"][tree].as_object().unwrap() {
            let full = format!("{root}/{path}");
            std::fs::create_dir_all(std::path::Path::new(&full).parent().unwrap()).unwrap();
            std::fs::write(&full, content.as_str().unwrap()).unwrap();
        }
        let db = db(&match call["pref"].as_array() {
            Some(_) => format!(
                "INSERT INTO harness_preferences (scope, registered_harnesses, updated_at) VALUES ('default', '{}', '2026-01-01T00:00:00.000Z');",
                call["pref"]
            ),
            None => String::new(),
        });
        let flags = &call["flags"];
        let got = with_ctx(&db, home, |ctx| {
            resolve_apply_harness_targets(
                ctx,
                "/",
                &root,
                flags["target"].as_str(),
                flags["all"] == json!(true),
                flags["harness"].as_str(),
            )
        });
        match got {
            Ok((harnesses, warnings)) => {
                assert_eq!(json!(harnesses), call["harnesses"], "{call}");
                assert_eq!(json!(warnings), call["warnings"], "{call}");
                matched += 1;
            }
            Err(ApplyError::Held(_)) => {
                assert!(call.get("error").is_some(), "{call}");
                held += 1;
            }
            Err(e) => {
                assert_eq!(thrown(&e), Some(error_of(&call["error"])), "{call}");
                errors += 1;
            }
        }
    }
    let _ = std::fs::remove_dir_all(proj);
    // Held: the project manifest whose YAML the port's parser words differently (55).
    assert_eq!((matched, errors, held), (256, 239, 55));
}

#[test]
fn conflict_policy_and_install_scope_match_the_original() {
    let fixture = fixture();
    for call in fixture["conflict"].as_array().unwrap() {
        let ci = call["ci"].as_str().map(str::to_owned);
        let ni = call["ni"].as_str().map(str::to_owned);
        let env = |name: &str| match name {
            "CI" => ci.clone(),
            "HARNESSTAP_NO_INTERACTIVE" => ni.clone(),
            _ => None,
        };
        let got = resolve_apply_conflict_policy(
            call["onConflict"].as_str(),
            call["noInteractive"] == json!(true),
            &env,
            call["stdin"] == json!(true),
            call["stdout"] == json!(true),
        );
        match got {
            Ok(policy) => assert_eq!(json!(policy), call["policy"], "{call}"),
            Err(e) => assert_eq!(thrown(&e), Some(error_of(&call["error"])), "{call}"),
        }
    }
    for call in fixture["scope"].as_array().unwrap() {
        let got = resolve_plugin_install_scope(
            call["projectRoot"].as_str().unwrap(),
            call["hasGitOrigin"].as_bool().unwrap(),
        );
        assert_eq!(json!(got), call["scope"], "{call}");
    }
}
