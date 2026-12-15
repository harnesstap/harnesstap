//! Replays `make-global-cleanup-fixtures.mjs`: what a global profile apply leaves behind, over
//! random homes rebuilt at the recorded path. Every plan is compared with the original's, then
//! the prune of Claude Code's registrations, dry (which must write nothing) and for real (every
//! file it changed, HarnessTap's own records included).

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use fs_layer_rs::host_plugin_views::recorded_host_plugin_view_paths;
use fs_layer_rs::safe_removal::{SafeRemovalSkip, SkipReason};
use host_plugins_rs::claude_prune::{self as prune, PruneOnDiskOptions, PrunedOnDisk};
use models_rs::{Clock, Ctx, Ids};
use serde_json::{Value, json};
use serializers_rs::global_profile_cleanup as cleanup;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;

struct FixedClock;
impl Clock for FixedClock {
    fn now_iso(&self) -> String {
        "2026-01-01T00:00:00.000Z".to_owned()
    }
}

struct NewIds;
impl Ids for NewIds {
    fn ulid(&self) -> String {
        ulid::Ulid::new().to_string()
    }
}

fn strings(v: &Value) -> Vec<String> {
    serde_json::from_value(v.clone()).unwrap()
}

fn sorted(set: &HashSet<String>) -> Value {
    let mut names: Vec<&String> = set.iter().collect();
    names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    json!(names)
}

fn text_of(entry: &Value) -> String {
    match entry["xs"].as_u64() {
        Some(n) => "x".repeat(n as usize),
        None => entry["text"].as_str().unwrap().to_owned(),
    }
}

/// Every file under `dir` by path from `home`, but the trash and the saved ownership.
fn files(home: &str, rel: &str, out: &mut BTreeMap<String, String>) {
    for entry in fs::read_dir(format!("{home}/{rel}")).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let child = format!("{rel}{name}");
        if child.starts_with(".harnesstap/backups")
            || child == ".harnesstap/cache/removed-ownership"
        {
            continue;
        }
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            files(home, &format!("{child}/"), out);
        } else if kind.is_file() {
            out.insert(child, fs::read_to_string(entry.path()).unwrap());
        }
    }
}

fn snapshot(home: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    files(home, "", &mut out);
    out
}

fn on_disk_value(done: &PrunedOnDisk) -> Value {
    json!({ "rewritten": done.rewritten, "warnings": done.warnings })
}

