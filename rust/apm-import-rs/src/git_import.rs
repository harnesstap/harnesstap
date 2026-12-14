//! `src/services/apm-git-import.ts`: turns a fetched git checkout or a local
//! folder into an upstream plugin with its resources attached.
//!
//! A folder that is a plugin install root goes to the scanner
//! (`plugin-source-import.ts` and `scanner.ts`), which is not ported, so that
//! branch goes through [`PluginSourceScanner`].

use std::fs;
use std::path::Path;

use apm_rs::git_resolve::{
    ApmGitResolution, assert_safe_apm_virtual_path, is_apm_virtual_file_path,
};
use apm_rs::manifest::parse_apm_yaml_document;
use apm_rs::overlay::{OverlayError, collect_skill_md_files, list_contained_regular_files};
use apm_rs::path_containment::{assert_contained_path, posix_normalize};
use frontmatter_rs::{JsValue, parse_frontmatter};
use indexmap::IndexMap;
use models_rs::Ctx;
use models_rs::resource::{ConflictPolicy, UpsertResourceInput, UpsertResult, upsert_resource};
use plugin_model_rs::origin::{get_plugin_origin, set_plugin_origin};
use plugin_model_rs::{
    CreatePluginInput, Plugin, StampOrigin, add_resource_to_plugin, create_plugin,
    get_plugin_by_name, get_plugin_resources, remove_resource_from_plugin, stamp_plugin_origin,
};
use serde_json::{Map, Value};

use crate::{ApmError, Result};

/// `ResourceCreateInput`, as this file builds it (`origin_kind` and
/// `origin_ref` are set when it is saved).
#[derive(Clone, Debug, PartialEq)]
pub struct ResourceInput {
    pub resource_type: String,
    pub name: String,
    pub namespace: Option<String>,
    pub description: String,
    pub content: String,
    pub metadata: Value,
    pub source: String,
}

/// What `scanPluginSource` and `persistPluginSourceScanResults` give back:
/// the first scan's plugin name and version and the saved resources.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScannedPluginSource {
    pub name: Option<String>,
    pub version: Option<String>,
    pub resources: Vec<ResourceInput>,
}

/// The scanner, which is not ported.
pub trait PluginSourceScanner {
    /// `isPluginInstallRoot(sourcePath)` (`plugin-source-import.ts`).
    fn is_plugin_install_root(&self, source_path: &str) -> bool;
    /// `persistPluginSourceScanResults(await scanPluginSource(sourcePath))`
    /// (`plugin-source-import.ts`, `scanner.ts`); it writes resources and
    /// imported snapshots.
    fn scan_plugin_source(&self, ctx: &Ctx, source_path: &str) -> Result<ScannedPluginSource>;
}

/// `peekApmPackageIdentity`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PeekedIdentity {
    pub name: Option<String>,
    pub version: Option<String>,
}

fn resolve_error(message: impl Into<String>) -> ApmError {
    ApmError::new("ApmGitResolveError", message)
}

fn symlink_error(entry: &str) -> ApmError {
    ApmError::new(
        "BundleSymlinkError",
        format!("Symlinks are not allowed in a bundle: {entry}"),
    )
}

impl From<OverlayError> for ApmError {
    fn from(e: OverlayError) -> Self {
        Self {
            name: e.name,
            message: e.message,
        }
    }
}

impl From<apm_rs::git_resolve::GitResolveError> for ApmError {
    fn from(e: apm_rs::git_resolve::GitResolveError) -> Self {
        Self::new(e.name, e.message)
    }
}

impl From<frontmatter_rs::FrontmatterError> for ApmError {
    fn from(e: frontmatter_rs::FrontmatterError) -> Self {
        Self::new(e.name(), e.message())
    }
}

/// The message Node puts on an fs error for `syscall` on `path`.
fn fs_error(error: &std::io::Error, syscall: &str, path: &str) -> ApmError {
    use std::io::ErrorKind;
    let (code, text) = match error.kind() {
        ErrorKind::NotFound => ("ENOENT", "no such file or directory"),
        ErrorKind::PermissionDenied => ("EACCES", "permission denied"),
        ErrorKind::NotADirectory => ("ENOTDIR", "not a directory"),
        _ => return ApmError::new("Error", error.to_string()),
    };
    ApmError::new("Error", format!("{code}: {text}, {syscall} '{path}'"))
}

fn lstat(path: &str) -> Result<fs::Metadata> {
    fs::symlink_metadata(path).map_err(|e| fs_error(&e, "lstat", path))
}

/// `existsSync(p) && lstatSync(p).isFile()`: a file that is not a symlink (one
/// `lstat` answers both).
fn is_plain_file(path: &str) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

