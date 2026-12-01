//! `isPluginInstallRoot` of `src/services/plugin-source-import.ts`: whether a
//! folder holds a plugin, through `resolvePluginRoot`: a plugin manifest that
//! reads and validates, or a host plugin cache folder
//! (`.../plugins/cache/<marketplace>/<plugin>/<version>`) whose nested plugin
//! folder, if any, has manifests that read and validate. Reads only.

use crate::runtime_modules::HELD_PREFIX;
use serde_json::Value;

/// `PLUGIN_MANIFEST_CANDIDATES`, in order.
const MANIFEST_PATHS: [&str; 7] = [
    ".goose-plugin/plugin.json",
    ".plugin/plugin.json",
    "plugin.json",
    ".cursor-plugin/plugin.json",
    ".claude-plugin/plugin.json",
    ".codex-plugin/plugin.json",
    ".github/plugin/plugin.json",
];

/// The outcome of `listPluginManifests(path)`: how many manifests, or `None`
/// where it throws.
type Listed = Option<usize>;

/// `readJson`: `None` where the original returns `null`; held where
/// `serde_json` refuses a text `JSON.parse` may read.
fn read_json(path: &str) -> Result<Option<Value>, String> {
    let Ok(bytes) = std::fs::read(path) else {
        return Ok(None);
    };
    match serde_json::from_str::<Value>(&String::from_utf8_lossy(&bytes)) {
        Ok(value) => Ok(Some(value)),
        Err(e) => {
            let message = e.to_string();
            if ["surrogate", "hex escape", "out of range", "recursion limit"]
                .iter()
                .any(|m| message.contains(m))
            {
                Err(format!(
                    "{HELD_PREFIX}plugin install root check would read {path}, which JSON.parse may read where serde_json fails ({message})"
                ))
            } else {
                Ok(None)
            }
        }
    }
}

/// Whether `validatePluginManifest` returns (rather than throws) for `manifest`.
fn manifest_validates(manifest: &Value) -> bool {
    let Value::Object(map) = manifest else {
        return false;
    };
    match map.get("name") {
        Some(Value::String(name)) if !models_rs::js_trim(name).is_empty() => {}
        _ => return false,
    }
    if !matches!(map.get("version"), None | Some(Value::String(_))) {
        return false;
    }
    // `manifest.description?.trim()` throws a TypeError for a value that is
    // neither nullish nor a string.
    matches!(
        map.get("description"),
        None | Some(Value::Null) | Some(Value::String(_))
    )
}

/// `listPluginManifests(sourcePath)`.
fn list_plugin_manifests(source_path: &str) -> Result<Listed, String> {
    let mut count = 0;
    for candidate in MANIFEST_PATHS {
        let manifest_path = crate::js::join(&[source_path, candidate]);
        if !crate::js::exists(&manifest_path) {
            continue;
        }
        // `readRequiredJson` throws on `null`, parsed or not.
        match read_json(&manifest_path)? {
            Some(value) if !value.is_null() && manifest_validates(&value) => count += 1,
            _ => return Ok(None),
        }
    }
    Ok(Some(count))
}

/// The `isCacheVersionDirectoryName` of plugin-source-import.ts:
/// `/^[0-9a-f]{7,40}$/i` or `/^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$/`.
fn is_cache_version_directory_name(name: &str) -> bool {
    let sha = (7..=40).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_hexdigit());
    sha || is_semver_dir(name)
}

fn is_semver_dir(name: &str) -> bool {
    let b = name.as_bytes();
    let mut i = 0;
    for part in 0..3 {
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return false;
        }
        if part < 2 {
            if b.get(i) != Some(&b'.') {
                return false;
            }
            i += 1;
        }
    }
    if i == b.len() {
        return true;
    }
    if !matches!(b[i], b'-' | b'+') || i + 1 == b.len() {
        return false;
    }
    b[i + 1..]
        .iter()
        .all(|&c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-')
}

/// `parseHostPluginCacheIdentity(sourcePath)`: the plugin name of a cache
/// folder, if it is one.
fn cache_plugin_name(source_path: &str) -> Option<String> {
    let parts: Vec<&str> = source_path
        .trim_end_matches('/')
        .split('/')
        .filter(|p| !p.is_empty())
        .collect();
    for i in 0..parts.len().saturating_sub(4) {
        if parts[i] != "plugins" || parts[i + 1] != "cache" || i + 4 != parts.len() - 1 {
            continue;
        }
        if !is_cache_version_directory_name(parts[i + 4]) {
            continue;
        }
        return Some(parts[i + 3].to_string());
    }
    None
}

/// `isPluginInstallRoot(sourcePath)`. Held (`Held:` error) where a manifest
/// it reads is JSON `serde_json` may refuse.
pub fn is_plugin_install_root(source_path: &str) -> Result<bool, String> {
    match list_plugin_manifests(source_path)? {
        None => return Ok(false),
        Some(n) if n > 0 => return Ok(true),
        Some(_) => {}
    }
    let Some(plugin_name) = cache_plugin_name(source_path) else {
        return Ok(false);
    };
    let nested = [
        crate::js::join(&[source_path, "plugins", &plugin_name]),
        crate::js::join(&[source_path, "plugins", "claude", &plugin_name]),
        crate::js::join(&[source_path, &plugin_name]),
    ]
    .into_iter()
    .find(|p| crate::js::exists(p));
    match nested {
        Some(nested) if nested != source_path => Ok(list_plugin_manifests(&nested)?.is_some()),
        _ => Ok(true),
    }
}

/// `name.replace(/[/\\]/g, "_")`.
fn safe_segment(name: &str) -> String {
    name.replace(['/', '\\'], "_")
}

/// `resolveCanonicalHostPluginRoot`: HarnessTap's own copy of `originRef` at
/// `version` in the package cache, by its path or by its package cache entry,
/// when it holds a plugin. Reads only. Held as `isPluginInstallRoot` is.
pub fn resolve_canonical_host_plugin_root(
    ctx: &models_rs::Ctx,
    harnesstap_dir: &str,
    origin_ref: &str,
    version: Option<&str>,
) -> Result<Option<String>, String> {
    let (name, marketplace) = crate::manifest::parse_plugin_ref(origin_ref);
    if marketplace.is_empty() {
        return Ok(None);
    }
    let version = models_rs::js_trim(version.unwrap_or(""));
    if version.is_empty() {
        return Ok(None);
    }
    let on_disk = crate::js::join(&[
        harnesstap_dir,
        "cache/packages",
        "host-plugin",
        &safe_segment(marketplace),
        &safe_segment(name),
        &safe_segment(version),
    ]);
    if crate::js::exists(&on_disk) && is_plugin_install_root(&on_disk)? {
        return Ok(Some(on_disk));
    }
    if let Some(entry) = models_rs::package_cache_entry::find_package_cache_entry(
        ctx,
        "host_plugin",
        origin_ref,
        version,
    )? {
        let path = crate::js::join(&[harnesstap_dir, &entry.relative_path]);
        if crate::js::exists(&path) && is_plugin_install_root(&path)? {
            return Ok(Some(path));
        }
    }
    Ok(None)
}
