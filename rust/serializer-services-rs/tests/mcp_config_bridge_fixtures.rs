//! Replays the calls `make-mcp-config-bridge-fixtures.mjs` recorded against
//! `mcp-config-bridge.ts` and `environment-var-substitution.ts`. Results compare
//! as `JSON.stringify` prints them (key order included), errors as `${name}: ${message}`.

use serde_json::{Map, Value, json};
use serializer_services_rs::mcp_config_bridge as m;
use std::fs;

fn obj(v: &Value) -> &Map<String, Value> {
    v.as_object().unwrap()
}

fn pair((value, missing): (Value, Vec<String>), key: &str) -> Value {
    json!({ key: value, "missing": missing })
}

fn call(f: &str, a: &[Value]) -> Result<Value, String> {
    Ok(match f {
        "substituteEnvironmentVars" => {
            let (value, missing) =
                m::substitute_environment_vars(a[0].as_str().unwrap(), obj(&a[1]));
            json!({ "value": value, "missing": missing })
        }
        "collectEnvironmentVarPlaceholders" => {
            json!(m::collect_environment_var_placeholders(
                a[0].as_str().unwrap()
            ))
        }
        "parseMcpServerEntry" => {
            m::parse_mcp_server_entry(&a[0]).map_or(Value::Null, Value::Object)
        }
        "inferMcpTransport" => json!(m::infer_mcp_transport(obj(&a[0]))),
        "parseMcpToolFilters" => Value::Object(m::parse_mcp_tool_filters(obj(&a[0]))),
        "parseMcpServersDocument" => Value::Object(m::parse_mcp_servers_document(&a[0])),
        "mcpConfigContentsEquivalent" => json!(m::mcp_config_contents_equivalent(
            a[0].as_str().unwrap(),
            a[1].as_str().unwrap()
        )),
        "mcpServerMetadataEquivalent" => {
            json!(m::mcp_server_metadata_equivalent(obj(&a[0]), obj(&a[1])))
        }
        "emitCursorMcpServerEntry" => Value::Object(m::emit_cursor_mcp_server_entry(obj(&a[0]))?),
        "emitGeminiMcpServerEntry" => Value::Object(m::emit_gemini_mcp_server_entry(obj(&a[0]))?),
        "emitPlainMcpServerEntry" => {
            let o = obj(&a[1]);
            Value::Object(m::emit_plain_mcp_server_entry(
                obj(&a[0]),
                o.get("typeField").and_then(Value::as_bool).unwrap_or(false),
                o.get("disabledToolsKey").and_then(Value::as_str),
            )?)
        }
        "substituteMcpServerMetadata" => {
            let (metadata, missing) = m::substitute_mcp_server_metadata(obj(&a[0]), obj(&a[1]))?;
            pair((Value::Object(metadata), missing), "metadata")
        }
        "substituteResourceMetadata" => {
            let (resource, missing) = m::substitute_resource_metadata(obj(&a[0]), obj(&a[1]))?;
            pair((Value::Object(resource), missing), "resource")
        }
        "substituteResourcesForApply" => {
            let resources: Vec<Map<String, Value>> = a[0]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| obj(r).clone())
                .collect();
            let (out, missing) = m::substitute_resources_for_apply(&resources, obj(&a[1]))?;
            pair(
                (
                    Value::from(out.into_iter().map(Value::Object).collect::<Vec<_>>()),
                    missing,
                ),
                "resources",
            )
        }
        other => panic!("unknown call {other}"),
    })
}

/// `JSON.stringify` text, so key order counts.
fn text(v: &Value) -> String {
    emit_rs::json::stringify(v, "")
}

#[test]
fn replays_the_recorded_mcp_config_bridge_calls() {
    let raw = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/mcp-config-bridge.json"
    ))
    .unwrap();
    let fixture: Value = serde_json::from_str(&raw).unwrap();
    let calls = fixture["calls"].as_array().unwrap();
    let mut failures = Vec::new();
    for c in calls {
        let f = c["fn"].as_str().unwrap();
        let got = call(f, c["args"].as_array().unwrap());
        let ok = match (&got, c.get("result"), c.get("error")) {
            (Ok(v), Some(want), None) => text(v) == text(want),
            (Err(e), None, Some(want)) => e == want.as_str().unwrap(),
            _ => false,
        };
        if !ok {
            failures.push(format!(
                "{f} {}\n  want {}\n  got  {got:?}",
                text(&c["args"]),
                c.get("result").or(c.get("error")).unwrap()
            ));
        }
    }
    assert_eq!(calls.len(), fixture["total"].as_u64().unwrap() as usize);
    assert!(
        failures.is_empty(),
        "{} of {} differ:\n{}",
        failures.len(),
        calls.len(),
        failures[..failures.len().min(10)].join("\n")
    );
}
