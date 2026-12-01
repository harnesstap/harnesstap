//! Replays `make-shared-fixtures.mjs`: documents with anchors and aliases, the value the
//! original reads and the paths at which it reaches one collection more than once. The port
//! may refuse (`Unsupported`) only where more than 1000 paths are shared; a circular value must
//! be refused, and a document the original refuses (an unknown alias, too many aliases) must
//! fail.

use serde_json::Value;
use yaml_rs::{PathStep, YamlError, parse_shared};

fn step(step: &Value) -> PathStep {
    match (step[0].as_str().unwrap(), &step[1]) {
        ("k", Value::String(k)) => PathStep::Key(k.clone()),
        ("i", i) => PathStep::Index(i.as_u64().unwrap() as usize),
        _ => panic!("bad step {step}"),
    }
}

fn sorted(mut groups: Vec<Vec<Vec<PathStep>>>) -> Vec<Vec<Vec<PathStep>>> {
    let key = |p: &Vec<PathStep>| format!("{p:?}");
    for g in &mut groups {
        g.sort_by_key(key);
    }
    groups.sort_by_key(|g| format!("{g:?}"));
    groups
}

#[test]
fn reads_shared_collections_like_the_original() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/shared.json")).expect("fixture is JSON");
    let (mut shared, mut refused, mut failures) = (0, 0, Vec::new());
    for case in &cases {
        let source = case["source"].as_str().unwrap();
        let got = parse_shared(source);
        if case.get("error").is_some() {
            if got.is_ok() {
                failures.push(format!("{source:?}: want an error, got {got:?}"));
            }
            continue;
        }
        if case.get("circular").is_some() {
            if !matches!(got, Err(YamlError::Unsupported(_))) {
                failures.push(format!("{source:?}: circular, got {got:?}"));
            }
            continue;
        }
        let want: Vec<Vec<Vec<PathStep>>> = case["groups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| {
                g.as_array()
                    .unwrap()
                    .iter()
                    .map(|p| p.as_array().unwrap().iter().map(step).collect())
                    .collect()
            })
            .collect();
        let all: Vec<&Vec<PathStep>> = want.iter().flatten().collect();
        let may_refuse = all.len() > 1000;
        match got {
            Ok((value, groups)) => {
                shared += usize::from(!groups.is_empty());
                if value != case["value"] || sorted(groups.clone()) != sorted(want.clone()) {
                    failures.push(format!(
                        "{source:?}\nwant {} {want:?}\ngot  {value} {groups:?}",
                        case["value"]
                    ));
                }
            }
            Err(YamlError::Unsupported(_)) if may_refuse => refused += 1,
            Err(e) => failures.push(format!("{source:?}: {e:?}")),
        }
    }
    eprintln!("{shared} shared, {refused} refused");
    assert!(shared > 200, "{shared} shared");
    assert!(
        failures.is_empty(),
        "{} of {} differ:\n{}",
        failures.len(),
        cases.len(),
        failures[..failures.len().min(4)].join("\n\n")
    );
}

/// The port's own bounds: more than 1000 shared paths, or more than 100000 collection paths,
/// are refused (`Unsupported`), never read differently.
#[test]
fn refuses_past_its_bounds() {
    let aliases = |n: usize| format!("a: &s {{}}\nb: [{}]\n", vec!["*s"; n].join(", "));
    let groups = parse_shared(&aliases(999)).expect("1000 shared paths").1;
    assert_eq!(groups.iter().map(Vec::len).sum::<usize>(), 1000);
    assert!(matches!(
        parse_shared(&aliases(1000)),
        Err(YamlError::Unsupported(_))
    ));
    // The root and its items: one path each.
    let items = |n: usize| format!("[{}]\n", vec!["[]"; n].join(", "));
    assert!(parse_shared(&items(99_999)).is_ok());
    assert!(matches!(
        parse_shared(&items(100_000)),
        Err(YamlError::Unsupported(_))
    ));
}
