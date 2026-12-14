//! The read side of `src/plugins/claude-installed.ts`, uncached.
//! `writeInstalledPluginRecord` is not ported here (held: it rewrites
//! `installed_plugins.json` without a backup and drops unknown top-level keys).

use crate::js::{self, JsError};
use crate::manifest::{parse_plugin_ref, read_first_host_plugin_manifest, read_json_file};
use crate::pins::{
    PluginInstall, PluginMetadata, dedupe_plugin_installs, has_install_path,
    plugin_install_to_pin_input,
};
use serde_json::{Map, Value};

const INSTALLED_SOURCE: &str = "~/.claude/plugins/installed_plugins.json";

/// `claudePluginsDir`.
pub fn claude_plugins_dir(home_root: &str) -> String {
    js::join(&[home_root, ".claude", "plugins"])
}

fn installed_file_path(home_root: &str) -> String {
    js::join(&[&claude_plugins_dir(home_root), "installed_plugins.json"])
}

/// What `readManifestVersion` returns.
#[derive(Clone, Debug, PartialEq)]
pub struct ManifestVersion {
    /// `"unknown"` or the manifest's truthy `version`.
    pub version: Value,
    pub version_source: &'static str,
    pub metadata: Option<PluginMetadata>,
}

/// `readManifestVersion`.
pub fn read_manifest_version(install_path: &str) -> Result<ManifestVersion, JsError> {
    let Some(manifest) = read_first_host_plugin_manifest(install_path)? else {
        return Ok(ManifestVersion {
            version: Value::from("unknown"),
            version_source: "unknown",
            metadata: None,
        });
    };
    let metadata = Some(PluginMetadata::from_manifest(&manifest));
    Ok(match manifest.get("version") {
        Some(version) if emit_rs::js::truthy(version) => ManifestVersion {
            version: version.clone(),
            version_source: "manifest",
            metadata,
        },
        _ => ManifestVersion {
            version: Value::from("unknown"),
            version_source: "unknown",
            metadata,
        },
    })
}

/// `resolveInstalledRecordPath` for a record's `installPath`: absolute as is,
/// relative under the plugins folder. Throws for a non-string.
pub fn resolve_installed_record_path(
    home_root: &str,
    install_path: Option<&Value>,
) -> Result<String, JsError> {
    let absolute = js::is_absolute(install_path)?;
    let path = install_path.and_then(Value::as_str).unwrap_or_default();
    Ok(if absolute {
        path.to_owned()
    } else {
        js::join(&[&claude_plugins_dir(home_root), path])
    })
}

/// `readInstalledPluginsFile`: the parsed file, whatever JSON it holds.
pub fn read_installed_plugins_file(home_root: &str) -> Result<Option<Value>, JsError> {
    read_json_file(&installed_file_path(home_root))
}

/// `file.plugins[key]`, which throws when `plugins` is `null` or `undefined`.
fn plugins_entry(file: &Value, key: &str) -> Result<Option<Value>, JsError> {
    match js::get(file, "plugins") {
        None => Err(cannot_read("undefined", key)),
        Some(Value::Null) => Err(cannot_read("null", key)),
        Some(plugins) => Ok(js::get(&plugins, key)),
    }
}

fn cannot_read(base: &str, key: &str) -> JsError {
    JsError::type_error(format!(
        "Cannot read properties of {base} (reading '{key}')"
    ))
}

/// `plugins[key]?.[0]`.
fn first_record(file: &Value, key: &str) -> Result<Option<Value>, JsError> {
    Ok(plugins_entry(file, key)?.and_then(|records| js::get(&records, "0")))
}

/// `getInstalledPluginRecord`: a copy of the first record under `ref`.
pub fn get_installed_plugin_record(
    home_root: &str,
    reference: &str,
) -> Result<Option<Map<String, Value>>, JsError> {
    let Some(file) = read_installed_plugins_file(home_root)?.filter(|f| !f.is_null()) else {
        return Ok(None);
    };
    // `file?.plugins?.[ref]?.[0]`: a file without `plugins` has no record.
    let record = js::get(&file, "plugins")
        .and_then(|plugins| js::get(&plugins, reference))
        .and_then(|records| js::get(&records, "0"));
    Ok(record
        .filter(emit_rs::js::truthy)
        .map(|record| js::spread(&record)))
}

