//! A plugin resource's install folder, versions and files (`pluginResourceShowExtras` and
//! `listContainedPluginFiles` in `src/services/plugin-resource-show.ts`, `listHostPluginVersions`
//! and `hostPluginPullUnavailableReason` in `src/services/host-plugin-versions.ts`, the reads of
//! `src/services/host-plugin-source.ts`). Reads only. `None` hands back to the original.

use emit_rs::js::{trim, truthy};
use host_plugins_rs::claude_installed::{
    claude_plugins_dir, get_installed_plugin_record, read_manifest_version,
    resolve_installed_record_path,
};
use host_plugins_rs::contained_files::{
    contained_file_stem, infer_contained_file_type, list_contained_files_page,
};
use host_plugins_rs::host_versions::{
    resolved_version_from_install_root, sort_host_plugin_version_names,
};
use host_plugins_rs::install_root::{
    is_plugin_install_root, resolve_install_root, resolve_native_install_root,
};
use host_plugins_rs::js::{exists, join};
use host_plugins_rs::manifest::parse_plugin_ref;
use models_rs::resource::Resource;
use serde_json::{Map, Value, json};

thread_local! {
    /// Set by [`read_json_file`] on a file nested too deep to read; the extras then hold.
    // ponytail: a flag, not a hold threaded through every reader where `None` means absent.
    static NESTED_TOO_DEEP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

const CURSOR_PUBLIC_MARKETPLACE: &str = "cursor-public";
const SNAPSHOT_FILE: &str = "host-plugin-source-versions.json";
const MARKETPLACE_MANIFEST_RELATIVE_PATHS: [&str; 5] = [
    ".claude-plugin/marketplace.json",
    ".cursor-plugin/marketplace.json",
    ".github/plugin/marketplace.json",
    ".agents/plugins/marketplace.json",
    "marketplace.json",
];

/// The keys a plain object finds on `Object.prototype`.
const OBJECT_PROTOTYPE_KEYS: [&str; 12] = [
    "constructor",
    "__proto__",
    "toString",
    "toLocaleString",
    "valueOf",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
];

/// JavaScript's `\s`.
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// `SCP_GIT_URL.test(value)`: `/^(?:https?:\/\/github\.com\/)?(?:[^@/\s]+@)?([^:/\s]+\.[^:/\s]+):(.+)$/i`.
fn is_scp_git_url(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    let mut starts = vec![value];
    for prefix in ["https://github.com/", "http://github.com/"] {
        if lower.starts_with(prefix) {
            starts.push(&value[prefix.len()..]);
        }
    }
    starts.into_iter().any(|rest| {
        let mut bodies = vec![rest];
        if let Some(at) = rest.find('@') {
            let user = &rest[..at];
            if !user.is_empty() && !user.contains('/') && !user.chars().any(is_js_space) {
                bodies.push(&rest[at + 1..]);
            }
        }
        bodies.into_iter().any(scp_host_and_path)
    })
}

/// `([^:/\s]+\.[^:/\s]+):(.+)$`.
fn scp_host_and_path(body: &str) -> bool {
    let Some((host, path)) = body.split_once(':') else {
        return false;
    };
    let host_ok = !host.contains('/')
        && !host.chars().any(is_js_space)
        && host
            .char_indices()
            .any(|(i, c)| c == '.' && i > 0 && i + 1 < host.len());
    host_ok && !path.is_empty() && !path.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
}

/// What `pluginResourceShowExtras` adds to the detail, in its key order.
pub(crate) struct PluginExtras {
    pub(crate) install_path: Option<String>,
    marketplace_url: Option<String>,
    current_version: Value,
    advertised_version: Option<String>,
    available_versions: Vec<Value>,
    pull_unavailable_reason: Option<String>,
}

impl PluginExtras {
    /// The keys as the detail spreads them, with `contained_resources` in second-to-fourth place.
    pub(crate) fn into_map(self, contained_resources: Vec<Value>) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("install_path".into(), json!(self.install_path));
        map.insert("marketplace_url".into(), json!(self.marketplace_url));
        map.insert(
            "contained_resources".into(),
            Value::Array(contained_resources),
        );
        map.insert("current_version".into(), self.current_version);
        map.insert("advertised_version".into(), json!(self.advertised_version));
        map.insert(
            "available_versions".into(),
            Value::Array(self.available_versions),
        );
        map.insert(
            "pull_unavailable_reason".into(),
            json!(self.pull_unavailable_reason),
        );
        map
    }
}

/// Where the plugin and its sources live.
pub(crate) struct Roots<'a> {
    pub(crate) home: &'a str,
    pub(crate) cwd: &'a str,
    /// `getHarnesstapDir()`.
    pub(crate) harnesstap_dir: &'a str,
    /// `harnesstapDirForHomeRoot(home)`.
    pub(crate) home_harnesstap_dir: &'a str,
}

