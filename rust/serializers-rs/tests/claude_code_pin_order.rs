//! A plugin whose pin check throws (an `origin_ref` that is neither text nor a list): the
//! original throws there. Before any pin nothing was copied, so the throw is the outcome, as
//! recorded in tests/fixtures/claude-code.json. After a pin, the original has already copied
//! and registered that pin into the files it then drops; the port holds instead of guessing.

use serde_json::{Value, json};
use serializers_rs::base::{SerializeOptions, SerializerTarget};
use serializers_rs::claude_code::ClaudeCodeSerializer;

#[test]
fn a_throwing_pin_check_after_a_pin_is_held() {
    let home = "/tmp/ht-claude-code-pin-order";
    let _ = std::fs::remove_dir_all(home);
    std::fs::create_dir_all(home).unwrap();
    // SAFETY: this test binary runs this one test, on one thread.
    unsafe { std::env::set_var("HARNESSTAP_HOME", format!("{home}/.harnesstap")) };
    let pin = json!({ "type": "plugin", "name": "alpha", "content": "", "origin_ref": "alpha@m", "metadata": {} });
    let throws =
        json!({ "type": "plugin", "name": "beta", "content": "", "origin_ref": 5, "metadata": {} });
    let options = SerializeOptions {
        target: Some(SerializerTarget::Global),
        project_root: Some(home),
        ..SerializeOptions::default()
    };
    let serialize = |resources: &[Value]| {
        ClaudeCodeSerializer::new()
            .serialize(resources, home, &options)
            .unwrap_err()
    };
    assert_eq!(
        serialize(&[throws.clone(), pin.clone()]),
        "TypeError: origin.includes is not a function"
    );
    assert_eq!(
        serialize(&[pin, throws]),
        "Held: claude-code would copy the host plugins before a plugin whose pin check throws"
    );
    let _ = std::fs::remove_dir_all(home);
}
