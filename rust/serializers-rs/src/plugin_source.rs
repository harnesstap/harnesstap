//! `src/services/plugin-source-import.ts`: a plugin folder (or a `marketplace.json`) read into
//! `PluginSourceScanResult` objects: `scanPluginSource`, `scanPluginSourceForMerge` and
//! `readPluginVersionFromInstallRoot`. Reads only; nothing is written. Results are JSON in the
//! original's key order; errors are `${name}: ${message}` as the original throws them.
//! `isPluginInstallRoot` is `host_plugins_rs::install_root::is_plugin_install_root`.
//!
//! Refused (ADR-028, an error [`is_refused`] knows): a read that resolves out of the plugin
//! tree (the folder scanned, or the folder that holds a `marketplace.json`) through a symbolic
//! link or a `..` path. That covers the companion files and the skill command files the helpers
//! read, checked before they run. A source held for another reason below is refused too when
//! [`path_outside`] finds such a path, so a hold always means a source that stays in its folder.
//!
//! Held (`Held:` error, before anything is returned):
//! - an Agent Plugins package (`plugin.json` with the current `$schema`), which goes through
//!   `loadSpecPackage` (`agent-plugins/spec-load.ts`), not ported;
//! - JSON that `JSON.parse` may read where `serde_json` refuses it (lone surrogates, numbers out
//!   of range, deep nesting), and frontmatter `frontmatter-rs` does not reproduce.
//!
//! A held or refused error from a marketplace fallback root propagates, where the original swallows every
//! error there.

use std::cell::RefCell;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use apm_rs::hook_serialization::{collect_hook_entries, command_references_plugin_root};
use apm_rs::skill_auxiliary::skill_metadata_from_dir;
use config_edit_rs::parse_toml;
use emit_rs::js::{ordered_entries, trim};
use frontmatter_rs::{FrontmatterError, JsValue, parse_frontmatter_lenient};
use host_plugins_rs::install_root::is_cache_version_directory_name;
use host_plugins_rs::schema_registry::{ApSchemaLookup, lookup_ap_schema};
use js_json_rs::JsonValue;
use models_rs::Clock;
use serde_json::{Map, Value, json};
use serializer_services_rs::agent_bridge::{AgentInput, normalize_agent_input};
use serializer_services_rs::mcp_config_bridge::parse_mcp_servers_document;
use serializer_services_rs::skill_command_metadata::{
    ScanSkillCommandMetadataInput, scan_skill_command_metadata_resources,
};

use crate::js::{JsResult, basename, dirname, join, js_truthy, relative, resolve};
use crate::mirror::entry_outside;
use crate::support::HELD_PREFIX;

/// `PLUGIN_MANIFEST_CANDIDATES`, in order.
const MANIFEST_CANDIDATES: [(&str, &str); 7] = [
    (".goose-plugin/plugin.json", "goose-plugin"),
    (".plugin/plugin.json", "goose-plugin"),
    ("plugin.json", "goose-plugin"),
    (".cursor-plugin/plugin.json", "cursor-plugin"),
    (".claude-plugin/plugin.json", "claude-plugin"),
    (".codex-plugin/plugin.json", "codex-plugin"),
    (".github/plugin/plugin.json", "copilot-plugin"),
];

const REPO_MARKETPLACE_MANIFESTS: [&str; 5] = [
    ".claude-plugin/marketplace.json",
    ".cursor-plugin/marketplace.json",
    ".codex-plugin/marketplace.json",
    ".github/plugin/marketplace.json",
    ".agents/plugins/marketplace.json",
];

const HOST_OVERLAY_PLUGIN_KINDS: [&str; 4] = [
    "claude-plugin",
    "cursor-plugin",
    "codex-plugin",
    "copilot-plugin",
];

/// `ValidatedPluginManifest`.
#[derive(Clone)]
struct Manifest {
    name: String,
    version: Option<String>,
    description: Option<String>,
    commands: Option<String>,
    hooks: Option<String>,
    skills: Vec<String>,
}

/// `ListedPluginManifest`.
struct Listed {
    manifest_path: String,
    kind: &'static str,
    manifest: Manifest,
}

/// What `resolvePluginRoot` returns.
struct PluginRoot {
    root_path: String,
    manifest_path: String,
    kind: &'static str,
    manifest: Manifest,
    all: Vec<Listed>,
}

/// `HostPluginCacheIdentity` (its marketplace is not read here).
struct CacheIdentity {
    plugin_name: String,
    version: String,
    kind: &'static str,
}

/// The `opts` of `scanPluginRoot`.
#[derive(Clone, Copy, Default)]
struct Origin<'a> {
    source_kind: Option<&'a str>,
    source_label: Option<&'a str>,
    marketplace_name: Option<&'a str>,
    marketplace_manifest_path: Option<&'a str>,
}

/// The `metadata` every scan helper takes, for `buildProvenance`.
struct Meta<'a> {
    imported_at: &'a str,
    source_kind: &'a str,
    source_label: &'a str,
    plugin_name: &'a str,
    plugin_version: Option<&'a str>,
    source_plugin_kind: &'a str,
}

impl Meta<'_> {
    /// `buildProvenance`.
    fn provenance(&self, relative_path: String) -> Value {
        let mut out = Map::new();
        out.insert("source_kind".into(), self.source_kind.into());
        out.insert("source_label".into(), self.source_label.into());
        out.insert("plugin_name".into(), self.plugin_name.into());
        if let Some(version) = self.plugin_version {
            out.insert("plugin_version".into(), version.into());
        }
        out.insert("source_plugin_kind".into(), self.source_plugin_kind.into());
        out.insert("relative_path".into(), relative_path.into());
        out.insert("imported_at".into(), self.imported_at.into());
        Value::Object(out)
    }
}

fn held(message: String) -> String {
    format!("{HELD_PREFIX}{message}")
}

fn is_held(error: &str) -> bool {
    error.starts_with(HELD_PREFIX)
}

fn error(message: String) -> String {
    format!("Error: {message}")
}

const REFUSED_PREFIX: &str =
    "Error: Refusing to read a plugin source that leads outside its folder: ";

