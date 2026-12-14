//! Replays tests/fixtures/managed-entries.json, recorded from `managed-entries.ts` under Node
//! by tests/make-managed-entries-fixtures.mjs. Results are compared as `JSON.stringify` text
//! (key order included), with `undefined` shown as a marker string.

use config_edit_rs::managed_entries::*;
use config_edit_rs::{TOML_DATE_KEY, is_undefined};
use serde_json::{Map, Value, json};

const UNDEF: &str = "\u{0}undefined";

fn show(value: &Value) -> Value {
    match value {
        v if is_undefined(v) => Value::String(UNDEF.to_owned()),
        Value::Array(items) => Value::Array(items.iter().map(show).collect()),
        Value::Object(map) => {
            Value::Object(map.iter().map(|(k, v)| (k.clone(), show(v))).collect())
        }
        v => v.clone(),
    }
}

fn text(value: &Value) -> String {
    emit_rs::json::stringify(&show(value), "")
}

fn record(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

fn opt_str(value: &Value) -> Option<&str> {
    value.as_str()
}

#[test]
fn a_toml_date_hashes_as_an_empty_object() {
    assert_eq!(
        entry_hash(&json!({ TOML_DATE_KEY: "1979-05-27T07:32:00.000Z" })),
        entry_hash(&json!({}))
    );
}

#[test]
fn replays_recorded_managed_entries_calls() {
    let raw = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/managed-entries.json"
    ))
    .expect("fixtures");
    let cases: Vec<Value> = serde_json::from_str(&raw).expect("json");
    assert_eq!(cases.len(), 5900);
    let mut failures = Vec::new();
    for (i, c) in cases.iter().enumerate() {
        let got: Result<String, String> = match c["fn"].as_str().unwrap() {
            "entryHash" => Ok(text(&Value::String(entry_hash(&c["value"])))),
            "mergeManagedList" => {
                let managed = c["managed"].as_array().unwrap();
                let merged = merge_managed_list(c.get("live"), managed, c.get("previous"));
                Ok(text(
                    &json!({ "list": merged.list, "recorded": merged.recorded }),
                ))
            }
            "mergeManagedLists" => {
                let when_empty = (c["whenEmpty"] == "list").then(|| json!([]));
                let (section, recorded) = merge_managed_lists(
                    c.get("live"),
                    c["managed"].as_object().unwrap(),
                    c.get("record").and_then(record),
                    c["prefix"].as_str().unwrap(),
                    when_empty,
                );
                Ok(text(&json!({ "section": section, "recorded": recorded })))
            }
            "liveJsonSection" => Ok(live_json_section(
                opt_str(&c["raw"]),
                c["key"].as_str().unwrap(),
            )
            .unwrap()
            .map_or_else(|| UNDEF_TEXT.to_owned(), |v| text(&v))),
            "liveTomlSection" => Ok(live_toml_section(
                opt_str(&c["raw"]),
                c["key"].as_str().unwrap(),
            )
            .map_or_else(|| UNDEF_TEXT.to_owned(), |v| text(&v))),
            "dropStaleServerFields" => {
                let format = if c["format"] == "toml" {
                    ConfigFormat::Toml
                } else {
                    ConfigFormat::Json
                };
                let fields: Vec<&str> = c["fields"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|f| f.as_str().unwrap())
                    .collect();
                drop_stale_server_fields(
                    opt_str(&c["existing"]),
                    format,
                    c["key"].as_str().unwrap(),
                    c["overlay"].as_object().unwrap(),
                    c.get("record").and_then(record),
                    &fields,
                    "command",
                )
                .map(|(existing, recorded)| {
                    let existing = match (existing, &c["existing"]) {
                        (Some(text), _) => Value::String(text),
                        (None, Value::Null) if c.get("existing").is_some() => Value::Null,
                        (None, _) => config_edit_rs::undefined(),
                    };
                    text(&json!({ "existing": existing, "recorded": recorded }))
                })
            }
            other => panic!("unknown fn {other}"),
        };
        let want = match (c.get("ok"), c.get("err")) {
            (Some(ok), _) => Ok(ok
                .as_str()
                .map_or_else(|| UNDEF_TEXT.to_owned(), str::to_owned)),
            (_, Some(err)) => Err(err.as_str().unwrap().to_owned()),
            _ => Ok(UNDEF_TEXT.to_owned()),
        };
        if got != want {
            failures.push(format!(
                "case {i} ({}): got {got:?}, want {want:?}",
                c["fn"]
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures[..failures.len().min(15)].join("\n")
    );
}

const UNDEF_TEXT: &str = "\"\\u0000undefined\"";
