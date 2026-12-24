//! Replays the calls `make-fixtures.mjs` recorded against the original's host
//! plugin inventories. Each scenario rebuilds its tree at the same HOME, so
//! paths compare as is; results compare as `JSON.stringify` prints them.

mod common;

use host_plugins_rs::claude_installed as claude;
use host_plugins_rs::cursor_enablement as enablement;
use host_plugins_rs::cursor_installed;
use host_plugins_rs::cursor_inventory;
use host_plugins_rs::cursor_local as local;
use host_plugins_rs::js::JsError;
use host_plugins_rs::manifest;
use host_plugins_rs::pins::{self, PluginInstall, PluginMetadata};
use host_plugins_rs::schema_registry::{self, ApSchemaLookup};
use serde_json::{Map, Value, json};
use std::fs;
use std::time::{Duration, UNIX_EPOCH};

fn build_tree(home: &str, ops: &[Value]) {
    let _ = fs::remove_dir_all(home);
    fs::create_dir_all(home).unwrap();
    for op in ops {
        let kind = op[0].as_str().unwrap();
        let path = format!("{home}/{}", op[1].as_str().unwrap());
        let parent = || fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
        match kind {
            "dir" => fs::create_dir_all(&path).unwrap(),
            "file" => {
                parent();
                fs::write(&path, op[2].as_str().unwrap()).unwrap();
            }
            "link" => {
                parent();
                std::os::unix::fs::symlink(op[2].as_str().unwrap(), &path).unwrap();
            }
            "mtime" => {
                let when = UNIX_EPOCH + Duration::from_millis(op[2].as_u64().unwrap());
                fs::File::open(&path).unwrap().set_modified(when).unwrap();
            }
            other => panic!("unknown op {other}"),
        }
    }
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap()
}

/// A recorded `PluginInstall` back into the port's row.
fn install(v: &Value) -> PluginInstall {
    let metadata = v.get("metadata").map(|m| PluginMetadata {
        description: m.get("description").cloned(),
        repository: m.get("repository").cloned(),
        homepage: m.get("homepage").cloned(),
    });
    PluginInstall {
        reference: s(&v["ref"]).to_owned(),
        platform_id: if v["platformId"] == "cursor" {
            "cursor"
        } else {
            "claude-code"
        },
        name: v.get("name").cloned().unwrap_or(Value::Null),
        version: v.get("version").cloned(),
        version_source: match s(&v["versionSource"]) {
            "manifest" => "manifest",
            "git_sha" => "git_sha",
            _ => "unknown",
        },
        scope: v.get("scope").cloned(),
        enabled: v["enabled"].as_bool().unwrap(),
        install_path: v.get("installPath").map(|p| s(p).to_owned()),
        metadata,
    }
}

fn rows(installs: &[PluginInstall]) -> Value {
    Value::Array(installs.iter().map(PluginInstall::to_json).collect())
}

fn outcome(result: Result<Value, JsError>) -> Value {
    match result {
        Ok(value) => json!({ "result": value }),
        Err(e) => json!({ "error": { "name": e.name, "message": e.message } }),
    }
}

fn opt<T: Into<Value>>(v: Option<T>) -> Value {
    v.map_or(Value::Null, Into::into)
}

