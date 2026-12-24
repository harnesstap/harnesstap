//! `src/services/apm-pack.ts`: `packProject`, which packs a project into an Agent Plugins
//! bundle (a folder or a `.zip`), with `synthesizePluginManifest`.
//!
//! Every read, check and error is ported. Writing differs on purpose, for data safety: the
//! original replaces an existing output (`rmSync` of the folder, an overwritten archive);
//! this port writes only to an output path that does not exist yet, and otherwise refuses
//! with [`PackError::Held`] and writes nothing. It never deletes anything.
//!
//! Also held, each refusing a pack the original would finish, never accepting one it refuses:
//! - a lockfile with YAML aliases, or that may hold a non-finite number (`.inf`, `.nan`, an
//!   overflowing number): `yaml-rs` reads those as `null` and the embedded lockfile would differ;
//! - an attested file whose hash lookup would find an `Object.prototype` member;
//! - an authored `plugin.json` or `mcp.json` holding a number JSON cannot write back;
//! - packed paths where one is a folder of another (the folder write would fail half way);
//! - an `mcp.json` server field of a type `spec_mcp` holds.

use std::fs;
use std::path::Path;

use apm_rs::dependencies::SourceKind;
use apm_rs::manifest::ManifestError;
use apm_rs::overlay::skipped_root_source_warning;
use apm_rs::path_containment::{
    PathEscapeError, assert_contained_path, posix_normalize, posix_relative, posix_resolve,
};
use apm_rs::project_config::{ResolvedProjectConfig, find_project_config};
use apm_rs::unicode_scan::{
    Severity, UnicodeScanFinding, has_critical_unicode, scan_unicode_buffer,
};
use apm_rs::zip_archive::{ZipArchiveFile, write_zip_archive};
use fs_layer_rs::js_bytes::utf8_lossy;
use host_plugins_rs::ap_validate::{ManifestValidationError, validate_ap_manifest};
use host_plugins_rs::schema_registry::{
    AP_MCP_SCHEMA_URL, AP_SCHEMA_URL, ApSchemaLookup, lookup_ap_schema,
};
use host_plugins_rs::spec_mcp::{
    HT_MCP_EXTRAS_PATH, SpecMcpError, build_spec_mcp_json, format_mcp_extras_toml,
    format_spec_mcp_json, is_spec_mcp_document,
};
use plugin_model_rs::name::{is_valid_ap_name, slugify_ap_name};
use serde_json::{Map, Value};

use crate::{OBJECT_PROTOTYPE_KEYS, PACK_LOCKFILE_NAME, normalize_sha256, sha256_hex};

pub const PLUGIN_NATIVE_DIRS: [&str; 4] = ["agents", "skills", "commands", "hooks"];
pub const APM_CACHE_DIR: &str = "apm_modules";
const AUTHORED_PLUGIN_JSON_PATHS: [&str; 4] = [
    "plugin.json",
    ".github/plugin/plugin.json",
    ".claude-plugin/plugin.json",
    ".cursor-plugin/plugin.json",
];
const MCP_CARRY: [&str; 5] = ["env_file", "auth", "enabled", "mode", "framing"];

/// What `packProject` throws, by the JavaScript error's `name`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackError {
    /// `PackError`.
    Pack(String),
    /// `BundleSymlinkError`.
    Symlink(String),
    PathEscape(PathEscapeError),
    /// `ManifestValidationError`.
    Manifest(ManifestValidationError),
    /// What `findProjectConfig` throws.
    Config(ManifestError),
    /// A plain `Error` from Node's `fs`.
    Fs(String),
    /// The `yaml` package's `YAMLParseError`; the message is `yaml-rs`'s, not the original's.
    Yaml(String),
    /// smol-toml's `stringify` threw (`formatMcpExtrasToml`), as `name: message`.
    Toml(String),
    /// Where this port refuses on purpose (see the module docs).
    Held(String),
}

impl PackError {
    pub fn name(&self) -> String {
        match self {
            PackError::Pack(_) => "PackError".into(),
            PackError::Symlink(_) => "BundleSymlinkError".into(),
            PackError::PathEscape(_) => "PathEscapeError".into(),
            PackError::Manifest(_) => ManifestValidationError::NAME.into(),
            PackError::Config(e) => e.name.clone(),
            PackError::Fs(_) => "Error".into(),
            PackError::Yaml(_) => "YAMLParseError".into(),
            PackError::Toml(t) => t.split_once(": ").map_or("Error", |(n, _)| n).into(),
            PackError::Held(_) => "Held".into(),
        }
    }

