//! Replays `tests/fixtures/resource-union.json`, recorded from `harness-resource-union.ts` and
//! `reference-resources.ts` by `tests/make-resource-union-fixtures.ts`.

use std::collections::HashMap;

use harness_rs::resource_union::*;
use serde_json::{Value, json};

fn result(r: Result<Value, Held>) -> Value {
    match r {
        Ok(v) => json!({ "ok": v }),
        Err(Held) => json!({ "err": "TypeError" }),
    }
}

fn slice(value: &Value) -> ScanSlice {
    ScanSlice {
        platform_id: value["platformId"].as_str().unwrap().to_owned(),
        resources: value["resources"].as_array().unwrap().clone(),
        mtimes_ms: value.get("mtimes").map(|entries| {
            let mut map = HashMap::new();
            for e in entries.as_array().unwrap() {
                map.insert(e[0].as_str().unwrap().to_owned(), e[1].as_f64().unwrap());
            }
            map
        }),
    }
}

fn arr(value: &Value) -> &[Value] {
    value.as_array().unwrap()
}

#[test]
fn replays_recorded_union_calls() {
    let raw = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/resource-union.json"
    ))
    .expect("fixtures");
    let cases: Vec<Value> = serde_json::from_str(&raw).expect("json");
    assert_eq!(cases.len(), 2420);
    let mut failures = Vec::new();
    for (i, c) in cases.iter().enumerate() {
        let got = match c["fn"].as_str().unwrap() {
            "identity" => json!(resource_identity(&c["resource"])),
            "fingerprint" => result(resource_fingerprint(&c["resource"]).map(Value::String)),
            "union" => {
                let slices: Vec<ScanSlice> = arr(&c["slices"]).iter().map(slice).collect();
                result(union_harness_resources(&slices).map(|u| {
                    let conflicts: Vec<Value> = u
                        .conflicts
                        .iter()
                        .map(|k| {
                            json!({
                                "identity": k.identity,
                                "winnerPlatformId": k.winner_platform_id,
                                "loserPlatformId": k.loser_platform_id,
                            })
                        })
                        .collect();
                    json!({ "resources": u.resources, "conflicts": conflicts })
                }))
            }
            "portable" => result(to_portable_emit_resources(arr(&c["resources"])).map(Value::from)),
            "merge" => {
                let merged = merge_reference_resource_inputs(arr(&c["main"]), arr(&c["plugin"]));
                let lacks = main_scan_lacks_plugin_skills(arr(&c["main"]), arr(&c["plugin"]));
                if lacks != c["lacks"].as_bool().unwrap() {
                    failures.push(format!("case {i} lacks: expected {}", c["lacks"]));
                }
                Value::from(merged)
            }
            other => panic!("unknown fn {other}"),
        };
        // Compared as text, so key order counts.
        let (want, have) = (c["out"].to_string(), got.to_string());
        if want != have {
            failures.push(format!("case {i} {}:\n- {want}\n+ {have}", c["fn"]));
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures[..failures.len().min(5)].join("\n")
    );
}