fn call(home: &str, f: &str, args: &[Value]) -> Value {
    let r = |v: Value| outcome(Ok(v));
    match f {
        "loadInstalled" => outcome(claude::load_installed(home).map(|i| rows(&i))),
        "listInstalledRefScopes" => outcome(claude::list_installed_ref_scopes(home).map(|rows| {
            rows.into_iter()
                .map(|(reference, scope)| {
                    let mut out = Map::new();
                    out.insert("ref".into(), json!(reference));
                    if let Some(scope) = scope {
                        out.insert("scope".into(), scope);
                    }
                    Value::Object(out)
                })
                .collect()
        })),
        "listInstalledPluginPinCreateInputs" => {
            outcome(claude::list_installed_plugin_pin_create_inputs(home).map(Value::from))
        }
        "readInstalledPluginsFile" => r(opt(
            claude::read_installed_plugins_file(home).expect("no hold in the recorded calls")
        )),
        "getInstalledPluginRecord" => {
            outcome(claude::get_installed_plugin_record(home, s(&args[0])).map(opt))
        }
        "getInstalledPluginInstallPath" => {
            let candidates: Option<Vec<String>> = args[1]
                .as_array()
                .map(|a| a.iter().map(|c| s(c).to_owned()).collect());
            outcome(
                claude::get_installed_plugin_install_path(home, s(&args[0]), candidates.as_deref())
                    .map(opt),
            )
        }
        "listCursorPluginInstalls" => {
            outcome(cursor_inventory::list_cursor_plugin_installs(home).map(|i| rows(&i)))
        }
        "listCursorPluginPinCreateInputs" => {
            outcome(cursor_installed::list_cursor_plugin_pin_create_inputs(home).map(Value::from))
        }
        "listCursorPluginFootprintNames" => {
            outcome(cursor_inventory::list_cursor_plugin_footprint_names(home).map(Value::from))
        }
        "getInstalledCursorPluginInstallPath" => outcome(
            cursor_installed::get_installed_cursor_plugin_install_path(home, s(&args[0])).map(opt),
        ),
        "resolveCursorMcpFolderPlugin" => {
            let cached: Vec<(Value, String)> = args[1]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| {
                    (
                        row.get("name").cloned().unwrap_or(Value::Null),
                        s(&row["ref"]).to_owned(),
                    )
                })
                .collect();
            r(opt(enablement::resolve_cursor_mcp_folder_plugin(
                home,
                s(&args[0]),
                &cached,
            )
            .expect("no hold in the recorded calls")
            .map(|p| json!({ "name": p.name, "ref": p.reference }))))
        }
        "pluginNameFromMcpFolder" => r(opt(enablement::plugin_name_from_mcp_folder(s(&args[0])))),
        "pluginNamesFromMcpFolders" => {
            let folders: Vec<&str> = args[0].as_array().unwrap().iter().map(s).collect();
            r(json!(enablement::plugin_names_from_mcp_folders(&folders)))
        }
        "parsePluginRef" => {
            let (name, marketplace) = manifest::parse_plugin_ref(s(&args[0]));
            r(json!({ "name": name, "marketplace": marketplace }))
        }
        "lookupApSchema" => r(match schema_registry::lookup_ap_schema(s(&args[0])) {
            ApSchemaLookup::Current => {
                json!({ "kind": "current", "version": schema_registry::AP_SPEC_VERSION })
            }
            ApSchemaLookup::Legacy => {
                json!({ "kind": "legacy", "upgradeTo": schema_registry::AP_SCHEMA_URL })
            }
            ApSchemaLookup::UnsupportedSpec => json!({ "kind": "unsupported-spec" }),
            ApSchemaLookup::Unknown => json!({ "kind": "unknown" }),
        }),
        "isAgentPluginsSchemaId" => r(json!(schema_registry::is_agent_plugins_schema_id(Some(
            &args[0]
        )))),
        "isAgentPluginsRootManifest" => r(json!(manifest::is_agent_plugins_root_manifest(
            args[0].as_object().unwrap()
        ))),
        "sanitizeCursorLocalFolderSegment" => r(json!(
            local::sanitize_cursor_local_folder_segment(s(&args[0]))
        )),
        "cursorLocalPluginFolderName" => r(json!(local::cursor_local_plugin_folder_name(
            s(&args[0]),
            s(&args[1]),
            args[2].as_bool().unwrap()
        ))),
        "cursorLocalPluginSidecarContent" => r(json!(local::cursor_local_plugin_sidecar_content(
            s(&args[0])
        ))),
        "dedupePluginInstalls" => {
            let installs: Vec<PluginInstall> =
                args[0].as_array().unwrap().iter().map(install).collect();
            r(rows(&pins::dedupe_plugin_installs(&installs)))
        }
        "pluginInstallToPinInput" => outcome(pins::plugin_install_to_pin_input(
            &install(&args[0]),
            s(&args[1]),
        )),
        other => panic!("unknown call {other}"),
    }
}

/// The recorder's `tag` field rides along on dedupe rows; the port's rows do not carry it.
fn strip_tags(value: &mut Value) {
    if let Some(Value::Array(rows)) = value.get_mut("result") {
        for row in rows {
            if let Some(map) = row.as_object_mut() {
                map.remove("tag");
            }
        }
    }
}

#[test]
fn replays_the_recorded_inventory_calls() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/host-plugins.json"
    ))
    .unwrap();
    let fixture: Value = serde_json::from_str(&text).unwrap();
    let home = s(&fixture["home"]);
    let mut count = 0;
    let mut failures = Vec::new();
    let mut skipped = 0;
    let scenarios = fixture["scenarios"].as_array().unwrap();
    for scenario in scenarios {
        let tree = scenario["tree"].as_array().unwrap();
        if !common::fits(tree.iter().filter_map(|op| op[1].as_str())) {
            skipped += 1;
            count += scenario["calls"].as_array().unwrap().len();
            continue;
        }
        build_tree(home, tree);
        for recorded in scenario["calls"].as_array().unwrap() {
            count += 1;
            let f = s(&recorded["fn"]);
            let got = call(home, f, recorded["args"].as_array().unwrap());
            let mut want = Map::new();
            for key in ["result", "error"] {
                if let Some(v) = recorded.get(key) {
                    want.insert(key.to_owned(), v.clone());
                }
            }
            let mut want = Value::Object(want);
            if f == "dedupePluginInstalls" {
                strip_tags(&mut want);
            }
            let (got, want) = (
                emit_rs::json::stringify(&got, ""),
                emit_rs::json::stringify(&want, ""),
            );
            if got != want {
                failures.push(format!(
                    "{} {f} {}\n  want {want}\n  got  {got}",
                    scenario["name"], recorded["args"]
                ));
            }
        }
    }
    let _ = fs::remove_dir_all(home);
    common::check_skipped(skipped, scenarios.len());
    assert_eq!(count, fixture["total"].as_u64().unwrap() as usize);
    assert_eq!(count, 7217);
    assert!(
        failures.is_empty(),
        "{} of {count} differ:\n{}",
        failures.len(),
        failures[..failures.len().min(15)].join("\n")
    );
}