thread_local! {
    static REFUSAL: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// The error of a plugin source that leads out of its folder (ADR-028), kept for
/// [`take_refusal`].
fn refused(path: impl std::fmt::Display) -> String {
    let error = format!("{REFUSED_PREFIX}{path}");
    REFUSAL.with_borrow_mut(|first| {
        first.get_or_insert_with(|| error.clone());
    });
    error
}

/// The first refusal on this thread since the last call. A run about to be handed back ends with
/// it instead, wherever the error itself was dropped; take it before the run too, to clear it.
pub fn take_refusal() -> Option<String> {
    REFUSAL.take()
}

/// Refuses a `path` of the plugin at `root_path` that resolves out of it.
pub(crate) fn guard_path(root_path: &str, path: &str) -> JsResult<()> {
    Tree::new(root_path).guard(path)
}

/// Whether a scan failed because the source leads out of its folder. Such a run ends with this
/// error: it is not handed back.
pub fn is_refused(error: &str) -> bool {
    error.starts_with(REFUSED_PREFIX)
}

/// Not one of the original's errors: never swallowed where the original goes on after an error.
fn is_ours(error: &str) -> bool {
    is_held(error) || is_refused(error)
}

/// `relativePath(rootPath, filePath)`.
fn relative_path(root_path: &str, file_path: &str) -> String {
    relative(root_path, file_path)
}

/// `JSON.parse(text)`: `None` where it throws; held where `serde_json` refuses a text
/// `JSON.parse` may read.
fn parse_json(text: &str, path: &str) -> JsResult<Option<Value>> {
    match serde_json::from_str::<Value>(text) {
        Ok(value) => Ok(Some(value)),
        Err(e) => {
            let message = e.to_string();
            if [
                "surrogate",
                "hex escape",
                "unicode code point",
                "out of range",
                "recursion limit",
            ]
            .iter()
            .any(|m| message.contains(m))
            {
                Err(held(format!(
                    "scanPluginSource would read {path}, which JSON.parse may read where serde_json fails ({message})"
                )))
            } else {
                Ok(None)
            }
        }
    }
}

/// The plugin tree a scan reads, and the file system calls it makes, each refused when
/// the path resolves out of the tree.
struct Tree {
    /// Links followed.
    root: PathBuf,
    /// As the paths read start.
    given: PathBuf,
}

impl Tree {
    fn new(root_path: &str) -> Self {
        let root =
            fs::canonicalize(root_path).unwrap_or_else(|_| PathBuf::from(resolve(&[root_path])));
        let given = PathBuf::from(root_path);
        Tree { root, given }
    }

    fn guard(&self, path: impl AsRef<Path>) -> JsResult<()> {
        let path = path.as_ref();
        let Ok(real) = fs::canonicalize(path) else {
            return Ok(());
        };
        if real.starts_with(&self.root) {
            return Ok(());
        }
        Err(refused(
            path.strip_prefix(&self.given).unwrap_or(path).display(),
        ))
    }

    /// `existsSync(path)`.
    fn exists(&self, path: &str) -> JsResult<bool> {
        self.guard(path)?;
        Ok(Path::new(path).exists())
    }

    /// `isDirectory(path)`.
    fn is_dir(&self, path: &str) -> JsResult<bool> {
        self.guard(path)?;
        Ok(fs::metadata(path).is_ok_and(|m| m.is_dir()))
    }

    /// `readText(path)`: `None` where `readFileSync` throws.
    fn read_text(&self, path: &str) -> JsResult<Option<String>> {
        self.guard(path)?;
        Ok(fs::read(path)
            .ok()
            .map(|b| String::from_utf8_lossy(&b).into_owned()))
    }

    /// `listDir(path)`: names in libuv's order, empty where `readdirSync` throws.
    fn list_dir(&self, path: &str) -> JsResult<Vec<String>> {
        self.guard(path)?;
        Ok(read_dir_sorted(Path::new(path)).unwrap_or_default())
    }

    /// `readJson(path)`: `None` where the original returns `null` (JSON `null` included).
    fn read_json(&self, path: &str) -> JsResult<Option<Value>> {
        if !self.exists(path)? {
            return Ok(None);
        }
        let Some(text) = self.read_text(path)? else {
            return Ok(None);
        };
        Ok(parse_json(&text, path)?.filter(|v| !v.is_null()))
    }

    /// `readRequiredJson(path, label)`.
    fn read_required_json(&self, path: &str, label: &str) -> JsResult<Value> {
        self.read_json(path)?
            .ok_or_else(|| error(format!("Malformed {label}: {path}")))
    }

    /// The companion files `skillMetadataFromDir` lists: every folder and file its walk visits.
    fn guard_companions(&self, dir: &Path) -> JsResult<()> {
        let Ok(names) = read_dir_sorted(dir) else {
            return Ok(());
        };
        for name in names {
            if name.starts_with('.') {
                continue;
            }
            let full = dir.join(&name);
            let Ok(meta) = fs::metadata(&full) else {
                continue;
            };
            if meta.is_dir() {
                if name == "node_modules" {
                    continue;
                }
                self.guard(&full)?;
                self.guard_companions(&full)?;
            } else if meta.is_file() {
                self.guard(&full)?;
            }
        }
        Ok(())
    }

    /// The files `scanSkillCommandMetadataResources` reads: the metadata file and, for each
    /// command, its reference file.
    fn guard_skill_commands(&self, skill_dir: &str) -> JsResult<()> {
        let metadata_path = join(&[skill_dir, "scripts/command-metadata.json"]);
        if !self.exists(&metadata_path)? {
            return Ok(());
        }
        let Some(raw) = self.read_text(&metadata_path)?.filter(|r| !r.is_empty()) else {
            return Ok(());
        };
        let Some(Value::Object(entries)) = parse_json(&raw, &metadata_path)? else {
            return Ok(());
        };
        for (key, entry) in ordered_entries(&entries) {
            if !matches!(entry, Value::Object(_) | Value::Array(_)) {
                continue;
            }
            for dir in ["reference", "references"] {
                let path = join(&[skill_dir, dir, &format!("{key}.md")]);
                if self.read_text(&path)?.is_some_and(|r| !r.is_empty()) {
                    break;
                }
            }
        }
        Ok(())
    }
}

/// `readdirSync(dir)`, in the current [`emit_rs::listing`] order.
fn read_dir_sorted(dir: &Path) -> std::io::Result<Vec<String>> {
    let mut names: Vec<String> = fs::read_dir(dir)?
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    emit_rs::listing::arrange(&mut names, |n| n.as_bytes());
    Ok(names)
}

fn non_empty_trimmed(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(s)) if !trim(s).is_empty() => Some(trim(s).to_owned()),
        _ => None,
    }
}

/// `validatePluginManifest`.
fn validate_plugin_manifest(manifest: &Value, manifest_path: &str) -> JsResult<Manifest> {
    let invalid = || error(format!("Invalid plugin manifest: {manifest_path}"));
    let get = |key: &str| manifest.as_object().and_then(|m| m.get(key));
    let Some(name) = non_empty_trimmed(get("name")) else {
        return Err(invalid());
    };
    let version = match get("version") {
        None => None,
        Some(Value::String(s)) => Some(trim(s).to_owned()),
        Some(_) => return Err(invalid()),
    };
    let description = match get("description") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(trim(s).to_owned()),
        Some(_) => {
            return Err("TypeError: manifest.description?.trim is not a function".into());
        }
    };
    let skills = match get("skills") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| non_empty_trimmed(Some(v)))
            .collect(),
        other => non_empty_trimmed(other).into_iter().collect(),
    };
    Ok(Manifest {
        name,
        version: version.filter(|v| !v.is_empty()),
        description: description.filter(|d| !d.is_empty()),
        commands: non_empty_trimmed(get("commands")),
        hooks: non_empty_trimmed(get("hooks")),
        skills,
    })
}

