//! Replays `editYamlPreservingComments` as recorded by `make-edit-fixtures.mjs`: random
//! documents with comments and the layouts users write, each rewritten as a changed copy of
//! its value, with the emitter Goose and DeepSeek pass (`stringify(value)`).

use serde_json::Value;
use yaml_rs::{edit_yaml_preserving_comments, stringify_default};

/// Where the port may refuse an edit the original makes or falls back from: a CRLF document (a
/// mapping line read alone ends in a lone `\r`, which `parse` refuses while the original reads
/// it as content), a line starting with a `:` indicator, or `|` or `>` after a flow indicator.
fn may_refuse(source: &str) -> bool {
    source.contains('\r')
        || source.split('\n').any(|line| {
            let rest = line.trim_start_matches([' ', '\t']);
            rest == ":" || rest.starts_with(": ") || rest.starts_with(":\t")
        })
        || ["[", "{", ","].iter().any(|open| {
            source.match_indices(open).any(|(at, _)| {
                let rest = source[at + 1..].trim_start_matches([' ', '\t']);
                rest.starts_with('|') || rest.starts_with('>')
            })
        })
}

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
        match &got {
            Ok(text) if text == want => {}
            Err(yaml_rs::YamlError::Unsupported(_)) if may_refuse(source) => refused += 1,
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
    assert!(refused < 200, "{refused} documents refused");
    eprintln!("{in_place} in place, {fell_back} fell back, {refused} refused");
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
        "a: +.inf\n",
        ".nan\n",
        "a: [.Inf]\n",
        "a: !!binary aGk=\n",
        // Invalid documents `parse` reads where the original throws, and their shapes.
        "{ |pipe: v }\n",
        "{ >gt: v }\n",
        "a: [x, |y]\n",
        ": c: value\n",
        "\t: value\n",
        "? a\n: 1\n",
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
        "a: x.nan b\n",
        "a: x:y\n",
        "a: >\n  x\n",
        "a: 'x | y'\n",
    ] {
        assert!(
            edit_yaml_preserving_comments(source, &next, &emit, &fallback).is_ok(),
            "{source}"
        );
    }
}

/// Replays the cases whose `next` has keys that are `undefined` in the original (`null` in
/// their place, named by path): they count as keys and are left out where it compares or emits.
#[test]
fn edits_with_undefined_keys_like_the_original() {
    use yaml_rs::{PathStep, edit_yaml_preserving_comments_with};
    let cases: Vec<Value> = serde_json::from_str(include_str!("fixtures/edit-undefined.json"))
        .expect("fixture is JSON");
    assert_eq!(cases.len(), 1566);
    let (mut in_place, mut refused, mut failures) = (0, 0, Vec::new());
    for case in &cases {
        let source = case["source"].as_str().unwrap();
        let next = &case["next"];
        let want = case["output"].as_str().unwrap();
        let undefined: Vec<Vec<PathStep>> = case["undefined"]
            .as_array()
            .unwrap()
            .iter()
            .map(|path| {
                path.as_array()
                    .unwrap()
                    .iter()
                    .map(|step| match (step[0].as_str().unwrap(), &step[1]) {
                        ("k", Value::String(k)) => PathStep::Key(k.clone()),
                        ("i", i) => PathStep::Index(i.as_u64().unwrap() as usize),
                        _ => panic!("bad step {step}"),
                    })
                    .collect()
            })
            .collect();
        // The fallback writes `next` as `stringify` does, without its `undefined` keys: the
        // recorded output carries it.
        let written = want.strip_prefix("FALLBACK\n").unwrap_or("");
        let fallback = || format!("FALLBACK\n{written}");
        let got = edit_yaml_preserving_comments_with(
            source,
            next,
            &undefined,
            &[],
            &|v, _| stringify_default(v),
            &fallback,
        );
        // The value in an `undefined` key's place is ignored, whatever it is.
        for placeholder in [
            serde_json::json!({ "x": [1] }),
            serde_json::json!(["x", { "y": 1 }]),
        ] {
            let mut placed = next.clone();
            for path in &undefined {
                place(&mut placed, path, &placeholder);
            }
            let again = edit_yaml_preserving_comments_with(
                source,
                &placed,
                &undefined,
                &[],
                &|v, _| stringify_default(v),
                &fallback,
            );
            if format!("{again:?}") != format!("{got:?}") {
                failures.push(format!("placeholder {placeholder} changes {source:?}"));
            }
        }
        match &got {
            Ok(text) if text == want => {}
            Err(yaml_rs::YamlError::Unsupported(_)) if may_refuse(source) => refused += 1,
            _ => failures.push(format!(
                "source {source:?}\nnext {next}\nundefined {undefined:?}\nwant {want:?}\ngot  {got:?}"
            )),
        }
        in_place += usize::from(!want.starts_with("FALLBACK\n"));
    }
    assert!(in_place > 700, "{in_place} in place");
    assert!(refused < 100, "{refused} documents refused");
    assert!(
        failures.is_empty(),
        "{} of {} cases differ:\n{}",
        failures.len(),
        cases.len(),
        failures[..failures.len().min(4)].join("\n\n")
    );
}

