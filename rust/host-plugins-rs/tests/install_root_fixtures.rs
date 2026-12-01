//! Replays tests/fixtures/install-root.json, recorded from the original
//! `isPluginInstallRoot` by tests/make-install-root-fixtures.mjs: each case's
//! folder is rebuilt at its recorded path.

use host_plugins_rs::install_root::is_plugin_install_root;
use host_plugins_rs::runtime_modules::HELD_PREFIX;
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const ROOT: &str = "/tmp/ht-install-root";
const HELD: usize = 42;

fn make_writable(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.is_dir() {
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o755));
        if let Ok(read) = fs::read_dir(path) {
            for entry in read.flatten() {
                make_writable(&entry.path());
            }
        }
    }
}

fn rebuild(entries: &[Value]) {
    for e in entries {
        let path = e["path"].as_str().unwrap();
        fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
        match e["kind"].as_str().unwrap() {
            "dir" => fs::create_dir_all(path).unwrap(),
            "link" => std::os::unix::fs::symlink(e["target"].as_str().unwrap(), path).unwrap(),
            _ => {}
        }
    }
    for e in entries.iter().filter(|e| e["kind"] == "file") {
        let path = e["path"].as_str().unwrap();
        fs::write(
            path,
            fs_layer_rs::js_bytes::from_base64(e["text"].as_str().unwrap()),
        )
        .unwrap();
        let mode = e["mode"].as_u64().unwrap() as u32;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }
}

#[test]
fn replays_is_plugin_install_root() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/install-root.json")).unwrap();
    assert_eq!(cases.len(), 1800);
    make_writable(Path::new(ROOT));
    let _ = fs::remove_dir_all(ROOT);
    let mut bad = Vec::new();
    let mut held = 0;
    for (i, c) in cases.iter().enumerate() {
        rebuild(c["entries"].as_array().unwrap());
        let want = c["out"].as_bool().unwrap();
        match is_plugin_install_root(c["query"].as_str().unwrap()) {
            Ok(got) if got == want => {}
            Err(e) if e.starts_with(HELD_PREFIX) && c["mayHold"] == true => held += 1,
            got => bad.push(format!("case {i} {}: want {want}, got {got:?}", c["query"])),
        }
    }
    make_writable(Path::new(ROOT));
    let _ = fs::remove_dir_all(ROOT);
    assert!(bad.is_empty(), "{} bad:\n{}", bad.len(), bad.join("\n"));
    assert_eq!(held, HELD);
}
