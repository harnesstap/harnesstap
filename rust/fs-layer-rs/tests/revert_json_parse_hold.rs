//! A revert whose Claude settings only `JSON.parse` reads holds before it writes anything:
//! `serde_json` would read the file as absent and forget the recorded `enabledPlugins` keys.

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use fs_layer_rs::capture::{SerializedFile, as_restore_file};
use fs_layer_rs::snapshot_revert::{RevertKind, RevertOptions, RevertPlan, execute_revert};
use models_rs::apply_removal_backup::record_apply_removal_backup;
use models_rs::{Clock, Ctx, Ids};
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::fs;

struct Fixed;
impl Clock for Fixed {
    fn now_iso(&self) -> String {
        "2026-01-01T00:00:00.000Z".into()
    }
}
impl Ids for Fixed {
    fn ulid(&self) -> String {
        ulid::Ulid::new().to_string()
    }
}

fn tree(dir: &str, out: &mut BTreeMap<String, Vec<u8>>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let p = path.to_string_lossy().into_owned();
        if path.is_dir() {
            tree(&p, out);
        } else {
            out.insert(p, fs::read(&path).unwrap());
        }
    }
}

/// Another file the revert reads: on disk, or in a backup a global revert puts back.
enum Extra<'a> {
    None,
    Live(&'a str, &'a str),
    Backup(&'a str, &'a str),
}

/// Runs a revert putting `snapshot` back over a live settings file holding `live`.
fn revert(home: &str, snapshot: &str, live: &str) -> (Result<(), String>, bool) {
    revert_with(home, snapshot, live, Extra::None, false)
}

fn revert_with(
    home: &str,
    snapshot: &str,
    live: &str,
    extra: Extra,
    dry_run: bool,
) -> (Result<(), String>, bool) {
    let _ = fs::remove_dir_all(home);
    let ht = format!("{home}/.ht");
    fs::create_dir_all(format!("{ht}/cache")).unwrap();
    fs::create_dir_all(format!("{home}/.claude")).unwrap();
    let settings = format!("{home}/.claude/settings.json");
    fs::write(&settings, live).unwrap();
    fs::write(
        format!("{ht}/cache/claude-enabled-plugins.json"),
        format!(r#"{{"version":1,"files":{{"{settings}":["a@m"]}}}}"#),
    )
    .unwrap();
    let env = {
        let (home, ht) = (home.to_owned(), ht.clone());
        move |k: &str| match k {
            "HARNESSTAP_HOME" => Some(ht.clone()),
            "HOME" => Some(home.clone()),
            _ => None,
        }
    };
    let conn = Connection::open_in_memory().unwrap();
    initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
    let db = Db::from_connection(conn, ":memory:");
    let ctx = Ctx {
        db: &db,
        env: &env,
        clock: &Fixed,
        ids: &Fixed,
    };
    if let Extra::Live(path, text) = extra {
        let full = format!("{home}/{path}");
        fs::create_dir_all(std::path::Path::new(&full).parent().unwrap()).unwrap();
        fs::write(full, text).unwrap();
    }
    let backup = matches!(extra, Extra::Backup(..));
    if let Extra::Backup(path, text) = extra {
        record_apply_removal_backup(&ctx, "a1", Some("s1"), path, text.as_bytes(), 0o100644)
            .unwrap();
    }
    let plan = RevertPlan {
        kind: RevertKind::Global,
        id: "s1".into(),
        root_path: home.to_owned(),
        label: "l".into(),
        created_at: "t".into(),
        restore_files: vec![as_restore_file(&SerializedFile {
            path: ".claude/settings.json".into(),
            content: snapshot.into(),
            encoding: None,
            managed_keys: None,
            managed_entries: None,
        })],
        restore_links: Vec::new(),
        absent_paths: Vec::new(),
        has_captured_state: !backup,
    };
    let mut before = BTreeMap::new();
    tree(home, &mut before);
    let got = execute_revert(
        &ctx,
        &plan,
        &RevertOptions {
            dry_run,
            ..RevertOptions::default()
        },
    )
    .map(|_| ());
    let mut after = BTreeMap::new();
    tree(home, &mut after);
    (got, before == after)
}

#[test]
fn revert_holds_on_settings_only_json_parse_reads() {
    let home = format!(
        "{}/ht-revert-hold-{}",
        std::env::temp_dir().display(),
        std::process::id()
    );
    let plain = r#"{"enabledPlugins":{"a@m":true}}"#;
    let nest = format!("{}1{}", "[".repeat(129), "]".repeat(129));
    let big = "9".repeat(400);
    for odd in [r#""\ud800""#, "1e400", big.as_str(), nest.as_str()] {
        let text = format!(r#"{{"enabledPlugins":{{"a@m":true}},"x":{odd}}}"#);
        for (snapshot, live) in [(plain, text.as_str()), (text.as_str(), plain)] {
            let (got, unchanged) = revert(&home, snapshot, live);
            assert!(
                matches!(&got, Err(e) if e.starts_with("Held: ")),
                "{odd}: {got:?}"
            );
            assert!(unchanged, "{odd}: the tree changed");
        }
    }
    // The marketplace manifest the tree reconcile reads, and a backed-up registry.
    let odd = r#"{"plugins":[],"x":1e400}"#;
    let manifest = ".claude/plugins/marketplaces/m/.claude-plugin/marketplace.json";
    let registry = ".claude/plugins/installed_plugins.json";
    for extra in [Extra::Live(manifest, odd), Extra::Backup(registry, odd)] {
        let (got, unchanged) = revert_with(&home, plain, plain, extra, false);
        assert!(matches!(&got, Err(e) if e.starts_with("Held: ")), "{got:?}");
        assert!(unchanged, "the tree changed");
    }
    // A dry run puts no backup back, so it reads none.
    let (got, _) = revert_with(&home, plain, plain, Extra::Backup(registry, odd), true);
    assert!(got.is_ok(), "{got:?}");
    // Text neither reads is not held.
    let (got, _) = revert(&home, plain, "{");
    assert!(got.is_ok(), "{got:?}");
    let _ = fs::remove_dir_all(&home);
}
