//! Replays the outputs recorded from the original's emitters
//! (`make-fixtures.mjs`): generated values plus every YAML and JSON document in
//! `rust/app-cases`.

use serde_json::Value;

fn cases(text: &str) -> Vec<Value> {
    text.lines()
        .map(|line| serde_json::from_str(line).expect("fixture line is JSON"))
        .collect()
}

fn check(name: &str, text: &str, key: &str, emit: impl Fn(&Value) -> String) -> usize {
    let mut failures = Vec::new();
    let mut count = 0;
    for case in cases(text) {
        let Some(expected) = case.get(key).and_then(Value::as_str) else {
            continue;
        };
        count += 1;
        let actual = emit(&case["input"]);
        if actual != expected {
            failures.push(format!(
                "input: {}\nexpected: {expected:?}\nactual:   {actual:?}",
                case["input"]
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{name}: {} of {count} cases differ; first ones:\n{}",
        failures.len(),
        failures
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
    count
}

#[test]
fn yaml_matches_the_original() {
    let n = check(
        "yaml",
        include_str!("fixtures/yaml.jsonl"),
        "output",
        emit_rs::yaml::stringify,
    );
    assert!(n > 3000);
}

#[test]
fn yaml_with_the_default_options_matches_the_original() {
    let n = check(
        "yaml default",
        include_str!("fixtures/yaml-default.jsonl"),
        "output",
        emit_rs::yaml::stringify_default,
    );
    assert!(n > 7000);
}

#[test]
fn yaml_quoting_white_space_matches_the_original() {
    let n = check(
        "yaml quote whitespace",
        include_str!("fixtures/yaml-quote-ws.jsonl"),
        "output",
        emit_rs::yaml::stringify_default_quoting_whitespace,
    );
    assert!(n > 9000);
}

#[test]
fn json_matches_the_original() {
    let text = include_str!("fixtures/json.jsonl");
    let pretty = check("json", text, "output", |v| {
        emit_rs::json::stringify(v, "  ")
    });
    let compact = check("json compact", text, "compact", |v| {
        emit_rs::json::stringify(v, "")
    });
    assert!(pretty > 3000 && compact == 500);
}

/// `stringify(value)` with the default options where collections are reached more than once:
/// the first gets an anchor, the others are aliases.
#[test]
fn yaml_with_shared_collections_matches_the_original() {
    use emit_rs::yaml::PathStep;
    let mut failures = Vec::new();
    let all = cases(include_str!("fixtures/yaml-shared.jsonl"));
    for case in &all {
        let groups: Vec<Vec<Vec<PathStep>>> = case["groups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|group| {
                group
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
                    .collect()
            })
            .collect();
        for (actual, expected) in [
            (
                emit_rs::yaml::stringify_default_shared(&case["input"], &groups),
                &case["output"],
            ),
            (
                emit_rs::yaml::stringify_default_quoting_whitespace_shared(&case["input"], &groups),
                &case["quoted"],
            ),
            (
                emit_rs::yaml::stringify_shared(&case["input"], &groups),
                &case["zero"],
            ),
        ] {
            let expected = expected.as_str().unwrap();
            if actual != expected {
                failures.push(format!(
                    "input: {}\nexpected: {expected:?}\nactual:   {actual:?}",
                    case["input"]
                ));
            }
        }
    }
    assert!(all.len() > 1500);
    assert!(
        failures.is_empty(),
        "{} of {} cases differ; first ones:\n{}",
        failures.len(),
        all.len(),
        failures
            .iter()
            .take(4)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}
