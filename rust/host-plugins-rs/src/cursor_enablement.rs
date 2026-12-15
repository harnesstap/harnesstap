//! The MCP folder resolution of `src/plugins/cursor-enablement.ts`.

use crate::js::{self, JsError};
use crate::manifest::parse_plugin_ref;
use serde_json::Value;

/// `cursorProjectsMcpsRoot`.
pub fn cursor_projects_mcps_root(home_root: &str) -> String {
    js::join(&[home_root, ".cursor", "projects", "mcps"])
}

/// `pluginNameFromMcpFolder`: `plugin-<name>-<name>` and
/// `plugin-<name>-plugin-<name>` both name `<name>`.
pub fn plugin_name_from_mcp_folder(folder: &str) -> Option<String> {
    let rest = folder.strip_prefix("plugin-")?;
    if rest.is_empty() {
        return None;
    }
    const INFIX: &str = "-plugin-";
    if let Some(at) = rest.rfind(INFIX).filter(|at| *at > 0) {
        let (left, right) = (&rest[..at], &rest[at + INFIX.len()..]);
        if left == right {
            return Some(left.to_owned());
        }
    }
    // The original walks the `-` strictly inside `rest`; at either end one
    // side is empty and the other is not, so only `-` alone needs the guard.
    for (index, _) in rest.match_indices('-') {
        let left = &rest[..index];
        if !left.is_empty() && *left == rest[index + 1..] {
            return Some(left.to_owned());
        }
    }
    Some(rest.to_owned())
}

/// `pluginNamesFromMcpFolders`, in first-seen order.
pub fn plugin_names_from_mcp_folders<S: AsRef<str>>(folders: &[S]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for folder in folders {
        if let Some(name) = plugin_name_from_mcp_folder(folder.as_ref())
            && !names.contains(&name)
        {
            names.push(name);
        }
    }
    names
}

const MCP_FOLDER_MANIFESTS: [&str; 4] = [
    "SERVER_METADATA.json",
    ".cursor-plugin/plugin.json",
    ".claude-plugin/plugin.json",
    "plugin.json",
];

/// `CursorMcpFolderPlugin`. A name taken from a cache row keeps that row's JSON.
#[derive(Clone, Debug, PartialEq)]
pub struct CursorMcpFolderPlugin {
    pub name: Value,
    pub reference: String,
}

impl CursorMcpFolderPlugin {
    fn named(name: &str, reference: String) -> Self {
        Self {
            name: Value::from(name),
            reference,
        }
    }
}

fn plugin_ref_from_cache_layout(raw_path: &str) -> Option<CursorMcpFolderPlugin> {
    let normalized = raw_path.replace('\\', "/");
    const MARKER: &str = "/.cursor/plugins/cache/";
    let at = normalized.rfind(MARKER)?;
    let mut parts = normalized[at + MARKER.len()..]
        .split('/')
        .filter(|p| !p.is_empty());
    let marketplace = parts.next()?;
    let name = parts.next()?;
    Some(CursorMcpFolderPlugin::named(
        name,
        format!("{name}@{marketplace}"),
    ))
}

fn string_field<'a>(record: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    let trimmed = emit_rs::js::trim(record.get(key)?.as_str()?);
    (!trimmed.is_empty()).then_some(trimmed)
}

fn manifest_plugin_ref(folder_path: &str) -> Result<Option<CursorMcpFolderPlugin>, JsError> {
    for relative in MCP_FOLDER_MANIFESTS {
        let path = js::join(&[folder_path, relative]);
        js::hold_on_only_json_parse_reads(&path)?;
        let Some(parsed) = js::read_json_object(&path) else {
            continue;
        };
        for key in ["pluginPath", "installPath", "path", "serverPath"] {
            if let Some(found) = string_field(&parsed, key).and_then(plugin_ref_from_cache_layout) {
                return Ok(Some(found));
            }
        }
        for key in ["pluginRef", "ref", "pluginId"] {
            let Some(raw) = string_field(&parsed, key).filter(|r| r.contains('@')) else {
                continue;
            };
            return Ok(Some(CursorMcpFolderPlugin::named(
                parse_plugin_ref(raw).0,
                raw.to_owned(),
            )));
        }
        for key in ["pluginName", "plugin", "name"] {
            let Some(raw) = string_field(&parsed, key).filter(|r| !r.starts_with("plugin-")) else {
                continue;
            };
            return Ok(Some(CursorMcpFolderPlugin::named(
                raw,
                format!("{raw}@cursor"),
            )));
        }
    }
    Ok(None)
}

fn cache_match_score(folder_name: &str, plugin_name: &Value, marketplace: &str) -> u8 {
    if !emit_rs::js::truthy(plugin_name) {
        return 0;
    }
    let name = js::to_string(plugin_name);
    if folder_name == format!("plugin-{name}-plugin-{name}") {
        4
    } else if folder_name == format!("plugin-{name}-{name}") {
        3
    } else if !marketplace.is_empty() && folder_name == format!("plugin-{marketplace}-{name}") {
        2
    } else if folder_name == format!("plugin-{name}") {
        1
    } else {
        0
    }
}

/// `resolveCursorMcpFolderPlugin`: the folder manifest wins, then the best
/// matching cached row `(name, ref)`, then the folder name itself.
pub fn resolve_cursor_mcp_folder_plugin(
    home_root: &str,
    folder_name: &str,
    cached: &[(Value, String)],
) -> Result<Option<CursorMcpFolderPlugin>, JsError> {
    if !folder_name.starts_with("plugin-") {
        return Ok(None);
    }
    let folder_path = js::join(&[&cursor_projects_mcps_root(home_root), folder_name]);
    if let Some(found) = manifest_plugin_ref(&folder_path)? {
        return Ok(Some(found));
    }
    let mut best: Option<(&(Value, String), u8)> = None;
    for row in cached {
        let score = cache_match_score(folder_name, &row.0, parse_plugin_ref(&row.1).1);
        if score > best.map_or(0, |(_, s)| s) {
            best = Some((row, score));
        }
    }
    if let Some(((name, reference), _)) = best {
        return Ok(Some(CursorMcpFolderPlugin {
            name: name.clone(),
            reference: reference.clone(),
        }));
    }
    let Some(name) = plugin_name_from_mcp_folder(folder_name) else {
        return Ok(None);
    };
    let reference = format!("{name}@cursor");
    Ok(Some(CursorMcpFolderPlugin::named(&name, reference)))
}