    pub fn message(&self) -> String {
        match self {
            PackError::Pack(m) | PackError::Fs(m) | PackError::Yaml(m) | PackError::Held(m) => {
                m.clone()
            }
            PackError::Symlink(entry) => format!("Symlinks are not allowed in a bundle: {entry}"),
            PackError::PathEscape(e) => e.message.clone(),
            PackError::Manifest(e) => e.message(),
            PackError::Config(e) => e.message.clone(),
            PackError::Toml(t) => t.split_once(": ").map_or(t.as_str(), |(_, m)| m).into(),
        }
    }
}

impl From<PathEscapeError> for PackError {
    fn from(e: PathEscapeError) -> Self {
        PackError::PathEscape(e)
    }
}

impl From<ManifestValidationError> for PackError {
    fn from(e: ManifestValidationError) -> Self {
        PackError::Manifest(e)
    }
}

type R<T> = Result<T, PackError>;

/// `PackOptions`. `verbose` changes nothing in the original either.
#[derive(Clone, Debug, Default)]
pub struct PackOptions {
    pub project_root: String,
    pub output_dir: Option<String>,
    pub archive: bool,
    pub dry_run: bool,
}

/// `PackResult["files"][number]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackedFileEntry {
    pub path: String,
    pub remapped_from: Option<String>,
}

/// `PackResult`.
#[derive(Clone, Debug, PartialEq)]
pub struct PackResult {
    pub name: String,
    pub version: String,
    pub output_path: String,
    pub archive: bool,
    pub dry_run: bool,
    pub file_count: usize,
    pub files: Vec<PackedFileEntry>,
    pub warnings: Vec<String>,
    pub unicode_findings: Vec<UnicodeScanFinding>,
}

/// `PackedFile`.
struct PackedFile {
    relative_path: String,
    bytes: Vec<u8>,
    remapped_from: Option<String>,
}

/// The original's `Map<string, PackedFile>`: setting a present key keeps its place.
#[derive(Default)]
struct Files(Vec<PackedFile>);

impl Files {
    fn get(&self, path: &str) -> Option<&PackedFile> {
        self.0.iter().find(|f| f.relative_path == path)
    }

    /// `putFile`.
    fn put(&mut self, relative_path: &str, bytes: Vec<u8>, remapped_from: Option<&str>) -> R<()> {
        if relative_path.split('/').any(|s| s == "..") {
            return Err(escape(relative_path, "."));
        }
        assert_contained_path(".", relative_path)?;
        let file = PackedFile {
            relative_path: relative_path.to_owned(),
            bytes,
            remapped_from: remapped_from
                .filter(|r| !r.is_empty() && *r != relative_path)
                .map(str::to_owned),
        };
        match self.0.iter_mut().find(|f| f.relative_path == relative_path) {
            Some(slot) => *slot = file,
            None => self.0.push(file),
        }
        Ok(())
    }

    fn sorted(&self) -> Vec<&PackedFile> {
        let mut out: Vec<&PackedFile> = self.0.iter().collect();
        out.sort_by(|a, b| collate_rs::locale_compare(&a.relative_path, &b.relative_path));
        out
    }
}

fn escape(entry: &str, root: &str) -> PackError {
    PackError::PathEscape(PathEscapeError {
        entry: entry.to_owned(),
        message: format!("Path escapes the package root: {entry} (root: {root})"),
    })
}

/// `path.join(a, b)` on POSIX.
fn join(a: &str, b: &str) -> String {
    if b.is_empty() {
        posix_normalize(a)
    } else {
        posix_normalize(&format!("{a}/{b}"))
    }
}

/// `existsSync`: follows symlinks; false on any error.
fn exists(path: &str) -> bool {
    fs::metadata(path).is_ok()
}

fn is_symlink(path: &str) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

fn assert_not_symlink(path: &str, relative_path: &str) -> R<()> {
    if is_symlink(path) {
        return Err(PackError::Symlink(relative_path.to_owned()));
    }
    Ok(())
}

/// `assertNoSymlinkComponent`: every component of `relative_path` under `root`, not only the
/// last, must not be a symlink. The error names the first symlinked component. Callers check
/// containment first, so there is no `..` and no leading `/` here.
fn assert_no_symlink_component(root: &str, relative_path: &str) -> R<()> {
    let segments: Vec<&str> = relative_path.split('/').collect();
    for (index, segment) in segments.iter().enumerate() {
        // `./x` would check the project root itself, which may be a symlink.
        if *segment == "." {
            continue;
        }
        let prefix = segments[..=index].join("/");
        assert_not_symlink(&join(root, &prefix), &prefix)?;
    }
    Ok(())
}

/// `readFileSync(path)`.
fn read(path: &str) -> R<Vec<u8>> {
    fs::read(path).map_err(|e| PackError::Fs(fs_layer_rs::node_error(&e, "read", path)))
}