/// `getInstalledPluginInstallPath`: the install path of the first candidate
/// ref (or `ref` when there are none) whose first record has one.
pub fn get_installed_plugin_install_path(
    home_root: &str,
    reference: &str,
    candidate_refs: Option<&[String]>,
) -> Result<Option<String>, JsError> {
    let Some(file) = read_installed_plugins_file(home_root)? else {
        return Ok(None);
    };
    if !js::truthy(js::get(&file, "plugins").as_ref()) {
        return Ok(None);
    }
    let single = [reference.to_owned()];
    let refs = candidate_refs.filter(|c| !c.is_empty()).unwrap_or(&single);
    for candidate in refs {
        let install_path = first_record(&file, candidate)?
            .filter(Value::is_object)
            .and_then(|record| js::get(&record, "installPath"));
        if !js::truthy(install_path.as_ref()) {
            continue;
        }
        return resolve_installed_record_path(home_root, install_path.as_ref()).map(Some);
    }
    Ok(None)
}

/// `loadInstalled`: one row per record, versions read from the install's manifest.
pub fn load_installed(home_root: &str) -> Result<Vec<PluginInstall>, JsError> {
    let Some(file) = read_installed_plugins_file(home_root)? else {
        return Ok(Vec::new());
    };
    let Some(plugins) = js::get(&file, "plugins").filter(emit_rs::js::truthy) else {
        return Ok(Vec::new());
    };
    let mut installs = Vec::new();
    for (reference, records) in js::entries(&plugins) {
        let records: Vec<Value> = match &records {
            Value::Array(items) => items.clone(),
            Value::String(s) => s.chars().map(|c| Value::String(c.to_string())).collect(),
            _ => {
                return Err(JsError::type_error("records is not iterable".to_owned()));
            }
        };
        for record in records {
            if record.is_null() {
                return Err(cannot_read("null", "installPath"));
            }
            let field = |key: &str| match &record {
                Value::Object(map) => map.get(key).cloned(),
                _ => None,
            };
            let install_path = field("installPath");
            let record_version = field("version");
            let resolved_path = resolve_installed_record_path(home_root, install_path.as_ref())?;
            let (version, from_record, version_source, metadata) =
                if js::truthy(install_path.as_ref()) {
                    let manifest = read_manifest_version(&resolved_path)?;
                    if manifest.version.as_str() == Some("unknown") {
                        (
                            record_version.clone(),
                            true,
                            manifest.version_source,
                            manifest.metadata,
                        )
                    } else {
                        (
                            Some(manifest.version),
                            false,
                            manifest.version_source,
                            manifest.metadata,
                        )
                    }
                } else {
                    (record_version.clone(), true, "unknown", None)
                };
            let same_version = from_record
                || version
                    .as_ref()
                    .zip(record_version.as_ref())
                    .is_some_and(|(a, b)| js::strict_equal_primitives(a, b));
            let version_source = if js::truthy(field("gitCommitSha").as_ref()) && same_version {
                "git_sha"
            } else {
                version_source
            };
            installs.push(PluginInstall {
                name: Value::from(parse_plugin_ref(&reference).0),
                reference: reference.clone(),
                platform_id: "claude-code",
                version,
                version_source,
                scope: field("scope"),
                enabled: true,
                install_path: Some(resolved_path),
                metadata,
            });
        }
    }
    Ok(installs)
}

/// `listInstalledRefScopes`: the ref and scope of each install.
pub fn list_installed_ref_scopes(home_root: &str) -> Result<Vec<(String, Option<Value>)>, JsError> {
    Ok(load_installed(home_root)?
        .into_iter()
        .map(|install| (install.reference, install.scope))
        .collect())
}

/// `listInstalledPluginPinCreateInputs`: pin inputs for the deduped installs that exist on disk.
pub fn list_installed_plugin_pin_create_inputs(home_root: &str) -> Result<Vec<Value>, JsError> {
    dedupe_plugin_installs(&load_installed(home_root)?)
        .iter()
        .filter(|install| has_install_path(install))
        .map(|install| plugin_install_to_pin_input(install, INSTALLED_SOURCE))
        .collect()
}
