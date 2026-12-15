//! `src/plugins/copilot-installed.ts`: Copilot CLI plugins under
//! `~/.copilot/installed-plugins/<marketplace>/<name>/`, enabled per
//! `~/.copilot/settings.json` `enabledPlugins`. Read only.

use crate::js::{self, JsError};
use crate::manifest::{parse_plugin_ref, read_first_host_plugin_manifest, read_json_file};
use crate::pins::{PluginInstall, PluginMetadata, plugin_install_to_pin_input};
use serde_json::Value;
use std::collections::HashMap;

const COPILOT_INSTALLED_PLUGINS_SOURCE: &str = "~/.copilot/installed-plugins/";

/// `copilotInstalledPluginsDir`.
pub fn copilot_installed_plugins_dir(home_root: &str) -> String {
    js::join(&[home_root, ".copilot", "installed-plugins"])
}

/// `listDirNames`: folders (not links) whose name does not start with `.`.
fn list_dir_names(dir: &str) -> Vec<String> {
    js::read_dir(dir)
        .map(|entries| {
            entries
                .into_iter()
                .filter(|e| e.is_dir && !e.name.starts_with('.'))
                .map(|e| e.name)
                .collect()
        })
        .unwrap_or_default()
}

/// `readEnabledPlugins`: the boolean entries of `settings.json` `enabledPlugins`.
fn read_enabled_plugins(home_root: &str) -> Result<HashMap<String, bool>, JsError> {
    let settings = read_json_file(&js::join(&[home_root, ".copilot", "settings.json"]))?;
    let mut enabled = HashMap::new();
    if let Some(Value::Object(raw)) = settings
        .as_ref()
        .and_then(|s| s.as_object())
        .and_then(|s| s.get("enabledPlugins"))
    {
        for (key, value) in raw {
            if let Value::Bool(b) = value {
                enabled.insert(key.clone(), *b);
            }
        }
    }
    Ok(enabled)
}

/// `getInstalledCopilotPluginInstallPath`: the install folder of `name@marketplace`
/// when it exists and holds a manifest.
pub fn get_installed_copilot_plugin_install_path(
    home_root: &str,
    reference: &str,
) -> Result<Option<String>, JsError> {
    let (name, marketplace) = parse_plugin_ref(reference);
    if marketplace.is_empty() {
        return Ok(None);
    }
    let install_path = js::join(&[&copilot_installed_plugins_dir(home_root), marketplace, name]);
    Ok(
        (js::exists(&install_path) && read_first_host_plugin_manifest(&install_path)?.is_some())
            .then_some(install_path),
    )
}

/// `loadInstalledCopilotPlugins`: one row per install folder with a manifest,
/// sorted by `localeCompare` of the refs.
pub fn load_installed_copilot_plugins(home_root: &str) -> Result<Vec<PluginInstall>, JsError> {
    let root = copilot_installed_plugins_dir(home_root);
    let enabled = read_enabled_plugins(home_root)?;
    let mut installs = Vec::new();
    for marketplace in list_dir_names(&root) {
        let marketplace_dir = js::join(&[&root, &marketplace]);
        for name in list_dir_names(&marketplace_dir) {
            let install_path = js::join(&[&marketplace_dir, &name]);
            let Some(manifest) = read_first_host_plugin_manifest(&install_path)? else {
                continue;
            };
            let reference = format!("{name}@{marketplace}");
            let raw_version = manifest.get("version");
            let version = match raw_version {
                None | Some(Value::Null) => "unknown".to_owned(),
                Some(Value::String(v)) => match emit_rs::js::trim(v) {
                    "" => "unknown".to_owned(),
                    trimmed => trimmed.to_owned(),
                },
                Some(_) => {
                    return Err(JsError::type_error(
                        "manifest.version?.trim is not a function".to_owned(),
                    ));
                }
            };
            installs.push(PluginInstall {
                version_source: if js::truthy(raw_version) {
                    "manifest"
                } else {
                    "unknown"
                },
                enabled: enabled.get(&reference).copied().unwrap_or(true),
                reference,
                platform_id: "copilot-cli",
                name: Value::String(name),
                version: Some(Value::String(version)),
                scope: Some(Value::String("user".into())),
                install_path: Some(install_path),
                metadata: Some(PluginMetadata::from_manifest(&manifest)),
            });
        }
    }
    installs.sort_by(|a, b| collate_rs::locale_compare(&a.reference, &b.reference));
    Ok(installs)
}

/// `listInstalledCopilotPluginPinCreateInputs`.
pub fn list_installed_copilot_plugin_pin_create_inputs(
    home_root: &str,
) -> Result<Vec<Value>, JsError> {
    load_installed_copilot_plugins(home_root)?
        .iter()
        .map(|install| plugin_install_to_pin_input(install, COPILOT_INSTALLED_PLUGINS_SOURCE))
        .collect()
}