/// `listPluginManifests`.
fn list_plugin_manifests(tree: &Tree, source_path: &str) -> JsResult<Vec<Listed>> {
    let mut manifests = Vec::new();
    for (relative_manifest_path, kind) in MANIFEST_CANDIDATES {
        let manifest_path = join(&[source_path, relative_manifest_path]);
        if !tree.exists(&manifest_path)? {
            continue;
        }
        let manifest = validate_plugin_manifest(
            &tree.read_required_json(&manifest_path, "plugin manifest")?,
            &manifest_path,
        )?;
        let mut kind = kind;
        if relative_manifest_path == "plugin.json" {
            let raw = tree.read_json(&manifest_path)?;
            let schema = raw.as_ref().and_then(|r| r.get("$schema"));
            if let Some(Value::String(schema)) = schema
                && lookup_ap_schema(schema) == ApSchemaLookup::Current
            {
                kind = "agent-plugin";
            }
        }
        manifests.push(Listed {
            manifest_path,
            kind,
            manifest,
        });
    }
    Ok(manifests)
}

/// `GIT_SHA_DIR`: `/^[0-9a-f]{7,40}$/i`.
fn is_git_sha_dir(name: &str) -> bool {
    (7..=40).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `parseHostPluginCacheIdentity`.
fn parse_host_plugin_cache_identity(source_path: &str) -> Option<CacheIdentity> {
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
        let host_dir = if i > 0 { parts[i - 1] } else { "" };
        return Some(CacheIdentity {
            plugin_name: parts[i + 3].to_owned(),
            version: parts[i + 4].to_owned(),
            kind: if host_dir == ".cursor" {
                "cursor-plugin"
            } else {
                "claude-plugin"
            },
        });
    }
    None
}

/// `firstExistingPath`.
fn first_existing_path(tree: &Tree, candidates: &[String]) -> JsResult<Option<String>> {
    for candidate in candidates {
        if tree.exists(candidate)? {
            return Ok(Some(candidate.clone()));
        }
    }
    Ok(None)
}

/// `marketplaceRepoRoot`.
fn marketplace_repo_root(manifest_path: &str) -> String {
    let manifest_dir = dirname(manifest_path);
    let name = basename(&manifest_dir);
    if matches!(name, ".claude-plugin" | ".cursor-plugin" | ".codex-plugin") {
        return dirname(&manifest_dir);
    }
    let parent = dirname(&manifest_dir);
    if (name == "plugin" && basename(&parent) == ".github")
        || (name == "plugins" && basename(&parent) == ".agents")
    {
        return dirname(&parent);
    }
    manifest_dir
}

/// `isCodexMarketplaceManifest`.
fn is_codex_marketplace_manifest(manifest_path: &str) -> bool {
    let manifest_dir = dirname(manifest_path);
    basename(&manifest_dir) == "plugins" && basename(&dirname(&manifest_dir)) == ".agents"
}

/// `resolveMarketplaceEntryPath`.
fn resolve_marketplace_entry_path(
    tree: &Tree,
    manifest_path: &str,
    entry_path: &str,
) -> JsResult<String> {
    let repo_root = marketplace_repo_root(manifest_path);
    if is_codex_marketplace_manifest(manifest_path) {
        return Ok(if entry_path == "." {
            repo_root
        } else {
            join(&[&repo_root, entry_path])
        });
    }
    let from_manifest_dir = join(&[&dirname(manifest_path), entry_path]);
    let from_repo_root = join(&[&repo_root, entry_path]);
    Ok(
        first_existing_path(tree, &[from_manifest_dir.clone(), from_repo_root])?
            .unwrap_or(from_manifest_dir),
    )
}

/// `marketplaceEntryRawPath`: `None` for `undefined`.
fn marketplace_entry_raw_path(entry: &Value) -> Option<&Value> {
    if !emit_rs::js::truthy(entry) {
        return None;
    }
    let entry = entry.as_object()?;
    let path = entry.get("path");
    if non_empty_trimmed(path).is_some() {
        return path;
    }
    let source = entry.get("source");
    if non_empty_trimmed(source).is_some() {
        return source;
    }
    if let Some(Value::Object(source)) = source {
        let nested = source.get("path");
        if non_empty_trimmed(nested).is_some() {
            return nested;
        }
    }
    match path {
        None | Some(Value::Null) => source,
        some => some,
    }
}

/// `marketplaceEntryPath`.
fn marketplace_entry_path(raw_path: &str, manifest_path: &str) -> JsResult<String> {
    let path = trim(raw_path).replace('\\', "/");
    if path.is_empty() {
        return Err(error(format!(
            "Marketplace entry path must be a string: {manifest_path}"
        )));
    }
    if !is_codex_marketplace_manifest(manifest_path) {
        return Ok(path);
    }
    let normalized = path
        .strip_prefix("./")
        .unwrap_or(&path)
        .trim_end_matches('/');
    let relative = if normalized.is_empty() || normalized == "." {
        "."
    } else {
        normalized
    };
    if relative.split('/').any(|s| s == "..") {
        return Err(error(format!(
            "Marketplace entry path must stay inside the marketplace: {manifest_path}"
        )));
    }
    Ok(relative.to_owned())
}

/// `validateMarketplaceManifest`: the name and each entry's path.
fn validate_marketplace_manifest(
    manifest: &Value,
    manifest_path: &str,
) -> JsResult<(String, Vec<String>)> {
    let invalid = || error(format!("Invalid marketplace manifest: {manifest_path}"));
    let get = |key: &str| manifest.as_object().and_then(|m| m.get(key));
    let Some(name) = non_empty_trimmed(get("name")) else {
        return Err(invalid());
    };
    let Some(Value::Array(plugins)) =
        get("plugins").filter(|p| p.as_array().is_some_and(|a| !a.is_empty()))
    else {
        return Err(invalid());
    };
    let mut paths = Vec::new();
    for entry in plugins {
        let Some(Value::String(raw_path)) = marketplace_entry_raw_path(entry) else {
            return Err(error(format!(
                "Marketplace entry path must be a string: {manifest_path}"
            )));
        };
        paths.push(marketplace_entry_path(raw_path, manifest_path)?);
    }
    Ok((name, paths))
}

