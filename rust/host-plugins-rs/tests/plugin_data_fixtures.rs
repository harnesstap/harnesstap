//! Replays tests/fixtures/plugin-data.json, recorded by tests/make-plugin-data-fixtures.mjs:
//! `emitHostPluginTrees` over spec plugins that use `${PLUGIN_DATA}`, with
//! `ensurePluginDataDir` run against HarnessTap's database. Each case's home, database and
//! data folders are rebuilt; the files and warnings, then what is under `plugin-data` and the
//! `plugin_data_dirs` rows, must match.

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use host_plugins_rs::emit_trees::{EmitHostPluginTreesOptions, emit_host_plugin_trees};
use host_plugins_rs::plugin_data_dir::DbPluginDataDirs;
use host_plugins_rs::spec_emit::HostPluginLayout;
use models_rs::resource::Resource;
use models_rs::{Clock, Ctx, Ids};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::fs;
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

#[test]
fn replays_plugin_data_folders() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/plugin-data.json")).unwrap();
    let root = fixture["root"].as_str().unwrap();
    let cases = fixture["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 600);
    let _ = fs::remove_dir_all(root);
    let cwd = format!("{root}/cwd");
    let nohome = format!("{root}/nohome");
    let memory = Db::from_connection(Connection::open_in_memory().unwrap(), ":memory:");
    let mut bad = Vec::new();
    for (i, c) in cases.iter().enumerate() {
        fs::create_dir_all(&cwd).unwrap();
        let home = c["home"].as_str().unwrap();
        let ht = format!("{home}/.harnesstap");
        fs::create_dir_all(&ht).unwrap();
        let env = {
            let (ht, nohome) = (ht.clone(), nohome.clone());
            move |k: &str| match k {
                "HARNESSTAP_HOME" => Some(ht.clone()),
                "HOME" => Some(nohome.clone()),
                _ => None,
            }
        };
        let db_path = db_rs::paths::db_path(&env);
        {
            let conn = Connection::open(&db_path).unwrap();
            initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
            for p in c["pre"].as_array().unwrap() {
                let name = p["name"].as_str().unwrap();
                let state = p["state"].as_str().unwrap();
                let path = format!("{ht}/plugin-data/{name}");
                match state {
                    "owned" | "unowned" => fs::create_dir_all(&path).unwrap(),
                    "file" => {
                        fs::create_dir_all(format!("{ht}/plugin-data")).unwrap();
                        fs::write(&path, "x").unwrap();
                    }
                    "link" => {
                        fs::create_dir_all(format!("{home}/elsewhere")).unwrap();
                        fs::create_dir_all(format!("{ht}/plugin-data")).unwrap();
                        std::os::unix::fs::symlink(format!("{home}/elsewhere"), &path).unwrap();
                    }
                    _ => {}
                }
                if state == "owned" || state == "row-only" || p["row"] == true {
                    conn.execute(
                        "INSERT INTO plugin_data_dirs (plugin_name, path, created_at) VALUES (?, ?, ?)",
                        [name, path.as_str(), "2025-05-05T00:00:00.000Z"],
                    )
                    .unwrap();
                }
            }
        }
        for e in c["tree"].as_array().unwrap() {
            let path = e["path"].as_str().unwrap();
            fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
            fs::write(path, e["text"].as_str().unwrap()).unwrap();
        }
        let ctx = Ctx {
            db: &memory,
            env: &env,
            clock: &FixedClock,
            ids: &NoIds,
        };
        let data_dirs = DbPluginDataDirs::new(&env, &FixedClock);
        let options = EmitHostPluginTreesOptions {
            layout: if c["layout"] == "cursor" {
                HostPluginLayout::Cursor
            } else {
                HostPluginLayout::ClaudeCode
            },
            home_root: home,
            cwd: &cwd,
            data_dirs: &data_dirs,
            then_throw: None,
        };
        let resources: Vec<Resource> = serde_json::from_value(c["resources"].clone()).unwrap();
        let mut warnings = Vec::new();
        let out =
            match emit_host_plugin_trees(&ctx, &resources, &options, Vec::new(), &mut warnings) {
                Ok(files) => json!({ "files": files, "warnings": warnings }),
                Err(e) => json!({ "error": e }),
            };
        drop(data_dirs);
        let mut after: Vec<Value> = Vec::new();
        if let Ok(read) = fs::read_dir(format!("{ht}/plugin-data")) {
            let mut names: Vec<_> = read.flatten().collect();
            names.sort_by_key(|e| e.file_name());
            for e in names {
                let t = e.file_type().unwrap();
                let kind = if t.is_symlink() {
                    "link"
                } else if t.is_dir() {
                    "dir"
                } else {
                    "file"
                };
                after.push(json!([e.file_name().to_string_lossy(), kind]));
            }
        }
        let conn = Connection::open(&db_path).unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT plugin_name, path, created_at FROM plugin_data_dirs ORDER BY plugin_name",
            )
            .unwrap();
        let rows: Vec<Value> = stmt
            .query_map([], |r| {
                Ok(json!([
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?
                ]))
            })
            .unwrap()
            .flatten()
            .collect();
        let got = json!({ "out": out, "after": after, "rows": rows });
        let want = json!({ "out": c["out"], "after": c["after"], "rows": c["rows"] });
        if got != want {
            bad.push(format!("case {i}: want {want}\n got {got}"));
        }
        let _ = fs::remove_dir_all(home);
    }
    let _ = fs::remove_dir_all(root);
    assert!(
        bad.is_empty(),
        "{} differ:\n{}",
        bad.len(),
        bad.iter()
            .take(3)
            .map(|b| b.chars().take(2500).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// `getDb` in shell-completion mode throws its own message for a missing database and nothing is
/// made; any other open error is held rather than given a message the original may not throw.
#[test]
fn database_open_errors() {
    use host_plugins_rs::spec_emit::PluginDataDirs;
    let root = "/tmp/ht-plugin-data-open";
    let _ = fs::remove_dir_all(root);
    let missing = format!("{root}/missing");
    let env = {
        let missing = missing.clone();
        move |k: &str| match k {
            "HARNESSTAP_HOME" => Some(missing.clone()),
            "HARNESSTAP_COMPLETE" => Some("1".to_owned()),
            _ => None,
        }
    };
    let err = DbPluginDataDirs::new(&env, &FixedClock)
        .ensure("p")
        .unwrap_err();
    assert_eq!(
        err,
        format!("HarnessTap database not found: {missing}/harnesstap.db")
    );
    assert!(!Path::new(&missing).exists());

    let folder = format!("{root}/folder");
    fs::create_dir_all(format!("{folder}/harnesstap.db")).unwrap();
    let env = {
        let folder = folder.clone();
        move |k: &str| (k == "HARNESSTAP_HOME").then(|| folder.clone())
    };
    let err = DbPluginDataDirs::new(&env, &FixedClock)
        .ensure("p")
        .unwrap_err();
    assert!(
        err.starts_with("Held: plugin data folder would open the database ("),
        "{err}"
    );
    assert!(!Path::new(&format!("{folder}/plugin-data")).exists());
    let _ = fs::remove_dir_all(root);
}
