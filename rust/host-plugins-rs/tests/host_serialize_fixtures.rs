//! Replays what `make-host-serialize-fixtures.mjs` recorded against the original's
//! `isClaudeReadPluginFile`, `upsertSerializedFile`, `mergeEnabledPlugin`,
//! `shadowedCursorMarketplaceNames` and `onlyHarnessTapWrittenFiles`. Results compare as
//! `JSON.stringify` text, errors as `${name}: ${message}`; a case marked `held` must return a
//! `Held:` error. Each home is rebuilt at the recorded path.

mod common;

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use host_plugins_rs::host_serialize::{
    foreign_claude_install, is_claude_read_plugin_file, is_mirrored_host_plugin_view,
    merge_enabled_plugin, only_harnesstap_written_files, shadowed_cursor_marketplace_names,
    upsert_serialized_file, user_claude_record_path,
};
use host_plugins_rs::runtime_modules::{HELD_PREFIX, HostPluginTreeFile};
use models_rs::{Clock, Ctx, Ids, iso_from_millis};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::time::{Duration, UNIX_EPOCH};

struct FixedClock;
impl Clock for FixedClock {
    fn now_iso(&self) -> String {
        iso_from_millis(1_767_225_600_000)
    }
}
struct NoIds;
impl Ids for NoIds {
    fn ulid(&self) -> String {
        panic!("no id is made here")
    }
}

fn fixture() -> Value {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/host-serialize.json"
    ))
    .unwrap();
    serde_json::from_str(&text).unwrap()
}

fn outcome(got: Result<Value, String>) -> Value {
    match got {
        Ok(result) => json!({ "result": result }),
        Err(error) => json!({ "error": error }),
    }
}

fn want(c: &Value) -> Value {
    match c.get("error") {
        Some(e) => json!({ "error": e }),
        None => json!({ "result": c["result"] }),
    }
}

fn tree_file(v: &Value) -> HostPluginTreeFile {
    HostPluginTreeFile {
        relative_path: v["relativePath"].as_str().unwrap().to_owned(),
        content: v["content"].as_str().unwrap().to_owned(),
        encoding: v.get("encoding").and_then(Value::as_str).map(str::to_owned),
    }
}

fn file_json(f: &HostPluginTreeFile) -> Value {
    let mut v = json!({ "relativePath": f.relative_path, "content": f.content });
    if let Some(encoding) = &f.encoding {
        v["encoding"] = encoding.clone().into();
    }
    v
}

#[test]
fn replays_is_claude_read_plugin_file_and_upserts() {
    let fx = fixture();
    let mut failures = Vec::new();
    for c in fx["readCases"].as_array().unwrap() {
        let got = is_claude_read_plugin_file(
            c["relativePath"].as_str().unwrap(),
            c.get("encoding").and_then(Value::as_str),
        );
        if Value::Bool(got) != c["result"] {
            failures.push(format!("read {}: got {got}", c["relativePath"]));
        }
    }
    for c in fx["upsertCases"].as_array().unwrap() {
        let mut files = c["files"].as_array().unwrap().clone();
        upsert_serialized_file(
            &mut files,
            c["path"].as_str().unwrap(),
            c["content"].as_str().unwrap(),
        );
        if json!(files) != c["result"] {
            failures.push(format!("upsert {c}: got {}", json!(files)));
        }
    }
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures[..failures.len().min(6)].join("\n")
    );
}

