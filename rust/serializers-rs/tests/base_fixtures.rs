//! Replays the calls `make-base-fixtures.mjs` recorded against the original's
//! `base-serializer.ts`. Tree scenarios are rebuilt at the same HOME, so paths
//! compare as is; results compare as `JSON.stringify` prints them, errors as
//! `${name}: ${message}`.

mod macos;

use frontmatter_rs::JsValue;
use macos::on_this_system;
use serde_json::{Value, json};
use serializers_rs::base::{BaseSerializer, SerializeOptions, SerializerTarget};
use serializers_rs::js::{self, js_from_json};
use std::fs;
use std::os::unix::fs::PermissionsExt;

fn build_tree(home: &str, ops: &[Value]) {
    let _ = fs::remove_dir_all(home);
    fs::create_dir_all(home).unwrap();
    for op in ops {
        let path = format!("{home}/{}", op[1].as_str().unwrap());
        let parent = || fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
        match op[0].as_str().unwrap() {
            "dir" => fs::create_dir_all(&path).unwrap(),
            kind @ ("file" | "bytes") => {
                parent();
                let text = op[2].as_str().unwrap();
                let bytes = if kind == "file" {
                    text.as_bytes().to_vec()
                } else {
                    decode_base64(text)
                };
                fs::write(&path, bytes).unwrap();
                if let Some(mode) = op.get(3).and_then(Value::as_u64) {
                    fs::set_permissions(&path, fs::Permissions::from_mode(mode as u32)).unwrap();
                }
            }
            "link" => {
                parent();
                std::os::unix::fs::symlink(op[2].as_str().unwrap(), &path).unwrap();
            }
            other => panic!("unknown op {other}"),
        }
    }
}

fn decode_base64(text: &str) -> Vec<u8> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0);
    for c in text.bytes().filter(|c| *c != b'=') {
        acc = (acc << 6) | ALPHABET.iter().position(|a| *a == c).unwrap() as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

fn is_undefined(v: &Value) -> bool {
    v.get("$undefined").is_some()
}

fn opt_str(v: &Value) -> Option<&str> {
    if is_undefined(v) { None } else { v.as_str() }
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap()
}

fn target(v: &Value) -> SerializerTarget {
    if v == "global" {
        SerializerTarget::Global
    } else {
        SerializerTarget::Project
    }
}

fn parsed(r: Result<(JsValue, String), String>) -> Result<Value, String> {
    r.map(|(data, content)| json!({ "data": data.to_json(), "content": content }))
}

fn call(base: &BaseSerializer, f: &str, a: &[Value]) -> Result<Value, String> {
    Ok(match f {
        "getTargetPaths" => serde_json::to_value(base.get_target_paths(target(&a[0]))).unwrap(),
        "resolveHomePath" => json!(base.resolve_home_path(s(&a[0]), s(&a[1]))),
        "toTargetRelativePath" => {
            json!(base.to_target_relative_path(opt_str(&a[0]), target(&a[1])))
        }
        "relativePath" => json!(base.relative_path(s(&a[0]), s(&a[1]))),
        "prefixedRelativePath" => json!(base.prefixed_relative_path(s(&a[0]), s(&a[1]), s(&a[2]))),
        "parseFrontmatter" => return parsed(base.parse_frontmatter(s(&a[0]))),
        "tryParseFrontmatter" => match base.try_parse_frontmatter(s(&a[0]))? {
            Some(p) => return parsed(Ok(p)),
            None => Value::Null,
        },
        "emitFrontmatter" => {
            let entries: Vec<(String, JsValue)> = a[0]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| {
                    let v = if is_undefined(&e[1]) {
                        JsValue::Undefined
                    } else {
                        js_from_json(&e[1])
                    };
                    (s(&e[0]).to_owned(), v)
                })
                .collect();
            json!(base.emit_frontmatter(&entries, s(&a[1]))?)
        }
        "mcpServersForTarget" => {
            let resources = a[0].as_array().unwrap();
            let kept = base.mcp_servers_for_target(resources, opt_str(&a[1]))?;
            Value::from(kept.iter().map(|r| r["id"].clone()).collect::<Vec<_>>())
        }
        "appendUniqueSkills" => {
            let mut resources = vec![json!({ "type": "skill", "name": "pre", "tag": -1 })];
            let mut seen: Vec<Value> = Vec::new();
            for name in a[0].as_array().unwrap() {
                if !seen.contains(name) {
                    seen.push(name.clone());
                }
            }
            base.append_unique_skills(&mut resources, &mut seen, a[1].as_array().unwrap().clone());
            json!({ "resources": resources, "seen": seen })
        }
        "makeResource" => base.make_resource(
            s(&a[0]),
            a[1].clone(),
            s(&a[2]),
            s(&a[3]),
            a.get(4).cloned().unwrap_or(json!({})),
            a.get(5).cloned().unwrap_or(json!("")),
        ),
        "scanSkillsDir" => Value::from(base.scan_skills_dir(s(&a[0]), s(&a[1]))?),
        "scanSkillsDirAt" => Value::from(base.scan_skills_dir_at(s(&a[0]), s(&a[1]))?),
        "scanAgentFilesAt" => {
            let exts: Vec<&str> = a[2].as_array().unwrap().iter().map(s).collect();
            Value::from(base.scan_agent_files_at(s(&a[0]), s(&a[1]), &exts)?)
        }
        "emitSkillWithAuxiliary" => {
            let o = &a[2];
            let options = SerializeOptions {
                target: None,
                project_root: o.get("projectRoot").and_then(Value::as_str),
                skill_source_root: o.get("skillSourceRoot").and_then(Value::as_str),
                merge_live_skill_markdown: o.get("mergeLiveSkillMarkdown").and_then(Value::as_bool),
                surface_warnings: None,
                managed_entry_records: None,
                skill_cursor_mode: None,
                plugin_data_dirs: None,
            };
            Value::from(base.emit_skill_with_auxiliary(&a[0], s(&a[1]), &options)?)
        }
        "path" => {
            let arg = |i: usize| a.get(i).map(s).unwrap_or_default();
            json!(match arg(0) {
                "normalize" => js::normalize(arg(1)),
                "dirname" => js::dirname(arg(1)),
                "join" => js::join(&[arg(1), arg(2)]),
                "resolve" if a.len() == 2 => js::resolve(&[arg(1)]),
                "resolve" => js::resolve(&[arg(1), arg(2)]),
                "relative" => js::relative(arg(1), arg(2)),
                other => panic!("unknown path function {other}"),
            })
        }
        "resolveSkillSourceDir" => json!(base.resolve_skill_source_dir(s(&a[0]), s(&a[1]))),
        "readFile" => json!(base.read_file(s(&a[0]))),
        "fileExists" => json!(base.file_exists(s(&a[0]))),
        "listDir" => json!(base.list_dir(s(&a[0]))),
        "isDirectory" => json!(base.is_directory(s(&a[0]))),
        other => panic!("unknown call {other}"),
    })
}

