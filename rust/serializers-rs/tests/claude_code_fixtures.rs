//! Replays the calls `make-claude-code-fixtures.mjs` recorded against the original's
//! `claude-code.ts`: `scan`, `scanGlobal` and `serialize` (project and global) over trees
//! rebuilt at the same HOME. Results compare as `JSON.stringify` prints them, errors as
//! `${name}: ${message}`, and the `surfaceWarnings` each serialize collects compare too.
//! A `-chain-` scenario serializes over the output of the call before it, with the record that
//! call returned (`managedEntryRecords`). Calls marked `held` (a serialize with a host plugin
//! pin, the #703 question) must fail with that `Held:` error instead.

use serde_json::Value;
use serializers_rs::base::{SerializeOptions, SerializerTarget};
use serializers_rs::claude_code::ClaudeCodeSerializer;
use std::cell::RefCell;
use std::fs;

fn build_tree(home: &str, ops: &[Value]) {
    let _ = fs::remove_dir_all(home);
    fs::create_dir_all(home).unwrap();
    for op in ops {
        let path = format!("{home}/{}", op[1].as_str().unwrap());
        match op[0].as_str().unwrap() {
            "dir" => fs::create_dir_all(&path).unwrap(),
            "file" => {
                fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
                fs::write(&path, op[2].as_str().unwrap()).unwrap();
            }
            other => panic!("unknown op {other}"),
        }
    }
}

fn call(
    serializer: &ClaudeCodeSerializer,
    f: &str,
    a: &[Value],
    warnings: &RefCell<Vec<Value>>,
) -> Result<Value, String> {
    let root = a[0].as_str().unwrap_or_default();
    Ok(Value::from(match f {
        "scan" => serializer.scan(root)?,
        "scanGlobal" => serializer.scan_global(root)?,
        "serialize" => {
            let o = &a[2];
            let options = SerializeOptions {
                target: Some(if o["target"] == "global" {
                    SerializerTarget::Global
                } else {
                    SerializerTarget::Project
                }),
                project_root: o.get("projectRoot").and_then(Value::as_str),
                skill_source_root: o.get("skillSourceRoot").and_then(Value::as_str),
                merge_live_skill_markdown: o.get("mergeLiveSkillMarkdown").and_then(Value::as_bool),
                surface_warnings: Some(warnings),
                managed_entry_records: o.get("managedEntryRecords").and_then(Value::as_object),
                skill_cursor_mode: None,
            };
            serializer.serialize(a[0].as_array().unwrap(), a[1].as_str().unwrap(), &options)?
        }
        other => panic!("unknown call {other}"),
    }))
}

#[test]
fn replays_the_recorded_claude_code_calls() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/claude-code.json"
    ))
    .unwrap();
    let fixture: Value = serde_json::from_str(&text).unwrap();
    let home = fixture["home"].as_str().unwrap();
    // `scan` reads `~/.claude.json` through `resolveHomeRoot()`, as the recorder ran it.
    // SAFETY: this test binary runs this one test, on one thread.
    unsafe { std::env::set_var("HOME", home) };
    let serializer = ClaudeCodeSerializer::new();
    let (mut checked, mut mismatched, mut warned, mut chained, mut held, mut failures) =
        (0, 0, 0, 0, 0, Vec::new());
    for scenario in fixture["scenarios"].as_array().unwrap() {
        build_tree(home, scenario["tree"].as_array().unwrap());
        for c in scenario["calls"].as_array().unwrap() {
            let f = c["fn"].as_str().unwrap();
            let warnings = RefCell::new(Vec::new());
            let got = call(&serializer, f, c["args"].as_array().unwrap(), &warnings);
            chained += usize::from(c["args"][2].get("managedEntryRecords").is_some());
            held += usize::from(c.get("held").is_some());
            let want = match (c.get("held"), c.get("error")) {
                (Some(e), _) | (None, Some(e)) => Err(e.as_str().unwrap().to_owned()),
                (None, None) => Ok(emit_rs::json::stringify(&c["result"], "")),
            };
            warned += usize::from(c.get("warnings").is_some());
            let got = got.map(|v| emit_rs::json::stringify(&v, ""));
            let got = (got, Value::Array(warnings.take()));
            let want = (
                want,
                c.get("warnings")
                    .cloned()
                    .unwrap_or(Value::Array(Vec::new())),
            );
            checked += 1;
            if got != want {
                mismatched += 1;
            }
            if got != want && failures.len() < 8 {
                failures.push(format!(
                    "{} {f}\n  want {want:?}\n  got  {got:?}",
                    scenario["name"]
                ));
            }
        }
    }
    let _ = fs::remove_dir_all(home);
    assert_eq!(checked, fixture["total"].as_u64().unwrap());
    assert!(warned > 0);
    assert!(held > 0, "no held calls");
    assert!(chained > 600, "{chained} chained calls");
    assert!(
        failures.is_empty(),
        "{mismatched} mismatched\n{}",
        failures.join("\n")
    );
}
