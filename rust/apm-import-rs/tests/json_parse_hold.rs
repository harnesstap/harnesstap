//! A `plugin.json` only `JSON.parse` reads holds: the original takes its identity and never
//! falls through to `apm.yml`.

use apm_import_rs::git_import::peek_apm_package_identity;
use std::fs;

#[test]
fn plugin_json_only_json_parse_reads_holds() {
    let root = format!(
        "{}/ht-peek-hold-{}",
        std::env::temp_dir().display(),
        std::process::id()
    );
    fs::create_dir_all(format!("{root}/.claude-plugin")).unwrap();
    fs::write(format!("{root}/apm.yml"), "name: from-yaml\n").unwrap();
    let plugin_json = format!("{root}/.claude-plugin/plugin.json");
    fs::write(&plugin_json, r#"{"name":"from-json","x":1e400}"#).unwrap();
    let got = peek_apm_package_identity(&root);
    assert!(
        matches!(&got, Err(e) if e.message.starts_with("Held: ")),
        "{got:?}"
    );
    // Text neither reads still falls through to `apm.yml`.
    fs::write(&plugin_json, "{").unwrap();
    let got = peek_apm_package_identity(&root).unwrap();
    assert_eq!(got.name.as_deref(), Some("from-yaml"));
    let _ = fs::remove_dir_all(&root);
}
