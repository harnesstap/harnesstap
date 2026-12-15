//! `isPluginInstallRoot` of `src/services/plugin-source-import.ts`: whether a
//! folder holds a plugin, through `resolvePluginRoot`: a plugin manifest that
//! reads and validates, or a host plugin cache folder
//! (`.../plugins/cache/<marketplace>/<plugin>/<version>`) whose nested plugin
//! folder, if any, has manifests that read and validate. Reads only.
//!
//! Errors are `${name}: ${message}`, as the original throws them (a `TypeError`, or Node's
//! `Error` for a file it cannot read); held errors start with `Held: `.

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
pub fn is_cache_version_directory_name(name: &str) -> bool {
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

/// `resolveExistingInstallRoot(candidate)`: the candidate when it holds a
/// plugin, else its one plugin subfolder, else its newest plugin subfolder by
/// version name, else the candidate itself; `None` when it does not exist.
fn resolve_existing_install_root(candidate: &str) -> Result<Option<String>, String> {
    if !crate::js::exists(candidate) {
        return Ok(None);
    }
    if is_plugin_install_root(candidate)? {
        return Ok(Some(candidate.to_string()));
    }
    let Ok(read) = std::fs::read_dir(candidate) else {
        return Ok(Some(candidate.to_string()));
    };
    let mut children: Vec<(String, String)> = Vec::new();
    for entry in read {
        let Ok(entry) = entry else {
            return Ok(Some(candidate.to_string()));
        };
        // `Dirent.isDirectory()`: a link to a folder is not one.
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let child = crate::js::join(&[candidate, &name]);
        if is_plugin_install_root(&child)? {
            children.push((name, child));
        }
    }
    emit_rs::listing::arrange(&mut children, |c| c.0.as_bytes());
    match children.len() {
        0 => Ok(Some(candidate.to_string())),
        1 => Ok(children.pop().map(|(_, path)| path)),
        _ => {
            let names: Vec<String> = children.iter().map(|(n, _)| n.clone()).collect();
            let newest = crate::host_versions::sort_host_plugin_version_names(&names);
            let path = newest
                .first()
                .and_then(|n| children.iter().find(|(name, _)| name == n))
                .unwrap_or(&children[0]);
            Ok(Some(path.1.clone()))
        }
    }
}

/// `resolveInstallRootCandidates(originRef, homeRoot, claudePluginsRoot)`.
fn resolve_install_root_candidates(
    origin_ref: &str,
    home_root: &str,
    claude_plugins_root: &str,
    cwd: &str,
) -> Result<Vec<String>, String> {
    // `originRef.split("@")`: the first two pieces.
    let mut pieces = origin_ref.split('@');
    let plugin = pieces.next().unwrap_or("");
    let marketplace = pieces.next();
    if plugin.is_empty() {
        return Ok(Vec::new());
    }
    let mut install_refs: Vec<String> = Vec::new();
    let resolved = plugin_model_rs::claude_pins::resolve_claude_install_ref_candidates(
        &plugin_model_rs::claude_pins::FsClaudeHost,
        origin_ref,
        home_root,
    )
    .map_err(|m| {
        if m.starts_with(HELD_PREFIX) {
            m
        } else {
            format!("TypeError: {m}")
        }
    })?;
    for candidate in std::iter::once(origin_ref.to_string()).chain(resolved) {
        if !candidate.is_empty() && !install_refs.contains(&candidate) {
            install_refs.push(candidate);
        }
    }
    let installed = crate::claude_installed::get_installed_plugin_install_path(
        home_root,
        origin_ref,
        Some(&install_refs),
    )
    .map_err(|e| format!("{}: {}", e.name, e.message))?;
    let copilot =
        crate::copilot_installed::get_installed_copilot_plugin_install_path(home_root, origin_ref)
            .map_err(|e| format!("{}: {}", e.name, e.message))?;
    let cursor =
        crate::cursor_installed::get_installed_cursor_plugin_install_path(home_root, origin_ref)
            .map_err(|e| format!("{}: {}", e.name, e.message))?;
    let mut candidates: Vec<String> = Vec::new();
    if origin_ref.starts_with("./") || origin_ref.starts_with("../") {
        candidates.push(crate::js::join(&[cwd, origin_ref]));
    }
    candidates.extend(
        [installed, copilot, cursor]
            .into_iter()
            .flatten()
            .filter(|p| !p.is_empty()),
    );
    for reference in &install_refs {
        match reference.split('@').nth(1) {
            Some(resolved_marketplace) if !resolved_marketplace.is_empty() => {
                candidates.push(crate::js::join(&[
                    claude_plugins_root,
                    "cache",
                    resolved_marketplace,
                    plugin,
                ]));
            }
            _ => {}
        }
    }
    let marketplace_or_plugin = marketplace.unwrap_or(plugin);
    candidates.extend([
        crate::js::join(&[claude_plugins_root, "cache", marketplace_or_plugin, plugin]),
        crate::js::join(&[claude_plugins_root, "CACHE", plugin]),
        crate::js::join(&[claude_plugins_root, "cache", plugin, plugin]),
        crate::js::join(&[claude_plugins_root, marketplace_or_plugin, plugin]),
        crate::js::join(&[home_root, ".cursor", "plugins", plugin]),
        crate::js::join(&[
            home_root,
            ".cursor",
            "plugins",
            "cache",
            marketplace_or_plugin,
            plugin,
        ]),
        crate::js::join(&[home_root, ".agents", "plugins", plugin]),
    ]);
    Ok(candidates)
}

/// `resolveInstallRoot(originRef, homeRoot, undefined, { preferCanonicalPackage: false })`:
/// the first candidate install folder that holds a plugin, else the first that
/// exists. `cwd` is `process.cwd()` for relative refs. Reads only. Errors carry
/// the original's message; held as `isPluginInstallRoot` is.
pub fn resolve_native_install_root(
    origin_ref: &str,
    home_root: &str,
    cwd: &str,
) -> Result<Option<String>, String> {
    let claude_plugins_root = crate::js::join(&[home_root, ".claude", "plugins"]);
    let mut bare: Option<String> = None;
    for candidate in
        resolve_install_root_candidates(origin_ref, home_root, &claude_plugins_root, cwd)?
    {
        let Some(resolved) = resolve_existing_install_root(&candidate)? else {
            continue;
        };
        if is_plugin_install_root(&resolved)? {
            return Ok(Some(resolved));
        }
        bare.get_or_insert(resolved);
    }
    Ok(bare)
}

/// `listExistingInstallRoots(originRef, homeRoot)`: every candidate install
/// folder that exists, plugin folders first (each after HarnessTap's own
/// package cache copy of it when the ref names a marketplace), then the
/// folders that hold no plugin. Reads only.
pub fn list_existing_install_roots(
    ctx: &models_rs::Ctx,
    origin_ref: &str,
    home_root: &str,
    cwd: &str,
) -> Result<Vec<String>, String> {
    let claude_plugins_root = crate::js::join(&[home_root, ".claude", "plugins"]);
    let mut roots: Vec<String> = Vec::new();
    let add = |roots: &mut Vec<String>, path: Option<String>| {
        if let Some(path) = path.filter(|p| !p.is_empty() && !roots.contains(p)) {
            roots.push(path);
        }
    };
    let mut bare: Vec<String> = Vec::new();
    let (_, marketplace) = crate::manifest::parse_plugin_ref(origin_ref);
    for candidate in
        resolve_install_root_candidates(origin_ref, home_root, &claude_plugins_root, cwd)?
    {
        let Some(resolved) = resolve_existing_install_root(&candidate)? else {
            continue;
        };
        if !is_plugin_install_root(&resolved)? {
            bare.push(resolved);
            continue;
        }
        if !marketplace.is_empty() {
            let version = crate::host_versions::resolved_version_from_install_root(&resolved, None);
            let harnesstap_dir = db_rs::paths::harnesstap_dir_for_home_root(ctx.env, home_root);
            add(
                &mut roots,
                resolve_canonical_host_plugin_root(
                    ctx,
                    &harnesstap_dir,
                    origin_ref,
                    Some(&version),
                )?,
            );
        }
        add(&mut roots, Some(resolved));
    }
    for resolved in bare {
        add(&mut roots, Some(resolved));
    }
    Ok(roots)
}

/// `resolveInstallRoot(originRef, homeRoot)` in its default mode: the first of
/// `listExistingInstallRoots`.
pub fn resolve_install_root(
    ctx: &models_rs::Ctx,
    origin_ref: &str,
    home_root: &str,
    cwd: &str,
) -> Result<Option<String>, String> {
    Ok(
        list_existing_install_roots(ctx, origin_ref, home_root, cwd)?
            .into_iter()
            .next(),
    )
}

/// `isLocalMarketplace`.
fn is_local_marketplace(marketplace: &str) -> bool {
    marketplace.is_empty() || marketplace == "local"
}

/// `basename(path)`.
fn basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    trimmed.rsplit('/').next().unwrap_or(trimmed)
}

