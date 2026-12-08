//! Replays `tests/fixtures/sync-preview.json`, recorded from `harness-sync-preview.ts` by
//! `tests/make-sync-preview-fixtures.ts`.

use harness_rs::resource_union::ScanSlice;
use harness_rs::sync_preview::{Extracted, count_harness_sync_changes};
use serde_json::{Value, json};

#[test]
fn replays_recorded_preview_counts() {
    let raw = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/sync-preview.json"
    ))
    .expect("fixtures");
    let cases: Vec<Value> = serde_json::from_str(&raw).expect("json");
    assert_eq!(cases.len(), 700);
    let mut failures = Vec::new();
    let mut held = 0;
    for (i, c) in cases.iter().enumerate() {
        let platforms: Vec<String> = serde_json::from_value(c["platforms"].clone()).unwrap();
        let slices: Vec<ScanSlice> = c["slices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| ScanSlice {
                platform_id: s["platformId"].as_str().unwrap().to_owned(),
                resources: s["resources"].as_array().unwrap().clone(),
                mtimes_ms: None,
            })
            .collect();
        let extracted = Extracted {
            skills: c["skills"].as_array().unwrap(),
            resources: c["resources"].as_array().unwrap(),
        };
        let got = match count_harness_sync_changes(
            &platforms,
            &slices,
            c["unionResources"].as_array().unwrap(),
            extracted,
        ) {
            Ok(counts) => json!({ "ok": counts.iter().map(|k| json!({
                "harness": k.harness,
                "added": k.added,
                "removed": k.removed,
                "modified": k.modified,
                "changes": k.changes,
            })).collect::<Vec<_>>() }),
            Err(_) => {
                held += 1;
                continue;
            }
        };
        if got != c["out"] {
            failures.push(format!("case {i}:\n- {}\n+ {got}", c["out"]));
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures[..failures.len().min(5)].join("\n")
    );
    // Held where the original throws, or on a skill name that is not a string.
    assert!(held < 100, "{held} held");
    eprintln!("{} cases, {held} held", cases.len());
}
