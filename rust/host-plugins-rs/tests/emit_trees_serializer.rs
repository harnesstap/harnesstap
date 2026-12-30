//! `emit_host_plugin_trees_for_serializer`, as the Claude Code and Cursor serializers call it
//! (their recorded calls replay in serializers-rs): a pin given as JSON is copied like a
//! `Resource`, a missing or null `origin_ref` reads as one without `@`, and it holds where the
//! pin's fields are not text; a `${PLUGIN_DATA}` folder is made and recorded.

use host_plugins_rs::emit_trees::emit_host_plugin_trees_for_serializer;
use host_plugins_rs::schema_registry::AP_SCHEMA_URL;
use host_plugins_rs::spec_emit::HostPluginLayout;
use serde_json::{Value, json};
use std::fs;

fn paths(files: &[Value]) -> Vec<&str> {
    files.iter().map(|f| f["path"].as_str().unwrap()).collect()
}

#[test]
fn copies_a_json_pin_and_holds_odd_ones() {
    let root = "/tmp/ht-emit-trees-serializer";
    let _ = fs::remove_dir_all(root);
    let home = format!("{root}/home");
    // SAFETY: this test binary runs this one test, on one thread.
    unsafe { std::env::set_var("HARNESSTAP_HOME", format!("{root}/ht")) };
    let tree = format!("{home}/.claude/plugins/cache/mp/p/1.0.0");
    fs::create_dir_all(format!("{tree}/.claude-plugin")).unwrap();
    fs::write(
        format!("{tree}/.claude-plugin/plugin.json"),
        r#"{"name":"p"}"#,
    )
    .unwrap();
    let metadata = json!({ "source_kind": "marketplace", "marketplace_name": "mp", "resolved_version": "1.0.0" });
    let run = |pin: Value| {
        let mut warnings = Vec::new();
        emit_host_plugin_trees_for_serializer(
            &[pin],
            HostPluginLayout::ClaudeCode,
            &home,
            Vec::new(),
            &mut warnings,
            None,
            None,
        )
    };
    let copied = vec![
        ".claude/plugins/cache/mp/p/1.0.0/.claude-plugin/plugin.json",
        ".claude/plugins/installed_plugins.json",
        ".claude/settings.json",
    ];
    for origin in [None, Some(Value::Null), Some(json!("p@mp"))] {
        let mut pin = json!({ "type": "plugin", "name": "p", "metadata": metadata });
        if let Some(origin) = origin {
            pin["origin_ref"] = origin;
        }
        let files = run(pin).unwrap();
        assert_eq!(paths(&files), copied);
        let installed: Value = serde_json::from_str(files[1]["content"].as_str().unwrap()).unwrap();
        assert!(installed["plugins"]["p@mp"].is_array());
    }
    let held = |r: Result<Vec<Value>, String>| r.unwrap_err();
    for (key, value) in [
        ("origin_ref", json!(5)),
        ("origin_ref", json!(["@"])),
        ("name", json!(5)),
        ("type", json!(null)),
    ] {
        let mut pin =
            json!({ "type": "plugin", "name": "p", "origin_ref": "p@mp", "metadata": metadata });
        pin[key] = value;
        let e = held(run(pin));
        assert!(
            e.starts_with(&format!(
                "Held: emit host plugin trees would read the pin's {key}, which is "
            )),
            "{e}"
        );
    }

    // A spec plugin that uses `${PLUGIN_DATA}`: the folder is made under HARNESSTAP_HOME and
    // recorded in its database, as the original does (tests/plugin_data_fixtures.rs replays it).
    fs::write(
        format!("{tree}/plugin.json"),
        json!({ "$schema": AP_SCHEMA_URL, "name": "p" }).to_string(),
    )
    .unwrap();
    fs::write(format!("{tree}/run.sh"), "cd ${PLUGIN_DATA}").unwrap();
    fs::create_dir_all(format!("{root}/ht")).unwrap();
    let conn = rusqlite::Connection::open(format!("{root}/ht/harnesstap.db")).unwrap();
    db_rs::schema::initialize_schema(&conn, db_rs::schema::InitializeSchemaOptions::default())
        .unwrap();
    let files =
        run(json!({ "type": "plugin", "name": "p", "origin_ref": "p@mp", "metadata": metadata }))
            .unwrap();
    assert!(paths(&files).contains(&".claude/plugins/cache/mp/p/1.0.0/run.sh"));
    assert!(
        fs::metadata(format!("{root}/ht/plugin-data/p"))
            .unwrap()
            .is_dir()
    );
    let owner: String = conn
        .query_row(
            "SELECT path FROM plugin_data_dirs WHERE plugin_name = 'p'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(owner, format!("{root}/ht/plugin-data/p"));
    let _ = fs::remove_dir_all(root);
}
