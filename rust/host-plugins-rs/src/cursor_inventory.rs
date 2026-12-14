//! `src/plugins/cursor-inventory.ts`, uncached: every call scans the disk.
//! The signature cache (`cursorInventoryInputSignature`,
//! `clearCursorPluginInstallsCache`) and the per-computation slot are not ported.

use crate::cursor_enablement::{cursor_projects_mcps_root, resolve_cursor_mcp_folder_plugin};
use crate::cursor_local::read_cursor_local_plugin_sidecar;
use crate::js::{self, JsError};
use crate::pins::{PluginInstall, PluginMetadata};
use crate::schema_registry::is_agent_plugins_schema_id;
use serde_json::{Map, Value};
use std::cmp::Ordering;

/// `cursorCacheRoot`.
pub fn cursor_cache_root(home_root: &str) -> String {
    js::join(&[home_root, ".cursor", "plugins", "cache"])
}

/// `cursorLocalRoot`.
pub fn cursor_local_root(home_root: &str) -> String {
    js::join(&[home_root, ".cursor", "plugins", "local"])
}

/// `cursorMarketplacesRoot`.
pub fn cursor_marketplaces_root(home_root: &str) -> String {
    js::join(&[home_root, ".cursor", "plugins", "marketplaces"])
}

type Manifest = Map<String, Value>;

fn named_manifest(path: &str) -> Result<Option<Manifest>, JsError> {
    js::hold_on_only_json_parse_reads(path)?;
    Ok(match js::read_json(path) {
        Some(Value::Object(manifest)) if js::truthy(manifest.get("name")) => Some(manifest),
        _ => None,
    })
}

fn is_agent_plugin_manifest(manifest: &Manifest, install_path: &str) -> bool {
    is_agent_plugins_schema_id(manifest.get("$schema"))
        || js::exists(&js::join(&[install_path, "skills"]))
        || js::exists(&js::join(&[install_path, "mcp.json"]))
}

/// `.cursor-plugin/plugin.json`, then a root `plugin.json` that is an Agent
/// Plugins manifest, then `.claude-plugin/plugin.json`.
fn read_install_manifest(install_path: &str) -> Result<Option<Manifest>, JsError> {
    if let Some(m) = named_manifest(&js::join(&[install_path, ".cursor-plugin", "plugin.json"]))? {
        return Ok(Some(m));
    }
    if let Some(m) = named_manifest(&js::join(&[install_path, "plugin.json"]))?
        && is_agent_plugin_manifest(&m, install_path)
    {
        return Ok(Some(m));
    }
    named_manifest(&js::join(&[install_path, ".claude-plugin", "plugin.json"]))
}

struct InstallInput<'a> {
    manifest: &'a Manifest,
    marketplace: &'a str,
    install_path: String,
    version_dir_name: Option<String>,
    scope: &'static str,
    reference: Option<String>,
}

fn to_install(input: InstallInput) -> PluginInstall {
    let manifest_version = input.manifest.get("version").filter(|v| !v.is_null());
    let name = input.manifest.get("name").cloned().unwrap_or(Value::Null);
    let version = manifest_version.cloned().unwrap_or_else(|| {
        Value::from(
            input
                .version_dir_name
                .unwrap_or_else(|| "unknown".to_owned()),
        )
    });
    PluginInstall {
        reference: input
            .reference
            .unwrap_or_else(|| format!("{}@{}", js::to_string(&name), input.marketplace)),
        platform_id: "cursor",
        name,
        version_source: if js::truthy(manifest_version) {
            "manifest"
        } else {
            "git_sha"
        },
        version: Some(version),
        scope: Some(Value::from(input.scope)),
        enabled: true,
        install_path: Some(input.install_path),
        metadata: Some(PluginMetadata::from_manifest(input.manifest)),
    }
}

/// Newest version directory. Later mtime wins. Equal mtimes use the later name.
fn newest_version_dir(parent: &str) -> Option<(String, String)> {
    let entries = js::read_dir(parent).ok()?;
    let mut best: Option<(String, String, f64)> = None;
    for entry in entries.into_iter().filter(|e| e.is_dir) {
        let path = js::join(&[parent, &entry.name]);
        let Some(mtime) = js::mtime_ms(&path) else {
            continue;
        };
        let newer = best.as_ref().is_none_or(|(name, _, best_mtime)| {
            mtime > *best_mtime
                || (mtime == *best_mtime && js::utf16_cmp(&entry.name, name) == Ordering::Greater)
        });
        if newer {
            best = Some((entry.name, path, mtime));
        }
    }
    best.map(|(name, path, _)| (name, path))
}

fn scan_cache_installs(home_root: &str) -> Result<Vec<PluginInstall>, JsError> {
    let cache_root = cursor_cache_root(home_root);
    if !js::exists(&cache_root) {
        return Ok(Vec::new());
    }
    let mut installs = Vec::new();
    for marketplace in js::read_dir(&cache_root)?.into_iter().filter(|e| e.is_dir) {
        let marketplace_dir = js::join(&[&cache_root, &marketplace.name]);
        for plugin_dir in js::read_dir(&marketplace_dir)?
            .into_iter()
            .filter(|e| e.is_dir)
        {
            let Some((version_name, version_path)) =
                newest_version_dir(&js::join(&[&marketplace_dir, &plugin_dir.name]))
            else {
                continue;
            };
            let Some(manifest) = read_install_manifest(&version_path)? else {
                continue;
            };
            installs.push(to_install(InstallInput {
                manifest: &manifest,
                marketplace: &marketplace.name,
                install_path: version_path,
                version_dir_name: Some(version_name),
                scope: "user",
                reference: None,
            }));
        }
    }
    Ok(installs)
}