/// `pickPrimaryPluginManifest` and `pluginRootFromManifests`.
fn plugin_root_from_manifests(root_path: &str, all: Vec<Listed>) -> Option<PluginRoot> {
    let has_identity =
        |l: &&Listed| l.manifest.version.is_some() || l.manifest.description.is_some();
    let primary = all
        .iter()
        .filter(has_identity)
        .find(|l| HOST_OVERLAY_PLUGIN_KINDS.contains(&l.kind))
        .or_else(|| all.iter().find(has_identity))
        .or_else(|| all.first())?;
    Some(PluginRoot {
        root_path: root_path.to_owned(),
        manifest_path: primary.manifest_path.clone(),
        kind: primary.kind,
        manifest: primary.manifest.clone(),
        all,
    })
}

/// `synthesizedCachePluginRoot`.
fn synthesized_cache_plugin_root(root_path: &str, identity: &CacheIdentity) -> PluginRoot {
    let relative_manifest_path = if identity.kind == "cursor-plugin" {
        ".cursor-plugin/plugin.json"
    } else {
        ".claude-plugin/plugin.json"
    };
    PluginRoot {
        root_path: root_path.to_owned(),
        manifest_path: join(&[root_path, relative_manifest_path]),
        kind: identity.kind,
        manifest: Manifest {
            name: identity.plugin_name.clone(),
            version: Some(identity.version.clone()),
            description: None,
            commands: None,
            hooks: None,
            skills: Vec::new(),
        },
        all: Vec::new(),
    }
}

/// `resolvePluginRoot`.
fn resolve_plugin_root(tree: &Tree, source_path: &str) -> JsResult<PluginRoot> {
    if let Some(local) =
        plugin_root_from_manifests(source_path, list_plugin_manifests(tree, source_path)?)
    {
        return Ok(local);
    }
    if let Some(cache) = parse_host_plugin_cache_identity(source_path) {
        let name = &cache.plugin_name;
        let nested = first_existing_path(
            tree,
            &[
                join(&[source_path, "plugins", name]),
                join(&[source_path, "plugins", "claude", name]),
                join(&[source_path, name]),
            ],
        )?;
        if let Some(nested) = nested.filter(|n| n != source_path) {
            let listed = list_plugin_manifests(tree, &nested)?;
            return Ok(plugin_root_from_manifests(&nested, listed)
                .unwrap_or_else(|| synthesized_cache_plugin_root(&nested, &cache)));
        }
        return Ok(synthesized_cache_plugin_root(source_path, &cache));
    }
    Err(error(format!(
        "Unsupported plugin source layout: {source_path}"
    )))
}

/// `versionFromInstallDirectory`.
fn version_from_install_directory(install_root: &str) -> Option<String> {
    let name = basename(install_root);
    is_git_sha_dir(name).then(|| name.to_owned())
}

/// `assertSafeImportedResourceName`.
fn safe_name(name: &str, file_path: &str) -> JsResult<String> {
    let trimmed = trim(name);
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
    {
        return Err(error(format!(
            "Invalid imported resource name in {file_path}: {name}"
        )));
    }
    Ok(trimmed.to_owned())
}

/// `(data.name as string) || fallback`, then the `.trim()` `assertSafeImportedResourceName`
/// calls on it, which throws for a truthy value that is not a string.
fn name_or(value: Option<&JsValue>, fallback: &str) -> JsResult<String> {
    match value {
        Some(JsValue::String(s)) if !s.is_empty() => Ok(s.clone()),
        Some(v) if js_truthy(v) => Err("TypeError: name.trim is not a function".into()),
        _ => Ok(fallback.to_owned()),
    }
}

/// `(data[key] as string) || ""`, as JSON.
fn description_or_empty(value: Option<&JsValue>) -> Value {
    match value {
        Some(v) if js_truthy(v) => v.to_json(),
        _ => Value::String(String::new()),
    }
}

/// The local `parseFrontmatter`: the data and the trimmed body.
fn parse_resource_frontmatter(file_path: &str, content: &str) -> JsResult<(JsValue, String)> {
    let parsed = match parse_frontmatter_lenient(content) {
        Ok(parsed) => parsed,
        Err(FrontmatterError::Unsupported(what)) => {
            return Err(held(format!(
                "scanPluginSource would read the frontmatter of {file_path}, which this port does not reproduce ({what})"
            )));
        }
        Err(_) => {
            return Err(error(format!(
                "Malformed resource frontmatter: {file_path}"
            )));
        }
    };
    if content.starts_with("---") && parsed.content == content {
        return Err(error(format!(
            "Malformed resource frontmatter: {file_path}"
        )));
    }
    Ok((parsed.data, trim(&parsed.content).to_owned()))
}

fn resource(
    kind: &str,
    name: String,
    description: Value,
    content: String,
    source: &Value,
    metadata: Map<String, Value>,
) -> Value {
    json!({
        "type": kind,
        "name": name,
        "description": description,
        "content": content,
        "source": source,
        "metadata": metadata,
    })
}

fn imported_from(provenance: &Value) -> Map<String, Value> {
    let mut metadata = Map::new();
    metadata.insert("imported_from".into(), provenance.clone());
    metadata
}

/// `resolveSkillDirs`.
fn resolve_skill_dirs(tree: &Tree, root_path: &str, manifest: &Manifest) -> JsResult<Vec<String>> {
    let root = resolve(&[root_path]);
    let mut dirs: Vec<String> = Vec::new();
    let add = |dirs: &mut Vec<String>, dir: String| {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    };
    let add_container = |dirs: &mut Vec<String>, container: &str| -> JsResult<()> {
        for entry in tree.list_dir(container)? {
            let dir = join(&[container, &entry]);
            if tree.is_dir(&dir)? {
                add(dirs, dir);
            }
        }
        Ok(())
    };
    let skills = join(&[root_path, "skills"]);
    if tree.is_dir(&skills)? {
        add_container(&mut dirs, &skills)?;
    }
    for listed in &manifest.skills {
        let candidate = resolve(&[root_path, listed]);
        if candidate != root && !candidate.starts_with(&format!("{root}/")) {
            continue;
        }
        if !tree.is_dir(&candidate)? {
            continue;
        }
        if tree.exists(&join(&[&candidate, "SKILL.md"]))? {
            add(&mut dirs, candidate);
        } else {
            add_container(&mut dirs, &candidate)?;
        }
    }
    Ok(dirs)
}

