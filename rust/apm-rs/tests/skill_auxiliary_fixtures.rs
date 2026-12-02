//! Replays tests/fixtures/skill-auxiliary.json, recorded from the emitting half of
//! `skill-auxiliary.ts` under Node by tests/make-skill-auxiliary-fixtures.mjs. Each skill tree is
//! rebuilt in a temporary directory.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use apm_rs::skill_auxiliary::*;
use serde_json::{Value, json};

fn b64_decode(s: &str) -> Vec<u8> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        _ => 63,
    };
    let clean: Vec<u8> = s.bytes().filter(|&c| c != b'=').collect();
    let mut out = Vec::new();
    for chunk in clean.chunks(4) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &c)| n | (u32::from(val(c)) << (18 - 6 * i)));
        for i in 0..chunk.len() - 1 {
            out.push((n >> (16 - 8 * i)) as u8);
        }
    }
    out
}

fn content_json(c: &SerializedContent) -> Value {
    match c.encoding {
        Some(e) => json!({ "content": c.content, "encoding": e }),
        None => json!({ "content": c.content }),
    }
}

fn build(root: &Path, entries: &[Value]) {
    fs::create_dir_all(root.join("skill")).unwrap();
    fs::write(root.join("outside.txt"), "outside\n").unwrap();
    for e in entries {
        let full = root.join("skill").join(e["path"].as_str().unwrap());
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        match e["kind"].as_str().unwrap() {
            "dir" => fs::create_dir_all(&full).unwrap(),
            "symlink" => symlink(e["target"].as_str().unwrap(), &full).unwrap(),
            _ => {
                fs::write(&full, b64_decode(e["b64"].as_str().unwrap())).unwrap();
                let mode = e["mode"].as_u64().unwrap() as u32;
                fs::set_permissions(&full, fs::Permissions::from_mode(mode)).unwrap();
            }
        }
    }
}

#[test]
fn replays_recorded_skill_auxiliary_calls() {
    let raw = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/skill-auxiliary.json"
    ))
    .expect("fixtures");
    let doc: Value = serde_json::from_str(&raw).expect("json");
    let cases = doc["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 500);
    let base: PathBuf = std::env::temp_dir().join(format!("skill-aux-rs-{}", std::process::id()));
    let mut failures = Vec::new();
    for (i, c) in cases.iter().enumerate() {
        let root = base.join(i.to_string());
        let entries = c["entries"].as_array().unwrap();
        match c["shape"].as_str().unwrap() {
            "tree" => build(&root, entries),
            "file" => {
                fs::create_dir_all(&root).unwrap();
                fs::write(root.join("skill"), "not a folder\n").unwrap();
            }
            _ => {}
        }
        let skill = root.join("skill");
        let emitted: Vec<Value> = emit_skill_auxiliary_files(&skill, c["prefix"].as_str().unwrap())
            .iter()
            .map(|f| {
                let mut v = content_json(&f.content);
                let o = v.as_object_mut().unwrap();
                let mut out = serde_json::Map::new();
                out.insert("path".into(), json!(f.path));
                out.insert("content".into(), o["content"].clone());
                if let Some(e) = o.get("encoding") {
                    out.insert("encoding".into(), e.clone());
                }
                out.insert("mode".into(), json!(f.mode));
                Value::Object(out)
            })
            .collect();
        let tree: Vec<Value> = list_skill_companion_tree(&skill)
            .iter()
            .map(|e| json!({ "relativePath": e.relative_path, "mode": e.mode }))
            .collect();
        let list_dir = c["listDir"].as_str().unwrap();
        let relative = list_relative_files(&if list_dir.is_empty() {
            skill.clone()
        } else {
            skill.join(list_dir)
        });
        let got = json!({ "emitted": emitted, "emittedAgain": emitted, "tree": tree, "relativeFiles": relative });
        let want = json!({ "emitted": c["emitted"], "emittedAgain": c["emittedAgain"], "tree": c["tree"], "relativeFiles": c["relativeFiles"] });
        if got != want {
            failures.push(format!(
                "case {i}: entries {}\n  want {want}\n  got  {got}",
                c["entries"]
            ));
        }
        for e in entries {
            if e["mode"].as_u64() == Some(0) {
                let p = skill.join(e["path"].as_str().unwrap());
                let _ = fs::set_permissions(p, fs::Permissions::from_mode(0o600));
            }
        }
    }
    let _ = fs::remove_dir_all(&base);
    for (i, b) in doc["bytes"].as_array().unwrap().iter().enumerate() {
        let got = content_json(&serialized_content_from_bytes(&b64_decode(
            b["b64"].as_str().unwrap(),
        )));
        if got != b["out"] {
            failures.push(format!(
                "bytes {i}: {}\n  want {}\n  got  {got}",
                b["b64"], b["out"]
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} differ:\n{}",
        failures.len(),
        failures
            .iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