/// `resource.origin_ref || resource.name`.
pub(crate) fn plugin_origin_ref(resource: &Resource) -> &str {
    if resource.origin_ref.is_empty() {
        &resource.name
    } else {
        &resource.origin_ref
    }
}

/// `pluginResourceShowExtras(resource)` without its contained files, which
/// `contained_plugin_files` lists.
pub(crate) fn plugin_resource_show_extras(
    mctx: &models_rs::Ctx,
    resource: &Resource,
    roots: &Roots,
) -> Option<PluginExtras> {
    NESTED_TOO_DEEP.set(false);
    let extras = show_extras(mctx, resource, roots);
    if NESTED_TOO_DEEP.take() {
        return None;
    }
    extras
}

fn show_extras(mctx: &models_rs::Ctx, resource: &Resource, roots: &Roots) -> Option<PluginExtras> {
    let origin_ref = plugin_origin_ref(resource);
    let home = roots.home;
    let cursor_install =
        host_plugins_rs::cursor_installed::get_installed_cursor_plugin_install_path(
            home, origin_ref,
        )
        .ok()?;
    let prefer_cursor_install = resource.source.contains(".cursor/plugins");
    let install_path = match cursor_install {
        Some(path) if prefer_cursor_install => Some(path),
        _ if prefer_cursor_install => {
            resolve_native_install_root(origin_ref, home, roots.cwd).ok()?
        }
        _ => resolve_install_root(mctx, origin_ref, home, roots.cwd).ok()?,
    };
    let marketplace_url = if resource.origin_kind == "marketplace_link" {
        match marketplace_name(resource, origin_ref) {
            None => None,
            Some(name) => {
                crate::marketplaces::visible_marketplace_url(roots.harnesstap_dir, home, &name)?
            }
        }
    } else {
        None
    };
    let versions = list_host_plugin_versions(origin_ref, roots)?;
    let pull_unavailable_reason = host_plugin_pull_unavailable_reason(origin_ref, roots);
    let current_version = match versions.current_version {
        Some(version) => Value::String(version),
        None => match resource.metadata.get("resolved_version") {
            None => Value::Null,
            Some(value) => value.clone(),
        },
    };
    Some(PluginExtras {
        install_path,
        marketplace_url,
        current_version,
        advertised_version: versions.advertised_version,
        available_versions: versions.available_versions,
        pull_unavailable_reason,
    })
}

/// `metadata.marketplace_name || parseDependencyRef(originRef).namespace ||
/// resource.namespace?.split("#")[0] || ""`. `None`: nothing to look up, or a name no
/// marketplace entry can equal.
fn marketplace_name(resource: &Resource, origin_ref: &str) -> Option<String> {
    match resource.metadata.get("marketplace_name") {
        Some(Value::String(name)) if !name.is_empty() => return Some(name.clone()),
        Some(value) if truthy(value) => return None,
        _ => {}
    }
    let namespace = plugin_model_rs::dependency::parse_dependency_ref(origin_ref).namespace;
    if !namespace.is_empty() {
        return Some(namespace);
    }
    let first = resource.namespace.split('#').next().unwrap_or("");
    (!first.is_empty()).then(|| first.to_owned())
}

/// `listContainedPluginFiles(installPath, originRef, resourceId, {limit, offset})`: the files
/// and whether more follow.
pub(crate) fn contained_plugin_files(
    mctx: &models_rs::Ctx,
    install_path: &str,
    origin_ref: &str,
    resource_id: &str,
    cwd: &str,
    limit: Option<usize>,
    offset: usize,
) -> Option<(Vec<Value>, bool)> {
    let mut library: Vec<(String, Resource)> = Vec::new();
    for row in models_rs::resource::list_resources_matching_origin_ref(mctx, origin_ref).ok()? {
        if row.resource_type == "plugin" || row.id == resource_id {
            continue;
        }
        if let Some((_, relative)) = contained_file(install_path, &row.source, cwd) {
            match library.iter_mut().find(|(r, _)| *r == relative) {
                Some(slot) => slot.1 = row,
                None => library.push((relative, row)),
            }
        }
    }
    let entry = |kind: &str, name: &str, path: String, relative: &str| json!({"type": kind, "name": name, "path": path, "relative_path": relative});
    let page = list_contained_files_page(install_path, limit, offset)?;
    if page.files.is_empty() && !page.has_more {
        let mut fallback: Vec<(String, Value)> = library
            .iter()
            .map(|(relative, row)| {
                let path = contained_file(install_path, &row.source, cwd)
                    .map(|(path, _)| path)
                    .unwrap_or_else(|| join(&[install_path, relative]));
                (
                    relative.clone(),
                    entry(&row.resource_type, &row.name, path, relative),
                )
            })
            .collect();
        fallback.sort_by(|a, b| collate_rs::locale_compare(&a.0, &b.0));
        let rows: Vec<Value> = fallback.into_iter().map(|(_, row)| row).collect();
        let start = offset.min(rows.len());
        return Some(match limit {
            None => (rows[start..].to_vec(), false),
            Some(limit) => {
                let end = offset.saturating_add(limit);
                (rows[start..end.min(rows.len())].to_vec(), end < rows.len())
            }
        });
    }
    let files = page
        .files
        .iter()
        .map(|relative| {
            let path = join(&[install_path, relative]);
            match library.iter().find(|(r, _)| r == relative) {
                Some((_, row)) => entry(&row.resource_type, &row.name, path, relative),
                None => entry(
                    infer_contained_file_type(relative),
                    contained_file_stem(relative),
                    path,
                    relative,
                ),
            }
        })
        .collect();
    Some((files, page.has_more))
}