/// `scanSkills`.
fn scan_skills(
    tree: &Tree,
    root_path: &str,
    skill_dirs: &[String],
    meta: &Meta,
) -> JsResult<Vec<Value>> {
    let mut resources = Vec::new();
    for skill_dir in skill_dirs {
        let entry = basename(skill_dir);
        let skill_path = join(&[skill_dir, "SKILL.md"]);
        let raw = tree.read_text(&skill_path)?;
        let is_dir = tree.is_dir(skill_dir)?;
        let Some(raw) = raw.filter(|r| is_dir && !r.is_empty()) else {
            continue;
        };
        let (data, content) = parse_resource_frontmatter(&skill_path, &raw)?;
        let provenance = meta.provenance(relative_path(root_path, &skill_path));
        let skill_name = safe_name(&name_or(data.get("name"), entry)?, &skill_path)?;
        tree.guard_companions(Path::new(skill_dir))?;
        let skill_metadata = skill_metadata_from_dir(Path::new(skill_dir));
        let mut metadata = Map::new();
        for (key, list) in [
            ("scripts", skill_metadata.scripts),
            ("references", skill_metadata.references),
            ("companions", skill_metadata.companions),
        ] {
            if let Some(list) = list {
                metadata.insert(key.into(), json!(list));
            }
        }
        metadata.insert("imported_from".into(), provenance.clone());
        resources.push(resource(
            "skill",
            skill_name.clone(),
            description_or_empty(data.get("description")),
            content,
            &provenance["relative_path"],
            metadata,
        ));
        tree.guard_skill_commands(skill_dir)?;
        resources.extend(scan_skill_command_metadata_resources(
            &ScanSkillCommandMetadataInput {
                skill_dir,
                skill_name: &skill_name,
                root_path,
                relative_path: &relative_path,
                imported_from: Some(&provenance),
            },
        )?);
    }
    Ok(resources)
}

/// `name.replace(re, "")` for a regex `\.(a|b)$`.
fn strip_extension<'a>(name: &'a str, extensions: &[&str]) -> &'a str {
    extensions
        .iter()
        .find_map(|ext| name.strip_suffix(ext))
        .unwrap_or(name)
}

/// `scanAgents`.
fn scan_agents(tree: &Tree, root_path: &str, meta: &Meta) -> JsResult<Vec<Value>> {
    let agents_dir = join(&[root_path, "agents"]);
    if !tree.is_dir(&agents_dir)? {
        return Ok(Vec::new());
    }
    let mut resources = Vec::new();
    for entry in tree.list_dir(&agents_dir)? {
        if !entry.ends_with(".md") && !entry.ends_with(".toml") {
            continue;
        }
        let agent_path = join(&[&agents_dir, &entry]);
        let Some(raw) = tree.read_text(&agent_path)?.filter(|r| !r.is_empty()) else {
            continue;
        };
        let provenance = meta.provenance(relative_path(root_path, &agent_path));
        let source = provenance["relative_path"].as_str().unwrap_or_default();
        let normalized = normalize_agent_input(&AgentInput {
            name: strip_extension(&entry, &[".md", ".toml"]),
            description: None,
            content: &raw,
            metadata: None,
            source,
        })
        .map_err(|e| {
            if e.name == "Unsupported" {
                held(format!(
                    "scanPluginSource would read the agent {agent_path}, which this port does not reproduce ({})",
                    e.message
                ))
            } else {
                format!("{}: {}", e.name, e.message)
            }
        })?;
        if let Some(normalized) = normalized {
            let mut metadata = match normalized.metadata {
                Value::Object(map) => map,
                _ => Map::new(),
            };
            metadata.insert("imported_from".into(), provenance.clone());
            resources.push(resource(
                "agent",
                safe_name(&normalized.name, &agent_path)?,
                normalized.description.into(),
                normalized.content,
                &provenance["relative_path"],
                metadata,
            ));
            continue;
        }
        if !entry.ends_with(".md") {
            continue;
        }
        let (data, content) = parse_resource_frontmatter(&agent_path, &raw)?;
        let mut metadata = imported_from(&provenance);
        for key in ["model", "reasoning_effort", "sandbox_mode"] {
            if let Some(JsValue::String(value)) = data.get(key) {
                metadata.insert(key.into(), value.clone().into());
            }
        }
        resources.push(resource(
            "agent",
            safe_name(
                &name_or(data.get("name"), strip_extension(&entry, &[".md"]))?,
                &agent_path,
            )?,
            description_or_empty(data.get("description")),
            content,
            &provenance["relative_path"],
            metadata,
        ));
    }
    Ok(resources)
}

/// `globs.length === 0` for the `globs` value `scanRules` builds.
fn has_zero_length(value: &JsValue) -> bool {
    match value {
        JsValue::Array(items) => items.is_empty(),
        JsValue::Buffer(bytes) => bytes.is_empty(),
        JsValue::Object(_) => matches!(value.get("length"), Some(JsValue::Number(n)) if *n == 0.0),
        _ => false,
    }
}

/// `scanRules`.
fn scan_rules(tree: &Tree, root_path: &str, meta: &Meta) -> JsResult<Vec<Value>> {
    let rules_dir = join(&[root_path, "rules"]);
    if !tree.is_dir(&rules_dir)? {
        return Ok(Vec::new());
    }
    let mut resources = Vec::new();
    for entry in tree.list_dir(&rules_dir)? {
        if !entry.ends_with(".md") && !entry.ends_with(".mdc") {
            continue;
        }
        let rule_path = join(&[&rules_dir, &entry]);
        let Some(raw) = tree.read_text(&rule_path)?.filter(|r| !r.is_empty()) else {
            continue;
        };
        let (data, content) = parse_resource_frontmatter(&rule_path, &raw)?;
        let provenance = meta.provenance(relative_path(root_path, &rule_path));
        let always_apply = matches!(data.get("alwaysApply"), Some(JsValue::Bool(true)));
        let globs = match (data.get("paths"), data.get("globs")) {
            (Some(paths @ JsValue::Array(_)), _) => paths.clone(),
            (_, Some(JsValue::String(globs))) if !globs.is_empty() => JsValue::Array(
                globs
                    .split(',')
                    .map(trim)
                    .filter(|g| !g.is_empty())
                    .map(|g| JsValue::String(g.to_owned()))
                    .collect(),
            ),
            (_, Some(globs)) if js_truthy(globs) => globs.clone(),
            _ => JsValue::Array(Vec::new()),
        };
        let default_always_apply =
            meta.source_plugin_kind == "claude-plugin" && has_zero_length(&globs);
        let mut metadata = Map::new();
        metadata.insert("globs".into(), globs.to_json());
        metadata.insert(
            "always_apply".into(),
            (always_apply || default_always_apply).into(),
        );
        metadata.insert("imported_from".into(), provenance.clone());
        resources.push(resource(
            "rule",
            safe_name(strip_extension(&entry, &[".md", ".mdc"]), &rule_path)?,
            description_or_empty(data.get("description")),
            content,
            &provenance["relative_path"],
            metadata,
        ));
    }
    Ok(resources)
}

