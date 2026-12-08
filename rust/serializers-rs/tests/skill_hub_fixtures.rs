//! Replays `tests/fixtures/skill-hub.json`, recorded from `host-plugin-material.ts` by
//! `tests/make-skill-hub-fixtures.ts`.

use serde_json::{Value, json};
use serializers_rs::base::SerializerTarget;
use serializers_rs::host_plugin_material::{
    ExtractedSkill, native_skill_dir, plan_plugin_skill_hub, portable_harnesses_for_plugin_fanout,
};

fn target(value: &Value) -> SerializerTarget {
    if value == "global" {
        SerializerTarget::Global
    } else {
        SerializerTarget::Project
    }
}

#[test]
fn replays_recorded_skill_hub_plans() {
    let raw = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/skill-hub.json"
    ))
    .expect("fixtures");
    let fixture: Value = serde_json::from_str(&raw).expect("json");
    let mut failures = Vec::new();
    for c in fixture["native"].as_array().unwrap() {
        let got = native_skill_dir(c["id"].as_str().unwrap(), target(&c["target"]));
        if json!(got) != c["out"] {
            failures.push(format!("native {c}: got {got:?}"));
        }
    }
    let cases = fixture["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 800);
    for (i, c) in cases.iter().enumerate() {
        let platforms: Vec<String> = serde_json::from_value(c["platforms"].clone()).unwrap();
        let portable = portable_harnesses_for_plugin_fanout(&platforms);
        if json!(portable) != c["portable"] {
            failures.push(format!("case {i} portable: got {portable:?}"));
        }
        let skills: Vec<ExtractedSkill> = c["skills"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| ExtractedSkill {
                name: s["name"].as_str().unwrap().to_owned(),
                source_dir: s["sourceDir"].as_str().unwrap().to_owned(),
            })
            .collect();
        let plans: Vec<Value> = plan_plugin_skill_hub(&skills, &portable, target(&c["target"]))
            .iter()
            .map(|p| {
                json!({ "destDir": p.dest_dir, "sourceDir": p.source_dir, "skillMdPath": p.skill_md_path })
            })
            .collect();
        let (want, have) = (c["plans"].to_string(), json!(plans).to_string());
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