#[test]
fn replays_merge_enabled_plugin() {
    let fx = fixture();
    let home = fx["home"].as_str().unwrap();
    let settings = format!("{home}/.claude/settings.json");
    let mut failures = Vec::new();
    let (mut held, mut matched) = (0, 0);
    for (i, c) in fx["mergeCases"].as_array().unwrap().iter().enumerate() {
        let _ = fs::remove_dir_all(home);
        fs::create_dir_all(format!("{home}/.claude")).unwrap();
        let live = &c["live"];
        match live["kind"].as_str().unwrap() {
            "file" => fs::write(&settings, live["text"].as_str().unwrap()).unwrap(),
            "unreadable" => {
                fs::write(&settings, live["text"].as_str().unwrap()).unwrap();
                fs::set_permissions(&settings, fs::Permissions::from_mode(0o000)).unwrap();
            }
            "dir" => fs::create_dir(&settings).unwrap(),
            "dangling" => symlink("missing.json", &settings).unwrap(),
            _ => {}
        }
        let mut files = c["files"].as_array().unwrap().clone();
        let mut warnings = Vec::new();
        let got = merge_enabled_plugin(&mut files, home, c["ref"].as_str().unwrap(), &mut warnings);
        if live["kind"] == "unreadable" {
            fs::set_permissions(&settings, fs::Permissions::from_mode(0o644)).unwrap();
        }
        let ok = if c.get("held").is_some() {
            held += 1;
            matches!(&got, Err(e) if e.starts_with(HELD_PREFIX))
        } else {
            let got = match got {
                Ok(()) => json!({ "result": files, "warnings": warnings }),
                Err(e) => json!({ "error": e }),
            };
            let want = match c.get("error") {
                Some(e) => json!({ "error": e }),
                None => json!({ "result": c["result"], "warnings": c["warnings"] }),
            };
            if got != want {
                failures.push(format!(
                    "merge {i}: live {live} files {} ref {}\n  got  {got}\n  want {want}",
                    c["files"], c["ref"]
                ));
            }
            got == want
        };
        matched += usize::from(ok);
        if !ok && c.get("held").is_some() {
            failures.push(format!("merge {i}: not held"));
        }
    }
    let _ = fs::remove_dir_all(home);
    println!("{matched} settings merges match, {held} held");
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures[..failures.len().min(4)].join("\n")
    );
    assert!(held > 0);
}

fn build_tree(home: &str, ops: &[Value]) {
    let _ = fs::remove_dir_all(home);
    fs::create_dir_all(home).unwrap();
    for op in ops {
        let path = format!("{home}/{}", op[1].as_str().unwrap());
        let parent = || fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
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
            "mtime" => {
                let when = UNIX_EPOCH + Duration::from_millis(op[2].as_u64().unwrap());
                fs::File::open(&path).unwrap().set_modified(when).unwrap();
            }
            other => panic!("unknown op {other}"),
        }
    }
}

#[test]
fn replays_shadowed_cursor_marketplace_names() {
    let fx = fixture();
    let scenarios: Value = serde_json::from_str(
        &fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/host-plugins.json"
        ))
        .unwrap(),
    )
    .unwrap();
    // The tree home is the host-plugins fixture's, so this test takes its own copy of it.
    let home = format!("{}-shadow", fx["shadowHome"].as_str().unwrap());
    let original = fx["shadowHome"].as_str().unwrap();
    let mut failures = Vec::new();
    let mut skipped = 0;
    let cases = fx["shadowCases"].as_array().unwrap();
    for c in cases {
        let scenario = &scenarios["scenarios"][c["scenario"].as_u64().unwrap() as usize];
        // Links and file contents name the original home; point them at this copy.
        let ops: Vec<Value> =
            serde_json::from_str(&scenario["tree"].to_string().replace(original, &home)).unwrap();
        if !common::fits(ops.iter().filter_map(|op| op[1].as_str())) {
            skipped += 1;
            continue;
        }
        build_tree(&home, &ops);
        let got = outcome(shadowed_cursor_marketplace_names(&home).map(Value::from))
            .to_string()
            .replace(&home, original);
        let want = want(c).to_string();
        if got != want {
            failures.push(format!(
                "scenario {}: got {got}\n  want {want}",
                c["scenario"]
            ));
        }
    }
    let _ = fs::remove_dir_all(&home);
    common::check_skipped(skipped, cases.len());
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures[..failures.len().min(4)].join("\n")
    );
}