/// `readFileSync(path, "utf8")`.
fn read_text(path: &str) -> Result<String> {
    let bytes = fs::read(path).map_err(|e| fs_error(&e, "open", path))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// `readdirSync(dir)`: names in byte order (libuv sorts with `strcmp`).
fn read_dir_sorted(dir: &str) -> Result<Vec<String>> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .map_err(|e| fs_error(&e, "scandir", dir))?
        .filter_map(std::result::Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    Ok(names)
}

fn trimmed_string(value: Option<&Value>) -> Option<String> {
    let Some(Value::String(s)) = value else {
        return None;
    };
    let t = emit_rs::js::trim(s);
    (!t.is_empty()).then(|| t.to_owned())
}

fn commit12(resolution: &ApmGitResolution) -> String {
    resolution.commit.chars().take(12).collect()
}

/// `assertCheckoutPathSafe(checkoutRoot, relativePath)` from `apm-git-resolve.ts`.
pub fn assert_checkout_path_safe(checkout_root: &str, relative_path: &str) -> Result<String> {
    assert_safe_apm_virtual_path(relative_path)?;
    let absolute = posix_normalize(&format!("{checkout_root}/{relative_path}"));
    if lstat(&absolute)?.file_type().is_symlink() {
        return Err(symlink_error(relative_path));
    }
    // Cannot fail after `assertSafeApmVirtualPath`; kept as in the original.
    assert_contained_path(checkout_root, relative_path)?;
    Ok(absolute)
}

fn virtual_file_type(path: &str) -> &'static str {
    let lowered = path.to_lowercase();
    if lowered.ends_with(".agent.md") {
        "agent"
    } else if lowered.ends_with(".prompt.md") {
        "command"
    } else {
        "instruction"
    }
}

/// `basename(relativePath).replace(/\.(agent|prompt|instructions)\.md$/i, "")`.
/// A virtual file path ends in `.md`, so it has no trailing slash to strip.
fn virtual_file_fallback_name(relative_path: &str) -> String {
    let base = relative_path.rsplit('/').next().unwrap_or(relative_path);
    let lowered = base.to_ascii_lowercase();
    for suffix in [".agent.md", ".prompt.md", ".instructions.md"] {
        if lowered.ends_with(suffix) {
            return base[..base.len() - suffix.len()].to_owned();
        }
    }
    base.to_owned()
}

fn js_string(value: Option<&JsValue>) -> Option<&str> {
    match value {
        Some(JsValue::String(s)) => Some(s),
        _ => None,
    }
}

fn import_virtual_file(checkout_root: &str, relative_path: &str) -> Result<ResourceInput> {
    let absolute = assert_checkout_path_safe(checkout_root, relative_path)?;
    if !is_plain_file(&absolute) {
        return Err(resolve_error(format!(
            "Virtual package file {relative_path} is missing: apply aborted closed"
        )));
    }
    let parsed = parse_frontmatter(&read_text(&absolute)?)?;
    // `isRecord(data) ? data : {}`: `get` finds nothing on a non-object.
    let field = |key: &str| js_string(parsed.data.get(key));
    let name = field("name")
        .map(emit_rs::js::trim)
        .filter(|n| !n.is_empty())
        .map_or_else(|| virtual_file_fallback_name(relative_path), str::to_owned);
    Ok(ResourceInput {
        resource_type: virtual_file_type(relative_path).to_owned(),
        name,
        namespace: None,
        description: field("description").unwrap_or("").to_owned(),
        content: parsed.content,
        metadata: Value::Object(Map::new()),
        source: relative_path.to_owned(),
    })
}

fn skill_resources(package_root: &str) -> Result<Vec<ResourceInput>> {
    let root = Path::new(package_root);
    let mut skills = collect_skill_md_files(root, ".apm/skills")?;
    skills.extend(collect_skill_md_files(root, "skills")?);
    Ok(skills
        .into_iter()
        .map(|skill| ResourceInput {
            resource_type: "skill".to_owned(),
            name: skill.name,
            namespace: None,
            description: skill.description,
            content: skill.content,
            metadata: Value::Object(Map::new()),
            source: skill.skill_md_relative,
        })
        .collect())
}

fn assert_package_root_safe(package_root: &str) -> Result<()> {
    // Both callers have already seen a real directory here, so this check and
    // the per-entry symlink one below (an entry that is a symlink is not a file
    // either) never decide the outcome; kept as in the original.
    if lstat(package_root)?.file_type().is_symlink() {
        return Err(symlink_error("."));
    }
    for name in read_dir_sorted(package_root)? {
        if name == ".git" {
            continue;
        }
        let child = format!("{package_root}/{name}");
        let meta = lstat(&child)?;
        if meta.file_type().is_symlink() {
            return Err(symlink_error(&name));
        }
        if meta.is_dir() {
            list_contained_regular_files(Path::new(&child))?;
            continue;
        }
        if !meta.is_file() {
            return Err(symlink_error(&name));
        }
    }
    Ok(())
}