/// `scanCommands`.
fn scan_commands(
    tree: &Tree,
    root_path: &str,
    manifest: &Manifest,
    meta: &Meta,
) -> JsResult<Vec<Value>> {
    let commands_dir = join(&[
        root_path,
        manifest.commands.as_deref().unwrap_or("commands"),
    ]);
    if !tree.is_dir(&commands_dir)? {
        return Ok(Vec::new());
    }
    let mut resources = Vec::new();
    for entry in tree.list_dir(&commands_dir)? {
        let command_path = join(&[&commands_dir, &entry]);
        let name = strip_extension(&entry, &[".md", ".toml"]);
        if name == entry {
            continue;
        }
        let provenance = meta.provenance(relative_path(root_path, &command_path));
        let Some(raw) = tree.read_text(&command_path)?.filter(|r| !r.is_empty()) else {
            continue;
        };
        if entry.ends_with(".md") {
            resources.push(resource(
                "command",
                safe_name(name, &command_path)?,
                "".into(),
                trim(&raw).to_owned(),
                &provenance["relative_path"],
                imported_from(&provenance),
            ));
            continue;
        }
        let parsed = parse_toml(&raw)
            .map_err(|_| error(format!("Malformed command TOML: {command_path}")))?;
        let description = match parsed.get("description") {
            Some(Value::String(s)) => s.clone(),
            _ => String::new(),
        };
        let content = match parsed.get("prompt") {
            Some(Value::String(s)) => s.clone(),
            _ => trim(&raw).to_owned(),
        };
        let mut metadata = Map::new();
        metadata.insert("format".into(), "toml".into());
        metadata.insert("imported_from".into(), provenance.clone());
        resources.push(resource(
            "command",
            safe_name(name, &command_path)?,
            description.into(),
            content,
            &provenance["relative_path"],
            metadata,
        ));
    }
    Ok(resources)
}

/// `resolveHooksPath`.
fn resolve_hooks_path(
    tree: &Tree,
    root_path: &str,
    manifest: &Manifest,
) -> JsResult<Option<String>> {
    if let Some(hooks) = &manifest.hooks {
        let candidate = join(&[root_path, hooks]);
        if tree.exists(&candidate)? {
            if !tree.is_dir(&candidate)? {
                return Ok(Some(candidate));
            }
            for name in ["hooks.json", "copilot-hooks.json"] {
                let path = join(&[&candidate, name]);
                if tree.exists(&path)? {
                    return Ok(Some(path));
                }
            }
        }
    }
    for relative in ["hooks/hooks.json", "hooks/copilot-hooks.json"] {
        let path = join(&[root_path, relative]);
        if tree.exists(&path)? {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

/// `matcher.replace(/[^a-zA-Z0-9_-]+/g, "-")`.
fn dash_runs(matcher: &str) -> String {
    let mut out = String::new();
    let mut in_run = false;
    for c in matcher.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            out.push(c);
            in_run = false;
        } else if !in_run {
            out.push('-');
            in_run = true;
        }
    }
    out
}

/// `Object.entries(hooks)` for the truthy `hooks` of a hooks file.
fn hook_events(hooks: &Value) -> Vec<(String, &Value)> {
    match hooks {
        Value::Object(map) => ordered_entries(map)
            .into_iter()
            .map(|(k, v)| (k.clone(), v))
            .collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v))
            .collect(),
        // a string's entries are its characters, never arrays; other values have none
        _ => Vec::new(),
    }
}

/// `scanHooks`.
fn scan_hooks(
    tree: &Tree,
    root_path: &str,
    manifest: &Manifest,
    meta: &Meta,
) -> JsResult<Vec<Value>> {
    let Some(hooks_path) = resolve_hooks_path(tree, root_path, manifest)? else {
        return Ok(Vec::new());
    };
    let config = tree.read_json(&hooks_path)?;
    let Some(hooks) = config
        .as_ref()
        .and_then(Value::as_object)
        .and_then(|c| c.get("hooks"))
        .filter(|h| emit_rs::js::truthy(h))
    else {
        return Ok(Vec::new());
    };
    let mut resources = Vec::new();
    for (event, entries) in hook_events(hooks) {
        let Value::Array(entries) = entries else {
            continue;
        };
        let mut collected = Vec::new();
        collect_hook_entries(entries, None, &mut collected);
        for (index, (entry, matcher)) in collected.into_iter().enumerate() {
            let provenance = meta.provenance(relative_path(root_path, &hooks_path));
            let command = entry
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let matcher = matcher.filter(|m| !m.is_empty());
            let mut metadata = Map::new();
            metadata.insert("event".into(), event.as_str().into());
            metadata.insert("script".into(), command.into());
            metadata.insert("imported_from".into(), provenance.clone());
            metadata.insert("hook_entry".into(), entry.clone());
            metadata.insert(
                "requires_plugin_root".into(),
                command_references_plugin_root(Some(command)).into(),
            );
            if let Some(Value::String(windows)) = entry.get("commandWindows") {
                metadata.insert("commandWindows".into(), windows.as_str().into());
            }
            if let Some(timeout @ Value::Number(_)) = entry.get("timeout") {
                metadata.insert("timeout".into(), timeout.clone());
            }
            if let Some(matcher) = matcher {
                metadata.insert("matcher".into(), matcher.into());
            }
            let hook_name = match matcher {
                Some(matcher) => format!("{event}-{}", dash_runs(matcher)),
                None => format!("{event}-{}", index + 1),
            };
            let description = match entry.get("statusMessage") {
                Some(Value::String(s)) => s.clone(),
                _ => String::new(),
            };
            resources.push(resource(
                "hook",
                safe_name(&hook_name, &hooks_path)?,
                description.into(),
                command.to_owned(),
                &provenance["relative_path"],
                metadata,
            ));
        }
    }
    Ok(resources)
}

/// `scanAllManifestHooks`: the first hook of each hooks file, across every manifest.
fn scan_all_manifest_hooks(
    tree: &Tree,
    root_path: &str,
    all: &[Listed],
    meta: &Meta,
) -> JsResult<Vec<Value>> {
    let mut seen: Vec<Value> = Vec::new();
    let mut resources = Vec::new();
    for listed in all {
        for hook in scan_hooks(tree, root_path, &listed.manifest, meta)? {
            if seen.contains(&hook["source"]) {
                continue;
            }
            seen.push(hook["source"].clone());
            resources.push(hook);
        }
    }
    Ok(resources)
}

fn looks_like_server(value: &Value) -> bool {
    matches!(value, Value::Object(o)
        if matches!(o.get("command"), Some(Value::String(_))) || matches!(o.get("url"), Some(Value::String(_))))
}

