//! Replays the cases `make-spec-emit-fixtures.mjs` recorded against the original's
//! `translateEmittedSpecTree` (files and warnings) and `claudeEmitDerivedPaths` (with the
//! package's `plugin.json` written back to the same folder). `ensurePluginDataDir` answers as
//! it did when recorded, and must be asked for the same name. A case marked `held` must return
//! a `Held:` error.

use host_plugins_rs::runtime_modules::{HELD_PREFIX, HostPluginTreeFile};
use host_plugins_rs::spec_emit::{
    HostPluginLayout, PluginDataDirs, claude_emit_derived_paths, translate_emitted_spec_tree,
};
use serde_json::{Value, json};
use std::cell::RefCell;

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

/// `ensurePluginDataDir` as recorded; `asked` keeps the names it was called with.
struct Recorded {
    outcome: Option<Value>,
    asked: RefCell<Vec<String>>,
}

impl PluginDataDirs for Recorded {
    fn ensure(&self, plugin_name: &str) -> Result<(String, Option<String>), String> {
        self.asked.borrow_mut().push(plugin_name.to_owned());
        let Some(outcome) = self.outcome.as_ref() else {
            return Err("no recorded data dir".into());
        };
        match outcome.get("error") {
            Some(e) => Err(e.as_str().unwrap().to_owned()),
            None => Ok((
                outcome["path"].as_str().unwrap().to_owned(),
                outcome
                    .get("warning")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            )),
        }
    }
}

#[test]
fn replays_the_recorded_spec_emit_cases() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/spec-emit.json")).unwrap();
    let pkg = fixture["pkg"].as_str().unwrap();
    let cases = fixture["cases"].as_array().unwrap();
    let (mut held, mut mismatched) = (0, 0);
    let mut failures = Vec::new();
    for (i, c) in cases.iter().enumerate() {
        let collected: Vec<HostPluginTreeFile> = c["collected"]
            .as_array()
            .unwrap()
            .iter()
            .map(tree_file)
            .collect();
        let layout = if c["layout"] == "cursor" {
            HostPluginLayout::Cursor
        } else {
            HostPluginLayout::ClaudeCode
        };
        let dirs = Recorded {
            outcome: c.get("dataDir").cloned(),
            asked: RefCell::new(Vec::new()),
        };
        let got = translate_emitted_spec_tree(
            &collected,
            layout,
            c["pluginName"].as_str().unwrap(),
            &dirs,
        );
        let mut ok = if c.get("held").is_some() {
            held += 1;
            matches!(&got, Err(e) if e.starts_with(HELD_PREFIX))
        } else {
            let got = got.map(|(files, warnings)| {
                json!({ "files": files.iter().map(file_json).collect::<Vec<_>>(), "warnings": warnings })
            });
            let asked: Vec<Value> = dirs.asked.take().into_iter().map(Value::from).collect();
            let want_asked: Vec<Value> = c
                .get("dataDir")
                .map(|d| d["name"].clone())
                .into_iter()
                .collect();
            got.as_ref() == Ok(&c["result"]) && asked == want_asked
        };
        let derived_held = c.get("derivedHeld").is_some();
        if derived_held || c.get("derived").is_some() {
            let derived = c.get("derived");
            let _ = std::fs::remove_dir_all(pkg);
            std::fs::create_dir_all(pkg).unwrap();
            if let Some(disk) = collected.iter().find(|f| f.relative_path == "plugin.json") {
                std::fs::write(format!("{pkg}/plugin.json"), &disk.content).unwrap();
            }
            let paths: Vec<String> = collected.iter().map(|f| f.relative_path.clone()).collect();
            let got = claude_emit_derived_paths(pkg, &paths).map(|d| json!(d));
            ok &= if derived_held {
                matches!(&got, Err(e) if e.starts_with(HELD_PREFIX))
            } else {
                got.as_ref().ok() == derived
            };
        }
        if !ok {
            mismatched += 1;
            if failures.len() < 6 {
                failures.push(format!(
                    "case {i}: {}\n  want {}",
                    c["collected"], c["result"]
                ));
            }
        }
    }
    let _ = std::fs::remove_dir_all(pkg);
    assert!(cases.len() == 2500 && held > 0);
    assert!(
        mismatched == 0,
        "{mismatched} mismatched\n{}",
        failures.join("\n")
    );
}

/// `translatePluginVars` per target: exact tokens only, each replaced once.
#[test]
fn translates_plugin_variables_per_target() {
    use host_plugins_rs::spec_emit::{PluginVarTarget, translate_plugin_vars};
    let text = "${PLUGIN_ROOT}/a ${PLUGIN_DATA} ${PLUGIN_ROOT_SUFFIX} $PLUGIN_DATA";
    assert_eq!(
        translate_plugin_vars(text, PluginVarTarget::Absolute, "/r", "/d"),
        "/r/a /d ${PLUGIN_ROOT_SUFFIX} $PLUGIN_DATA"
    );
    assert_eq!(
        translate_plugin_vars(text, PluginVarTarget::Cursor, "/r", "/d"),
        "${CURSOR_PLUGIN_ROOT}/a /d ${PLUGIN_ROOT_SUFFIX} $PLUGIN_DATA"
    );
    assert_eq!(
        translate_plugin_vars(text, PluginVarTarget::ClaudeCode, "/r", "/d"),
        "${CLAUDE_PLUGIN_ROOT}/a ${CLAUDE_PLUGIN_DATA} ${PLUGIN_ROOT_SUFFIX} $PLUGIN_DATA"
    );
    assert_eq!(
        translate_plugin_vars(
            "${PLUGIN_DATA}",
            PluginVarTarget::Absolute,
            "/r",
            "${PLUGIN_ROOT}"
        ),
        "${PLUGIN_ROOT}"
    );
}