/// `peekApmPackageIdentity(packageRoot)`: `.claude-plugin/plugin.json`, else
/// `apm.yml` (whose parse errors are thrown).
pub fn peek_apm_package_identity(package_root: &str) -> Result<PeekedIdentity> {
    let plugin_json = format!("{package_root}/.claude-plugin/plugin.json");
    if is_plain_file(&plugin_json) {
        let text = read_text(&plugin_json)?;
        // The original reads such a file and never falls through to `apm.yml`.
        if js_json_rs::only_json_parse_reads(&text) {
            return Err(ApmError::new(
                "Error",
                format!("Held: would read {plugin_json}, which only JSON.parse reads"),
            ));
        }
        if let Ok(Value::Object(parsed)) = serde_json::from_str::<Value>(&text) {
            return Ok(PeekedIdentity {
                name: trimmed_string(parsed.get("name")),
                version: trimmed_string(parsed.get("version")),
            });
        }
    }
    let manifest_path = format!("{package_root}/apm.yml");
    if !is_plain_file(&manifest_path) {
        return Ok(PeekedIdentity::default());
    }
    let document = parse_apm_yaml_document(&read_text(&manifest_path)?, &manifest_path)?;
    Ok(PeekedIdentity {
        name: trimmed_string(document.get("name")),
        version: trimmed_string(document.get("version")),
    })
}

/// `gitCheckoutPackageRoot(resolution, checkoutRoot)`.
pub fn git_checkout_package_root(
    resolution: &ApmGitResolution,
    checkout_root: &str,
) -> Result<String> {
    match resolution.virtual_path.as_deref() {
        Some(vp) if !vp.is_empty() && !is_apm_virtual_file_path(vp) => {
            assert_checkout_path_safe(checkout_root, vp)
        }
        _ => Ok(checkout_root.to_owned()),
    }
}

fn resources_from_package_root(
    ctx: &Ctx,
    scanner: &dyn PluginSourceScanner,
    package_root: &str,
    allow_empty: bool,
) -> Result<ScannedPluginSource> {
    assert_package_root_safe(package_root)?;

    if scanner.is_plugin_install_root(package_root) {
        return scanner.scan_plugin_source(ctx, package_root);
    }

    let mut unique: IndexMap<String, ResourceInput> = IndexMap::new();
    for resource in skill_resources(package_root)? {
        unique.insert(
            format!("{}:{}", resource.resource_type, resource.name),
            resource,
        );
    }
    if unique.is_empty() {
        if allow_empty {
            let peeked = peek_apm_package_identity(package_root)?;
            return Ok(ScannedPluginSource {
                name: peeked.name,
                version: peeked.version,
                resources: Vec::new(),
            });
        }
        return Err(resolve_error(format!(
            "No supported plugin resources found in {package_root}: apply aborted closed"
        )));
    }
    Ok(ScannedPluginSource {
        resources: unique.into_values().collect(),
        ..ScannedPluginSource::default()
    })
}

fn replace_attachments(
    ctx: &Ctx,
    plugin_id: &str,
    resources: &[ResourceInput],
    origin_ref: &str,
) -> Result<()> {
    for attached in get_plugin_resources(ctx, plugin_id)? {
        remove_resource_from_plugin(ctx, plugin_id, &attached.resource.id)?;
    }
    for resource in resources {
        let input = UpsertResourceInput {
            resource_type: resource.resource_type.clone(),
            name: resource.name.clone(),
            namespace: resource.namespace.clone().unwrap_or_default(),
            description: resource.description.clone(),
            content: resource.content.clone(),
            metadata: resource.metadata.clone(),
            source: resource.source.clone(),
            origin_kind: "marketplace_link".to_owned(),
            origin_ref: origin_ref.to_owned(),
        };
        let saved = match upsert_resource(ctx, &input, Some(ConflictPolicy::Overwrite), None)? {
            UpsertResult::Skipped { existing } => existing,
            UpsertResult::Created { resource }
            | UpsertResult::Unchanged { resource }
            | UpsertResult::Updated { resource } => resource,
        };
        add_resource_to_plugin(ctx, plugin_id, &saved.id, None)?;
    }
    Ok(())
}