fn path_steps(path: &Value) -> Vec<yaml_rs::PathStep> {
    path.as_array()
        .unwrap()
        .iter()
        .map(|step| match (step[0].as_str().unwrap(), &step[1]) {
            ("k", Value::String(k)) => yaml_rs::PathStep::Key(k.clone()),
            ("i", i) => yaml_rs::PathStep::Index(i.as_u64().unwrap() as usize),
            _ => panic!("bad step {step}"),
        })
        .collect()
}

/// `next` whose collections are the same object at several paths (`groups`): the original's
/// emitter writes a collection met twice with an anchor, and its `undefined` keys show at
/// every path of their mapping.
#[test]
fn edits_shared_collections_like_the_original() {
    use yaml_rs::edit_yaml_preserving_comments_with;
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/edit-shared.json")).expect("fixture is JSON");
    assert_eq!(cases.len(), 2500);
    let (mut anchored, mut refused, mut failures) = (0, 0, Vec::new());
    for case in &cases {
        let source = case["source"].as_str().unwrap();
        let next = &case["next"];
        let want = case["output"].as_str().unwrap();
        let undefined: Vec<_> = case["undefined"]
            .as_array()
            .unwrap()
            .iter()
            .map(path_steps)
            .collect();
        let groups: Vec<Vec<_>> = case["groups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g.as_array().unwrap().iter().map(path_steps).collect())
            .collect();
        let written = want.strip_prefix("FALLBACK\n").unwrap_or("");
        let fallback = || format!("FALLBACK\n{written}");
        let got = edit_yaml_preserving_comments_with(
            source,
            next,
            &undefined,
            &groups,
            &|v, g| emit_rs::yaml::stringify_default_shared(v, g),
            &fallback,
        );
        match &got {
            Ok(text) if text == want => {}
            Err(yaml_rs::YamlError::Unsupported(_)) if may_refuse(source) => refused += 1,
            _ => failures.push(format!(
                "source {source:?}\nnext {next}\ngroups {groups:?}\nwant {want:?}\ngot  {got:?}"
            )),
        }
        anchored += usize::from(!want.starts_with("FALLBACK\n") && want.contains("&a"));
    }
    assert!(anchored > 1000, "{anchored} edited in place with anchors");
    assert!(refused < 100, "{refused} documents refused");
    assert!(
        failures.is_empty(),
        "{} of {} cases differ:\n{}",
        failures.len(),
        cases.len(),
        failures[..failures.len().min(4)].join("\n\n")
    );
}

/// Sets the value at `path` (its parent exists) to `value`.
fn place(root: &mut Value, path: &[yaml_rs::PathStep], value: &Value) {
    let mut at = root;
    for step in path {
        at = match step {
            yaml_rs::PathStep::Key(k) => at.as_object_mut().unwrap().get_mut(k).unwrap(),
            yaml_rs::PathStep::Index(i) => &mut at.as_array_mut().unwrap()[*i],
        };
    }
    *at = value.clone();
}
