//! `src/plugins/host-plugin-manifest.ts`, uncached.

use crate::js;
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

/// `readJsonFile`: the parsed JSON, `None` when missing, unreadable or not JSON.
pub fn read_json_file(path: &str) -> Option<Value> {
    js::read_json(path)
}

/// `readFirstHostPluginManifest`: the first manifest with a truthy `name`.
pub fn read_first_host_plugin_manifest(install_path: &str) -> Option<Map<String, Value>> {
    HOST_PLUGIN_MANIFEST_RELATIVE_PATHS
        .iter()
        .find_map(
            |relative| match read_json_file(&js::join(&[install_path, relative]))? {
                Value::Object(manifest) if js::truthy(manifest.get("name")) => Some(manifest),
                _ => None,
            },
        )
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
