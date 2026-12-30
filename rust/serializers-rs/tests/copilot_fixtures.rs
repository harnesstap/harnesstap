//! Replays the calls `make-copilot-fixtures.mjs` recorded against the original's
//! `copilot.ts` (github-copilot and copilot-cli) and `copilot-installed.ts`: `scan`,
//! `scanGlobal`, `serialize` (project and global) and `getInstalledCopilotPluginInstallPath`
//! over trees rebuilt at the same HOME. Results compare as `JSON.stringify` prints them,
//! errors as `${name}: ${message}`.

use serde_json::Value;
use serializers_rs::base::{SerializeOptions, SerializerTarget};
use serializers_rs::copilot::CopilotSerializer;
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
            "link" => {
                fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
                std::os::unix::fs::symlink(op[2].as_str().unwrap(), &path).unwrap();
            }
            other => panic!("unknown op {other}"),
        }
    }
}

fn call(
    serializer: &CopilotSerializer,
    f: &str,
    a: &[Value],
    warnings: &RefCell<Vec<Value>>,
) -> Result<Value, String> {
    let root = a[0].as_str().unwrap_or_default();
    Ok(Value::from(match f {
        "scan" => serializer.scan(root)?,
        "scanGlobal" => serializer.scan_global(root)?,
        "installPath" => {
            return Ok(Value::from(
                host_plugins_rs::copilot_installed::get_installed_copilot_plugin_install_path(
                    root,
                    a[1].as_str().unwrap(),
                )
                .expect("no hold in the recorded calls"),
            ));
        }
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
                plugin_data_dirs: None,
            };
            serializer.serialize(a[0].as_array().unwrap(), a[1].as_str().unwrap(), &options)?
        }
        other => panic!("unknown call {other}"),
    }))
}

/// The home `mcp-config.json`, merged since #723 (HOME is also the project root).
const MERGED: &[&str] = &[".copilot/mcp-config.json"];

/// The files of a recorded result at `paths` (written as a merge of the live file).
fn merged_files(c: &Value, paths: &[&str]) -> usize {
    c["result"].as_array().map_or(0, |files| {
        files
            .iter()
            .filter(|f| f["path"].as_str().is_some_and(|p| paths.contains(&p)))
            .count()
    })
}

#[test]
fn replays_the_recorded_copilot_calls() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/copilot.json"
    ))
    .unwrap();
    let fixture: Value = serde_json::from_str(&text).unwrap();
    let home = fixture["home"].as_str().unwrap();
    let (mut checked, mut mismatched, mut merged, mut failures) = (0, 0, 0, Vec::new());
    let mut skipped = 0;
    for scenario in fixture["scenarios"].as_array().unwrap() {
        let platform = scenario["platform"].as_str().unwrap();
        let id = if platform == "github-copilot" {
            "github-copilot"
        } else {
            "copilot-cli"
        };
        let serializer = CopilotSerializer::new(id).unwrap();
        build_tree(home, scenario["tree"].as_array().unwrap());
        for c in scenario["calls"].as_array().unwrap() {
            let f = c["fn"].as_str().unwrap();
            if f == "installs" {
                skipped += 1; // `loadInstalledCopilotPlugins`: replayed in host-plugins-rs.
                continue;
            }
            let warnings = RefCell::new(Vec::new());
            let got = call(&serializer, f, c["args"].as_array().unwrap(), &warnings);
            let want = match c.get("error") {
                Some(e) => Err(e.as_str().unwrap().to_owned()),
                None => Ok(emit_rs::json::stringify(&c["result"], "")),
            };
            merged += merged_files(c, MERGED);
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
    assert_eq!(checked + skipped, fixture["total"].as_u64().unwrap());
    assert!(merged > 0);
    assert!(
        failures.is_empty(),
        "{mismatched} mismatched\n{}",
        failures.join("\n")
    );
}