/// `parsePluginMcpDocument`.
fn parse_plugin_mcp_document(document: &Value) -> Map<String, Value> {
    let wrapped = parse_mcp_servers_document(document);
    if !wrapped.is_empty() {
        return wrapped;
    }
    let Some(record) = document.as_object() else {
        return wrapped;
    };
    if ["mcpServers", "mcp_servers", "mcp"]
        .iter()
        .any(|k| record.contains_key(*k))
    {
        return wrapped;
    }
    let flat: Map<String, Value> = ordered_entries(record)
        .into_iter()
        .filter(|(k, v)| !k.starts_with('$') && looks_like_server(v))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if flat.is_empty() {
        return wrapped;
    }
    parse_mcp_servers_document(&json!({ "mcpServers": flat }))
}

/// `scanMcpServers`.
fn scan_mcp_servers(tree: &Tree, root_path: &str, meta: &Meta) -> JsResult<Vec<Value>> {
    let mut resources = Vec::new();
    for relative in [".mcp.json", "mcp.json"] {
        let mcp_path = join(&[root_path, relative]);
        let Some(document) = tree.read_json(&mcp_path)? else {
            continue;
        };
        let servers = parse_plugin_mcp_document(&document);
        let provenance = meta.provenance(relative_path(root_path, &mcp_path));
        for (name, server) in ordered_entries(&servers) {
            let mut metadata = match server {
                Value::Object(map) => map.clone(),
                _ => Map::new(),
            };
            metadata.insert("imported_from".into(), provenance.clone());
            resources.push(resource(
                "mcp_server",
                safe_name(name, &mcp_path)?,
                "".into(),
                String::new(),
                &provenance["relative_path"],
                metadata,
            ));
        }
        if !resources.is_empty() {
            break;
        }
    }
    Ok(resources)
}

/// `listMarketplacePluginRoots`.
fn list_marketplace_plugin_roots(tree: &Tree, repo_root: &str) -> JsResult<Vec<String>> {
    let mut roots: Vec<String> = Vec::new();
    for relative_manifest_path in REPO_MARKETPLACE_MANIFESTS {
        let manifest_path = join(&[repo_root, relative_manifest_path]);
        if !tree.exists(&manifest_path)? {
            continue;
        }
        let validated = tree
            .read_required_json(&manifest_path, "marketplace manifest")
            .and_then(|m| validate_marketplace_manifest(&m, &manifest_path));
        let entries = match validated {
            Ok((_, entries)) => entries,
            Err(e) if is_ours(&e) => return Err(e),
            Err(_) => continue,
        };
        for entry in entries {
            let plugin_root = resolve_marketplace_entry_path(tree, &manifest_path, &entry)?;
            if !roots.contains(&plugin_root) {
                roots.push(plugin_root);
            }
        }
    }
    Ok(roots)
}

/// `scanPluginRootAt`.
fn scan_plugin_root_at(
    tree: &Tree,
    source_path: &str,
    origin: Origin,
    clock: &dyn Clock,
) -> JsResult<Value> {
    let root = resolve_plugin_root(tree, source_path)?;
    let imported_at = clock.now_iso();
    if root.kind == "agent-plugin" {
        return Err(held(format!(
            "scanPluginSource would load the Agent Plugins package at {} with loadSpecPackage (agent-plugins/spec-load.ts), which is not ported",
            root.root_path
        )));
    }
    let manifest = &root.manifest;
    let root_path = root.root_path.as_str();
    let source_kind = origin.source_kind.unwrap_or(root.kind);
    let source_label = origin.source_label.unwrap_or(&manifest.name);
    let plugin_version = manifest
        .version
        .clone()
        .or_else(|| version_from_install_directory(root_path));
    let mut metadata = Map::new();
    metadata.insert("manifest_path".into(), root.manifest_path.as_str().into());
    metadata.insert("root_path".into(), root_path.into());
    metadata.insert("source_plugin_kind".into(), root.kind.into());
    if let Some(name) = origin.marketplace_name.filter(|n| !n.is_empty()) {
        metadata.insert("marketplace_name".into(), name.into());
    }
    if let Some(path) = origin.marketplace_manifest_path.filter(|p| !p.is_empty()) {
        metadata.insert("marketplace_manifest_path".into(), path.into());
    }
    let meta = Meta {
        imported_at: &imported_at,
        source_kind,
        source_label,
        plugin_name: &manifest.name,
        plugin_version: plugin_version.as_deref(),
        source_plugin_kind: root.kind,
    };
    let mut resources = scan_skills(
        tree,
        root_path,
        &resolve_skill_dirs(tree, root_path, manifest)?,
        &meta,
    )?;
    resources.extend(scan_agents(tree, root_path, &meta)?);
    resources.extend(scan_rules(tree, root_path, &meta)?);
    resources.extend(scan_commands(tree, root_path, manifest, &meta)?);
    resources.extend(scan_all_manifest_hooks(tree, root_path, &root.all, &meta)?);
    resources.extend(scan_mcp_servers(tree, root_path, &meta)?);

    let mut out = Map::new();
    out.insert("source_kind".into(), source_kind.into());
    out.insert("source_label".into(), source_label.into());
    out.insert("plugin_name".into(), manifest.name.as_str().into());
    if let Some(version) = plugin_version {
        out.insert("plugin_version".into(), version.into());
    }
    if let Some(description) = &manifest.description {
        out.insert("plugin_description".into(), description.as_str().into());
    }
    out.insert("metadata".into(), Value::Object(metadata));
    out.insert("resources".into(), Value::Array(resources));
    Ok(Value::Object(out))
}

fn has_resources(result: &Value) -> bool {
    result["resources"]
        .as_array()
        .is_some_and(|r| !r.is_empty())
}

/// `scanPluginRoot`: the folder, else the first marketplace entry with resources.
fn scan_plugin_root(
    tree: &Tree,
    source_path: &str,
    origin: Origin,
    clock: &dyn Clock,
) -> JsResult<Value> {
    let primary = scan_plugin_root_at(tree, source_path, origin, clock)?;
    if has_resources(&primary) {
        return Ok(primary);
    }
    let cache = parse_host_plugin_cache_identity(source_path);
    for plugin_root in list_marketplace_plugin_roots(tree, source_path)? {
        if plugin_root == source_path {
            continue;
        }
        if cache
            .as_ref()
            .is_some_and(|c| basename(&plugin_root) != c.plugin_name)
        {
            continue;
        }
        match scan_plugin_root_at(tree, &plugin_root, origin, clock) {
            Ok(fallback) if has_resources(&fallback) => return Ok(fallback),
            Err(e) if is_ours(&e) => return Err(e),
            _ => {}
        }
    }
    if cache.is_some() {
        return Ok(primary);
    }
    Err(error(format!(
        "No supported plugin resources found in {source_path}"
    )))
}