/// `containedFile(installPath, source)`: the absolute path and `/` relative path of a file
/// under the install folder.
fn contained_file(install_path: &str, source: &str, cwd: &str) -> Option<(String, String)> {
    if trim(source).is_empty() {
        return None;
    }
    let absolute = serializers_rs::js::resolve(&[cwd, install_path, source]);
    let root = serializers_rs::js::resolve(&[cwd, install_path]);
    let relative = serializers_rs::js::relative(&root, &absolute);
    if relative.is_empty() || relative.starts_with("..") {
        return None;
    }
    std::fs::metadata(&absolute)
        .ok()
        .filter(std::fs::Metadata::is_file)?;
    Some((absolute, relative))
}

struct VersionInfo {
    current_version: Option<String>,
    advertised_version: Option<String>,
    available_versions: Vec<Value>,
}

struct CacheRow {
    version: String,
    path: String,
    manifest_version: Option<String>,
}

/// `listHostPluginVersions(originRef)`.
fn list_host_plugin_versions(origin_ref: &str, roots: &Roots) -> Option<VersionInfo> {
    let home = roots.home;
    let (name, marketplace) = parse_plugin_ref(origin_ref);
    let snapshot = read_host_plugin_source_snapshot(origin_ref, roots.home_harnesstap_dir);
    let advertised_version = if marketplace.is_empty() {
        None
    } else {
        let catalog = read_marketplace_plugin_source(home, roots.harnesstap_dir, marketplace, name)
            .and_then(|live| live.version);
        let checkout =
            checkout_plugin_manifest_version(home, roots.harnesstap_dir, marketplace, name)?;
        let mut candidates: Vec<String> = catalog.into_iter().chain(checkout).collect();
        candidates.extend(snapshot.iter().flat_map(|refs| refs.keys().cloned()));
        let candidates: Vec<String> = candidates
            .into_iter()
            .filter(|v| !trim(v).is_empty())
            .collect();
        sort_host_plugin_version_names(&candidates)
            .into_iter()
            .next()
    };
    let record = get_installed_plugin_record(home, origin_ref).ok()?;
    let installed_path = match &record {
        Some(record) => Some(resolve_installed_record_path(home, record.get("installPath")).ok()?),
        None => None,
    };
    let record_version = match record.as_ref().and_then(|r| r.get("version")) {
        None | Some(Value::Null) => None,
        Some(Value::String(version)) => Some(version.as_str()),
        Some(_) => return None,
    };
    let cache_rows = if marketplace.is_empty() {
        Vec::new()
    } else {
        list_cache_version_dirs(home, roots.home_harnesstap_dir, marketplace, name)?
    };
    let installed = installed_path.filter(|path| exists(path));
    let current_version = if let Some(path) = &installed {
        Some(resolved_version_from_install_root(path, record_version))
    } else if let Some(version) = record_version.filter(|v| !v.is_empty() && *v != "unknown") {
        Some(version.to_owned())
    } else if cache_rows.len() == 1 {
        Some(cache_rows[0].version.clone())
    } else {
        None
    };

    let mut by_version: Vec<(String, String, Option<String>)> = Vec::new();
    for row in cache_rows {
        match by_version.iter_mut().find(|(v, _, _)| *v == row.version) {
            Some(slot) => *slot = (row.version, row.path, row.manifest_version),
            None => by_version.push((row.version, row.path, row.manifest_version)),
        }
    }
    // The installed copy when no cache row has its version. A row for a version already
    // listed is never read: the list keeps the first row of each version.
    if let (Some(current), Some(path)) = (&current_version, &installed) {
        let manifest = manifest_version(path)?;
        by_version.push((current.clone(), path.clone(), manifest));
    }
    let remote = advertised_version
        .iter()
        .cloned()
        .chain(snapshot.iter().flat_map(|refs| refs.keys().cloned()));
    for version in remote.collect::<Vec<_>>() {
        if !by_version.iter().any(|(v, _, _)| *v == version) {
            by_version.push((version, String::new(), None));
        }
    }
    let names: Vec<String> = by_version.iter().map(|(v, _, _)| v.clone()).collect();
    let mut available_versions = Vec::new();
    for version in sort_host_plugin_version_names(&names) {
        let (path, manifest) = by_version
            .iter()
            .find(|(v, _, _)| *v == version)
            .map(|(_, path, manifest)| (path.clone(), manifest.clone()))
            .unwrap_or_default();
        available_versions.push(json!({
            "version": version,
            "path": path,
            "manifest_version": manifest,
            "current": current_version.as_deref() == Some(version.as_str()),
            "advertised": advertised_version.as_deref() == Some(version.as_str()),
            "git_ref": git_ref_for_version(snapshot.as_ref(), &version)?,
        }));
    }
    Some(VersionInfo {
        current_version,
        advertised_version,
        available_versions,
    })
}

