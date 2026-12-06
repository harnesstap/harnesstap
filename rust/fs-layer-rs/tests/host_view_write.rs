//! `recordHostPluginViewWrite`: an apply wrote a file inside a recorded host plugin folder, so the
//! folder's record gets its hash (`{ ...record, files: { ...record.files, [path]: hash } }`,
//! written back sorted, `legacy` dropped once the record has files). A path in no recorded folder
//! leaves the records file alone.

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use fs_layer_rs::host_plugin_views::{host_plugin_views_path, record_host_plugin_view_write};
use models_rs::{Ctx, SystemClock, UlidIds};
use serde_json::{Value, json};
use std::fs;

#[test]
fn a_write_inside_a_recorded_folder_is_recorded() {
    let dir = std::env::temp_dir().join(format!("ht-view-write-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let ht = dir.join(".ht").to_string_lossy().into_owned();
    let env = move |name: &str| (name == "HARNESSTAP_HOME").then(|| ht.clone());
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
    let db = Db::from_connection(conn, ":memory:");
    let ctx = Ctx {
        db: &db,
        env: &env,
        clock: &SystemClock,
        ids: &UlidIds,
    };
    let path = host_plugin_views_path(&ctx);
    fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
    let records = json!({ "version": 2, "views": {
        "/v/b": { "created": false, "files": { "z.md": "hz" } },
        "/v/a": { "created": true, "files": {}, "legacy": true },
    }});
    fs::write(&path, records.to_string()).unwrap();
    let read = || serde_json::from_str::<Value>(&fs::read_to_string(&path).unwrap()).unwrap();

    record_host_plugin_view_write(&ctx, "/elsewhere/x.md", "h0");
    assert_eq!(read(), records, "a path in no folder");

    record_host_plugin_view_write(&ctx, "/v/b/skills/x/SKILL.md", "h1");
    record_host_plugin_view_write(&ctx, "/v/b/z.md", "h2");
    record_host_plugin_view_write(&ctx, "/v/a/readme.md", "h3");
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        format!(
            "{}\n",
            serde_json::to_string_pretty(&json!({ "version": 2, "views": {
                "/v/a": { "created": true, "files": { "readme.md": "h3" } },
                "/v/b": { "created": false, "files": { "skills/x/SKILL.md": "h1", "z.md": "h2" } },
            }}))
            .unwrap()
        )
    );
    let _ = fs::remove_dir_all(&dir);
}
