//! `src/plugins/host-plugin-manifest.ts`, uncached.

use crate::js::{self, JsError};
use crate::schema_registry::is_agent_plugins_schema_id;
use serde_json::{Map, Value};

/// Host and Agent Plugins 1.0 manifest locations, preferred native first.
pub const HOST_PLUGIN_MANIFEST_RELATIVE_PATHS: [&str; 6] = [
    ".claude-plugin/plugin.json",
    ".cursor-plugin/plugin.json",
    ".codex-plugin/plugin.json",
    ".github/plugin/plugin.json",
    ".goose-plugin/plugin.json",
    "plugin.json",
];

/// `readJsonFile`: the parsed JSON, `None` when missing, unreadable or not JSON. Held when
/// only `JSON.parse` reads it.
pub fn read_json_file(path: &str) -> Result<Option<Value>, JsError> {
    js::hold_on_only_json_parse_reads(path)?;
    Ok(js::read_json(path))
}

/// `readFirstHostPluginManifest`: the first manifest with a truthy `name`.
pub fn read_first_host_plugin_manifest(
    install_path: &str,
) -> Result<Option<Map<String, Value>>, JsError> {
    for relative in HOST_PLUGIN_MANIFEST_RELATIVE_PATHS {
        if let Some(Value::Object(manifest)) = read_json_file(&js::join(&[install_path, relative]))?
            && js::truthy(manifest.get("name"))
        {
            return Ok(Some(manifest));
        }
    }
    Ok(None)
}

/// `isAgentPluginsRootManifest`.
pub fn is_agent_plugins_root_manifest(manifest: &Map<String, Value>) -> bool {
    is_agent_plugins_schema_id(manifest.get("$schema"))
}

/// `parsePluginRef`: `(name, marketplace)`, split at the last `@` past the first character.
pub fn parse_plugin_ref(reference: &str) -> (&str, &str) {
    match reference.rfind('@') {
        Some(at) if at > 0 => (&reference[..at], &reference[at + 1..]),
        _ => (reference, ""),
    }
}
