//! Replays tests/fixtures/agent-bridge.json, recorded from `agent-bridge.ts` under Node by
//! tests/make-agent-bridge-fixtures.mjs: every export's result in its JSON form, or the
//! error's name and message.

use std::fs;

use serde_json::{Value, json};
use serializer_services_rs::agent_bridge::*;

fn agent_json(a: &CanonicalAgent) -> Value {
    json!({ "name": a.name, "description": a.description, "instructions": a.instructions, "metadata": a.metadata })
}

fn agent(v: &Value) -> CanonicalAgent {
    CanonicalAgent {
        name: v["name"].as_str().unwrap().into(),
        description: v["description"].as_str().unwrap().into(),
        instructions: v["instructions"].as_str().unwrap().into(),
        metadata: v.get("metadata").cloned().unwrap_or(Value::Null),
    }
}

fn flavor(v: &Value) -> AgentFlavor {
    match v.as_str().unwrap() {
        "claude" => AgentFlavor::Claude,
        "cursor" => AgentFlavor::Cursor,
        "generic" => AgentFlavor::Generic,
        "codex-toml" => AgentFlavor::CodexToml,
        other => panic!("flavor {other}"),
    }
}

const UNDEFINED: fn() -> Value = || json!({ "undefined": true });

fn call(c: &Value) -> Result<Value, AgentError> {
    let a = &c["args"];
    let s = |i: usize| a[i].as_str().unwrap();
    Ok(match c["fn"].as_str().unwrap() {
        "parseCodex" => parse_codex_agent_toml(s(0)).map_or_else(UNDEFINED, |x| agent_json(&x)),
        "parseMarkdown" => {
            parse_markdown_agent(s(0), s(1)).map_or_else(UNDEFINED, |x| agent_json(&x))
        }
        "emitCodex" => Value::String(emit_codex_agent_toml(&agent(&a[0]))?),
        "emitMarkdown" => Value::String(emit_markdown_agent(&agent(&a[0]), flavor(&a[1]))?),
        "serialized" => {
            let r = &a[0];
            let resource = AgentResource {
                name: r["name"].as_str().unwrap(),
                description: r["description"].as_str().unwrap(),
                content: r["content"].as_str().unwrap(),
                metadata: &r["metadata"],
            };
            Value::String(serialized_agent_document(&resource, flavor(&a[1]))?)
        }
        "normalize" => {
            let i = &a[0];
            let input = AgentInput {
                name: i["name"].as_str().unwrap(),
                description: i.get("description").and_then(Value::as_str),
                content: i["content"].as_str().unwrap(),
                metadata: i.get("metadata"),
                source: i["source"].as_str().unwrap(),
            };
            normalize_agent_input(&input)?.map_or_else(UNDEFINED, |n| {
                json!({ "name": n.name, "description": n.description, "content": n.content, "metadata": n.metadata })
            })
        }
        other => panic!("fn {other}"),
    })
}

#[test]
fn replays_recorded_agent_bridge_calls() {
    let raw = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/agent-bridge.json"
    ))
    .expect("fixtures");
    let cases: Vec<Value> = serde_json::from_str(&raw).expect("json");
    assert_eq!(cases.len(), 5399);
    let mut failures = Vec::new();
    for (i, c) in cases.iter().enumerate() {
        let got = call(c);
        let ok = match (&got, c.get("result"), c.get("error")) {
            (Ok(v), Some(want), None) => {
                emit_rs::json::stringify(v, "") == emit_rs::json::stringify(want, "")
            }
            (Err(e), None, Some(want)) => want["name"] == e.name && want["message"] == e.message,
            _ => false,
        };
        if !ok {
            failures.push(format!(
                "case {i} {}: args {}\n  want {}\n  got  {got:?}",
                c["fn"],
                c["args"],
                c.get("result").or(c.get("error")).unwrap_or(&Value::Null)
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} differ:\n{}",
        failures.len(),
        cases.len(),
        failures
            .iter()
            .take(12)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
