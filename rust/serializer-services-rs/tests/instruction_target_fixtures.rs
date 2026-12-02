//! Replays tests/fixtures/instruction-target.json, recorded from `instruction-target.ts`
//! under Node by tests/make-instruction-target-fixtures.mjs: which resources
//! `filterInstructionsForTargetPath` keeps, by index.

use serde_json::Value;
use serializer_services_rs::instruction_target::filter_instructions_for_target_path;

#[test]
fn replays_recorded_instruction_target_calls() {
    let raw = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/instruction-target.json"
    ))
    .expect("fixtures");
    let cases: Vec<Value> = serde_json::from_str(&raw).expect("json");
    assert_eq!(cases.len(), 800);
    let mut failures = Vec::new();
    for (i, c) in cases.iter().enumerate() {
        let resources = c["resources"].as_array().unwrap();
        let allowed: Vec<&str> = c["allowed"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_str().unwrap())
            .collect();
        let kept: Vec<usize> = filter_instructions_for_target_path(resources, &allowed)
            .iter()
            .map(|k| resources.iter().position(|r| std::ptr::eq(r, *k)).unwrap())
            .collect();
        if Value::from(kept.clone()) != c["kept"] {
            failures.push(format!("#{i} {c}\n  got {kept:?}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} differ:\n{}",
        failures.len(),
        failures
            .iter()
            .take(6)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
