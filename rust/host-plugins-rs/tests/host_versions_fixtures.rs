//! Replays tests/fixtures/host-versions.json, recorded from the original
//! src/services/host-plugin-versions.ts by tests/make-host-versions-fixtures.mjs.

use host_plugins_rs::host_versions::{
    is_cache_version_directory_name, resolved_version_from_install_root,
    sort_host_plugin_version_names,
};
use serde_json::Value;

fn fixture() -> Value {
    let text = include_str!("fixtures/host-versions.json");
    serde_json::from_str(text).unwrap()
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap()
}

#[test]
fn replays_cache_version_directory_names() {
    let f = fixture();
    let cases = f["isCache"].as_array().unwrap();
    assert_eq!(cases.len(), 1500);
    let bad: Vec<_> = cases
        .iter()
        .filter(|c| is_cache_version_directory_name(s(&c["name"])) != c["out"].as_bool().unwrap())
        .collect();
    assert!(bad.is_empty(), "{bad:?}");
}

#[test]
fn replays_resolved_version_from_install_root() {
    let f = fixture();
    let cases = f["resolved"].as_array().unwrap();
    assert_eq!(cases.len(), 1500);
    let bad: Vec<_> = cases
        .iter()
        .filter(|c| {
            resolved_version_from_install_root(s(&c["root"]), c["manifest"].as_str())
                != s(&c["out"])
        })
        .collect();
    assert!(bad.is_empty(), "{bad:?}");
}

#[test]
fn replays_sort_host_plugin_version_names() {
    let f = fixture();
    let cases = f["sorted"].as_array().unwrap();
    assert_eq!(cases.len(), 1500);
    let bad: Vec<_> = cases
        .iter()
        .filter(|c| {
            let list: Vec<String> = c["list"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| s(v).to_string())
                .collect();
            let want: Vec<String> = c["out"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| s(v).to_string())
                .collect();
            sort_host_plugin_version_names(&list) != want
        })
        .collect();
    assert!(bad.is_empty(), "{} bad, first {:?}", bad.len(), bad.first());
}
