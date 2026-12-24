//! Replays tests/fixtures/source-root.json, recorded from the original
//! `hostPluginSourceRoot` by tests/make-source-root-fixtures.mjs: each case's
//! home is rebuilt at its recorded path and removed after.

mod common;

use host_plugins_rs::install_root::host_plugin_source_root;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

const ROOT: &str = "/tmp/ht-source-root";

/// A marketplace named after an `Object.prototype` property makes the
/// original iterate a function and throw a TypeError whose wording is the
/// engine's own (V8 names the expression, JavaScriptCore the value).
/// `plugin-model-rs` keeps the JavaScriptCore wording; both are the same throw
/// (see tests/native_root_fixtures.rs).
fn same_not_iterable(got: &Value, want: &Value) -> bool {
    let not_iterable = |v: &Value| {
        v["error"]
            .as_str()
            .is_some_and(|e| e.ends_with(" is not iterable"))
    };
    not_iterable(got) && not_iterable(want)
}

/// Every folder and file gets the recorder's fixed mtime (see the recorder).
fn fix_times(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path).unwrap().flatten() {
            fix_times(&entry.path());
        }
    }
    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_767_225_600);
    fs::File::open(path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_accessed(time).set_modified(time))
        .unwrap();
}

/// The port's error is `${name}: ${message}`; the recorder kept the message.
fn recorded_message(e: &str) -> &str {
    if e.starts_with("Held: ") {
        return e;
    }
    e.strip_prefix("TypeError: ")
        .or_else(|| e.strip_prefix("Error: "))
        .unwrap_or_else(|| panic!("an error without its name: {e}"))
}

#[test]
fn replays_host_plugin_source_root() {
    if !common::case_sensitive("ht-source_root") {
        return;
    }
    let fixture: Value = serde_json::from_str(include_str!("fixtures/source-root.json")).unwrap();
    let cwd = fixture["cwd"].as_str().unwrap();
    let cases = fixture["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 1200);
    let _ = fs::remove_dir_all(ROOT);
    let mut bad = Vec::new();
    for (i, c) in cases.iter().enumerate() {
        fs::create_dir_all(cwd).unwrap();
        let entries = c["entries"].as_array().unwrap();
        for e in entries.iter().filter(|e| e["kind"] == "dir") {
            fs::create_dir_all(e["path"].as_str().unwrap()).unwrap();
        }
        for e in entries.iter().filter(|e| e["kind"] != "dir") {
            let path = e["path"].as_str().unwrap();
            fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
            if e["kind"] == "file" {
                fs::write(path, e["text"].as_str().unwrap()).unwrap();
            } else {
                std::os::unix::fs::symlink(e["target"].as_str().unwrap(), path).unwrap();
            }
        }
        fix_times(Path::new(ROOT));
        let ht = c["htEnv"].as_str().map(str::to_owned);
        let env = move |k: &str| {
            if k == "HARNESSTAP_HOME" {
                ht.clone()
            } else {
                None
            }
        };
        let got = match host_plugin_source_root(
            &env,
            c["metadata"].get("resolved_version"),
            c["ref"].as_str().unwrap(),
            c["home"].as_str().unwrap(),
            cwd,
        ) {
            Ok(Some(path)) => Value::String(path),
            Ok(None) => Value::Null,
            Err(e) => json!({ "error": recorded_message(&e) }),
        };
        if got != c["out"] && !same_not_iterable(&got, &c["out"]) {
            bad.push(format!(
                "case {i} {}: want {}, got {got}",
                c["ref"], c["out"]
            ));
        }
        let _ = fs::remove_dir_all(ROOT);
    }
    assert!(bad.is_empty(), "{} bad:\n{}", bad.len(), bad.join("\n"));
}
