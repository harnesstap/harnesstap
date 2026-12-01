//! Replays `editYamlPreservingComments` as recorded by `make-edit-fixtures.mjs`: random
//! documents with comments and the layouts users write, each rewritten as a changed copy of
//! its value, with the emitter Goose and DeepSeek pass (`stringify(value)`).

use serde_json::Value;
use yaml_rs::{edit_yaml_preserving_comments, stringify_default};

#[test]
fn edits_like_the_original() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/edit.json")).expect("fixture is JSON");
    let (mut in_place, mut fell_back, mut refused, mut failures) = (0, 0, 0, Vec::new());
    for case in &cases {
        let source = case["source"].as_str().unwrap();
        let next = &case["next"];
        let want = case["output"].as_str().unwrap();
        let fallback = || format!("FALLBACK\n{}", stringify_default(next));
        let got = edit_yaml_preserving_comments(source, next, &stringify_default, &fallback);
        // A mapping line of a CRLF document ends in a lone `\r` when its key is read, which
        // `parse` refuses (the original reads it as content): the port may refuse the edit.
        match &got {
            Ok(text) if text == want => {}
            Err(yaml_rs::YamlError::Unsupported(_)) if source.contains('\r') => refused += 1,
            _ => failures.push(format!(
                "source {source:?}\nnext {next}\nwant {want:?}\ngot  {got:?}"
            )),
        }
        if want.starts_with("FALLBACK\n") {
            fell_back += 1;
        } else {
            in_place += 1;
        }
    }
    assert!(
        in_place > 1500 && fell_back > 1000,
        "{in_place} in place, {fell_back} fell back"
    );
    assert!(refused < 120, "{refused} CRLF documents refused");
    assert!(
        failures.is_empty(),
        "{} of {} cases differ:\n{}",
        failures.len(),
        cases.len(),
        failures[..failures.len().min(4)].join("\n\n")
    );
}

#[test]
fn refuses_a_document_parse_cannot_read_like_the_original() {
    let emit = |v: &Value| stringify_default(v);
    let fallback = || "FALLBACK".to_owned();
    let next = serde_json::json!({ "a": 1 });
    for source in [
        "a: .nan\n",
        "a: -.inf\n",
        "a: [.Inf]\n",
        "a: !!binary aGk=\n",
    ] {
        assert!(
            edit_yaml_preserving_comments(source, &next, &emit, &fallback).is_err(),
            "{source}"
        );
    }
    for source in [
        "a: file.info\n",
        "a: https://api.nancy.dev\n",
        "a: x.inf2\n",
    ] {
        assert!(
            edit_yaml_preserving_comments(source, &next, &emit, &fallback).is_ok(),
            "{source}"
        );
    }
}
