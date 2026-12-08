//! Replays `tests/fixtures/instruction-links.json`, recorded from `instruction-file-links.ts`
//! by `tests/make-instruction-links-fixtures.ts`.

use harness_rs::instruction_links::{LinkMode, pair_instruction_files};
use serde_json::{Value, json};

#[test]
fn replays_recorded_pairings() {
    let raw = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/instruction-links.json"
    ))
    .expect("fixtures");
    let cases: Vec<Value> = serde_json::from_str(&raw).expect("json");
    assert_eq!(cases.len(), 1200);
    let mut failures = Vec::new();
    for (i, c) in cases.iter().enumerate() {
        let mode = match c["mode"].as_str().unwrap() {
            "copy" => LinkMode::Copy,
            "symlink" => LinkMode::Symlink,
            _ => LinkMode::Clone,
        };
        let got = match pair_instruction_files(c["files"].as_array().unwrap(), mode) {
            Ok(paired) => {
                let links: Vec<Value> = paired
                    .links
                    .iter()
                    .map(|l| json!({ "path": l.path, "target": l.target }))
                    .collect();
                json!({ "ok": { "files": paired.files, "links": links } })
            }
            Err(_) => json!({ "err": "TypeError" }),
        };
        // Compared as text, so key order and file order count.
        let (want, have) = (c["out"].to_string(), got.to_string());
        if want != have {
            failures.push(format!("case {i}:\n- {want}\n+ {have}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures[..failures.len().min(5)].join("\n")
    );
}
