//! Replays tests/fixtures/plugin-apply-source.json, recorded under Node on Linux
//! (tests/make-plugin-apply-source-fixtures.mjs): `resolveApplyPluginSource` over random plugin
//! rows and selectors, and random call sequences on `host-plugin-view-policy.ts`.

use cli_rs::host_plugin_view_policy::{
    BlockedHostPluginViewFiles, HostPluginViewPolicy, KeptHostPluginViewFiles,
    ReplacedHostPluginViewFiles,
};
use cli_rs::plugin_apply_source::{
    ResolvedApplyPluginSource, SourceError, resolve_apply_plugin_source,
};
use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use models_rs::{Ctx, SystemClock, UlidIds};
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/plugin-apply-source.json")).expect("fixture")
}

fn s(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap().to_owned()
}

/// The package folders the recorder made, made again here.
fn package_folders(pkg: &str) {
    let _ = std::fs::remove_dir_all(pkg);
    std::fs::create_dir_all(format!("{pkg}/with-manifest")).unwrap();
    std::fs::write(format!("{pkg}/with-manifest/plugin.json"), "{}").unwrap();
    std::fs::create_dir_all(format!("{pkg}/no-manifest")).unwrap();
    std::fs::write(format!("{pkg}/file.txt"), "x").unwrap();
}

fn outcome(result: &Result<ResolvedApplyPluginSource, SourceError>) -> Value {
    match result {
        Ok(ResolvedApplyPluginSource::Local { plugin_id }) => {
            json!({ "ok": { "kind": "local", "pluginId": plugin_id } })
        }
        Ok(ResolvedApplyPluginSource::PluginExport { path }) => {
            json!({ "ok": { "kind": "plugin-export", "path": path } })
        }
        Err(SourceError::Resolve { message, hints }) => {
            json!({ "error": { "name": "PluginResolveError", "message": message, "hints": hints } })
        }
        Err(SourceError::Thrown(message)) => {
            json!({ "error": { "name": "Error", "message": message, "hints": [] } })
        }
        Err(SourceError::Held(message)) => json!({ "held": message }),
    }
}

#[test]
fn resolve_apply_plugin_source_matches_the_original() {
    let fixture = fixture();
    package_folders(fixture["pkg"].as_str().unwrap());
    let (mut matched, mut held, mut prompt_held, mut as_written) = (0, 0, 0, 0);
    for scenario in fixture["sources"].as_array().unwrap() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
        for row in scenario["plugins"].as_array().unwrap() {
            conn.execute(
                "INSERT INTO plugins (id, name, version, org_slug, catalog_slug, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
                [
                    s(row, "id"),
                    s(row, "name"),
                    s(row, "version"),
                    s(row, "org_slug"),
                    s(row, "catalog_slug"),
                    s(row, "created_at"),
                    s(row, "updated_at"),
                ],
            )
            .unwrap();
        }
        let db = Db::from_connection(conn, ":memory:");
        let env = |_: &str| None;
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &SystemClock,
            ids: &UlidIds,
        };
        for call in scenario["calls"].as_array().unwrap() {
            let selector = call["selector"].as_str().unwrap();
            let mut want = json!({});
            for key in ["ok", "error"] {
                if let Some(v) = call.get(key) {
                    want[key] = v.clone();
                }
            }
            let got = outcome(&resolve_apply_plugin_source(&ctx, selector, false, None));
            if got.get("held").is_some() {
                // Held only where the original went to the catalog or a URL, which fails here.
                assert!(
                    call.get("error").is_some(),
                    "{selector}: held, but the original resolved {want}"
                );
                held += 1;
            } else if got != want {
                // A version that is no semver, such as a commit, is asked for as written (ADR-033).
                let (name, version) = selector.rsplit_once('@').unwrap();
                let rows = scenario["plugins"].as_array().unwrap();
                let row = rows.iter().find(|r| r["id"] == got["ok"]["pluginId"]);
                let row = row.unwrap_or_else(|| panic!("{selector}: {got}, want {want}"));
                assert_eq!(row["version"], version, "{selector}: {got}, want {want}");
                assert!(name.ends_with(row["name"].as_str().unwrap()), "{selector}");
                as_written += 1;
            } else {
                matched += 1;
            }
            // Prompting matters only where two installed plugins match: there it is held.
            let prompted = outcome(&resolve_apply_plugin_source(&ctx, selector, true, None));
            let ambiguous = call["error"]["message"]
                .as_str()
                .is_some_and(|m| m.starts_with("Ambiguous plugin name: "));
            if ambiguous {
                assert!(prompted.get("held").is_some(), "{selector}: {prompted}");
                prompt_held += 1;
            } else {
                assert_eq!(prompted, got, "{selector}");
            }
        }
    }
    assert_eq!(
        (matched, held, prompt_held, as_written),
        (3616, 2307, 99, 39)
    );
}