/// `walkRegularFiles`. libuv lists a folder in byte order of the names. The original first
/// checks that `current` is not a symlink; every caller has just checked it, and an entry is
/// checked before the walk enters it. `DirEntry::file_type` does not follow symlinks, so it
/// answers the original's second `lstat` too.
fn walk_regular_files(root: &str, current: &str, files: &mut Vec<String>) -> R<()> {
    let entries = fs::read_dir(current)
        .map_err(|e| PackError::Fs(fs_layer_rs::node_error(&e, "scandir", current)))?;
    let mut names: Vec<(String, fs::FileType)> = Vec::new();
    for entry in entries {
        let entry =
            entry.map_err(|e| PackError::Fs(fs_layer_rs::node_error(&e, "scandir", current)))?;
        let Ok(name) = entry.file_name().into_string() else {
            return Err(PackError::Held(format!(
                "a file name that is not UTF-8 in {current}"
            )));
        };
        let kind = entry
            .file_type()
            .map_err(|e| PackError::Fs(fs_layer_rs::node_error(&e, "scandir", current)))?;
        names.push((name, kind));
    }
    names.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    for (name, kind) in names {
        if name.starts_with('.') {
            continue;
        }
        let absolute = join(current, &name);
        let relative_path = posix_relative(root, &absolute);
        if kind.is_symlink() {
            return Err(PackError::Symlink(relative_path));
        }
        if kind.is_dir() {
            walk_regular_files(root, &absolute, files)?;
            continue;
        }
        if !kind.is_file() {
            return Err(PackError::Symlink(relative_path));
        }
        files.push(relative_path);
    }
    Ok(())
}

/// `readBytes`.
fn read_bytes(root: &str, relative_path: &str) -> R<Vec<u8>> {
    assert_contained_path(root, relative_path)?;
    assert_no_symlink_component(root, relative_path)?;
    read(&join(root, relative_path))
}

fn remap_local_path(relative_path: &str, from_apm: bool) -> Option<String> {
    let posix = relative_path.replace('\\', "/");
    let rest = if from_apm {
        posix.strip_prefix(".apm/")?
    } else {
        posix.as_str()
    };
    let kind = rest.split('/').next().unwrap_or("");
    if !PLUGIN_NATIVE_DIRS.contains(&kind) || rest == kind {
        return None;
    }
    Some(rest.to_owned())
}

fn remap_dependency_path(relative_path: &str) -> Option<String> {
    let posix = relative_path.replace('\\', "/");
    if posix == ".mcp.json" || posix == "mcp.json" {
        return Some("mcp.json".into());
    }
    remap_local_path(&posix, true).or_else(|| remap_local_path(&posix, false))
}

fn collect_dir(
    project_root: &str,
    source_relative: &str,
    from_apm: bool,
    files: &mut Files,
) -> R<()> {
    let source_dir = join(project_root, source_relative);
    if !exists(&source_dir) {
        return Ok(());
    }
    assert_not_symlink(&source_dir, source_relative)?;
    let mut found = Vec::new();
    walk_regular_files(&source_dir, &source_dir, &mut found)?;
    for child in found {
        let source_path = posix_relative(project_root, &join(&source_dir, &child));
        let Some(mapped) = remap_local_path(&source_path, from_apm) else {
            continue;
        };
        let bytes = read_bytes(project_root, &source_path)?;
        files.put(&mapped, bytes, Some(&source_path))?;
    }
    Ok(())
}

fn collect_local_primitives(
    project_root: &str,
    files: &mut Files,
    warnings: &mut Vec<String>,
) -> R<()> {
    let apm_dir = join(project_root, ".apm");
    if exists(&apm_dir) {
        assert_not_symlink(&apm_dir, ".apm")?;
        for dir in PLUGIN_NATIVE_DIRS {
            collect_dir(project_root, &format!(".apm/{dir}"), true, files)?;
        }
        for dir in PLUGIN_NATIVE_DIRS {
            if exists(&join(project_root, dir)) {
                warnings.push(skipped_root_source_warning(dir));
            }
        }
        return Ok(());
    }
    for dir in PLUGIN_NATIVE_DIRS {
        collect_dir(project_root, dir, false, files)?;
    }
    Ok(())
}