/// The shared tail of both imports: reuse an upstream plugin of that name and
/// version (an authored one is refused) or create it, then attach and stamp.
fn upsert_upstream_plugin(
    ctx: &Ctx,
    name: &str,
    version: &str,
    description: String,
    resources: &[ResourceInput],
    stamp: &StampOrigin,
    kind: &str,
) -> Result<Plugin> {
    if let Some(existing) = get_plugin_by_name(ctx, name, Some(version))? {
        if get_plugin_origin(ctx, &existing.id)? != "upstream" {
            return Err(resolve_error(format!(
                "{name}@{version} is an authored plugin; rename it or change the {kind} dependency name."
            )));
        }
        replace_attachments(ctx, &existing.id, resources, &stamp.locator)?;
        stamp_plugin_origin(ctx, &existing.id, stamp)?;
        return Ok(existing);
    }
    let plugin = create_plugin(
        ctx,
        &CreatePluginInput {
            name: name.to_owned(),
            version: Some(version.to_owned()),
            description: Some(description),
            origin: Some("upstream".to_owned()),
            ..CreatePluginInput::default()
        },
    )?;
    // `createPlugin` already stored the origin; the original sets it again.
    set_plugin_origin(ctx, &plugin.id, "upstream")?;
    replace_attachments(ctx, &plugin.id, resources, &stamp.locator)?;
    stamp_plugin_origin(ctx, &plugin.id, stamp)?;
    Ok(plugin)
}

fn upsert_git_plugin(
    ctx: &Ctx,
    resolution: &ApmGitResolution,
    resources: &[ResourceInput],
    name: &str,
    version: &str,
) -> Result<Plugin> {
    upsert_upstream_plugin(
        ctx,
        name,
        version,
        format!("APM git {}@{}", resolution.repo_url, commit12(resolution)),
        resources,
        &StampOrigin {
            locator: resolution.clone_url.clone(),
            fingerprint: Some(resolution.commit.clone()),
            fingerprint_kind: Some("git_sha".to_owned()),
        },
        "git",
    )
}

/// `importApmGitCheckout(resolution, checkoutRoot, { allowEmpty })`. The
/// original returns `{ plugin, resolution }` with the resolution unchanged.
pub fn import_apm_git_checkout(
    ctx: &Ctx,
    scanner: &dyn PluginSourceScanner,
    resolution: &ApmGitResolution,
    checkout_root: &str,
    allow_empty: bool,
) -> Result<Plugin> {
    let virtual_path = resolution.virtual_path.as_deref();
    if let Some(vp) = virtual_path.filter(|vp| is_apm_virtual_file_path(vp)) {
        let file = import_virtual_file(checkout_root, vp)?;
        return upsert_git_plugin(
            ctx,
            resolution,
            &[file],
            &resolution.name,
            &commit12(resolution),
        );
    }

    let package_root = git_checkout_package_root(resolution, checkout_root)?;
    if fs::metadata(&package_root).is_err() {
        return Err(resolve_error(format!(
            "Virtual package path {} is missing: apply aborted closed",
            virtual_path.unwrap_or(".")
        )));
    }
    if !lstat(&package_root)?.is_dir() {
        return Err(resolve_error(format!(
            "Virtual package path {} is not a directory: apply aborted closed",
            virtual_path.unwrap_or("undefined")
        )));
    }

    let imported = resources_from_package_root(ctx, scanner, &package_root, allow_empty)?;
    let peeked = peek_apm_package_identity(&package_root)?;
    let version =
        first_non_empty([imported.version, peeked.version]).unwrap_or_else(|| commit12(resolution));
    let name =
        first_non_empty([imported.name, peeked.name]).unwrap_or_else(|| resolution.name.clone());
    upsert_git_plugin(ctx, resolution, &imported.resources, &name, &version)
}

/// `a || b`, for optional strings.
fn first_non_empty<const N: usize>(values: [Option<String>; N]) -> Option<String> {
    values.into_iter().flatten().find(|v| !v.is_empty())
}

/// `importApmLocalPackage(packageRoot, fallbackName, originRef, { allowEmpty })`.
pub fn import_apm_local_package(
    ctx: &Ctx,
    scanner: &dyn PluginSourceScanner,
    package_root: &str,
    fallback_name: &str,
    origin_ref: &str,
    allow_empty: bool,
) -> Result<Plugin> {
    let missing = || {
        resolve_error(format!(
            "APM package path {origin_ref} is missing: apply aborted closed"
        ))
    };
    if fs::metadata(package_root).is_err() {
        return Err(missing());
    }
    let meta = lstat(package_root)?;
    if !meta.is_dir() {
        return Err(missing());
    }
    // The original then refuses a symlink, which an lstat that reports a
    // directory never is.

    let imported = resources_from_package_root(ctx, scanner, package_root, allow_empty)?;
    let peeked = peek_apm_package_identity(package_root)?;
    let name =
        first_non_empty([imported.name, peeked.name]).unwrap_or_else(|| fallback_name.to_owned());
    let version =
        first_non_empty([imported.version, peeked.version]).unwrap_or_else(|| "1.0.0".to_owned());
    upsert_upstream_plugin(
        ctx,
        &name,
        &version,
        format!("APM path {origin_ref}"),
        &imported.resources,
        &StampOrigin {
            locator: origin_ref.to_owned(),
            fingerprint: None,
            fingerprint_kind: None,
        },
        "path",
    )
}
