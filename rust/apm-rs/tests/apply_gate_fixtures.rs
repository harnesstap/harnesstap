//! Replays tests/fixtures/apply-gate.json, recorded under Node on Linux
//! (tests/make-apply-gate-fixtures.mjs): `evaluateApplyPolicy` and `applyExecutableTrustGate`
//! (with `executableTrustResponseFields`) on resolutions of random libraries, in project trees
//! with policies, grants and user configs; and `overlappingDeployedHashes`.

use apm_rs::apply_gate::{
    ApplyPolicyInput, TrustGateInput, apply_executable_trust_gate, evaluate_apply_policy,
    overlapping_deployed_hashes,
};
use apm_rs::executable_trust::TrustError;
use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use models_rs::resource::Resource;
use models_rs::{Ctx, SystemClock, UlidIds};
use resolve_rs::types::ResolutionResult;
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/apply-gate.json")).expect("fixture")
}

/// Whole floats as integers, as `JSON.stringify` writes them.
fn ints(v: Value) -> Value {
    match v {
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() && f.fract() == 0.0 && f.abs() < 9e15 => json!(f as i64),
            _ => Value::Number(n),
        },
        Value::Array(a) => Value::Array(a.into_iter().map(ints).collect()),
        Value::Object(m) => Value::Object(m.into_iter().map(|(k, v)| (k, ints(v))).collect()),
        other => other,
    }
}

fn db(sql: &str) -> Db {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
    // The dump lists tables by name, not in foreign key order.
    conn.execute_batch(&format!(
        "PRAGMA foreign_keys = OFF;\n{sql}\nPRAGMA foreign_keys = ON;"
    ))
    .unwrap();
    Db::from_connection(conn, ":memory:")
}

fn write_tree(root: &str, harnesstap: &str, files: &Value) {
    let _ = std::fs::remove_dir_all(root);
    std::fs::create_dir_all(root).unwrap();
    std::fs::create_dir_all(harnesstap).unwrap();
    for (key, name) in [("policy", "apm-policy.yml"), ("apm", "apm.yml")] {
        if let Some(text) = files[key].as_str() {
            std::fs::write(format!("{root}/{name}"), text).unwrap();
        }
    }
    let config = format!("{harnesstap}/config.jsonc");
    let _ = std::fs::remove_file(&config);
    if let Some(text) = files["user"].as_str() {
        std::fs::write(&config, text).unwrap();
    }
}

