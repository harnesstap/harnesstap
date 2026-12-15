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

#[test]
fn installed_plugins_and_manifests_only_json_parse_reads_hold() {
    use host_plugins_rs::claude_installed::get_installed_plugin_install_path;
    use host_plugins_rs::manifest::read_first_host_plugin_manifest;
    let home = format!(
        "{}/ht-installed-hold-{}",
        std::env::temp_dir().display(),
        std::process::id()
    );
    let plugins = format!("{home}/.claude/plugins");
    fs::create_dir_all(format!("{home}/p/.claude-plugin")).unwrap();
    fs::create_dir_all(&plugins).unwrap();
    let installed = format!("{plugins}/installed_plugins.json");
    let manifest = format!("{home}/p/.claude-plugin/plugin.json");
    fs::write(
        &installed,
        r#"{"plugins":{"a@m":[{"installPath":"/x"}]},"x":1e400}"#,
    )
    .unwrap();
    fs::write(&manifest, r#"{"name":"a","x":1e400}"#).unwrap();
    let got = get_installed_plugin_install_path(&home, "a@m", None);
    assert!(matches!(&got, Err(e) if e.name == "Held"), "{got:?}");
    let got = read_first_host_plugin_manifest(&format!("{home}/p"));
    assert!(matches!(&got, Err(e) if e.name == "Held"), "{got:?}");
    // Text neither reads is still no file.
    fs::write(&installed, "{").unwrap();
    fs::write(&manifest, "{").unwrap();
    assert_eq!(
        get_installed_plugin_install_path(&home, "a@m", None).unwrap(),
        None
    );
    assert_eq!(
        read_first_host_plugin_manifest(&format!("{home}/p")).unwrap(),
        None
    );
    let _ = fs::remove_dir_all(&home);
}
