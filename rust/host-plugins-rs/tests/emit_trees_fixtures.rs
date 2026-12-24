//! Replays tests/fixtures/emit-trees.json, recorded from the original `emitHostPluginTrees`
//! by tests/make-emit-trees-fixtures.mjs: each case's home is rebuilt at its recorded path
//! with the recorder's fixed mtimes, and the serialized files (plugin trees, Claude's
//! `installed_plugins.json`, `settings.json` and `known_marketplaces.json` merged key by key)
//! and the warnings must match. No case is held.

mod common;

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use host_plugins_rs::emit_trees::{EmitHostPluginTreesOptions, emit_host_plugin_trees};
use host_plugins_rs::spec_emit::{HostPluginLayout, PluginDataDirs};
use models_rs::resource::Resource;
use models_rs::{Clock, Ctx, Ids};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

struct FixedClock;
impl Clock for FixedClock {
    fn now_iso(&self) -> String {
        "2026-01-01T00:00:00.000Z".to_owned()
    }
}

struct NoIds;
impl Ids for NoIds {
    fn ulid(&self) -> String {
        panic!("asked for an id")
    }
}

/// No recorded tree uses `${PLUGIN_DATA}`.
struct NoDataDirs;
impl PluginDataDirs for NoDataDirs {
    fn ensure(&self, plugin_name: &str) -> Result<(String, Option<String>), String> {
        panic!("asked for a data folder for {plugin_name}")
    }
}

/// Every folder and file gets the recorder's fixed mtime.
fn fix_times(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path).unwrap().flatten() {
            fix_times(&entry.path());
        }
    }
    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_767_225_600);
    fs::File::open(path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_accessed(time).set_modified(time))
        .unwrap();
}

fn build(entries: &[Value]) {
    for e in entries.iter().filter(|e| e["kind"] == "dir") {
        fs::create_dir_all(e["path"].as_str().unwrap()).unwrap();
    }
    for e in entries.iter().filter(|e| e["kind"] != "dir") {
        let path = e["path"].as_str().unwrap();
        fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
        if e["kind"] == "file" {
            match e["bytes"].as_array() {
                Some(bytes) => fs::write(
                    path,
                    bytes
                        .iter()
                        .map(|b| b.as_u64().unwrap() as u8)
                        .collect::<Vec<u8>>(),
                )
                .unwrap(),
                None => fs::write(path, e["text"].as_str().unwrap()).unwrap(),
            }
        } else {
            std::os::unix::fs::symlink(e["target"].as_str().unwrap(), path).unwrap();
        }
    }
}

fn set_modes(entries: &[Value], restore: bool) {
    for e in entries {
        if let Some(mode) = e["mode"].as_u64() {
            let mode = if restore { 0o644 } else { mode as u32 };
            fs::set_permissions(
                e["path"].as_str().unwrap(),
                fs::Permissions::from_mode(mode),
            )
            .unwrap();
        }
    }
}

/// A marketplace named after an `Object.prototype` property makes the original iterate a
/// function and throw a TypeError whose wording is the engine's own (see
/// tests/source_root_fixtures.rs).
fn same_not_iterable(got: &Value, want: &Value) -> bool {
    let not_iterable = |v: &Value| {
        v["error"]
            .as_str()
            .is_some_and(|e| e.starts_with("TypeError: ") && e.ends_with(" is not iterable"))
    };
    not_iterable(got) && not_iterable(want)
}

#[test]
fn replays_emit_host_plugin_trees() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/emit-trees.json")).unwrap();
    let root = fixture["root"].as_str().unwrap();
    let cases = fixture["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 1500);
    let _ = fs::remove_dir_all(root);
    let cwd = format!("{root}/cwd");
    let nohome = format!("{root}/nohome");
    let conn = Connection::open_in_memory().unwrap();
    initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
    let db = Db::from_connection(conn, ":memory:");
    let mut bad = Vec::new();
    let mut skipped = 0;
    for (i, c) in cases.iter().enumerate() {
        fs::create_dir_all(&cwd).unwrap();
        let home = c["home"].as_str().unwrap();
        let ht = c["ht"].as_str().unwrap().to_owned();
        let entries = c["entries"].as_array().unwrap();
        if !common::fits(entries.iter().filter_map(|e| e["path"].as_str())) {
            skipped += 1;
            continue;
        }
        build(entries);
        fix_times(Path::new(home));
        set_modes(entries, false);
        let env = {
            let nohome = nohome.clone();
            move |k: &str| match k {
                "HARNESSTAP_HOME" => Some(ht.clone()),
                "HOME" => Some(nohome.clone()),
                _ => None,
            }
        };
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &FixedClock,
            ids: &NoIds,
        };
        let resources: Vec<Resource> =
            serde_json::from_value(c["resources"].clone()).expect("resources");
        let layout = if c["layout"] == "cursor" {
            HostPluginLayout::Cursor
        } else {
            HostPluginLayout::ClaudeCode
        };
        let options = EmitHostPluginTreesOptions {
            layout,
            home_root: home,
            cwd: &cwd,
            data_dirs: &NoDataDirs,
            then_throw: None,
        };
        let files: Vec<Value> = c["files"].as_array().unwrap().clone();
        let mut warnings = Vec::new();
        let got = match emit_host_plugin_trees(&ctx, &resources, &options, files, &mut warnings) {
            Ok(files) => json!({ "files": files, "warnings": warnings }),
            Err(e) => json!({ "error": e }),
        };
        if got != c["out"] && !same_not_iterable(&got, &c["out"]) {
            bad.push(format!(
                "case {i} ({}): want {}\n got {}",
                c["layout"],
                serde_json::to_string(&c["out"])
                    .unwrap()
                    .chars()
                    .take(1500)
                    .collect::<String>(),
                serde_json::to_string(&got)
                    .unwrap()
                    .chars()
                    .take(1500)
                    .collect::<String>()
            ));
        }
        set_modes(entries, true);
        let _ = fs::remove_dir_all(home);
    }
    let _ = fs::remove_dir_all(root);
    common::check_skipped(skipped, cases.len());
    assert!(
        bad.is_empty(),
        "{} of {} differ:\n{}",
        bad.len(),
        cases.len(),
        bad.iter().take(4).cloned().collect::<Vec<_>>().join("\n")
    );
}