/// `snapshot?.git_refs[version]?.trim() || null`. `None`: the original throws (a value that is
/// not a string, an `Object.prototype` name the refs do not hold).
fn git_ref_for_version(snapshot: Option<&Map<String, Value>>, version: &str) -> Option<Value> {
    let Some(refs) = snapshot else {
        return Some(Value::Null);
    };
    match refs.get(version) {
        Some(Value::String(git_ref)) => Some(match trim(git_ref) {
            "" => Value::Null,
            trimmed => Value::String(trimmed.to_owned()),
        }),
        Some(Value::Null) => Some(Value::Null),
        Some(_) => None,
        None if OBJECT_PROTOTYPE_KEYS.contains(&version) => None,
        None => Some(Value::Null),
    }
}

/// `readManifestVersion(path).version` unless `"unknown"`. `None`: a version that is not a
/// string, which the original carries on as is, or a manifest only `JSON.parse` reads.
fn manifest_version(path: &str) -> Option<Option<String>> {
    match read_manifest_version(path).ok()?.version {
        Value::String(version) if version == "unknown" => Some(None),
        Value::String(version) => Some(Some(version)),
        _ => None,
    }
}

/// `listCacheVersionDirs`: Claude's cache, Cursor's cache, then HarnessTap's package cache,
/// the first row of each version kept.
fn list_cache_version_dirs(
    home: &str,
    home_harnesstap_dir: &str,
    marketplace: &str,
    name: &str,
) -> Option<Vec<CacheRow>> {
    let safe = |segment: &str| segment.replace(['/', '\\'], "_");
    let parents = [
        join(&[&claude_plugins_dir(home), "cache", marketplace, name]),
        join(&[
            &host_plugins_rs::cursor_inventory::cursor_cache_root(home),
            marketplace,
            name,
        ]),
        join(&[
            home_harnesstap_dir,
            "cache/packages",
            "host-plugin",
            &safe(marketplace),
            &safe(name),
        ]),
    ];
    let mut rows: Vec<CacheRow> = Vec::new();
    for parent in parents {
        for row in scan_cache_parent(&parent)? {
            if !rows.iter().any(|r| r.version == row.version) {
                rows.push(row);
            }
        }
    }
    Some(rows)
}

/// `scanCacheParent`: the folder itself when it holds a plugin, else its plugin subfolders. A
/// failure past the first check lists nothing, as the original's `catch` does.
fn scan_cache_parent(parent: &str) -> Option<Vec<CacheRow>> {
    if !exists(parent) {
        return Some(Vec::new());
    }
    if is_plugin_install_root(parent).ok()? {
        let manifest = manifest_version(parent)?;
        return Some(vec![CacheRow {
            version: resolved_version_from_install_root(parent, manifest.as_deref()),
            path: parent.to_owned(),
            manifest_version: manifest,
        }]);
    }
    let Ok(entries) = host_plugins_rs::js::read_dir(parent) else {
        return Some(Vec::new());
    };
    let mut rows = Vec::new();
    for entry in entries.into_iter().filter(|e| e.is_dir) {
        let path = join(&[parent, &entry.name]);
        match is_plugin_install_root(&path) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(_) => return Some(Vec::new()),
        }
        rows.push(CacheRow {
            version: entry.name,
            manifest_version: manifest_version(&path)?,
            path,
        });
    }
    Some(rows)
}

