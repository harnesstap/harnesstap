//! A Cursor MCP folder manifest only `JSON.parse` reads holds: the original takes its ref,
//! where a refusal would fall back to the folder name.

use host_plugins_rs::cursor_inventory::list_cursor_plugin_installs;
use std::fs;

#[test]
fn cursor_mcp_manifest_only_json_parse_reads_holds() {
    let home = format!(
        "{}/ht-cursor-hold-{}",
        std::env::temp_dir().display(),
        std::process::id()
    );
    let folder = format!("{home}/.cursor/projects/mcps/plugin-a-a");
    fs::create_dir_all(&folder).unwrap();
    let manifest = format!("{folder}/SERVER_METADATA.json");
    fs::write(&manifest, r#"{"pluginRef":"b@m","x":"\ud800"}"#).unwrap();
    let got = list_cursor_plugin_installs(&home).map_err(|e| format!("{}: {}", e.name, e.message));
    assert!(matches!(&got, Err(e) if e.starts_with("Held: ")), "{got:?}");
    // Text neither reads still falls back to the folder name.
    fs::write(&manifest, "{").unwrap();
    let got = list_cursor_plugin_installs(&home).unwrap();
    assert_eq!(
        got.iter().map(|r| r.reference.as_str()).collect::<Vec<_>>(),
        ["a@cursor"]
    );
    let _ = fs::remove_dir_all(&home);
}
