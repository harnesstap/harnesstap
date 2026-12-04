//! Replays `make-spec-mcp-fixtures.mjs`: `build_spec_mcp_json` (with and without apm-pack's
//! `carry`), `format_spec_mcp_json`, `format_mcp_extras_toml`, `is_spec_mcp_document` and
//! `has_foreign_placeholder` against the original. A build the recorder marks held must be
//! refused with `SpecMcpError::Held`; every other build must match exactly.

use host_plugins_rs::spec_mcp::{
    SpecMcpError, build_spec_mcp_json, format_mcp_extras_toml, format_spec_mcp_json,
    has_foreign_placeholder, is_spec_mcp_document,
};
use serde_json::{Value, json};

/// `Value` equality ignores object key order; the maps promise `Object.keys` order.
fn key_order(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Array(m.iter().map(|(k, x)| json!([k, key_order(x)])).collect()),
        Value::Array(xs) => Value::Array(xs.iter().map(key_order).collect()),
        other => other.clone(),
    }
}

fn fixture() -> Value {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/spec-mcp.json"
    ))
    .unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn builds_match_the_recording() {
    let f = fixture();
    let (mut matched, mut held, mut tomls) = (0, 0, 0);
    for (i, b) in f["builds"].as_array().unwrap().iter().enumerate() {
        let carry: Vec<&str> = b["carry"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c.as_str().unwrap())
            .collect();
        let got = build_spec_mcp_json(b["servers"].as_object().unwrap(), &carry);
        if b["held"] == true {
            assert!(
                matches!(got, Err(SpecMcpError::Held(_))),
                "build {i}: held by the rule, got {got:?}"
            );
            held += 1;
            continue;
        }
        let built = got.unwrap_or_else(|e| panic!("build {i}: {e:?}"));
        let value = json!({
            "document": built.document,
            "extras": built.extras,
            "warnings": built.warnings,
        });
        assert_eq!(value, b["build"], "build {i}");
        assert_eq!(
            key_order(&value),
            key_order(&b["build"]),
            "build {i}: key order"
        );
        // Key order matters for the written text: compare the bytes.
        assert_eq!(
            format_spec_mcp_json(&built.document),
            b["json"],
            "build {i}: json"
        );
        match b.get("toml") {
            Some(t) => {
                let text = format_mcp_extras_toml(&built.extras).unwrap();
                assert_eq!(Value::from(text), t["ok"], "build {i}: toml");
                tomls += 1;
            }
            None => assert!(built.extras.is_empty(), "build {i}: extras"),
        }
        matched += 1;
    }
    eprintln!("{matched} builds matched ({tomls} toml), {held} held");
    assert_eq!((matched, held, tomls), (4069, 933, 1981));
}

#[test]
fn placeholders_and_spec_documents_match() {
    let f = fixture();
    for p in f["placeholders"].as_array().unwrap() {
        let text = p[0].as_str().unwrap();
        assert_eq!(Value::from(has_foreign_placeholder(text)), p[1], "{text:?}");
    }
    for d in f["specDocs"].as_array().unwrap() {
        assert_eq!(Value::from(is_spec_mcp_document(&d[0])), d[1], "{}", d[0]);
    }
}