fn collect_explicit_includes(project_root: &str, includes: &[String], files: &mut Files) -> R<()> {
    for include in includes {
        let slashed = include.replace('\\', "/");
        let relative_path = slashed.strip_prefix("./").unwrap_or(&slashed);
        let absolute = join(project_root, relative_path);
        if !exists(&absolute) {
            return Err(PackError::Pack(format!(
                "includes path {include} is missing and cannot be packed"
            )));
        }
        assert_not_symlink(&absolute, relative_path)?;
        if fs::symlink_metadata(&absolute).is_ok_and(|m| m.is_dir()) {
            let mut found = Vec::new();
            walk_regular_files(&absolute, &absolute, &mut found)?;
            for child in found {
                let source_path = posix_relative(project_root, &join(&absolute, &child));
                let mapped =
                    remap_dependency_path(&source_path).unwrap_or_else(|| source_path.clone());
                let bytes = read_bytes(project_root, &source_path)?;
                files.put(&mapped, bytes, Some(&source_path))?;
            }
            continue;
        }
        let mapped =
            remap_dependency_path(relative_path).unwrap_or_else(|| relative_path.to_owned());
        let bytes = read_bytes(project_root, relative_path)?;
        files.put(&mapped, bytes, Some(relative_path))?;
    }
    Ok(())
}

/// `parseIncludes`: `None` is `"auto"`.
fn parse_includes(document: Option<&Map<String, Value>>) -> R<Option<Vec<String>>> {
    let includes = document.and_then(|d| d.get("includes"));
    match includes {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s == "auto" => Ok(None),
        Some(Value::Array(items)) if items.iter().all(Value::is_string) => Ok(Some(
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect(),
        )),
        Some(_) => Err(PackError::Pack(
            "apm.yml field includes must be \"auto\" or a list of paths".into(),
        )),
    }
}

fn as_author(value: Option<&Value>) -> Option<Value> {
    match value? {
        Value::String(s) => {
            let trimmed = emit_rs::js::trim(s);
            (!trimmed.is_empty()).then(|| {
                let mut author = Map::new();
                author.insert("name".into(), Value::from(trimmed));
                Value::Object(author)
            })
        }
        Value::Object(record) => {
            let name = record
                .get("name")
                .and_then(Value::as_str)
                .filter(|n| !n.is_empty())?;
            let mut author = Map::new();
            author.insert("name".into(), Value::from(name));
            for key in ["email", "url"] {
                if let Some(v @ Value::String(_)) = record.get(key) {
                    author.insert(key.into(), v.clone());
                }
            }
            Some(Value::Object(author))
        }
        _ => None,
    }
}