/// `hostPluginPullUnavailableReason(originRef)`.
fn host_plugin_pull_unavailable_reason(origin_ref: &str, roots: &Roots) -> Option<String> {
    let (_, marketplace) = parse_plugin_ref(origin_ref);
    if marketplace.is_empty() {
        return Some(format!(
            "Plugin {origin_ref} has no marketplace, so source versions cannot be pulled"
        ));
    }
    let known = read_known_marketplace(roots.home, roots.harnesstap_dir, marketplace);
    if known.as_ref().is_some_and(|k| k.has_url) {
        return None;
    }
    let root = resolve_marketplace_root_from(known.as_ref(), roots.home, marketplace)
        .unwrap_or_else(|| default_marketplace_root(roots.home, marketplace));
    if exists(&root) {
        None
    } else {
        Some(format!("Marketplace {marketplace} is not installed"))
    }
}

/// What `readKnownMarketplace` finds: whether it has a URL (every URL it builds is non-empty),
/// and the trimmed `installLocation`.
#[derive(Debug, PartialEq)]
struct KnownMarketplace {
    has_url: bool,
    install_location: Option<String>,
}

/// `readKnownMarketplace(homeRoot, marketplace)`: Claude's `known_marketplaces.json`, the
/// built-in marketplace, then the registered ones.
fn read_known_marketplace(
    home: &str,
    harnesstap_dir: &str,
    marketplace: &str,
) -> Option<KnownMarketplace> {
    let builtin = marketplace == CURSOR_PUBLIC_MARKETPLACE;
    if let Some(known) = read_claude_known_marketplace(home, marketplace) {
        return Some(KnownMarketplace {
            has_url: known.has_url || builtin,
            install_location: known.install_location,
        });
    }
    if builtin {
        return Some(KnownMarketplace {
            has_url: true,
            install_location: None,
        });
    }
    settings_rs::load_settings(harnesstap_dir)
        .marketplaces
        .iter()
        // `parseMarketplaces` drops entries with a blank `url`.
        .find(|entry| entry.name == marketplace)
        .map(|_| KnownMarketplace {
            has_url: true,
            install_location: None,
        })
}

/// `readClaudeKnownMarketplace`.
fn read_claude_known_marketplace(home: &str, marketplace: &str) -> Option<KnownMarketplace> {
    let path = join(&[&claude_plugins_dir(home), "known_marketplaces.json"]);
    let Value::Object(known) = read_json_file(&path)? else {
        return None;
    };
    let Some(value) = known.get(marketplace) else {
        // `known.__proto__` is `Object.prototype`, an object with none of the fields read.
        return (marketplace == "__proto__").then_some(KnownMarketplace {
            has_url: false,
            install_location: None,
        });
    };
    let Value::Object(value) = value else {
        return None;
    };
    let source = match value.get("source") {
        Some(Value::Object(source)) => source.clone(),
        _ => Map::new(),
    };
    let non_blank = |key: &str, from: &Map<String, Value>| matches!(from.get(key), Some(Value::String(s)) if !trim(s).is_empty());
    let has_url = match source.get("source") {
        Some(Value::String(kind)) if kind == "github" => non_blank("repo", &source),
        Some(Value::String(kind)) if kind == "url" => non_blank("url", &source),
        _ => false,
    };
    let install_location = match value.get("installLocation") {
        Some(Value::String(s)) if !trim(s).is_empty() => Some(trim(s).to_owned()),
        _ => None,
    };
    Some(KnownMarketplace {
        has_url,
        install_location,
    })
}

/// `defaultMarketplaceRoot`.
fn default_marketplace_root(home: &str, marketplace: &str) -> String {
    join(&[&claude_plugins_dir(home), "marketplaces", marketplace])
}

/// `resolveMarketplaceRoot` once `readKnownMarketplace` has answered.
fn resolve_marketplace_root_from(
    known: Option<&KnownMarketplace>,
    home: &str,
    marketplace: &str,
) -> Option<String> {
    if let Some(location) = known
        .and_then(|k| k.install_location.as_deref())
        .filter(|l| exists(l))
    {
        return Some(location.to_owned());
    }
    let fallback = default_marketplace_root(home, marketplace);
    exists(&fallback).then_some(fallback)
}

/// `resolveMarketplaceRoot(homeRoot, marketplace)`.
pub(crate) fn resolve_marketplace_root(
    home: &str,
    harnesstap_dir: &str,
    marketplace: &str,
) -> Option<String> {
    let known = read_known_marketplace(home, harnesstap_dir, marketplace);
    resolve_marketplace_root_from(known.as_ref(), home, marketplace)
}