/// Where the port cannot know the original's outcome it refuses with a `Held:` error and copies
/// nothing: an `installed_plugins.json` `serde_json` refuses (a lone surrogate, which
/// `JSON.parse` reads), a marketplace name that is a list or an object, and a pending
/// `installed_plugins.json` whose content is not text.
#[test]
fn holds_where_the_original_may_differ() {
    let root = "/tmp/ht-emit-trees-held";
    let _ = fs::remove_dir_all(root);
    let home = format!("{root}/home");
    let tree = format!("{home}/.claude/plugins/cache/mp/p/1.0.0");
    fs::create_dir_all(format!("{tree}/.claude-plugin")).unwrap();
    fs::write(
        format!("{tree}/.claude-plugin/plugin.json"),
        r#"{"name":"p"}"#,
    )
    .unwrap();
    let conn = Connection::open_in_memory().unwrap();
    let db = Db::from_connection(conn, ":memory:");
    let ht = format!("{root}/ht");
    let env = move |k: &str| (k == "HARNESSTAP_HOME").then(|| ht.clone());
    let ctx = Ctx {
        db: &db,
        env: &env,
        clock: &FixedClock,
        ids: &NoIds,
    };
    let options = EmitHostPluginTreesOptions {
        layout: HostPluginLayout::ClaudeCode,
        home_root: &home,
        cwd: root,
        data_dirs: &NoDataDirs,
        then_throw: None,
    };
    let pin = |metadata: Value| -> Resource {
        serde_json::from_value(json!({
            "id": "r", "type": "plugin", "name": "p", "description": "", "content": "",
            "metadata": metadata, "source": "", "namespace": "", "origin_kind": "",
            "origin_ref": "p@mp", "content_hash": "", "content_blob_ref": "",
            "created_at": "", "updated_at": "",
        }))
        .unwrap()
    };
    let version = json!({ "source_kind": "marketplace", "resolved_version": "1.0.0" });
    let run = |resources: &[Resource], files: Vec<Value>| {
        let mut warnings = Vec::new();
        emit_host_plugin_trees(&ctx, resources, &options, files, &mut warnings)
    };
    let is_held = |r: Result<Vec<Value>, String>| {
        r.is_err_and(|e| e.starts_with("Held: emit host plugin trees would "))
    };

    // Without anything odd the tree is copied and registered.
    assert!(run(&[pin(version.clone())], Vec::new()).is_ok_and(|files| files.len() == 3));

    let installed = format!("{home}/.claude/plugins/installed_plugins.json");
    fs::write(&installed, r#"{"plugins":{"x":"\ud800"}}"#).unwrap();
    // The record lookup reads the file first and holds there.
    assert!(
        run(&[pin(version.clone())], Vec::new()).is_err_and(|e| e.starts_with("Held: would read ")
            && e.ends_with("installed_plugins.json, which holds JSON HarnessTap cannot read"))
    );
    fs::remove_file(&installed).unwrap();

    // A name that is not a string but whose `String()` is a well-known marketplace: the
    // original registers the value itself. Others replay (tests/fixtures/emit-trees.json).
    for name in [
        json!(["claude-plugins-official"]),
        json!([["karpathy-skills"]]),
    ] {
        let mut metadata = version.clone();
        metadata["marketplace_name"] = name;
        assert!(is_held(run(&[pin(metadata)], Vec::new())));
    }

    let pending = json!({ "path": ".claude/plugins/installed_plugins.json", "content": 5 });
    assert!(is_held(run(&[pin(version)], vec![pending])));
    let _ = fs::remove_dir_all(root);
}