fn as_string(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// `synthesizePluginManifest(config)`.
pub fn synthesize_plugin_manifest(
    config: &ResolvedProjectConfig,
) -> Result<Value, ManifestValidationError> {
    let empty = Map::new();
    let document = config.config.apm_document.as_ref().unwrap_or(&empty);
    let raw_name = config.config.apm_name.as_deref().unwrap_or("plugin");
    let name = if is_valid_ap_name(raw_name) {
        raw_name.to_owned()
    } else {
        slugify_ap_name(raw_name)
    };
    let version = config.config.apm_version.as_deref().unwrap_or("1.0.0");
    let author = as_author(document.get("author"));
    let keywords = match document.get("keywords") {
        Some(Value::Array(items)) if items.iter().all(Value::is_string) && !items.is_empty() => {
            Some(Value::Array(items.clone()))
        }
        _ => None,
    };
    let homepage = as_string(document.get("homepage"));
    let repository = match document.get("repository") {
        Some(Value::String(s)) => Some(s.as_str()),
        Some(Value::Object(r)) => r.get("url").and_then(Value::as_str),
        _ => None,
    }
    .filter(|s| !s.is_empty());
    let license = as_string(document.get("license"));
    let description = match &config.config.apm_description {
        Some(d) => Some(d.as_str()),
        None => as_string(document.get("description")),
    }
    .filter(|d| !d.is_empty());

    let mut manifest = Map::new();
    manifest.insert("$schema".into(), Value::from(AP_SCHEMA_URL));
    manifest.insert("name".into(), Value::from(name));
    manifest.insert("version".into(), Value::from(version));
    if let Some(d) = description {
        manifest.insert("description".into(), Value::from(d));
    }
    if let Some(a) = author {
        manifest.insert("author".into(), a);
    }
    if let Some(h) = homepage {
        manifest.insert("homepage".into(), Value::from(h));
    }
    if let Some(r) = repository {
        manifest.insert("repository".into(), Value::from(r));
    }
    if let Some(l) = license {
        manifest.insert("license".into(), Value::from(l));
    }
    if let Some(k) = keywords {
        manifest.insert("keywords".into(), k);
    }
    let manifest = Value::Object(manifest);
    validate_ap_manifest(&manifest)?;
    Ok(manifest)
}

/// `JSON.parse` of a file's text, as a JSON value; `Err(())` when it does not parse, held
/// when it parses to a number JSON cannot write back.
fn parse_json(bytes: &[u8], label: &str) -> R<Result<Value, ()>> {
    let parsed = js_json_rs::parse_bounded(&utf8_lossy(bytes))
        .ok_or_else(|| PackError::Held(format!("{label} is nested too deep to read")))?;
    match parsed {
        Err(_) => Ok(Err(())),
        Ok(v) => v.to_value().map(Ok).ok_or_else(|| {
            PackError::Held(format!("{label} holds a number JSON cannot write back"))
        }),
    }
}

fn json_bytes(value: &Value) -> Vec<u8> {
    format!("{}\n", emit_rs::json::stringify(value, "  ")).into_bytes()
}

fn load_authored_plugin_json(project_root: &str) -> R<Option<Vec<u8>>> {
    for relative_path in AUTHORED_PLUGIN_JSON_PATHS {
        if !exists(&join(project_root, relative_path)) {
            continue;
        }
        let bytes = read_bytes(project_root, relative_path)?;
        let Ok(parsed) = parse_json(&bytes, relative_path)? else {
            return Err(PackError::Pack(format!("Invalid JSON in {relative_path}")));
        };
        let Value::Object(mut parsed) = parsed else {
            return Err(PackError::Pack(format!(
                "{relative_path} must be a JSON object"
            )));
        };
        let upgrade = match parsed.get("$schema") {
            Some(Value::String(s)) if !s.is_empty() => {
                lookup_ap_schema(s) == ApSchemaLookup::Legacy
            }
            _ => true,
        };
        if upgrade {
            parsed.insert("$schema".into(), Value::from(AP_SCHEMA_URL));
        }
        let parsed = Value::Object(parsed);
        validate_ap_manifest(&parsed)?;
        return Ok(Some(json_bytes(&parsed)));
    }
    Ok(None)
}

fn collect_mcp_json(project_root: &str, files: &mut Files) -> R<()> {
    for source in [".mcp.json", "mcp.json"] {
        if !exists(&join(project_root, source)) {
            continue;
        }
        let bytes = read_bytes(project_root, source)?;
        return files.put("mcp.json", bytes, Some(source));
    }
    Ok(())
}

fn normalize_packed_mcp_json(files: &mut Files, warnings: &mut Vec<String>) -> R<()> {
    let Some(packed) = files.get("mcp.json") else {
        return Ok(());
    };
    let remapped_from = packed.remapped_from.clone();
    let label = remapped_from.as_deref().unwrap_or("mcp.json").to_owned();
    let parsed = js_json_rs::parse_bounded(&utf8_lossy(&packed.bytes))
        .ok_or_else(|| PackError::Held(format!("{label} is nested too deep to read")))?;
    let Ok(parsed) = parsed else {
        warnings.push(format!(
            "{label} is not valid JSON; packed as is (not a valid Agent Plugins mcp.json)"
        ));
        return Ok(());
    };
    if matches!(parsed.get("$schema"), Some(js_json_rs::JsonValue::String(s)) if s == AP_MCP_SCHEMA_URL)
        && matches!(parsed, js_json_rs::JsonValue::Object(_))
    {
        return Ok(());
    }
    let Some(document) = parsed.to_value() else {
        return Err(PackError::Held(format!(
            "{label} holds a number JSON cannot write back"
        )));
    };
    debug_assert!(!is_spec_mcp_document(&document));
    let servers = serializer_services_rs::mcp_config_bridge::parse_mcp_servers_document(&document);
    let built = build_spec_mcp_json(&servers, &MCP_CARRY).map_err(spec_mcp_error)?;
    let text = format!("{}\n", format_spec_mcp_json(&built.document));
    files.put("mcp.json", text.into_bytes(), remapped_from.as_deref())?;
    if !built.extras.is_empty() {
        let toml = format_mcp_extras_toml(&built.extras).map_err(spec_mcp_error)?;
        files.put(HT_MCP_EXTRAS_PATH, toml.into_bytes(), None)?;
    }
    Ok(())
}

fn spec_mcp_error(e: SpecMcpError) -> PackError {
    match e {
        SpecMcpError::Held(m) => PackError::Held(m),
        SpecMcpError::Toml(m) => PackError::Toml(m),
    }
}

/// A lockfile `yaml-rs` would read differently from the original: aliases (the original
/// writes the shared objects back with anchors) and non-finite numbers (read as `null`).
fn lock_held(text: &str) -> Option<String> {
    if yaml_rs::has_alias(text) {
        return Some(format!("{PACK_LOCKFILE_NAME} uses YAML aliases"));
    }
    yaml_rs::may_hold_non_finite(text)
        .then(|| format!("{PACK_LOCKFILE_NAME} may hold a number HarnessTap cannot read"))
}

fn lock_document(project_root: &str) -> R<Option<Map<String, Value>>> {
    let path = join(project_root, PACK_LOCKFILE_NAME);
    if !exists(&path) {
        return Ok(None);
    }
    assert_not_symlink(&path, PACK_LOCKFILE_NAME)?;
    let text = utf8_lossy(&read(&path)?);
    let parsed = yaml_rs::parse(&text).map_err(|e| match e {
        yaml_rs::YamlError::Parse { message, .. } => PackError::Yaml(message),
        yaml_rs::YamlError::Unsupported(m) => PackError::Held(format!(
            "YAML HarnessTap cannot read in {PACK_LOCKFILE_NAME}: {m}"
        )),
    })?;
    let Value::Object(parsed) = parsed else {
        return Err(PackError::Pack(format!(
            "Invalid lockfile in {path}: expected a YAML mapping"
        )));
    };
    if let Some(reason) = lock_held(&text) {
        return Err(PackError::Held(reason));
    }
    Ok(Some(parsed))
}

fn collect_attested_dependencies(
    project_root: &str,
    config: &ResolvedProjectConfig,
    lock: Option<&Map<String, Value>>,
    files: &mut Files,
    warnings: &mut Vec<String>,
) -> R<()> {
    let cache_dir = join(project_root, APM_CACHE_DIR);
    if exists(&cache_dir) {
        warnings.push(format!(
            "{APM_CACHE_DIR}/ is never packed; dependency content is taken only from lockfile-attested deployed_files"
        ));
    }
    let lock_deps: Vec<&Map<String, Value>> = match lock.and_then(|l| l.get("dependencies")) {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_object).collect(),
        _ => Vec::new(),
    };
    for dependency in &config.apm_dependencies {
        // Every source kind is file-backed.
        if dependency.source_kind == SourceKind::Local
            && !dependency.origin_ref.contains('/')
            && !dependency.origin_ref.starts_with('.')
        {
            continue;
        }
        let lock_entry = lock_deps.iter().find(|entry| {
            let field = |k: &str| match entry.get(k) {
                None | Some(Value::Null) => String::new(),
                Some(v) => emit_rs::js::to_string(v),
            };
            field("name") == dependency.name || field("repo_url").contains(&dependency.name)
        });
        let deployed_files: Vec<String> = match lock_entry.and_then(|e| e.get("deployed_files")) {
            Some(Value::Array(items)) => items.iter().map(emit_rs::js::to_string).collect(),
            _ => Vec::new(),
        };
        let hashes: Vec<(String, String)> =
            match lock_entry.and_then(|e| e.get("deployed_file_hashes")) {
                Some(Value::Object(h)) => h
                    .iter()
                    .map(|(k, v)| (k.clone(), emit_rs::js::to_string(v)))
                    .collect(),
                _ => Vec::new(),
            };

        if deployed_files.is_empty() {
            if exists(&cache_dir) {
                return Err(PackError::Pack(format!(
                    "Dependency {} has cached primitives but no deployed_files in {PACK_LOCKFILE_NAME}. Run ht apply so the content is attested.",
                    dependency.name
                )));
            }
            continue;
        }

        for deployed in deployed_files {
            let relative_path = deployed.replace('\\', "/");
            assert_contained_path(project_root, &relative_path)?;
            if !exists(&join(project_root, &relative_path)) {
                return Err(PackError::Pack(format!(
                    "Attested file {relative_path} from {} is missing. Run ht apply to restore it.",
                    dependency.name
                )));
            }
            let bytes = read_bytes(project_root, &relative_path)?;
            let expected = hashes
                .iter()
                .rev()
                .find(|(k, _)| *k == relative_path)
                .map(|(_, v)| v);
            if expected.is_none() && OBJECT_PROTOTYPE_KEYS.contains(&relative_path.as_str()) {
                return Err(PackError::Held(format!(
                    "the hash lookup for {relative_path} finds an Object.prototype member"
                )));
            }
            if let Some(expected) = expected.filter(|e| !e.is_empty())
                && normalize_sha256(expected) != sha256_hex(&bytes)
            {
                return Err(PackError::Pack(format!(
                    "{relative_path} does not match the hash recorded in {PACK_LOCKFILE_NAME}"
                )));
            }
            let Some(mapped) = remap_dependency_path(&relative_path) else {
                continue;
            };
            files.put(&mapped, bytes, Some(&relative_path))?;
        }
    }
    Ok(())
}