/// `scanPluginSource(sourcePath)` (and `scanPluginSourceSync`): one result for a folder, one
/// per entry for a `marketplace.json`. `clock` stands for `new Date()` (`importedAt`).
pub fn scan_plugin_source(source_path: &str, clock: &dyn Clock) -> JsResult<Vec<Value>> {
    scan_source(source_path, clock).map_err(|e| checked(source_path, e))
}

fn scan_source(source_path: &str, clock: &dyn Clock) -> JsResult<Vec<Value>> {
    if fs::metadata(source_path).is_ok_and(|m| m.is_dir()) {
        let tree = Tree::new(source_path);
        return Ok(vec![scan_plugin_root(
            &tree,
            source_path,
            Origin::default(),
            clock,
        )?]);
    }
    if basename(source_path) != "marketplace.json" {
        return Err(error(format!(
            "Unsupported plugin source layout: {source_path}"
        )));
    }
    let tree = Tree::new(&marketplace_repo_root(source_path));
    let (name, entries) = validate_marketplace_manifest(
        &tree.read_required_json(source_path, "marketplace manifest")?,
        source_path,
    )?;
    let origin = Origin {
        source_kind: Some("marketplace"),
        source_label: Some(&name),
        marketplace_name: Some(&name),
        marketplace_manifest_path: Some(source_path),
    };
    entries
        .iter()
        .map(|entry| {
            let root = resolve_marketplace_entry_path(&tree, source_path, entry)?;
            scan_plugin_root(&tree, &root, origin, clock)
        })
        .collect()
}

/// A hold stays one only for a source that stays in its folder.
fn checked(source_path: &str, error: String) -> String {
    match is_held(&error).then(|| path_outside(source_path)).flatten() {
        Some(path) => refused(path),
        None => error,
    }
}

/// The error for a run that would be handed back, whatever the reason, while a plugin source it
/// reads leads out of its folder: `source_path` itself, or a plugin a project holds in
/// `.agents/plugins`.
pub fn refusal(source_path: &str) -> Option<String> {
    if crate::scanner::is_plugin_source_path(source_path)
        && let Some(path) = path_outside(source_path)
    {
        return Some(refused(path));
    }
    let folder = ".agents/plugins";
    let names = read_dir_sorted(&Path::new(source_path).join(folder)).unwrap_or_default();
    names.into_iter().find_map(|name| {
        let plugin = join(&[source_path, folder, &name]);
        let path = Path::new(&plugin)
            .is_dir()
            .then(|| path_outside(&plugin))??;
        Some(refused(join(&[folder, &name, &path])))
    })
}

/// The first path of a plugin source that leads out of its folder: a link, or a path one of its
/// manifests names. A manifest that cannot be read is named too.
pub fn path_outside(source_path: &str) -> Option<String> {
    let folder = if Path::new(source_path).is_dir() {
        source_path.to_owned()
    } else {
        marketplace_repo_root(source_path)
    };
    let root = fs::canonicalize(folder).ok()?;
    let found = entry_outside(&root, &root, &mut HashSet::new())
        .or_else(|| manifest_outside(&root, &root, &mut Vec::new(), &mut 0))?;
    let shown = found.strip_prefix(&root).unwrap_or(&found);
    Some(shown.to_string_lossy().into_owned())
}

/// The folders [`manifest_outside`] visits before it gives up and names the one it is at.
const MAX_FOLDERS: usize = 20_000;

/// The first manifest under `dir` that names a path out of `root`. Folders are walked by the
/// path that leads to them, links included, since a manifest's paths start from that one;
/// `above` holds the real folders the walk is in.
fn manifest_outside(
    root: &Path,
    dir: &Path,
    above: &mut Vec<PathBuf>,
    visited: &mut usize,
) -> Option<PathBuf> {
    let real = fs::canonicalize(dir).ok()?;
    if above.contains(&real) {
        return None;
    }
    *visited += 1;
    if *visited > MAX_FOLDERS {
        return Some(dir.to_owned());
    }
    // Opened by name, as the scan does, so the file system decides what has that name.
    for name in ["plugin.json", "marketplace.json", "command-metadata.json"] {
        let path = dir.join(name);
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        match js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes)) {
            None => return Some(path),
            Some(Ok(value)) if names_outside(root, dir, &value) => return Some(path),
            Some(_) => {}
        }
    }
    above.push(real);
    let found = fs::read_dir(dir).ok().and_then(|entries| {
        entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .find_map(|path| manifest_outside(root, &path, above, visited))
    });
    above.pop();
    found
}

/// Whether a text or a key of a manifest in `dir`, taken as a path from `dir` or a folder above
/// it, is there and out of `root`.
fn names_outside(root: &Path, dir: &Path, value: &JsonValue) -> bool {
    let text = |text: &str| {
        let text = trim(text).replace('\\', "/");
        text.split('/').any(|part| part == "..")
            && dir
                .ancestors()
                .take_while(|base| base.starts_with(root))
                .flat_map(|base| {
                    // A skill command names its reference file by its key.
                    let base = base.to_string_lossy().into_owned();
                    let command = format!("{text}.md");
                    [
                        join(&[&base, &text]),
                        join(&[&base, "reference", &command]),
                        join(&[&base, "references", &command]),
                    ]
                })
                .any(|path| fs::canonicalize(path).is_ok_and(|real| !real.starts_with(root)))
    };
    match value {
        JsonValue::String(s) => text(s),
        JsonValue::Array(items) => items.iter().any(|v| names_outside(root, dir, v)),
        JsonValue::Object(members) => members
            .iter()
            .any(|(k, v)| text(k) || names_outside(root, dir, v)),
        _ => false,
    }
}

/// `scanPluginSourceForMerge`: no results where the folder holds no plugin.
pub fn scan_plugin_source_for_merge(source_path: &str, clock: &dyn Clock) -> JsResult<Vec<Value>> {
    match scan_plugin_source(source_path, clock) {
        Err(e)
            if e.starts_with("Error: No supported plugin resources found in")
                || e.starts_with("Error: Unsupported plugin source layout:") =>
        {
            Ok(Vec::new())
        }
        other => other,
    }
}

/// `readPluginVersionFromInstallRoot`.
pub fn read_plugin_version_from_install_root(install_root: &str) -> JsResult<Option<String>> {
    let tree = Tree::new(install_root);
    match resolve_plugin_root(&tree, install_root) {
        Ok(root) => Ok(root
            .manifest
            .version
            .or_else(|| version_from_install_directory(install_root))),
        Err(e) if is_ours(&e) => Err(checked(install_root, e)),
        Err(_) => Ok(version_from_install_directory(install_root)),
    }
}