#[test]
fn plans_what_the_original_plans() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/global-cleanup.json")).unwrap();
    let home = fixture["home"].as_str().unwrap();
    let env = |name: &str| match name {
        "HOME" => Some(home.to_owned()),
        "HARNESSTAP_HOME" => Some(format!("{home}/.harnesstap")),
        _ => None,
    };
    let cases = fixture["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 360);
    for (i, c) in cases.iter().enumerate() {
        let _ = fs::remove_dir_all(home);
        fs::create_dir_all(format!("{home}/.harnesstap")).unwrap();
        for entry in c["tree"].as_array().unwrap() {
            let path = format!("{home}/{}", entry["path"].as_str().unwrap());
            fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
            match entry["link"].as_str() {
                Some(target) => std::os::unix::fs::symlink(target, &path).unwrap(),
                None => fs::write(&path, text_of(entry)).unwrap(),
            }
        }
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
        for statement in strings(&c["sql"]) {
            conn.execute_batch(&statement).unwrap();
        }
        let db = Db::from_connection(conn, ":memory:");
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &FixedClock,
            ids: &NewIds,
        };
        let want = &c["out"];
        let check = |what: &str, got: Value| assert_eq!(got, want[what], "case {i}: {what}");
        let desired = strings(&c["desired"]);
        let previous = strings(&c["previous"]);
        let harnesses = strings(&c["harnesses"]);

        check(
            "tracked",
            json!(cleanup::collect_other_profiles_snapshot_tracked_files(&ctx, "work").unwrap()),
        );
        check(
            "mcpPaths",
            json!(cleanup::collect_global_dedicated_mcp_config_paths(
                &harnesses
            )),
        );
        check(
            "viewPaths",
            json!(recorded_host_plugin_view_paths(&ctx, home, &previous)),
        );
        let stale_files =
            cleanup::plan_stale_global_profile_files(&ctx, home, &desired, &previous, &harnesses);
        check("stale", json!(stale_files));
        check(
            "mergeable",
            json!(cleanup::plan_stale_mergeable_host_config_files(
                &ctx, home, &desired, &previous, &harnesses
            )),
        );
        let skipped: Vec<SafeRemovalSkip> = c["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| SafeRemovalSkip {
                path: s["path"].as_str().unwrap().to_owned(),
                reason: SkipReason::parse(s["reason"].as_str().unwrap()).unwrap(),
                blocked_by: None,
                message: "m".to_owned(),
                forceable: None,
            })
            .collect();
        let kept = cleanup::kept_files_in_left_host_plugin_folders(
            home,
            &desired,
            &stale_files,
            &strings(&c["removed"]),
            &skipped,
        );
        check("kept", kept.iter().map(SafeRemovalSkip::to_value).collect());

        let stale = prune::plan_stale_claude_registrations(&ctx, home, &desired).unwrap();
        check(
            "records",
            stale.iter().map(|(r, p)| json!([r, sorted(p)])).collect(),
        );
        let changed = prune::claude_changed_marketplaces(&ctx, home).unwrap();
        check("changed", sorted(&changed));
        let held = prune::user_held_claude_plugins(&ctx, home).unwrap();
        check("heldRefs", json!(held.refs));
        check(
            "heldFolders",
            held.folders
                .iter()
                .map(|f| json!({ "folder": f.folder, "ref": f.plugin_ref, "created": f.created }))
                .collect(),
        );
        check(
            "heldOf",
            stale_files
                .iter()
                .map(|p| json!(held.folder_of(p).map(|f| &f.folder)))
                .collect(),
        );
        let leaving = prune::written_harness_tap_marketplaces(&stale_files);
        check("leaving", sorted(&leaving));
        for path in strings(&want["registries"]) {
            assert!(prune::is_claude_plugin_registry_path(&path));
        }
        assert!(!prune::is_claude_plugin_registry_path(
            prune::CLAUDE_SETTINGS_PATH
        ));
        check(
            "onlyOurs",
            [
                prune::CLAUDE_INSTALLED_PLUGINS_PATH,
                ".claude/plugins/known_marketplaces.json",
                "AGENTS.md",
            ]
            .iter()
            .map(|path| {
                json!(
                    prune::holds_only_leaving_harness_tap_registrations(&ctx, home, path, &stale)
                        .unwrap()
                )
            })
            .collect(),
        );

        for path in strings(&c["gone"]) {
            let _ = fs::remove_file(format!("{home}/{path}"));
        }
        let run = |dry_run| {
            prune::prune_stale_claude_registrations_on_disk(
                &ctx,
                home,
                &stale,
                &desired,
                &PruneOnDiskOptions {
                    apply_id: "apply",
                    snapshot_id: Some("snap"),
                    dry_run,
                    changed_marketplaces: &changed,
                    leaving_marketplaces: &leaving,
                },
            )
            .unwrap()
        };
        let before = snapshot(home);
        check("dry", on_disk_value(&run(true)));
        assert_eq!(snapshot(home), before, "case {i}: a dry run wrote");
        check("real", on_disk_value(&run(false)));
        let written: BTreeMap<String, String> = want["written"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (e["path"].as_str().unwrap().to_owned(), text_of(e)))
            .collect();
        let after = snapshot(home);
        let got: BTreeMap<String, String> = after
            .iter()
            .filter(|(path, text)| before.get(*path) != Some(text))
            .map(|(p, t)| (p.clone(), t.clone()))
            .collect();
        assert_eq!(got, written, "case {i}: files after the prune");
        assert!(before.keys().all(|p| after.contains_key(p)), "case {i}");
    }
    let _ = fs::remove_dir_all(home);
}

#[test]
fn json_only_the_original_reads_is_held_before_any_write() {
    let home = "/tmp/ht-global-cleanup-held";
    let _ = fs::remove_dir_all(home);
    fs::create_dir_all(format!("{home}/.claude/plugins")).unwrap();
    let path = format!("{home}/{}", prune::CLAUDE_INSTALLED_PLUGINS_PATH);
    let text = r#"{"version":2,"plugins":{"a@mp":[{"note":"\ud800"}]}}"#;
    fs::write(&path, text).unwrap();
    let env = |name: &str| (name == "HOME").then(|| home.to_owned());
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
    let db = Db::from_connection(conn, ":memory:");
    let ctx = Ctx {
        db: &db,
        env: &env,
        clock: &FixedClock,
        ids: &NewIds,
    };
    for held in [
        prune::plan_stale_claude_registrations(&ctx, home, &[]).map(|_| ()),
        prune::user_held_claude_plugins(&ctx, home).map(|_| ()),
    ] {
        assert!(held.unwrap_err().starts_with("Held:"));
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
    let _ = fs::remove_dir_all(home);
}