fn entry<T: serde::de::DeserializeOwned>(v: &Value) -> T {
    serde_json::from_value(v.clone()).unwrap()
}

fn json_of<T: serde::Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap()
}

#[test]
fn host_plugin_view_policy_matches_the_original() {
    let fixture = fixture();
    let mut steps = 0;
    for sequence in fixture["sequences"].as_array().unwrap() {
        let mut policy = HostPluginViewPolicy::default();
        for step in sequence.as_array().unwrap() {
            let (op, arg, want) = (step[0].as_str().unwrap(), &step[1], &step[2]);
            let got = match op {
                "set_force" => {
                    policy.set_force_replace(arg.as_bool().unwrap());
                    Value::Null
                }
                "record_kept" => {
                    policy.record_kept(entry::<KeptHostPluginViewFiles>(arg));
                    Value::Null
                }
                "record_replaced" => {
                    policy.record_replaced(entry::<ReplacedHostPluginViewFiles>(arg));
                    Value::Null
                }
                "record_added" => {
                    let paths: Vec<String> = entry(&arg[1]);
                    policy.record_added(arg[0].as_str().unwrap(), &paths);
                    Value::Null
                }
                "record_blocked" => {
                    policy.record_blocked(entry::<BlockedHostPluginViewFiles>(arg));
                    Value::Null
                }
                "take_blocked" => json_of(&policy.take_blocked()),
                "has_notices" => json!(policy.has_notices()),
                "force_replace" => json!(policy.force_replace()),
                "change_counts" => {
                    let (replaced, removed, added) = policy.change_counts();
                    json!({ "replaced": replaced, "removed": removed, "added": added })
                }
                "take_replaced" => json_of(&policy.take_replaced()),
                "pending_kept" => json!(policy.pending_kept_paths()),
                "all_kept" => json!(policy.all_kept_paths()),
                // Printed with `--format json`: compared as text, key order included.
                "notices_json" => json!(serde_json::to_string(&policy.notices_json()).unwrap()),
                "take_kept" => json_of(&policy.take_kept()),
                other => panic!("unknown step {other}"),
            };
            let want = if want.is_null() { &Value::Null } else { want };
            assert_eq!(&got, want, "{op}");
            steps += 1;
        }
    }
    assert_eq!(steps, 3501);
}

#[test]
fn view_holds_counts_below_zero_and_carries_the_rest() {
    let mut policy = HostPluginViewPolicy::default();
    policy.set_force_replace(true);
    policy.record_added("/h/v", &["a".into(), "a".into(), "b".into()]);
    let view = policy.view().unwrap();
    assert_eq!((view.replaced, view.removed, view.added), (0, 0, 2));
    assert!(view.force_replace);
    policy.record_replaced(entry(&json!({
        "hostView": "/h/v", "backupId": "b", "files": ["a"], "notWrittenByHarnessTap": [],
        "removed": ["a", "b"],
    })));
    assert!(policy.view().unwrap_err().starts_with("Held:"));
}