fn scan_local_installs(home_root: &str) -> Result<Vec<PluginInstall>, JsError> {
    let local_root = cursor_local_root(home_root);
    if !js::exists(&local_root) {
        return Ok(Vec::new());
    }
    let mut installs = Vec::new();
    for entry in js::read_dir(&local_root)? {
        if !entry.is_dir || entry.name.starts_with('.') {
            continue;
        }
        let install_path = js::join(&[&local_root, &entry.name]);
        let Some(manifest) = read_install_manifest(&install_path)? else {
            continue;
        };
        // The original also works out the sidecar's marketplace, which only
        // feeds the ref fallback; a local row always passes its ref.
        let sidecar = read_cursor_local_plugin_sidecar(&install_path);
        let reference = sidecar.unwrap_or_else(|| {
            format!(
                "{}@local",
                js::to_string(manifest.get("name").unwrap_or(&Value::Null))
            )
        });
        installs.push(to_install(InstallInput {
            manifest: &manifest,
            marketplace: "local",
            reference: Some(reference),
            install_path,
            version_dir_name: None,
            scope: "local",
        }));
    }
    Ok(installs)
}

/// github.com/<owner>/<repo>/<sha> checkouts not already in the cache inventory.
fn scan_marketplace_installs(
    home_root: &str,
    existing_refs: &[String],
) -> Result<Vec<PluginInstall>, JsError> {
    let host_root = js::join(&[&cursor_marketplaces_root(home_root), "github.com"]);
    if !js::exists(&host_root) {
        return Ok(Vec::new());
    }
    let mut installs = Vec::new();
    for owner in js::read_dir(&host_root)? {
        if !owner.is_dir || owner.name.starts_with('_') {
            continue;
        }
        let owner_dir = js::join(&[&host_root, &owner.name]);
        for repo in js::read_dir(&owner_dir)?.into_iter().filter(|e| e.is_dir) {
            let Some((version_name, version_path)) =
                newest_version_dir(&js::join(&[&owner_dir, &repo.name]))
            else {
                continue;
            };
            let Some(manifest) = read_install_manifest(&version_path)? else {
                continue;
            };
            let name = js::to_string(manifest.get("name").unwrap_or(&Value::Null));
            let prefix = format!("{name}@");
            if existing_refs.iter().any(|r| r.starts_with(&prefix)) {
                continue;
            }
            installs.push(to_install(InstallInput {
                manifest: &manifest,
                marketplace: &owner.name,
                install_path: version_path,
                version_dir_name: Some(version_name),
                scope: "user",
                reference: None,
            }));
        }
    }
    Ok(installs)
}

/// `Set.has` for a name: strings, numbers and booleans by value; objects and
/// arrays are new objects each time, so never equal.
fn same_name(a: &Value, b: &Value) -> bool {
    js::strict_equal_primitives(a, b)
}

/// MCP folders that are not already a cache, marketplace or local row.
fn scan_mcp_only_installs(
    home_root: &str,
    existing: &[PluginInstall],
) -> Result<Vec<PluginInstall>, JsError> {
    let Ok(entries) = js::read_dir(&cursor_projects_mcps_root(home_root)) else {
        return Ok(Vec::new());
    };
    let cached: Vec<(Value, String)> = existing
        .iter()
        .map(|row| (row.name.clone(), row.reference.clone()))
        .collect();
    let mut names: Vec<Value> = Vec::new();
    let mut refs: Vec<String> = existing.iter().map(|row| row.reference.clone()).collect();
    let mut installs = Vec::new();
    for folder in entries
        .into_iter()
        .filter(|e| e.is_dir && e.name.starts_with("plugin-"))
    {
        let Some(resolved) = resolve_cursor_mcp_folder_plugin(home_root, &folder.name, &cached)?
        else {
            continue;
        };
        // A row taken from the cache keeps its ref, which is always in `refs`.
        if existing
            .iter()
            .any(|row| same_name(&row.name, &resolved.name))
            || names.iter().any(|n| same_name(n, &resolved.name))
            || refs.contains(&resolved.reference)
        {
            continue;
        }
        names.push(resolved.name.clone());
        refs.push(resolved.reference.clone());
        installs.push(PluginInstall {
            reference: resolved.reference,
            platform_id: "cursor",
            name: resolved.name,
            version: Some(Value::from("unknown")),
            version_source: "unknown",
            scope: Some(Value::from("user")),
            enabled: true,
            install_path: None,
            metadata: None,
        });
    }
    Ok(installs)
}

/// `listCursorPluginInstalls`: cache, local, marketplace, then MCP-only rows.
pub fn list_cursor_plugin_installs(home_root: &str) -> Result<Vec<PluginInstall>, JsError> {
    let cache = scan_cache_installs(home_root)?;
    let local = scan_local_installs(home_root)?;
    let cache_refs: Vec<String> = cache.iter().map(|row| row.reference.clone()).collect();
    let marketplaces = scan_marketplace_installs(home_root, &cache_refs)?;
    let mut installed = cache;
    installed.extend(local);
    installed.extend(marketplaces);
    let mcp = scan_mcp_only_installs(home_root, &installed)?;
    installed.extend(mcp);
    // The original then keeps rows without a path and rows under
    // `~/.cursor/plugins`; every row with a path is joined under it, so all stay.
    Ok(installed)
}

/// `listCursorPluginFootprintNames`: each distinct install name, in first-seen order.
pub fn list_cursor_plugin_footprint_names(home_root: &str) -> Result<Vec<Value>, JsError> {
    let mut names: Vec<Value> = Vec::new();
    for install in list_cursor_plugin_installs(home_root)? {
        if !names.iter().any(|n| same_name(n, &install.name)) {
            names.push(install.name);
        }
    }
    Ok(names)
}
