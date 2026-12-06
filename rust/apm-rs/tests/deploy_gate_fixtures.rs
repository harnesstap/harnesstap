//! Replays tests/fixtures/deploy-gate.json, recorded from `src/services/deploy-gate.ts` under
//! Node on Linux (tests/make-deploy-gate-fixtures.mjs): `gateDeployFiles` (findings or the
//! error it throws), the `ui.warn` messages of `printUnicodeGateWarnings`, and
//! `isPluginProgramFile`.

use apm_rs::deploy_gate::{
    DeployGateError, DeployGateOptions, gate_deploy_files, is_plugin_program_file,
    unicode_gate_warnings,
};
use apm_rs::unicode_scan::{CriticalUnicodeError, UnicodeScanFinding};
use lockfile_rs::{DeployedFile, LockError};
use serde_json::{Value, json};
use std::fs;

fn enc(f: &UnicodeScanFinding) -> Value {
    json!({
        "file": f.file,
        "line": f.line,
        "column": f.column,
        "codepoint": f.codepoint,
        "severity": f.severity.as_str(),
        "category": f.category,
        "description": f.description,
    })
}

fn pairs(value: Option<&Value>) -> Option<Vec<(String, String)>> {
    Some(
        value?
            .as_object()?
            .iter()
            .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
            .collect(),
    )
}

#[test]
fn gate_deploy_files_matches_the_original() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/deploy-gate.json")).expect("fixture");
    let root = std::env::temp_dir().join(format!("deploy-gate-replay-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    for tree in fixture["trees"].as_array().unwrap() {
        let dir = root.join(format!("t{}", tree["index"]));
        fs::create_dir_all(&dir).unwrap();
        if tree["kept"].as_bool().unwrap() {
            fs::create_dir_all(dir.join("kept")).unwrap();
            fs::write(dir.join("kept/on-disk.md"), "kept\n").unwrap();
        }
    }
    let root_str = root.to_str().unwrap().to_owned();
    let cases = fixture["cases"].as_array().unwrap();
    let (mut ok, mut errors) = (0, 0);
    for (i, case) in cases.iter().enumerate() {
        let files: Vec<DeployedFile> = serde_json::from_value(case["files"].clone()).unwrap();
        let options = &case["options"];
        let expected = pairs(options.get("expectedHashes"));
        let managed = pairs(options.get("expectedManagedHashes"));
        let root_path = options["rootPath"]
            .as_str()
            .map(|p| p.replace("<root>", &root_str));
        let force = options["forceUnicode"].as_bool() == Some(true);
        let result = gate_deploy_files(
            &files,
            &DeployGateOptions {
                force_unicode: force,
                verify_hashes: options["verifyHashes"].as_bool() == Some(true),
                expected_hashes: expected.as_deref(),
                expected_managed_hashes: managed.as_deref(),
                root_path: root_path.as_deref(),
            },
        );
        let got = match result {
            Ok(findings) => {
                ok += 1;
                let warns = unicode_gate_warnings(&findings, force);
                assert_eq!(json!(warns), case["warns"], "case {i} warnings");
                json!({ "findings": findings.iter().map(enc).collect::<Vec<_>>() })
            }
            Err(DeployGateError::Unicode(e)) => {
                errors += 1;
                json!({ "error": { "name": CriticalUnicodeError::NAME, "message": e.message() } })
            }
            Err(DeployGateError::Lock(LockError::Integrity(message))) => {
                errors += 1;
                json!({ "error": { "name": "LockIntegrityError", "message": message } })
            }
            Err(DeployGateError::Lock(other)) => panic!("case {i}: unexpected {other:?}"),
        };
        assert_eq!(got, case["result"], "case {i}");
    }
    let _ = fs::remove_dir_all(&root);
    assert_eq!((ok, errors), (92, 172));
}

#[test]
fn is_plugin_program_file_matches_the_original() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/deploy-gate.json")).expect("fixture");
    for pair in fixture["program"].as_array().unwrap() {
        let path = pair[0].as_str().unwrap();
        assert_eq!(
            is_plugin_program_file(path),
            pair[1].as_bool().unwrap(),
            "{path:?}"
        );
    }
}