/// The fields of `MarketplacePluginSource` the reads use.
#[derive(Debug, PartialEq)]
pub(crate) struct MarketplacePluginSource {
    version: Option<String>,
    /// Whether `url` is set.
    pub(crate) has_url: bool,
    pub(crate) path: Option<String>,
}

/// `readMarketplacePluginSource(homeRoot, marketplace, pluginName)`.
fn read_marketplace_plugin_source(
    home: &str,
    harnesstap_dir: &str,
    marketplace: &str,
    plugin_name: &str,
) -> Option<MarketplacePluginSource> {
    let root = resolve_marketplace_root(home, harnesstap_dir, marketplace)?;
    let manifest = MARKETPLACE_MANIFEST_RELATIVE_PATHS
        .iter()
        .find_map(
            |relative| match read_cached_marketplace_json(&join(&[&root, relative]))? {
                Value::Object(file) => Some(file),
                _ => None,
            },
        )?;
    let Some(Value::Array(plugins)) = manifest.get("plugins") else {
        return None;
    };
    let entry = plugins.iter().find_map(|plugin| match plugin {
        Value::Object(plugin)
            if matches!(plugin.get("name"), Some(Value::String(n)) if n == plugin_name) =>
        {
            Some(plugin)
        }
        _ => None,
    })?;
    Some(parse_marketplace_plugin_source(entry))
}

/// `parseMarketplacePluginSource(entry)`, its `version`, whether it has a `url`, and `path`.
pub(crate) fn parse_marketplace_plugin_source(
    entry: &Map<String, Value>,
) -> MarketplacePluginSource {
    let trimmed = |value: Option<&Value>| match value {
        Some(Value::String(s)) if !trim(s).is_empty() => Some(trim(s).to_owned()),
        _ => None,
    };
    let version = trimmed(entry.get("version"));
    let (has_url, path) = match entry.get("source") {
        Some(Value::String(raw)) if !trim(raw).is_empty() => {
            let raw = trim(raw);
            if is_git_url(raw) {
                (true, None)
            } else {
                (false, Some(raw.to_owned()))
            }
        }
        Some(Value::Object(source)) => {
            let url = trimmed(source.get("url")).is_some();
            let repo = trimmed(source.get("repo")).is_some();
            match source.get("source").and_then(Value::as_str) {
                Some("url") => (url, None),
                Some("github") => (repo, None),
                Some("directory") => (false, trimmed(source.get("path"))),
                _ => (url || repo, trimmed(source.get("path"))),
            }
        }
        _ => (false, None),
    };
    MarketplacePluginSource {
        version,
        has_url,
        path,
    }
}

/// `raw.includes("://") || raw.startsWith("git@") || SCP_GIT_URL.test(raw)`.
fn is_git_url(raw: &str) -> bool {
    raw.contains("://") || raw.starts_with("git@") || is_scp_git_url(raw)
}

/// `isRelativePluginSourcePath`.
pub(crate) fn is_relative_plugin_source_path(path: Option<&str>) -> bool {
    let trimmed = trim(path.unwrap_or(""));
    !trimmed.is_empty() && !is_git_url(trimmed) && !trimmed.starts_with('/')
}

/// `checkoutPluginManifestVersion`. `None`: a manifest version that is not a string, which the
/// original cannot trim.
fn checkout_plugin_manifest_version(
    home: &str,
    harnesstap_dir: &str,
    marketplace: &str,
    name: &str,
) -> Option<Option<String>> {
    let live = read_marketplace_plugin_source(home, harnesstap_dir, marketplace, name);
    let path = live.and_then(|l| l.path);
    if !is_relative_plugin_source_path(path.as_deref()) {
        return Some(None);
    }
    let Some(root) = resolve_marketplace_root(home, harnesstap_dir, marketplace) else {
        return Some(None);
    };
    // `.` and `./` name the root, as `join` already makes them.
    let plugin_dir = join(&[&root, trim(path.as_deref().unwrap_or(""))]);
    if !exists(&plugin_dir) {
        return Some(None);
    }
    manifest_version(&plugin_dir)
}

/// `readHostPluginSourceSnapshot(originRef)`: the plugin's `git_refs`.
fn read_host_plugin_source_snapshot(
    origin_ref: &str,
    home_harnesstap_dir: &str,
) -> Option<Map<String, Value>> {
    let raw = read_json_file(&join(&[home_harnesstap_dir, SNAPSHOT_FILE]))?;
    let row = match &raw {
        Value::Object(map) => map.get(origin_ref)?,
        Value::Array(items) => items.get(array_index(origin_ref)?)?,
        _ => return None,
    };
    match row.get("git_refs")? {
        Value::Object(refs) => Some(refs.clone()),
        _ => None,
    }
}

/// A canonical array index, as `array[key]` reads one.
fn array_index(key: &str) -> Option<usize> {
    let index: usize = key.parse().ok()?;
    (index.to_string() == key).then_some(index)
}