fn embed_lockfile(lock: Option<Map<String, Value>>, files: &mut Files, packed_at: &str) -> R<()> {
    let mut bundle_files = Map::new();
    for file in files.sorted() {
        bundle_files.insert(
            file.relative_path.clone(),
            Value::from(sha256_hex(&file.bytes)),
        );
    }
    let mut document = lock.unwrap_or_else(|| {
        let mut m = Map::new();
        m.insert("lockfile_version".into(), Value::from("1"));
        m
    });
    let mut pack = Map::new();
    pack.insert("format".into(), Value::from("plugin"));
    pack.insert("packed_at".into(), Value::from(packed_at));
    pack.insert("bundle_files".into(), Value::Object(bundle_files));
    document.insert("pack".into(), Value::Object(pack));
    let yaml = yaml_rs::stringify(&Value::Object(document));
    files.put(PACK_LOCKFILE_NAME, yaml.into_bytes(), None)
}

/// `output_path` holds only what a previous pack wrote: the files its lockfile lists, and the
/// lockfile. Replacing anything else could lose the user's work, so it is an error.
fn check_previous_bundle(output_path: &str) -> R<()> {
    let refused = |what: &str| {
        PackError::Pack(format!(
            "{output_path} already exists and {what}. Remove it, or pack to another folder with --output."
        ))
    };
    if !fs::symlink_metadata(output_path).is_ok_and(|m| m.is_dir()) {
        return Err(refused("is not a folder"));
    }
    let lock = fs::symlink_metadata(join(output_path, PACK_LOCKFILE_NAME))
        .is_ok_and(|m| m.is_file())
        .then(|| lock_document(output_path).ok().flatten())
        .flatten();
    let mut listed: Vec<String> = lock
        .as_ref()
        .and_then(|lock| lock.get("pack")?.get("bundle_files")?.as_object())
        .ok_or_else(|| refused("is not a packed bundle"))?
        .keys()
        .cloned()
        .collect();
    listed.push(PACK_LOCKFILE_NAME.to_owned());
    fn walk(root: &str, folder: &str, found: &mut Vec<String>) -> std::io::Result<()> {
        for entry in fs::read_dir(join(root, folder))? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = if folder.is_empty() {
                name
            } else {
                format!("{folder}/{name}")
            };
            if entry.file_type()?.is_dir() {
                walk(root, &path, found)?;
            } else {
                found.push(path);
            }
        }
        Ok(())
    }
    let mut found = Vec::new();
    walk(output_path, "", &mut found)
        .map_err(|e| PackError::Fs(fs_layer_rs::node_error(&e, "scandir", output_path)))?;
    if let Some(other) = found.iter().find(|path| !listed.contains(path)) {
        return Err(refused(&format!(
            "holds {other}, which a pack did not write"
        )));
    }
    Ok(())
}

