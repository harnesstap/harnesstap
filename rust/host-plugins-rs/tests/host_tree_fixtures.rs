//! Replays what `make-host-tree-fixtures.mjs` recorded against the original's
//! `assignCursorLocalPluginFolders`, `hostPluginRelativeRoot` and `emittedHostPluginTree`.
//! Results compare as `JSON.stringify` text, errors as `${name}: ${message}`. Each package tree
//! is rebuilt at the recorded path; a tree marked `mayHold` must match or return a `Held:` error.

use host_plugins_rs::host_tree::{
    assign_cursor_local_plugin_folders, emitted_host_plugin_tree, host_plugin_relative_root,
};
use host_plugins_rs::runtime_modules::HELD_PREFIX;
use host_plugins_rs::spec_emit::{HostPluginLayout, PluginDataDirs};
use models_rs::resource::Resource;
use serde_json::{Value, json};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

/// No recorded tree uses `${PLUGIN_DATA}`.
struct NoDataDirs;
impl PluginDataDirs for NoDataDirs {
    fn ensure(&self, plugin_name: &str) -> Result<(String, Option<String>), String> {
        panic!("asked for a data folder for {plugin_name}")
    }
}

fn layout(v: &Value) -> HostPluginLayout {
    if v == "cursor" {
        HostPluginLayout::Cursor
    } else {
        HostPluginLayout::ClaudeCode
    }
}

fn outcome(got: Result<Value, String>) -> Value {
    match got {
        Ok(result) => json!({ "result": result }),
        Err(error) => json!({ "error": error }),
    }
}

fn from_base64(text: &str) -> Vec<u8> {
    fs_layer_rs::js_bytes::from_base64(text)
}

fn build(pkg: &str, entries: &[Value]) {
    if Path::new(pkg).exists() {
        // An unreadable file can still be removed; its folder is writable.
        std::fs::remove_dir_all(pkg).unwrap();
    }
    std::fs::create_dir_all(pkg).unwrap();
    for e in entries {
        let abs = format!("{pkg}/{}", e["path"].as_str().unwrap());
        std::fs::create_dir_all(Path::new(&abs).parent().unwrap()).unwrap();
        match e["kind"].as_str().unwrap() {
            "dir" => std::fs::create_dir_all(&abs).unwrap(),
            "link" => symlink(e["target"].as_str().unwrap(), &abs).unwrap(),
            "unreadable" => {
                std::fs::write(&abs, e["text"].as_str().unwrap()).unwrap();
                std::fs::set_permissions(&abs, std::fs::Permissions::from_mode(0o000)).unwrap();
            }
            _ => match e.get("b64") {
                Some(b) => std::fs::write(&abs, from_base64(b.as_str().unwrap())).unwrap(),
                None => std::fs::write(&abs, e["text"].as_str().unwrap()).unwrap(),
            },
        }
    }
}

#[test]
fn replays_the_recorded_host_tree_cases() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/host-tree.json")).unwrap();
    let mut failures = Vec::new();
    let (mut roots, mut errors) = (0, 0);
    for (i, c) in fixture["resourceCases"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        let resources: Vec<Resource> = serde_json::from_value(c["resources"].clone()).unwrap();
        let got = outcome(assign_cursor_local_plugin_folders(&resources).map(|pairs| {
            json!(
                pairs
                    .into_iter()
                    .map(|(k, v)| json!([k, v]))
                    .collect::<Vec<_>>()
            )
        }));
        if got != c["assign"] {
            failures.push(format!("assign {i}: got {got}\n  want {}", c["assign"]));
        }
        for (r, want) in resources.iter().zip(c["roots"].as_array().unwrap()) {
            roots += 1;
            errors += usize::from(want.get("error").is_some());
            let folder = want.get("folder").and_then(Value::as_str);
            let got = outcome(
                host_plugin_relative_root(layout(&want["layout"]), r, folder).map(Value::from),
            );
            let want_outcome = match want.get("error") {
                Some(e) => json!({ "error": e }),
                None => json!({ "result": want["result"] }),
            };
            if got != want_outcome {
                failures.push(format!(
                    "root {i}: {} got {got}\n  want {want_outcome}",
                    json!(r)
                ));
            }
        }
    }
    let pkg = fixture["pkg"].as_str().unwrap();
    let (mut trees, mut files, mut may_held) = (0, 0, 0);
    for (i, c) in fixture["treeCases"].as_array().unwrap().iter().enumerate() {
        build(pkg, c["entries"].as_array().unwrap());
        let got = emitted_host_plugin_tree(
            pkg,
            layout(&c["layout"]),
            c["pluginName"].as_str().unwrap(),
            &NoDataDirs,
        );
        if c.get("mayHold").is_some() && matches!(&got, Err(e) if e.starts_with(HELD_PREFIX)) {
            may_held += 1;
            continue;
        }
        let got = outcome(got.map(|tree| {
            json!(
                tree.iter()
                    .map(|f| {
                        let mut v =
                            json!({ "relativePath": f.relative_path, "content": f.content });
                        if let Some(encoding) = &f.encoding {
                            v["encoding"] = encoding.clone().into();
                        }
                        v
                    })
                    .collect::<Vec<_>>()
            )
        }));
        let want = match c.get("error") {
            Some(e) => json!({ "error": e }),
            None => json!({ "result": c["result"] }),
        };
        trees += 1;
        files += c["result"].as_array().map_or(0, Vec::len);
        if got != want {
            failures.push(format!(
                "tree {i}: {}\n  got {got}\n  want {want}",
                c["entries"]
            ));
        }
    }
    let _ = std::fs::remove_dir_all(pkg);
    println!(
        "{roots} roots ({errors} errors), {trees} trees matched with {files} files, {may_held} held"
    );
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures[..failures.len().min(5)].join("\n")
    );
    assert!(roots > 0 && errors > 0 && trees > 0);
}
