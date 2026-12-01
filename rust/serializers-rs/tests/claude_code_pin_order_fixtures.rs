//! Replays tests/fixtures/claude-code-pin-order.json, recorded by
//! tests/make-claude-code-pin-order-fixtures.mjs: Claude Code `serialize` at home where a plugin
//! whose pin check throws sits among host plugin pins. The pins before it are copied first, so
//! their throw or warnings come before the pin check's TypeError; results, errors and warnings
//! must all match.

use serde_json::{Value, json};
use serializers_rs::base::{SerializeOptions, SerializerTarget};
use serializers_rs::claude_code::ClaudeCodeSerializer;
use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::PermissionsExt;

#[test]
fn replays_a_throwing_pin_check_among_pins() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/claude-code-pin-order.json")).unwrap();
    let home = fixture["home"].as_str().unwrap();
    // SAFETY: this test binary runs this one test, on one thread.
    unsafe {
        std::env::set_var("HOME", home);
        std::env::set_var("HARNESSTAP_HOME", format!("{home}/.harnesstap"));
    }
    let cases = fixture["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 400);
    let mut bad = Vec::new();
    for (i, c) in cases.iter().enumerate() {
        let _ = fs::remove_dir_all(home);
        let tree = c["tree"].as_array().unwrap();
        for e in tree {
            let path = e["path"].as_str().unwrap();
            fs::create_dir_all(std::path::Path::new(path).parent().unwrap()).unwrap();
            fs::write(path, e["text"].as_str().unwrap()).unwrap();
            if let Some(mode) = e["mode"].as_u64() {
                fs::set_permissions(path, fs::Permissions::from_mode(mode as u32)).unwrap();
            }
        }
        let warnings = RefCell::new(Vec::new());
        let options = SerializeOptions {
            target: Some(SerializerTarget::Global),
            project_root: Some(home),
            surface_warnings: Some(&warnings),
            ..SerializeOptions::default()
        };
        let resources = c["resources"].as_array().unwrap();
        let got = match ClaudeCodeSerializer::new().serialize(resources, home, &options) {
            Ok(files) => json!({ "result": files }),
            Err(e) => json!({ "error": e }),
        };
        let mut got = got;
        got["warnings"] = Value::Array(warnings.take());
        let want = &c["out"];
        if emit_rs::json::stringify(&got, "") != emit_rs::json::stringify(want, "") {
            bad.push(format!("case {i}: want {want}\n got {got}"));
        }
        for e in tree {
            if e["mode"].is_u64() {
                let path = e["path"].as_str().unwrap();
                fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
            }
        }
    }
    let _ = fs::remove_dir_all(home);
    assert!(
        bad.is_empty(),
        "{} differ:\n{}",
        bad.len(),
        bad.iter().take(3).cloned().collect::<Vec<_>>().join("\n")
    );
}
