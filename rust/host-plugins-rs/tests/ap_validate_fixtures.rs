//! Replays tests/fixtures/ap-validate.json, recorded from
//! `src/services/agent-plugins/validate.ts` under Node
//! (tests/make-ap-validate-fixtures.mjs): every manifest through `diagnoseApManifest`
//! in both modes, `validateApManifest` and `withDefaultedApSchema`, with the line the
//! original writes to stderr under `--verbose`. Top-level keys are compared in order.

use host_plugins_rs::ap_validate::{
    ApManifestMode, ManifestValidationError, diagnose_ap_manifest, validate_ap_manifest,
    with_defaulted_ap_schema,
};
use serde_json::{Map, Value, json};

fn entries(map: &Map<String, Value>) -> Value {
    Value::Array(
        emit_rs::js::ordered_entries(map)
            .into_iter()
            .map(|(k, v)| json!([k, v]))
            .collect(),
    )
}

fn diagnose(manifest: &Value, mode: ApManifestMode) -> Value {
    let d = diagnose_ap_manifest(manifest, mode);
    if let Some(m) = &d.manifest {
        let keys: Vec<&String> = m.keys().collect();
        let ordered: Vec<&String> = emit_rs::js::ordered_entries(m)
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(keys, ordered, "the diagnosis keeps JavaScript's key order");
    }
    json!({
        "manifest": d.manifest.as_ref().map(entries),
        "fatal": d.fatal,
        "reported": d.reported,
    })
}

fn validate(manifest: &Value) -> Value {
    match validate_ap_manifest(manifest) {
        Ok(()) => json!({ "ok": true }),
        Err(e) => {
            assert_eq!(e.to_string(), e.message());
            json!({ "err": {
                "name": ManifestValidationError::NAME,
                "message": e.message(),
                "problems": e.problems,
            } })
        }
    }
}

fn defaulted(manifest: &Value, verbose: bool) -> Value {
    let out = with_defaulted_ap_schema(manifest);
    let shown = match &out.manifest {
        Value::Object(m) => entries(m),
        other => other.clone(),
    };
    let stderr: Vec<String> = if verbose {
        out.notice.iter().cloned().collect()
    } else {
        Vec::new()
    };
    json!({
        "manifest": shown,
        "same": out.notice.is_none(),
        "defaulted": out.defaulted,
        "upgradedFrom": out.upgraded_from,
        "stderr": stderr,
    })
}

#[test]
fn replays_recorded_manifest_checks() {
    let raw = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/ap-validate.json"
    ))
    .expect("fixture");
    let cases: Vec<Value> = serde_json::from_str(&raw).expect("json");
    for (i, case) in cases.iter().enumerate() {
        let manifest: Value =
            serde_json::from_str(case["text"].as_str().expect("text")).expect("manifest");
        assert_eq!(
            diagnose(&manifest, ApManifestMode::Import),
            case["import"],
            "case {i} import"
        );
        assert_eq!(
            diagnose(&manifest, ApManifestMode::Strict),
            case["strict"],
            "case {i} strict"
        );
        assert_eq!(validate(&manifest), case["validate"], "case {i} validate");
        assert_eq!(
            defaulted(&manifest, false),
            case["defaulted"],
            "case {i} defaulted"
        );
        assert_eq!(
            defaulted(&manifest, true),
            case["verbose"],
            "case {i} verbose"
        );
    }
    assert_eq!(cases.len(), 3015);
}
