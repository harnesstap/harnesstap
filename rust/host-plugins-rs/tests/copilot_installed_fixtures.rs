//! Replays the Copilot CLI plugin calls `serializers-rs/tests/make-copilot-fixtures.mjs`
//! recorded against `copilot-installed.ts`: `getInstalledCopilotPluginInstallPath`, `loadInstalledCopilotPlugins`, and
//! the plugin pins `scanGlobal` lists (the resources sourced from
//! `~/.copilot/installed-plugins/`, or the error it threw). The serializer test replays the
//! rest of that fixture.

use host_plugins_rs::copilot_installed::{
    get_installed_copilot_plugin_install_path, list_installed_copilot_plugin_pin_create_inputs,
    load_installed_copilot_plugins,
};
use serde_json::Value;
use std::fs;

const SOURCE: &str = "~/.copilot/installed-plugins/";

fn build_tree(home: &str, ops: &[Value]) {
    let _ = fs::remove_dir_all(home);
    fs::create_dir_all(home).unwrap();
    for op in ops {
        let path = format!("{home}/{}", op[1].as_str().unwrap());
        fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
        match op[0].as_str().unwrap() {
            "dir" => fs::create_dir_all(&path).unwrap(),
            "file" => fs::write(&path, op[2].as_str().unwrap()).unwrap(),
            "link" => std::os::unix::fs::symlink(op[2].as_str().unwrap(), &path).unwrap(),
            other => panic!("unknown op {other}"),
        }
    }
}

#[test]
fn replays_the_recorded_copilot_plugin_calls() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../serializers-rs/tests/fixtures/copilot.json"
    );
    let fixture: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    let home = fixture["home"].as_str().unwrap();
    let (mut checked, mut pins, mut failures) = (0, 0, Vec::new());
    for scenario in fixture["scenarios"].as_array().unwrap() {
        build_tree(home, scenario["tree"].as_array().unwrap());
        for c in scenario["calls"].as_array().unwrap() {
            let (got, want) = match c["fn"].as_str().unwrap() {
                "installPath" => (
                    Ok(Value::from(
                        get_installed_copilot_plugin_install_path(
                            home,
                            c["args"][1].as_str().unwrap(),
                        )
                        .expect("no hold in the recorded calls"),
                    )),
                    Ok(c["result"].clone()),
                ),
                "installs" => (
                    load_installed_copilot_plugins(home)
                        .map(|rows| {
                            Value::from(rows.iter().map(|r| r.to_json()).collect::<Vec<_>>())
                        })
                        .map_err(|e| format!("{}: {}", e.name, e.message)),
                    match c.get("error") {
                        Some(e) => Err(e.as_str().unwrap().to_owned()),
                        None => Ok(c["result"].clone()),
                    },
                ),
                "scanGlobal" if scenario["platform"] == "copilot-cli" => {
                    let got = list_installed_copilot_plugin_pin_create_inputs(home)
                        .map(Value::from)
                        .map_err(|e| format!("{}: {}", e.name, e.message));
                    let want = match (c.get("error"), c["result"].as_array()) {
                        (Some(e), _) => Err(e.as_str().unwrap().to_owned()),
                        (None, Some(items)) => Ok(Value::from(
                            items
                                .iter()
                                .filter(|r| r["source"] == SOURCE)
                                .cloned()
                                .collect::<Vec<_>>(),
                        )),
                        (None, None) => panic!("scanGlobal without a result"),
                    };
                    if let Ok(Value::Array(items)) = &want {
                        pins += items.len();
                    }
                    (got, want)
                }
                _ => continue,
            };
            checked += 1;
            let render = |r: Result<Value, String>| r.map(|v| emit_rs::json::stringify(&v, ""));
            let (got, want) = (render(got), render(want));
            if got != want && failures.len() < 8 {
                failures.push(format!(
                    "{}\n  want {want:?}\n  got  {got:?}",
                    scenario["name"]
                ));
            }
        }
    }
    let _ = fs::remove_dir_all(home);
    assert!(checked > 0 && pins > 0);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