/// `hostPluginSourceRoot(resource, originRef, homeRoot)` of
/// `src/services/host-plugin-serialize.ts`: the installed copy, unless it is
/// another version than the pin resolved to and the package cache holds that
/// version, then the package cache copy. `resolved_version` is the pin's
/// `metadata.resolved_version` (`None` when absent). Reads only. Errors carry
/// the original's message.
pub fn host_plugin_source_root(
    env: &dyn db_rs::paths::Env,
    resolved_version: Option<&Value>,
    origin_ref: &str,
    home_root: &str,
    cwd: &str,
) -> Result<Option<String>, String> {
    let installed = resolve_native_install_root(origin_ref, home_root, cwd)?;
    let version = match resolved_version {
        None | Some(Value::Null) => "",
        Some(Value::String(v)) => models_rs::js_trim(v),
        Some(_) => {
            return Err("TypeError: metadata.resolved_version?.trim is not a function".to_owned());
        }
    };
    let (name, marketplace) = crate::manifest::parse_plugin_ref(origin_ref);
    if version.is_empty()
        || marketplace.is_empty()
        || is_local_marketplace(marketplace)
        || installed
            .as_deref()
            .is_some_and(|path| basename(path) == version)
    {
        return Ok(installed);
    }
    let cached = crate::js::join(&[
        &db_rs::paths::harnesstap_dir_for_home_root(env, home_root),
        "cache/packages",
        "host-plugin",
        &safe_segment(marketplace),
        &safe_segment(name),
        &safe_segment(version),
    ]);
    Ok(if crate::js::exists(&cached) {
        Some(cached)
    } else {
        installed
    })
}

