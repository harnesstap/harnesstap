//! Replays `tests/fixtures/claude-plugin-extensions.json` (recorded by
//! `make-claude-plugin-extensions-fixtures.mjs`): each tree is rebuilt at the recorded root and
//! `apply_claude_plugin_extensions` must give the same files, byte for byte, or the same error.
//! A hold is accepted only where the recorder marked the scenario `mayHold`.

use serde_json::Value;
use serializers_rs::HELD_PREFIX;
use serializers_rs::claude_plugin_extensions::apply_claude_plugin_extensions;
use std::fs;

struct NoEnv;
impl db_rs::paths::Env for NoEnv {
    fn var(&self, _: &str) -> Option<String> {
        None
    }
}

#[test]
fn apply_claude_plugin_extensions_matches_the_recording() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/claude-plugin-extensions.json"
    ))
    .unwrap();
    let fixture: Value = serde_json::from_str(&text).unwrap();
    let root = fixture["root"].as_str().unwrap();
    let (mut matched, mut errors, mut held) = (0, 0, 0);
    for (i, s) in fixture["scenarios"].as_array().unwrap().iter().enumerate() {
        let _ = fs::remove_dir_all(root);
        fs::create_dir_all(root).unwrap();
        for op in s["ops"].as_array().unwrap() {
            let path = format!("{root}/{}", op[1].as_str().unwrap());
            if op[0] == "dir" {
                let _ = fs::remove_file(&path);
                let _ = fs::remove_dir_all(&path);
                fs::create_dir_all(&path).unwrap();
            } else {
                fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
                let _ = fs::write(&path, op[2].as_str().unwrap());
            }
        }
        let files = s["files"].as_array().unwrap().clone();
        match apply_claude_plugin_extensions(&NoEnv, files, &s["config"], root) {
            Err(e) if e.starts_with(HELD_PREFIX) => {
                let may_hold = s["mayHold"].as_array().is_some_and(|f| !f.is_empty());
                assert!(may_hold, "scenario {i}: held where nothing may hold: {e}");
                if std::env::var_os("SHOW_HELD").is_some() {
                    eprintln!("HELD {e}");
                }
                held += 1;
            }
            Err(e) => {
                assert_eq!(
                    Some(e.as_str()),
                    s["result"]["err"].as_str(),
                    "scenario {i}"
                );
                errors += 1;
            }
            Ok(got) => {
                assert_eq!(Value::Array(got), s["result"]["ok"], "scenario {i}");
                matched += 1;
            }
        }
    }
    let _ = fs::remove_dir_all(root);
    eprintln!("{matched} matched, {errors} errors matched, {held} held");
    assert_eq!((matched, errors, held), (425, 76, 99), "counts");
}