fn git_locks(call: &Value) -> Vec<(String, String)> {
    call["gitLocks"]
        .as_array()
        .map(|locks| {
            locks
                .iter()
                .map(|l| {
                    (
                        l["name"].as_str().unwrap().to_owned(),
                        l["repo_url"].as_str().unwrap().to_owned(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn apply_gates_match_the_original() {
    let fixture = fixture();
    let home = fixture["home"].as_str().unwrap();
    let proj = fixture["proj"].as_str().unwrap();
    let pkg = fixture["pkg"].as_str().unwrap();
    let harnesstap = format!("{home}/.harnesstap");
    let _ = std::fs::remove_dir_all(pkg);
    std::fs::create_dir_all(format!("{pkg}/with-bin/bin")).unwrap();
    std::fs::create_dir_all(format!("{pkg}/no-bin")).unwrap();
    let (mut calls, mut opted_in, mut parked) = (0, 0, 0);
    for scenario in fixture["scenarios"].as_array().unwrap() {
        let db = db(scenario["sql"].as_str().unwrap());
        let env = |name: &str| match name {
            "HOME" => Some(home.to_owned()),
            "HARNESSTAP_HOME" => Some(harnesstap.clone()),
            _ => None,
        };
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &SystemClock,
            ids: &UlidIds,
        };
        for (k, call) in scenario["calls"].as_array().unwrap().iter().enumerate() {
            let root = format!("{proj}/{k}");
            write_tree(&root, &harnesstap, &call["files"]);
            let resolution: ResolutionResult =
                serde_json::from_value(call["resolution"].clone()).unwrap();
            let resources: Vec<Resource> = resolution
                .resources
                .iter()
                .map(|r| r.resource.clone())
                .collect();
            let locks = git_locks(call);
            let evaluation = evaluate_apply_policy(
                &ctx,
                ApplyPolicyInput {
                    project_root: &root,
                    resolution: &resolution,
                    resources: &resources,
                    apm_dependencies: &[],
                    mcp_dependencies: &[],
                    git_locks: &locks,
                    pin: None,
                },
            )
            .unwrap();
            assert_eq!(
                serde_json::to_value(&evaluation).unwrap(),
                call["policy"],
                "{root}"
            );
            let gate = apply_executable_trust_gate(
                &ctx,
                TrustGateInput {
                    project_root: &root,
                    resolution: &resolution,
                    resources: &resources,
                    git_locks: &locks,
                    loaded: None,
                    harnesstap_dir: &harnesstap,
                    cwd: "/",
                },
            )
            .unwrap();
            let ids: Vec<Value> = resources.iter().map(|r| json!(r.id)).collect();
            let mut got = gate.to_json(&ids);
            got["response"] = gate.response_fields();
            assert_eq!(ints(got), call["gate"], "{root}");
            calls += 1;
            opted_in += usize::from(gate.opted_in);
            parked += usize::from(!gate.parked.is_empty());
        }
    }
    let _ = std::fs::remove_dir_all(proj);
    let _ = std::fs::remove_dir_all(pkg);
    assert_eq!((calls, opted_in, parked), (230, 163, 72));
}

#[test]
fn overlapping_deployed_hashes_match_the_original() {
    let fixture = fixture();
    let pairs = |v: &Value| -> Vec<(String, String)> { serde_json::from_value(v.clone()).unwrap() };
    for case in fixture["overlap"].as_array().unwrap() {
        let files: Vec<String> = serde_json::from_value(case["files"].clone()).unwrap();
        assert_eq!(
            overlapping_deployed_hashes(&pairs(&case["expected"]), &files),
            pairs(&case["out"])
        );
    }
}

#[test]
fn a_gated_type_the_gate_does_not_know_is_held() {
    let resolution: ResolutionResult = serde_json::from_value(json!({
        "root": { "name": "r", "version": "1.0.0", "pluginId": "r", "ephemeral": false },
        "selected": [
            { "name": "r", "version": "1.0.0", "pluginId": "r", "depth": 0, "declarationIndex": 0,
              "constraints": [], "reason": "root", "path": [], "source": "local" },
            { "name": "d", "version": "1.0.0", "pluginId": "d", "depth": 1, "declarationIndex": 0,
              "constraints": [], "reason": "mediation", "path": ["r"], "source": "local" }
        ],
        "resources": [],
        "decisions": [{ "key": "weird:x", "winner": { "pluginName": "d", "pluginVersion": "1.0.0", "depth": 1 }, "losers": [], "reason": "only-candidate" }],
        "warnings": []
    }))
    .unwrap();
    let resource: Resource = serde_json::from_value(json!({
        "id": "x", "type": "weird", "name": "x", "description": "", "content": "", "metadata": {},
        "source": "manual", "namespace": "", "origin_kind": "manual", "origin_ref": "",
        "content_hash": "", "content_blob_ref": "", "created_at": "", "updated_at": ""
    }))
    .unwrap();
    let root = "/tmp/ht-apply-gate-held";
    let _ = std::fs::remove_dir_all(root);
    std::fs::create_dir_all(root).unwrap();
    std::fs::write(
        format!("{root}/apm.yml"),
        "name: demo\nversion: 1.0.0\nexecutables:\n  allow:\n    d: { hooks: true }\n",
    )
    .unwrap();
    let db = db("");
    let env = |_: &str| None;
    let ctx = Ctx {
        db: &db,
        env: &env,
        clock: &SystemClock,
        ids: &UlidIds,
    };
    let got = apply_executable_trust_gate(
        &ctx,
        TrustGateInput {
            project_root: root,
            resolution: &resolution,
            resources: &[resource],
            git_locks: &[],
            loaded: None,
            harnesstap_dir: root,
            cwd: "/",
        },
    );
    let _ = std::fs::remove_dir_all(root);
    assert!(matches!(got, Err(TrustError::Held(_))), "{got:?}");
}

/// The pin reaches the policy load: a hash the policy file does not have fails the evaluation.
#[test]
fn the_policy_pin_is_checked() {
    let resolution: ResolutionResult = serde_json::from_value(json!({
        "root": { "name": "r", "version": "1.0.0", "pluginId": "r", "ephemeral": false },
        "selected": [], "resources": [], "decisions": [], "warnings": []
    }))
    .unwrap();
    let root = "/tmp/ht-apply-gate-pin";
    let _ = std::fs::remove_dir_all(root);
    std::fs::create_dir_all(root).unwrap();
    std::fs::write(
        format!("{root}/apm-policy.yml"),
        "name: org\nversion: 1.0.0\n",
    )
    .unwrap();
    let db = db("");
    let env = |_: &str| None;
    let ctx = Ctx {
        db: &db,
        env: &env,
        clock: &SystemClock,
        ids: &UlidIds,
    };
    let evaluate = |pin| {
        let e = evaluate_apply_policy(
            &ctx,
            ApplyPolicyInput {
                project_root: root,
                resolution: &resolution,
                resources: &[],
                apm_dependencies: &[],
                mcp_dependencies: &[],
                git_locks: &[],
                pin,
            },
        )
        .unwrap();
        serde_json::to_value(e).unwrap()["status"].clone()
    };
    let pin = apm_rs::policy::parse_apm_policy_pin(Some(&json!({ "hash": "sha256:00" }))).unwrap();
    assert_eq!(evaluate(None), json!("evaluated"));
    assert_eq!(evaluate(pin), json!("failed"));
    let _ = std::fs::remove_dir_all(root);
}
