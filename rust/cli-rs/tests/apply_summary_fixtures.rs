//! Replays tests/fixtures/apply-summary.json, recorded from `src/cli/print-apply-summary.ts`
//! under Node on Linux (tests/make-apply-summary-fixtures.mjs): `printApplyPayload` over random
//! payloads and host plugin refresh state, and `printApplyDryRun` with each header form.

use cli_rs::apply_summary::{
    ApplyKeptFile, ApplyPayload, HostPluginView, KeptReason, Line, SkippedRemoval, apply_dry_run,
    apply_payload,
};
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/apply-summary.json")).expect("fixture")
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().map(|s| s.as_str().unwrap().to_owned()).collect())
        .unwrap_or_default()
}

fn count(v: &Value) -> usize {
    v.as_array().map_or(0, Vec::len)
}

fn lines(lines: Vec<Line>) -> Value {
    Value::Array(
        lines
            .into_iter()
            .map(|line| match line {
                Line::Log(text) => json!(["log", text]),
                Line::Warn(text) => json!(["warn", text]),
            })
            .collect(),
    )
}

#[test]
fn apply_payload_matches_the_original() {
    let fixture = fixture();
    let cases = fixture["payloads"].as_array().unwrap();
    for (i, case) in cases.iter().enumerate() {
        let p = &case["payload"];
        let payload = ApplyPayload {
            profile_name: p["profile_name"].as_str().unwrap().to_owned(),
            harness_count: count(&p["harnesses"]),
            file_count: count(&p["files"]),
            written_files: strings(&p["written_files"]),
            removed_files: strings(&p["removed_files"]),
            skipped_removals: p["skipped_removals"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|s| SkippedRemoval {
                    path: s["path"].as_str().unwrap().to_owned(),
                    reason: s["reason"].as_str().unwrap().to_owned(),
                    message: s["message"].as_str().map(str::to_owned),
                    forceable: s["forceable"].as_bool(),
                })
                .collect(),
            snapshot_id: p["snapshot_id"].as_str().map(str::to_owned),
            dry_run: p["dry_run"].as_bool() == Some(true),
        };
        let v = &case["view"];
        let view = HostPluginView {
            replaced: v["replaced"].as_u64().unwrap() as usize,
            removed: v["removed"].as_u64().unwrap() as usize,
            added: v["added"].as_u64().unwrap() as usize,
            pending_kept: strings(&v["pending_kept"]),
            all_kept: strings(&v["all_kept"]),
            force_replace: v["force_replace"].as_bool().unwrap(),
        };
        assert_eq!(
            lines(apply_payload(&payload, &view)),
            case["lines"],
            "case {i}"
        );
    }
    assert_eq!(cases.len(), 500);
}

#[test]
fn apply_dry_run_matches_the_original() {
    for (i, case) in fixture()["dryRuns"].as_array().unwrap().iter().enumerate() {
        let input = &case["input"];
        let keep: Vec<ApplyKeptFile> = input["wouldKeep"]
            .as_array()
            .unwrap()
            .iter()
            .map(|k| ApplyKeptFile {
                path: k["path"].as_str().unwrap().to_owned(),
                reason: if k["reason"] == "modified" {
                    KeptReason::Modified
                } else {
                    KeptReason::Unmanaged
                },
                forceable: true,
            })
            .collect();
        let header = match &input["header"] {
            Value::Bool(false) => None,
            Value::String(text) => Some(text.as_str()),
            _ => Some(cli_rs::apply_summary::DRY_RUN_NOTHING_CHANGED),
        };
        let got = apply_dry_run(
            &strings(&input["wouldWrite"]),
            &strings(&input["wouldRemove"]),
            &keep,
            input["unchanged"].as_u64().unwrap() as usize,
            header,
        );
        assert_eq!(lines(got), case["lines"], "case {i}");
    }
}