/// Writes the packed files to `output_path`, in place of what a previous pack wrote there.
fn write_output(
    output_root: &str,
    output_path: &str,
    archive: bool,
    packed: &[&PackedFile],
) -> R<()> {
    if !posix_resolve(&[output_path]).starts_with(&format!("{output_root}/")) {
        return Err(PackError::Pack(format!(
            "The plugin name or version leads out of {output_root}."
        )));
    }
    let existing = fs::symlink_metadata(output_path).ok();
    if let Some(existing) = &existing {
        if !archive {
            check_previous_bundle(output_path)?;
        } else if !existing.is_file() {
            return Err(PackError::Pack(format!(
                "{output_path} already exists and is not a file. Remove it, or pack to another folder with --output."
            )));
        }
    }
    if !archive {
        for file in packed {
            let folder = format!("{}/", file.relative_path);
            if packed
                .iter()
                .any(|other| other.relative_path.starts_with(&folder))
            {
                return Err(PackError::Held(format!(
                    "{} is both a packed file and a folder of packed files",
                    file.relative_path
                )));
            }
        }
    }
    let archive_bytes = if archive {
        let members: Vec<ZipArchiveFile> = packed
            .iter()
            .map(|f| ZipArchiveFile {
                path: f.relative_path.clone(),
                data: f.bytes.clone(),
            })
            .collect();
        Some(write_zip_archive(&members).map_err(|e| match e {
            apm_rs::zip_archive::ZipError::PathEscape(p) => PackError::PathEscape(p),
            other => PackError::Fs(other.message()),
        })?)
    } else {
        None
    };
    fs::create_dir_all(output_root)
        .map_err(|e| PackError::Fs(fs_layer_rs::node_error(&e, "mkdir", output_root)))?;
    let write = |path: &str, bytes: &[u8]| {
        fs::write(path, bytes).map_err(|e| PackError::Fs(fs_layer_rs::node_error(&e, "open", path)))
    };
    if let Some(bytes) = archive_bytes {
        return write(output_path, &bytes);
    }
    if existing.is_some() {
        // Only a previous pack's files, checked above.
        fs::remove_dir_all(output_path)
            .map_err(|e| PackError::Fs(fs_layer_rs::node_error(&e, "rm", output_path)))?;
    }
    fs::create_dir_all(output_path)
        .map_err(|e| PackError::Fs(fs_layer_rs::node_error(&e, "mkdir", output_path)))?;
    for file in packed {
        let absolute = join(output_path, &file.relative_path);
        if let Some(parent) = Path::new(&absolute).parent() {
            fs::create_dir_all(parent).map_err(|e| {
                PackError::Fs(fs_layer_rs::node_error(
                    &e,
                    "mkdir",
                    &parent.to_string_lossy(),
                ))
            })?;
        }
        write(&absolute, &file.bytes)?;
    }
    Ok(())
}

