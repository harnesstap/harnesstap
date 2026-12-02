//! Replays `JSON.parse` as V8 ran it (tests/make-json-parse-fixtures.mjs).

use js_json_rs::{JsonValue, parse, parse_units};
use serde_json::Value;

fn js_number(n: f64) -> String {
    if n == 0.0 {
        return if n.is_sign_negative() {
            "-0".into()
        } else {
            "0".into()
        };
    }
    if n.is_infinite() {
        return if n > 0.0 {
            "Infinity".into()
        } else {
            "-Infinity".into()
        };
    }
    ryu_js::Buffer::new().format(n).to_owned()
}

fn array_index(key: &str) -> Option<u32> {
    if key.is_empty()
        || (key.len() > 1 && key.starts_with('0'))
        || !key.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    key.parse::<u32>().ok().filter(|&n| n != u32::MAX)
}

/// The value as the recorder's flat prefix tokens, members in `Object.keys` order.
fn tokens(root: &JsonValue) -> Vec<String> {
    enum Item<'a> {
        Value(&'a JsonValue),
        Key(&'a str),
    }
    let mut out = Vec::new();
    let mut todo = vec![Item::Value(root)];
    while let Some(item) = todo.pop() {
        let v = match item {
            Item::Key(k) => {
                out.push(format!("k:{k}"));
                continue;
            }
            Item::Value(v) => v,
        };
        match v {
            JsonValue::Null => out.push("null".into()),
            JsonValue::Bool(b) => out.push(b.to_string()),
            JsonValue::Number(n) => out.push(format!("n:{}", js_number(*n))),
            JsonValue::String(s) => out.push(format!("s:{s}")),
            JsonValue::Array(items) => {
                out.push(format!("a:{}", items.len()));
                todo.extend(items.iter().rev().map(Item::Value));
            }
            JsonValue::Object(members) => {
                let mut indexed: Vec<_> = members
                    .iter()
                    .filter_map(|(k, v)| array_index(k).map(|i| (i, k, v)))
                    .collect();
                indexed.sort_by_key(|(i, _, _)| *i);
                let ordered: Vec<_> = indexed
                    .into_iter()
                    .map(|(_, k, v)| (k, v))
                    .chain(
                        members
                            .iter()
                            .filter(|(k, _)| array_index(k).is_none())
                            .map(|(k, v)| (k, v)),
                    )
                    .collect();
                out.push(format!("o:{}", ordered.len()));
                for (k, v) in ordered.into_iter().rev() {
                    todo.push(Item::Value(v));
                    todo.push(Item::Key(k));
                }
            }
        }
    }
    out
}

#[test]
fn json_parse_matches_v8() {
    let raw = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/json-parse.json"
    ))
    .unwrap();
    let mut de = serde_json::Deserializer::from_str(&raw);
    let fixtures = <Value as serde::Deserialize>::deserialize(&mut de).unwrap();
    let cases = fixtures["cases"].as_array().unwrap();
    let (mut ok, mut errors, mut failures) = (0, 0, Vec::new());
    for case in cases {
        let (label, result) = match case["text"].as_str() {
            Some(text) => (format!("{text:?}"), parse(text)),
            None => {
                let units: Vec<u16> = case["units"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|u| u.as_u64().unwrap() as u16)
                    .collect();
                (
                    format!("units {:?}", &units[..units.len().min(40)]),
                    parse_units(&units),
                )
            }
        };
        match (result, case.get("error")) {
            (Ok(value), None) => {
                ok += 1;
                let want: Vec<String> = case["value"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|t| t.as_str().unwrap().to_owned())
                    .collect();
                if tokens(&value) != want {
                    failures.push(format!("{label}: value {:?} want {want:?}", tokens(&value)));
                }
            }
            (Err(e), Some(want)) => {
                errors += 1;
                if e.message != want.as_str().unwrap() || e.to_string() != e.message {
                    failures.push(format!("{label}: error {:?} want {want}", e.message));
                }
            }
            (Ok(value), Some(want)) => failures.push(format!(
                "{label}: parsed {:?} want error {want}",
                tokens(&value)
            )),
            (Err(e), None) => failures.push(format!("{label}: error {:?} want a value", e.message)),
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures[..failures.len().min(30)].join("\n")
    );
    assert_eq!(
        (ok, errors),
        (
            fixtures["ok"].as_u64().unwrap() as usize,
            fixtures["errors"].as_u64().unwrap() as usize
        )
    );
    assert_eq!((ok, errors), (4727, 14515));
}

#[test]
fn to_value_keeps_finite_numbers_and_refuses_infinity() {
    let v = parse(r#"{"b":[1,2.5,-0,null,true,"x"],"a":{"c":1e2}}"#).unwrap();
    assert_eq!(
        serde_json::to_string(&v.to_value().unwrap()).unwrap(),
        r#"{"b":[1,2.5,-0.0,null,true,"x"],"a":{"c":100}}"#
    );
    assert_eq!(
        v.get("a").and_then(|a| a.get("c")),
        Some(&JsonValue::Number(100.0))
    );
    assert_eq!(v.get("z"), None);
    assert_eq!(parse("[1]").unwrap().get("0"), None);
    assert_eq!(parse("[1e400]").unwrap().to_value(), None);
    assert_eq!(parse(r#"{"a":-1e400}"#).unwrap().to_value(), None);
}
