//! Replays the calls `make-generic-agents-fixtures.mjs` recorded against the original's
//! `generic-agents.ts` for every harness without a dedicated serializer: `scan`,
//! `scanGlobal` and `serialize` (project and global) over trees rebuilt at the same
//! HOME. Results compare as `JSON.stringify` prints them, errors as `${name}: ${message}`.

use serde_json::Value;
use serializers_rs::base::{SerializeOptions, SerializerTarget};
use serializers_rs::generic_agents::GenericAgentsSerializer;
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
    serializer: &GenericAgentsSerializer,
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
                plugin_data_dirs: None,
            };
            serializer.serialize(a[0].as_array().unwrap(), a[1].as_str().unwrap(), &options)?
        }
        other => panic!("unknown call {other}"),
    }))
}

/// MCP and hooks files outside the shared formats, merged since #723.
const MERGED: &[&str] = &[
    ".roo/mcp.json",
    ".continue/mcp.json",
    ".trae/mcp.json",
    ".agents/mcp_config.json",
    ".amazonq/mcp.json",
    "cody.json",
    ".cline/data/settings/cline_mcp_settings.json",
    ".openhands/mcp.json",
    ".gemini/config/mcp_config.json",
    ".aws/amazonq/mcp.json",
    ".config/sourcegraph/cody.json",
];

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
fn replays_the_recorded_generic_agents_calls() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/generic-agents.json"
    ))
    .unwrap();
    let fixture: Value = serde_json::from_str(&text).unwrap();
    let home = fixture["home"].as_str().unwrap();
    let (mut checked, mut mismatched, mut merged, mut failures) = (0, 0, 0, Vec::new());
    for scenario in fixture["scenarios"].as_array().unwrap() {
        let platform = scenario["platform"].as_str().unwrap();
        let serializer = GenericAgentsSerializer::new(platform).unwrap();
        build_tree(home, scenario["tree"].as_array().unwrap());
        for c in scenario["calls"].as_array().unwrap() {
            let f = c["fn"].as_str().unwrap();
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
    assert_eq!(checked, fixture["total"].as_u64().unwrap());
    assert!(merged > 0);
    assert!(
        failures.is_empty(),
        "{mismatched} mismatched\n{}",
        failures.join("\n")
    );
}

/// The `hooks.json` branch outside Kiro, which no registry harness reaches: replays
/// `make-generic-hooks-fixtures.mjs` with the same stand-in platform (a new file, a live
/// file merged event by event, a live file that does not parse).
#[test]
fn replays_the_recorded_generic_hooks_json_writes() {
    use serializers_rs::base::BaseSerializer;
    let fixture: Value = serde_json::from_str(
        &fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/generic-hooks-json.json"
        ))
        .unwrap(),
    )
    .unwrap();
    let kiro = platforms_rs::get_platform("kiro").unwrap();
    let platform = Box::leak(Box::new(platforms_rs::PlatformDefinition {
        id: "fake-hooks",
        project_paths: platforms_rs::PlatformPaths {
            hooks: Some("hooks.json"),
            ..Default::default()
        },
        ..*kiro
    }));
    let serializer = GenericAgentsSerializer {
        base: BaseSerializer {
            platform_id: "fake-hooks",
            platform,
        },
    };
    let dir = "/tmp/ht-generic-hooks-json";
    let _ = fs::remove_dir_all(dir);
    fs::create_dir_all(dir).unwrap();
    let hook = serde_json::json!({ "id": "h", "type": "hook", "name": "lint", "description": "", "content": "", "source": "", "metadata": { "event": "PreToolUse", "script": "lint.sh", "matcher": "Bash" } });
    let run = |warnings: &RefCell<Vec<Value>>| {
        let options = SerializeOptions {
            surface_warnings: Some(warnings),
            ..Default::default()
        };
        Value::Array(
            serializer
                .serialize(std::slice::from_ref(&hook), dir, &options)
                .unwrap(),
        )
    };
    let warnings = RefCell::new(Vec::new());
    assert_eq!(run(&warnings), fixture[0]);
    fs::write(
        format!("{dir}/hooks.json"),
        "{\n  // mine\n  \"version\": 2,\n  \"hooks\": { \"Stop\": [{ \"hooks\": [{ \"type\": \"command\", \"command\": \"mine\" }] }] },\n  \"extra\": 1\n}\n",
    )
    .unwrap();
    assert_eq!(run(&warnings), fixture[1]);
    fs::write(format!("{dir}/hooks.json"), "{ bad").unwrap();
    assert_eq!(run(&warnings), fixture[2]);
    assert_eq!(Value::Array(warnings.take()), fixture[3]);
    let _ = fs::remove_dir_all(dir);
}
