//! Replays the calls `make-deepseek-harness-fixtures.mjs` recorded against the original's
//! `deepseek-harness.ts`: `scan`, `scanGlobal` and `serialize` (project and global) over trees
//! rebuilt under the same root, each with the `DSH_HOME` it ran with. Results compare as
//! `JSON.stringify` prints them, errors as `${name}: ${message}`. A call marked `held` must
//! return a `Held:` error; one marked `mayHold` must match or be held; every other call must
//! match.

use serde_json::Value;
use serializers_rs::HELD_PREFIX;
use serializers_rs::base::{SerializeOptions, SerializerTarget};
use serializers_rs::deepseek_harness::DeepSeekHarnessSerializer;
use std::fs;

fn build_tree(root: &str, home: &str, ops: &[Value]) {
    let _ = fs::remove_dir_all(root);
    fs::create_dir_all(home).unwrap();
    for op in ops {
        let path = format!("{root}/{}", op[1].as_str().unwrap());
        fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
        fs::write(&path, op[2].as_str().unwrap()).unwrap();
    }
}

fn call(serializer: &DeepSeekHarnessSerializer, f: &str, a: &[Value]) -> Result<Value, String> {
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
                skill_source_root: None,
                merge_live_skill_markdown: None,
                surface_warnings: None,
                managed_entry_records: None,
                skill_cursor_mode: None,
                plugin_data_dirs: None,
            };
            serializer.serialize(a[0].as_array().unwrap(), a[1].as_str().unwrap(), &options)?
        }
        other => panic!("unknown call {other}"),
    }))
}

#[test]
fn replays_the_recorded_deepseek_harness_calls() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/deepseek-harness.json"
    ))
    .unwrap();
    let fixture: Value = serde_json::from_str(&text).unwrap();
    let root = fixture["root"].as_str().unwrap();
    let home = fixture["home"].as_str().unwrap();
    let (mut checked, mut held, mut errors) = (0, 0, 0);
    let (mut may_hold, mut may_held, mut mismatched) = (0, 0, 0);
    let (mut shared_description, mut aliased, mut model_undefined) = (0, 0, 0);
    let mut failures = Vec::new();
    for scenario in fixture["scenarios"].as_array().unwrap() {
        build_tree(root, home, scenario["tree"].as_array().unwrap());
        for c in scenario["calls"].as_array().unwrap() {
            let f = c["fn"].as_str().unwrap();
            let serializer =
                DeepSeekHarnessSerializer::with_dsh_home_env(c["env"].as_str().map(str::to_owned));
            let got = call(&serializer, f, c["args"].as_array().unwrap());
            checked += 1;
            let (ok, report) = if c.get("held").is_some() {
                held += 1;
                let ok = matches!(&got, Err(e) if e.starts_with(HELD_PREFIX));
                (ok, format!("want Held, got {got:?}"))
            } else {
                let want = match c.get("error") {
                    Some(e) => {
                        errors += 1;
                        Err(e.as_str().unwrap().to_owned())
                    }
                    None => Ok(emit_rs::json::stringify(&c["result"], "")),
                };
                may_hold += usize::from(c.get("mayHold").is_some());
                shared_description += usize::from(c.get("sharedDescription").is_some());
                aliased += usize::from(c.get("aliased").is_some());
                model_undefined += usize::from(c.get("modelUndefined").is_some());
                let got = got.map(|v| emit_rs::json::stringify(&v, ""));
                let held_instead = c.get("mayHold").is_some()
                    && matches!(&got, Err(e) if e.starts_with(HELD_PREFIX));
                may_held += usize::from(held_instead);
                (
                    got == want || held_instead,
                    format!("\n  want {want:?}\n  got  {got:?}"),
                )
            };
            if !ok {
                mismatched += 1;
                if failures.len() < 8 {
                    failures.push(format!("{} {f}: {report}", scenario["name"]));
                }
            }
        }
    }
    let _ = fs::remove_dir_all(root);
    assert_eq!(checked, fixture["total"].as_u64().unwrap());
    assert!(held > 0 && errors > 0 && shared_description > 0 && aliased > 0 && model_undefined > 0);
    println!(
        "{checked} calls, {held} held, {errors} errors, {may_held} of {may_hold} that may hold held, {aliased} merged into a file with aliases, {model_undefined} with a default model with no model name merged into a live mapping"
    );
    assert!(
        mismatched == 0,
        "{mismatched} mismatched\n{}",
        failures.join("\n")
    );
}