/// `remoteMarketplaceUrl(homeRoot, marketplace)` of
/// `src/services/claude-marketplace-registration.ts`: the git URL HarnessTap
/// fetches `marketplace` from, when it is registered (or built in, or well
/// known) and not a folder on this machine. Reads only. A name of an
/// `Object.prototype` property that is not registered finds the inherited
/// value in the well-known table, whose `url` the original cannot trim: its
/// TypeError, as `${name}: ${message}`.
pub fn remote_marketplace_url(
    env: &dyn db_rs::paths::Env,
    home_root: &str,
    marketplace: &str,
) -> Result<Option<String>, String> {
    if marketplace.is_empty() || marketplace == "local" {
        return Ok(None);
    }
    let dir = db_rs::paths::harnesstap_dir_for_home_root(env, home_root);
    let registered = settings_rs::load_settings(&dir)
        .marketplaces
        .iter()
        .any(|e| e.name == marketplace);
    if !registered && crate::host_serialize::OBJECT_PROTOTYPE_KEYS.contains(&marketplace) {
        return Err("TypeError: entry?.url?.trim is not a function".to_owned());
    }
    let Some(url) = plugin_model_rs::resolve::known_marketplace_url_in(&dir, marketplace) else {
        return Ok(None);
    };
    let url = models_rs::js_trim(&url);
    Ok(
        (!url.is_empty() && !plugin_model_rs::resolve::is_local_filesystem_source(url))
            .then(|| url.to_owned()),
    )
}
