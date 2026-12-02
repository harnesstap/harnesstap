//! Replays the cases `make-runtime-modules-fixtures.mjs` recorded against the original's
//! `filterHostPluginRuntimeFiles`: the kept files (paths, contents and encodings) and the
//! skipped modules must match; a case marked `held` must return a `Held:` error.

use host_plugins_rs::runtime_modules::{
    HELD_PREFIX, HostPluginTreeFile, filter_host_plugin_runtime_files,
};
use serde_json::{Value, json};

fn tree_file(v: &Value) -> HostPluginTreeFile {
    HostPluginTreeFile {
        relative_path: v["relativePath"].as_str().unwrap().to_owned(),
        content: v["content"].as_str().unwrap().to_owned(),
        encoding: v.get("encoding").and_then(Value::as_str).map(str::to_owned),
    }
}

fn file_json(f: &HostPluginTreeFile) -> Value {
    let mut v = json!({ "relativePath": f.relative_path, "content": f.content });
    if let Some(encoding) = &f.encoding {
        v["encoding"] = encoding.clone().into();
    }
    v
}

#[test]
fn replays_the_recorded_filter_cases() {
    let text = include_str!("fixtures/runtime-modules.json");
    let cases: Vec<Value> = serde_json::from_str(text).unwrap();
    let (mut held, mut mismatched) = (0, 0);
    let mut failures = Vec::new();
    for (i, c) in cases.iter().enumerate() {
        let files: Vec<HostPluginTreeFile> = c["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(tree_file)
            .collect();
        let got = filter_host_plugin_runtime_files(&files, c["allow"].as_bool().unwrap());
        let ok = if c.get("held").is_some() {
            held += 1;
            matches!(&got, Err(e) if e.starts_with(HELD_PREFIX))
        } else {
            let got = got.map(|r| {
                json!({
                    "files": r.files.iter().map(file_json).collect::<Vec<_>>(),
                    "skippedModules": r.skipped_modules,
                })
            });
            got.as_ref() == Ok(&c["result"])
        };
        if !ok {
            mismatched += 1;
            if failures.len() < 6 {
                failures.push(format!("case {i}: {}\n  want {}", c["files"], c["result"]));
            }
        }
    }
    assert!(cases.len() == 3036 && held > 0);
    assert!(
        mismatched == 0,
        "{mismatched} mismatched\n{}",
        failures.join("\n")
    );
}
