//! The recordings were made on Linux. On macOS some answers of the original differ: `/tmp` is a
//! link there and the disk ignores case. `fixtures/macos` holds those (`make-macos-overlays.py`).

use serde_json::Value;

/// A recording as the original answers on this system.
pub fn on_this_system(mut fixture: Value, name: &str) -> Value {
    if cfg!(target_os = "macos") {
        let file = format!(
            "{}/tests/fixtures/macos/{name}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let overlay: Vec<(Vec<Value>, Value)> =
            serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        for (path, value) in overlay {
            let mut at = &mut fixture;
            for step in &path {
                at = match step {
                    Value::String(key) => at.get_mut(key).unwrap(),
                    i => at.get_mut(i.as_u64().unwrap() as usize).unwrap(),
                };
            }
            *at = value;
        }
    }
    fixture
}
