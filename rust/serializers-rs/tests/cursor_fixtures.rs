//! Replays the calls `make-cursor-fixtures.mjs` recorded against the original's
//! `cursor.ts`: `scan`, `scanGlobal` and `serialize` (project and global) over trees
//! rebuilt at the same HOME. Results compare as `JSON.stringify` prints them, errors as
//! `${name}: ${message}`, and the `surfaceWarnings` each serialize collects compare too.
//! A `-chain-` scenario serializes over the output of the call before it, with the record that
//! call returned (`managedEntryRecords`). Host plugin pins are copied and registered as the
//! original does; a call marked `mayHold` (a pin whose `origin_ref` is there but not a string)
//! may fail with a `Held:` error instead.

mod macos;

use macos::on_this_system;
use serde_json::Value;
use serializers_rs::base::{SerializeOptions, SerializerTarget};
use serializers_rs::cursor::CursorSerializer;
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
    serializer: &CursorSerializer,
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
                skill_cursor_mode: o.get("skillCursorMode").and_then(Value::as_str),
                plugin_data_dirs: None,
            };
            serializer.serialize(a[0].as_array().unwrap(), a[1].as_str().unwrap(), &options)?
        }
        other => panic!("unknown call {other}"),
    }))
}

#[test]
fn replays_the_recorded_cursor_calls() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/cursor.json"
    ))
    .unwrap();
    let fixture = on_this_system(serde_json::from_str(&text).unwrap(), "cursor");
    let home = fixture["home"].as_str().unwrap();
    // HarnessTap's own files are the fixture home's, as the recorder ran it.
    // SAFETY: this test binary runs this one test, on one thread.
    unsafe { std::env::set_var("HARNESSTAP_HOME", format!("{home}/.harnesstap")) };
    let serializer = CursorSerializer::new();
    let (mut checked, mut mismatched, mut warned, mut chained, mut held, mut failures) =
        (0, 0, 0, 0, 0, Vec::new());
    for scenario in fixture["scenarios"].as_array().unwrap() {
        build_tree(home, scenario["tree"].as_array().unwrap());
        for c in scenario["calls"].as_array().unwrap() {
            let f = c["fn"].as_str().unwrap();
            let warnings = RefCell::new(Vec::new());
            let got = call(&serializer, f, c["args"].as_array().unwrap(), &warnings);
            chained += usize::from(c["args"][2].get("managedEntryRecords").is_some());
            if c["mayHold"] == true && got.as_ref().is_err_and(|e| e.starts_with("Held: ")) {
                held += 1;
                continue;
            }
            let want = match c.get("error") {
                Some(e) => Err(e.as_str().unwrap().to_owned()),
                None => Ok(emit_rs::json::stringify(&c["result"], "")),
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
    assert_eq!(checked + held, fixture["total"].as_u64().unwrap() as usize);
    assert!(warned > 0);
    eprintln!("{held} held");
    assert!(chained > 600, "{chained} chained calls");
    assert!(
        failures.is_empty(),
        "{mismatched} mismatched\n{}",
        failures.join("\n")
    );
}