#[test]
fn replays_only_harnesstap_written_files() {
    let fx = fixture();
    let ht = fx["ht"].as_str().unwrap().to_owned();
    let env = {
        let ht = ht.clone();
        move |k: &str| (k == "HARNESSTAP_HOME").then(|| ht.clone())
    };
    let conn = Connection::open_in_memory().unwrap();
    initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
    let db = Db::from_connection(conn, ":memory:");
    let ctx = Ctx {
        db: &db,
        env: &env,
        clock: &FixedClock,
        ids: &NoIds,
    };
    fs::create_dir_all(format!("{ht}/cache")).unwrap();
    let mut failures = Vec::new();
    let mut held = 0;
    for (i, c) in fx["ownCases"].as_array().unwrap().iter().enumerate() {
        fs::write(
            format!("{ht}/cache/host-plugin-views.json"),
            c["views"].as_str().unwrap(),
        )
        .unwrap();
        let collected: Vec<HostPluginTreeFile> = c["collected"]
            .as_array()
            .unwrap()
            .iter()
            .map(tree_file)
            .collect();
        let got = only_harnesstap_written_files(&ctx, c["sourceRoot"].as_str().unwrap(), collected);
        if c.get("held").is_some() {
            held += 1;
            if !matches!(&got, Err(e) if e.starts_with(HELD_PREFIX)) {
                failures.push(format!("own {i}: not held: {got:?}"));
            }
            continue;
        }
        let got = outcome(got.map(|files| files.iter().map(file_json).collect::<Value>()));
        if got != want(c) {
            failures.push(format!(
                "own {i}: {}\n  got  {got}\n  want {}",
                c["views"],
                want(c)
            ));
        }
    }
    let _ = fs::remove_dir_all(&ht);
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures[..failures.len().min(4)].join("\n")
    );
    assert!(held > 0);
}

#[test]
fn replays_claude_install_ownership() {
    let fx = fixture();
    let original_home = fx["home"].as_str().unwrap();
    // Its own home and HARNESSTAP_HOME, so it races no other test; paths are rewritten.
    let home = format!("{original_home}-owner");
    let ht = format!("{}-owner", fx["ht"].as_str().unwrap());
    let env = {
        let ht = ht.clone();
        move |k: &str| (k == "HARNESSTAP_HOME").then(|| ht.clone())
    };
    let conn = Connection::open_in_memory().unwrap();
    initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
    let db = Db::from_connection(conn, ":memory:");
    let ctx = Ctx {
        db: &db,
        env: &env,
        clock: &FixedClock,
        ids: &NoIds,
    };
    let original_ht = fx["ht"].as_str().unwrap();
    let mut failures = Vec::new();
    for (i, c) in fx["ownerCases"].as_array().unwrap().iter().enumerate() {
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(format!("{home}/.claude/plugins")).unwrap();
        fs::write(
            format!("{home}/.claude/plugins/installed_plugins.json"),
            c["installed"]
                .as_str()
                .unwrap()
                .replace(original_home, &home),
        )
        .unwrap();
        for dir in c["dirs"].as_array().unwrap() {
            fs::create_dir_all(format!("{home}/{}", dir.as_str().unwrap())).unwrap();
        }
        fs::create_dir_all(format!("{ht}/cache")).unwrap();
        fs::write(
            format!("{ht}/cache/host-plugin-views.json"),
            c["views"]
                .as_str()
                .unwrap()
                .replace(original_home, &home)
                .replace(original_ht, &ht),
        )
        .unwrap();
        let (r, rel) = (
            c["ref"].as_str().unwrap(),
            c["relativeRoot"].as_str().unwrap(),
        );
        let got = json!({
            "mirrored": is_mirrored_host_plugin_view(&ctx, &c["folder"].as_str().unwrap().replace(original_home, &home)),
            "user": outcome(user_claude_record_path(&home, r).map(Value::from)),
            "foreign": outcome(foreign_claude_install(&ctx, &home, r, rel).map(Value::from)),
        });
        let got: Value =
            serde_json::from_str(&got.to_string().replace(&home, original_home)).unwrap();
        let want = json!({ "mirrored": c["mirrored"], "user": want(&c["user"]), "foreign": want(&c["foreign"]) });
        if got != want {
            failures.push(format!(
                "owner {i}: {} views {}\n  got  {got}\n  want {want}",
                c["installed"], c["views"]
            ));
        }
    }
    let _ = fs::remove_dir_all(&home);
    let _ = fs::remove_dir_all(&ht);
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures[..failures.len().min(4)].join("\n")
    );
}
