//! Replays Node's `Buffer.from(text, "base64")` (tests/make-base64-fixtures.mjs).

use fs_layer_rs::js_bytes::from_base64;

#[test]
fn from_base64_matches_node() {
    let raw = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/base64.json"
    ))
    .unwrap();
    let cases: Vec<(String, String)> = serde_json::from_str(&raw).unwrap();
    let mut failures = Vec::new();
    for (text, want) in &cases {
        let got: String = from_base64(text)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if &got != want {
            failures.push(format!("{text:?}: {got} want {want}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures[..failures.len().min(20)].join("\n")
    );
    assert_eq!(cases.len(), CASES);
}

const CASES: usize = 6753;