/// A `SyntaxError` from `JSON.parse` compares by name only (its text is V8's).
fn same_error(got: &str, want: &str) -> bool {
    got == want || (got.starts_with("SyntaxError: ") && want.starts_with("SyntaxError: "))
}

#[test]
fn replays_the_recorded_base_serializer_calls() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/base-serializer.json"
    ))
    .unwrap();
    let fixture = on_this_system(serde_json::from_str(&text).unwrap(), "base-serializer");
    let home = s(&fixture["home"]).to_owned();
    // `resolve` and `relative` read the working folder, as in the recording.
    let cwd = s(&fixture["cwd"]);
    fs::create_dir_all(cwd).unwrap();
    std::env::set_current_dir(cwd).unwrap();
    let mut count = 0;
    let mut failures = Vec::new();
    for scenario in fixture["scenarios"].as_array().unwrap() {
        build_tree(&home, scenario["tree"].as_array().unwrap());
        for c in scenario["calls"].as_array().unwrap() {
            count += 1;
            let base = BaseSerializer::for_platform(match s(&c["platform"]) {
                "claude-code" => "claude-code",
                "codex" => "codex",
                "cursor" => "cursor",
                _ => "opencode",
            })
            .unwrap();
            let f = s(&c["fn"]);
            let got = call(&base, f, c["args"].as_array().unwrap());
            let ok = match (&got, c.get("result"), c.get("error")) {
                (Ok(v), Some(want), None) => v == want,
                (Err(e), None, Some(want)) => same_error(e, s(want)),
                _ => false,
            };
            if !ok {
                failures.push(format!(
                    "{} {f} {}\n  want {}\n  got  {got:?}",
                    scenario["name"],
                    c["args"],
                    c.get("result").or(c.get("error")).unwrap()
                ));
            }
        }
    }
    let _ = fs::remove_dir_all(&home);
    assert_eq!(count, fixture["total"].as_u64().unwrap() as usize);
    assert!(
        failures.is_empty(),
        "{} of {count} differ:\n{}",
        failures.len(),
        failures[..failures.len().min(12)].join("\n")
    );
}