/// `packProject(options)`. `now` gives `new Date().toISOString()`.
pub fn pack_project(options: &PackOptions, now: &dyn Fn() -> String) -> R<PackResult> {
    let start = posix_resolve(&[&options.project_root]);
    let Some(config) = find_project_config(Path::new(&start)).map_err(PackError::Config)? else {
        return Err(PackError::Pack(format!(
            "No apm.yml found under {start}. Run ht config init or add an apm.yml at the project root."
        )));
    };
    let root = config.root_path.to_string_lossy().into_owned();

    let mut warnings = Vec::new();
    let mut files = Files::default();
    match parse_includes(config.config.apm_document.as_ref())? {
        None => {
            collect_local_primitives(&root, &mut files, &mut warnings)?;
            collect_mcp_json(&root, &mut files)?;
        }
        Some(includes) => collect_explicit_includes(&root, &includes, &mut files)?,
    }

    let lock = lock_document(&root)?;
    collect_attested_dependencies(&root, &config, lock.as_ref(), &mut files, &mut warnings)?;

    normalize_packed_mcp_json(&mut files, &mut warnings)?;

    let authored = load_authored_plugin_json(&root)?;
    let is_authored = authored.is_some();
    let manifest_bytes = match authored {
        Some(bytes) => bytes,
        None => json_bytes(&synthesize_plugin_manifest(&config)?),
    };
    files.put(
        "plugin.json",
        manifest_bytes,
        (!is_authored).then_some("apm.yml"),
    )?;

    let mut unicode_findings = Vec::new();
    for file in &files.0 {
        unicode_findings.extend(scan_unicode_buffer(&file.bytes, &file.relative_path));
    }
    if has_critical_unicode(&unicode_findings) {
        let first = unicode_findings
            .iter()
            .find(|f| f.severity == Severity::Critical);
        return Err(PackError::Pack(format!(
            "Pack blocked: critical hidden Unicode in {} ({} {}).",
            first.map_or("bundle", |f| f.file.as_str()),
            first.map_or("U+????", |f| f.codepoint.as_str()),
            first.map_or("critical character", |f| f.description),
        )));
    }
    for finding in unicode_findings
        .iter()
        .filter(|f| f.severity == Severity::Warning)
    {
        warnings.push(format!(
            "{}:{}:{} {} {}",
            finding.file, finding.line, finding.column, finding.codepoint, finding.description
        ));
    }

    embed_lockfile(lock, &mut files, &now())?;

    let packed = files.sorted();
    let Some(plugin_json) = files.get("plugin.json") else {
        return Err(PackError::Pack(
            "Packed bundle is missing plugin.json".into(),
        ));
    };
    let manifest: Value = serde_json::from_slice(&plugin_json.bytes)
        .map_err(|_| PackError::Pack("Packed plugin.json is not valid JSON".into()))?;
    let field = |k: &str| match manifest.get(k) {
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err(PackError::Held(format!("plugin.json {k} is not a string"))),
    };
    let name = field("name")?;
    let version = field("version")?;
    let output_root = posix_resolve(&[&root, options.output_dir.as_deref().unwrap_or("build")]);
    let output_path = if options.archive {
        join(&output_root, &format!("{name}-{version}.zip"))
    } else {
        join(&output_root, &name)
    };

    if !options.dry_run {
        write_output(&output_root, &output_path, options.archive, &packed)?;
    }

    Ok(PackResult {
        name,
        version,
        output_path,
        archive: options.archive,
        dry_run: options.dry_run,
        file_count: packed.len(),
        files: packed
            .iter()
            .map(|f| PackedFileEntry {
                path: f.relative_path.clone(),
                remapped_from: f.remapped_from.clone(),
            })
            .collect(),
        warnings,
        unicode_findings,
    })
}
