//! Replays tests/fixtures/merge-skill-markdown.json, recorded from `merge-skill-markdown.ts`
//! under Node by tests/make-merge-skill-markdown-fixtures.mjs: the merged text, or the error's
//! name and message (a `SyntaxError` from `JSON.parse` by name only, its text being V8's).

use std::fs;

use serde_json::Value;
use serializer_services_rs::merge_skill_markdown::merge_skill_markdown;

#[test]
fn replays_recorded_skill_markdown_merges() {
    let raw = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/merge-skill-markdown.json"
    ))
    .expect("fixtures");
    let cases: Vec<Value> = serde_json::from_str(&raw).expect("json");
    assert_eq!(cases.len(), 3000);
    let mut failures = Vec::new();
    for (i, c) in cases.iter().enumerate() {
        let live = c["live"].as_str();
        let generated = c["generated"].as_str().expect("generated");
        let got = merge_skill_markdown(live, generated);
        let ok = match (&got, c.get("result"), c.get("error")) {
            (Ok(text), Some(want), None) => want.as_str() == Some(text.as_str()),
            (Err(e), None, Some(want)) => {
                want["name"] == e.name()
                    && (e.name() == "SyntaxError" || want["message"] == e.message())
            }
            _ => false,
        };
        if !ok {
            failures.push(format!(
                "case {i}: live {:?} generated {generated:?}\n  want {}\n  got  {got:?}",
                c["live"],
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
            .take(15)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