/// `readJsonFile`: `JSON.parse` behind `existsSync`, `None` on any failure. Sets
/// [`NESTED_TOO_DEEP`] where the file nests too deep to read.
fn read_json_file(path: &str) -> Option<Value> {
    if !exists(path) {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let Some(parsed) = js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes)) else {
        NESTED_TOO_DEEP.set(true);
        return None;
    };
    parsed.ok()?.to_value()
}

/// `readCachedMarketplaceJson`: a regular file's JSON, `None` on any failure.
fn read_cached_marketplace_json(path: &str) -> Option<Value> {
    std::fs::metadata(path)
        .ok()
        .filter(std::fs::Metadata::is_file)?;
    read_json_file(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_urls_and_relative_sources() {
        assert!(is_git_url("git@github.com:o/r.git"));
        assert!(is_git_url("https://x"));
        assert!(is_git_url("deploy@host.example:o/r"));
        assert!(is_git_url("HTTPS://GitHub.com/user@host.io:o/r"));
        assert!(!is_git_url("host:o/r"));
        assert!(!is_git_url("./plugins/a"));
        assert!(!is_git_url("a b.c:d"));
        assert!(!is_git_url("a.b:"));
        assert!(!is_git_url("a.b:x\ny"));
        assert!(!is_git_url(".b:x"));
        assert!(!is_git_url("b.:x"));
        assert!(is_git_url("@a.b:x"));
        assert!(is_git_url("u@a.b:x"));
        assert!(is_git_url("u@v@a.b:x"));
        assert!(!is_git_url("u/w@a.b:x"));
        assert!(is_git_url("http://github.com/a.b:c"));
        assert!(is_relative_plugin_source_path(Some(" ./a ")));
        assert!(!is_relative_plugin_source_path(Some("/abs")));
        assert!(!is_relative_plugin_source_path(Some("  ")));
        assert!(!is_relative_plugin_source_path(None));
        assert!(!is_relative_plugin_source_path(Some("x.y:z")));
    }

    #[test]
    fn git_refs_the_original_cannot_trim_hand_back() {
        let refs: Map<String, Value> =
            serde_json::from_str(r#"{"a":" r ","b":"  ","c":null,"d":1}"#).unwrap();
        assert_eq!(git_ref_for_version(Some(&refs), "a"), Some(json!("r")));
        assert_eq!(git_ref_for_version(Some(&refs), "b"), Some(Value::Null));
        assert_eq!(git_ref_for_version(Some(&refs), "c"), Some(Value::Null));
        assert_eq!(git_ref_for_version(Some(&refs), "d"), None);
        assert_eq!(git_ref_for_version(Some(&refs), "e"), Some(Value::Null));
        assert_eq!(git_ref_for_version(Some(&refs), "valueOf"), None);
        assert_eq!(git_ref_for_version(None, "valueOf"), Some(Value::Null));
    }

    #[test]
    fn scp_user_parts() {
        assert!(is_git_url("u:p@a.b:x"));
        assert!(!is_git_url("u:p@.b:x"));
        assert!(!is_git_url("u p:q@a.b:x"));
        assert!(!is_git_url("u:p/q@a.b:x"));
    }

    fn temp_dir(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("w3-plugshow-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.to_string_lossy().into_owned()
    }

    #[test]
    fn claude_known_marketplaces() {
        let home = temp_dir("known");
        let plugins = format!("{home}/.claude/plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::write(
            format!("{plugins}/known_marketplaces.json"),
            r#"{"gh":{"source":{"source":"github","repo":"o/r"},"installLocation":"  /x  "},
               "ghb":{"source":{"source":"github","repo":" "}},
               "gu":{"source":{"source":"github","url":"https://u"}},
               "url":{"source":{"source":"url","url":"https://u"}},
               "urlb":{"source":{"source":"url","url":"  "}},
               "ur":{"source":{"source":"url","repo":"o/r"}},
               "dir":{"source":{"source":"directory","url":"https://u"},"installLocation":"  "},
               "flat":{"source":"github","repo":"o/r"},
               "arr":[1]}"#,
        )
        .unwrap();
        let known = |has_url, install_location: Option<&str>| {
            Some(KnownMarketplace {
                has_url,
                install_location: install_location.map(str::to_owned),
            })
        };
        let read = |name| read_claude_known_marketplace(&home, name);
        assert_eq!(read("gh"), known(true, Some("/x")));
        assert_eq!(read("ghb"), known(false, None));
        assert_eq!(read("gu"), known(false, None));
        assert_eq!(read("url"), known(true, None));
        assert_eq!(read("urlb"), known(false, None));
        assert_eq!(read("ur"), known(false, None));
        assert_eq!(read("dir"), known(false, None));
        assert_eq!(read("flat"), known(false, None));
        assert_eq!(read("arr"), None);
        assert_eq!(read("missing"), None);
        assert_eq!(read("constructor"), None);
        assert_eq!(read("__proto__"), known(false, None));
        assert_eq!(
            read_claude_known_marketplace(&format!("{home}/none"), "gh"),
            None
        );
        assert!(!NESTED_TOO_DEEP.take());
        // Nested too deep to read: flagged, so the extras hold.
        std::fs::write(
            format!("{plugins}/known_marketplaces.json"),
            format!("{}1{}", "[".repeat(200_000), "]".repeat(200_000)),
        )
        .unwrap();
        assert_eq!(read("gh"), None);
        assert!(NESTED_TOO_DEEP.take());
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn marketplace_plugin_sources() {
        let parse = |text: &str| {
            let Value::Object(entry) = serde_json::from_str::<Value>(text).unwrap() else {
                unreachable!()
            };
            let parsed = parse_marketplace_plugin_source(&entry);
            (parsed.version, parsed.path)
        };
        let some = |s: &str| Some(s.to_owned());
        assert_eq!(
            parse(r#"{"version":" 1 ","source":" ./a "}"#),
            (some("1"), some("./a"))
        );
        assert_eq!(parse(r#"{"version":"  ","source":"  "}"#), (None, None));
        assert_eq!(parse(r#"{"version":2,"source":"git@h:o/r"}"#), (None, None));
        assert_eq!(parse(r#"{"source":"u@a.b:o/r"}"#), (None, None));
        assert_eq!(
            parse(r#"{"source":{"source":"url","path":"p"}}"#),
            (None, None)
        );
        assert_eq!(
            parse(r#"{"source":{"source":"github","path":"p"}}"#),
            (None, None)
        );
        assert_eq!(
            parse(r#"{"source":{"source":"directory","path":" p "}}"#),
            (None, some("p"))
        );
        assert_eq!(
            parse(r#"{"source":{"source":"git","path":"q"}}"#),
            (None, some("q"))
        );
        assert_eq!(parse(r#"{"source":{"path":"  "}}"#), (None, None));
        assert_eq!(parse(r#"{"source":["p"]}"#), (None, None));
    }

    #[test]
    fn contained_files_stay_under_the_install_folder() {
        let dir = temp_dir("contained");
        std::fs::create_dir_all(format!("{dir}/root/sub")).unwrap();
        std::fs::write(format!("{dir}/root/sub/a.md"), "a").unwrap();
        std::fs::write(format!("{dir}/root/..b"), "b").unwrap();
        std::fs::write(format!("{dir}/out.md"), "o").unwrap();
        std::fs::write(format!("{dir}/file"), "f").unwrap();
        let root = format!("{dir}/root");
        assert_eq!(
            contained_file(&root, " sub/a.md", "/"),
            None,
            "the source is not trimmed"
        );
        assert_eq!(
            contained_file(&root, "sub/a.md", "/"),
            Some((format!("{root}/sub/a.md"), "sub/a.md".to_owned()))
        );
        assert_eq!(contained_file(&root, "..b", "/"), None);
        assert_eq!(contained_file(&root, "../out.md", "/"), None);
        assert_eq!(contained_file(&root, "sub", "/"), None);
        assert_eq!(contained_file(&root, "  ", "/"), None);
        assert_eq!(contained_file(&format!("{dir}/file"), ".", "/"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn source_snapshots() {
        let dir = temp_dir("snapshot");
        let write = |text: &str| std::fs::write(format!("{dir}/{SNAPSHOT_FILE}"), text).unwrap();
        let refs = |r: &str| read_host_plugin_source_snapshot(r, &dir).map(|m| m.len());
        write(r#"{"a@m":{"git_refs":{"1.0.0":"x"}},"b@m":{"git_refs":[]},"c@m":"s"}"#);
        assert_eq!(refs("a@m"), Some(1));
        assert_eq!(refs("b@m"), None);
        assert_eq!(refs("c@m"), None);
        assert_eq!(refs("__proto__"), None);
        write(r#"[{"git_refs":{"1":"x","2":"y"}}]"#);
        assert_eq!(refs("0"), Some(2));
        assert_eq!(refs("00"), None);
        assert_eq!(refs("a@m"), None);
        write("not json");
        assert_eq!(refs("a@m"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn array_indexes() {
        assert_eq!(array_index("0"), Some(0));
        assert_eq!(array_index("12"), Some(12));
        assert_eq!(array_index("01"), None);
        assert_eq!(array_index("x"), None);
    }
}
