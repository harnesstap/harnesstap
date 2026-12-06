//! Replays `make-shared-emit-fixtures.mjs`: `preferSharedSkillEmits`, `skillPlacementsFromPaths`
//! and `flattenUniqueFiles` over random apply results, compared as JSON text so key order
//! counts.

use serde_json::Value;
use serializers_rs::applier::ApplyResult;
use serializers_rs::base::SerializerTarget;
use serializers_rs::shared_emit_paths::{
    flatten_unique_files, prefer_shared_skill_emits, skill_placements_from_paths,
};
use std::collections::{HashMap, HashSet};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/shared-emit.json")).expect("fixture")
}

fn results_in(v: &Value) -> Vec<ApplyResult> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|r| ApplyResult {
            platform_id: r["platformId"].as_str().unwrap().to_owned(),
            files: r["files"].as_array().unwrap().clone(),
            surface_warnings: Vec::new(),
        })
        .collect()
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn prefer_shared_skill_emits_matches_the_original() {
    let fixture = fixture();
    let cases = fixture["prefer"].as_array().unwrap();
    let mut changed = 0;
    for (i, case) in cases.iter().enumerate() {
        let target = if case["target"] == "global" {
            SerializerTarget::Global
        } else {
            SerializerTarget::Project
        };
        let skip: Option<HashSet<String>> = case["skip"]
            .as_array()
            .map(|_| strings(&case["skip"]).into_iter().collect());
        let out = prefer_shared_skill_emits(
            results_in(&case["input"]),
            &strings(&case["platforms"]),
            target,
            skip.as_ref(),
        );
        let got = Value::Array(out.iter().map(ApplyResult::to_value).collect());
        assert_eq!(got.to_string(), case["output"].to_string(), "case {i}");
        changed += usize::from(case["input"] != case["output"]);
    }
    assert_eq!((cases.len(), changed), (400, 171));
}

#[test]
fn skill_placements_from_paths_matches_the_original() {
    for (i, case) in fixture()["placements"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        let paths = strings(&case["paths"]);
        let got = skill_placements_from_paths(paths.iter().map(String::as_str));
        let want: HashMap<String, Vec<String>> = case["output"]
            .as_array()
            .unwrap()
            .iter()
            .map(|pair| (pair[0].as_str().unwrap().to_owned(), strings(&pair[1])))
            .collect();
        assert_eq!(got, want, "case {i}");
    }
}

#[test]
fn flatten_unique_files_matches_the_original() {
    for (i, case) in fixture()["flatten"].as_array().unwrap().iter().enumerate() {
        let got = Value::Array(flatten_unique_files(&results_in(&case["input"])));
        assert_eq!(got.to_string(), case["output"].to_string(), "case {i}");
    }
}
