//! `migrate export` and `migrate import` (`src/services/migrate-scope.ts`,
//! `src/services/migrate.ts`, `resource-import-export.ts`): packages of a plugin or a resource,
//! and the workspace archive with every plugin and environment, the harnesses, the settings and
//! the active profile.
//!
//! Where this differs from the original (`rust/DECISIONS.md`, ADR-033):
//! - an export never writes through a link inside the folder it fills, and replaces a file only
//!   once the new one is complete;
//! - two names that give the same file name in an archive are both kept;
//! - an archive holding anything but files and folders is refused;
//! - a plugin the library already holds at that version is kept as it is there, and named;
//! - an import is all or nothing, and only the settings this version knows are taken, over the
//!   ones already there;
//! - a `.json` workspace state can be imported again.

use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::process::{Command, Stdio};

use apm_rs::path_containment::{assert_contained_path, has_parent_traversal_segment};
use apm_rs::zip_archive::{ZipArchiveFile, write_zip_archive};
use db_rs::paths::posix_join;
use fs_layer_rs::node_error;
use models_rs::Ctx;
use models_rs::environment as env_model;
use models_rs::resource::{ResolveMode, Resource, ResourceLookup, resolve_resource};
use plugin_model_rs::name::slugify_ap_name;
use plugin_model_rs::versioning::assert_plugins_clean_for_share;
use plugin_model_rs::{get_plugin, get_plugin_resources, list_plugins};
use serde_json::{Map, Value, json};
use settings_rs::HarnesstapSettings;

use crate::ap_build::{BuildError, Built, envelope, envelope_text, plugin_files, resource_files};
use crate::ap_import::{
    CreatedFiles, ImportApPackageOptions, already_held, import_ap_package_files,
};
use crate::ap_package::{ApLoadSkipped, parse_ap_package_files};
use crate::{
    ApPackageFiles, bytes_from_package_files, files_from_directory, is_ap_envelope_path,
    is_legacy_toml_transport_path, is_zip_bundle_path, legacy_toml_transport_rejection,
    load_verified_package_files, parse_ap_envelope, to_package_files,
};

type R<T> = Result<T, String>;

/// `MIGRATE_MANIFEST_VERSION`.
const MANIFEST_VERSION: u32 = 2;

/// `MATERIAL_RESOURCE_TYPES`.
const RESOURCE_TYPES: [&str; 10] = [
    "instruction",
    "skill",
    "rule",
    "mcp_server",
    "permission",
    "hook",
    "agent",
    "command",
    "env_var",
    "model_config",
];

/// What an export or an import file holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Workspace,
    Plugin,
}

impl Scope {
    pub fn name(self) -> &'static str {
        match self {
            Scope::Workspace => "workspace",
            Scope::Plugin => "plugin",
        }
    }
}

/// How a package is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Folder,
    Envelope,
    Zip,
}

/// `os.tmpdir()` on POSIX: `TMPDIR`, `TMP`, `TEMP`, else `/tmp`, without a trailing slash.
pub fn node_tmpdir(var: &dyn Fn(&str) -> Option<String>) -> String {
    let path = ["TMPDIR", "TMP", "TEMP"]
        .iter()
        .find_map(|k| var(k).filter(|v| !v.is_empty()))
        .unwrap_or_else(|| "/tmp".into());
    match path.strip_suffix('/') {
        Some(stripped) if path.len() > 1 => stripped.to_owned(),
        _ => path,
    }
}

/// A workspace state in one JSON file instead of an archive.
fn is_json_state(path: &str) -> bool {
    let lower = path.to_lowercase();
    lower.ends_with(".json") && !is_ap_envelope_path(path)
}

/// Whether an export to this path, without a scope, is of the workspace.
pub fn is_workspace_path(path: &str) -> bool {
    path.to_lowercase().ends_with(".tar.gz") || is_json_state(path)
}

/// A folder only this user reads, removed with what it holds when dropped.
struct TempDir(String);

impl TempDir {
    fn new(tmp: &str) -> R<TempDir> {
        use std::hash::{BuildHasher, RandomState};
        for attempt in 0u32..100 {
            let random = RandomState::new().hash_one(attempt);
            let path = posix_join(&[tmp, &format!("harnesstap-migrate-{random:016x}")]);
            #[cfg_attr(not(unix), allow(unused_mut))]
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            match builder.create(&path) {
                Ok(()) => return Ok(TempDir(path)),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(node_error(&e, "mkdir", &path)),
            }
        }
        Err(format!("Could not make a temporary folder in {tmp}"))
    }

    fn at(&self, name: &str) -> String {
        posix_join(&[&self.0, name])
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn parent(path: &str) -> &str {
    os_rs::keep_root(path, parent_uncut(path))
}

fn parent_uncut(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) | None => "/",
        Some(i) => &path[..i],
    }
}

/// Writes `path` in one step: a file already there keeps its permissions, and stays whole when
/// the write fails.
fn replace_file(path: &str, bytes: &[u8]) -> R<()> {
    replace(path, bytes, 0o666)
}

/// [`replace_file`]; a new file is only the user's to read.
fn replace_private(path: &str, bytes: &[u8]) -> R<()> {
    replace(path, bytes, 0o600)
}

fn replace(path: &str, bytes: &[u8], mode: u32) -> R<()> {
    use std::io::Write;
    let path = &os_rs::canonicalize(path).map_or_else(
        |_| path.to_owned(),
        |real| real.to_string_lossy().into_owned(),
    );
    let known = fs::metadata(path).ok();
    if known.as_ref().is_some_and(fs::Metadata::is_dir) {
        return Err(format!("Refusing to replace directory {path} with a file."));
    }
    let folder = parent(path);
    fs::create_dir_all(folder).map_err(|e| node_error(&e, "mkdir", folder))?;
    let temp = format!("{path}.{}.tmp", std::process::id());
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    os_rs::create_mode(&mut options, mode);
    let written = options.open(&temp).and_then(|mut file| {
        if let Some(known) = &known {
            file.set_permissions(known.permissions())?;
        }
        file.write_all(bytes)?;
        fs::rename(&temp, path)
    });
    written.map_err(|e| {
        if e.kind() != ErrorKind::AlreadyExists {
            let _ = fs::remove_file(&temp);
        }
        node_error(&e, "open", path)
    })
}

/// `writeApPackageFiles`: every path is checked before the first write.
fn write_folder(files: &[(String, Vec<u8>)], target: &str) -> R<()> {
    if fs::metadata(target).is_ok_and(|m| !m.is_dir()) {
        return Err(format!("Refusing to replace file {target} with a folder."));
    }
    for (relative, _) in files {
        if has_parent_traversal_segment(relative) {
            return Err(format!(
                "Path escapes the package root: {relative} (root: {target})"
            ));
        }
        assert_contained_path(target, relative).map_err(|e| e.message)?;
        let mut path = target.to_owned();
        for part in relative.split('/') {
            path = format!("{path}/{part}");
            if fs::symlink_metadata(&path).is_ok_and(|m| m.is_symlink()) {
                return Err(format!(
                    "{path} is a link. Remove it, or export to another folder."
                ));
            }
        }
    }
    files
        .iter()
        .try_for_each(|(relative, bytes)| replace_file(&posix_join(&[target, relative]), bytes))
}

/// Writes a package; the paths in it.
fn write_package(files: &ApPackageFiles, output: &str, form: Form) -> R<Vec<String>> {
    if form == Form::Envelope {
        replace_file(output, envelope_text(files).as_bytes())?;
    } else {
        let files = bytes_from_package_files(files).map_err(|e| e.message())?;
        if form == Form::Folder {
            write_folder(&files, output)?;
        } else {
            if fs::metadata(output).is_ok_and(|m| m.is_dir()) {
                return Err(format!(
                    "Refusing to replace directory {output} with a zip archive."
                ));
            }
            let entries: Vec<ZipArchiveFile> = files
                .into_iter()
                .map(|(path, data)| ZipArchiveFile { path, data })
                .collect();
            replace_file(
                output,
                &write_zip_archive(&entries).map_err(|e| e.message())?,
            )?;
        }
    }
    Ok(files.iter().map(|(path, _)| path.clone()).collect())
}

/// A package that was written.
#[derive(Debug)]
struct Exported {
    /// The plugin's name, or the resource's selector.
    pub name: String,
    pub files: Vec<String>,
    pub warnings: Vec<String>,
}

fn export(built: Result<Built, BuildError>, name: String, output: &str, form: Form) -> R<Exported> {
    let built = built.map_err(|e| e.message().to_owned())?;
    Ok(Exported {
        name,
        files: write_package(&built.files, output, form)?,
        warnings: built.warnings,
    })
}

/// The plugin scope of `exportScopedMigration`; `vendor_home` as in [`plugin_files`].
fn export_plugin(
    ctx: &Ctx,
    selector: &str,
    output: &str,
    form: Form,
    vendor_home: Option<&str>,
) -> R<Exported> {
    let plugin =
        get_plugin(ctx, selector)?.ok_or_else(|| format!("Plugin not found: {selector}"))?;
    assert_plugins_clean_for_share(std::slice::from_ref(&plugin))?;
    let built = plugin_files(ctx, &plugin.id, vendor_home);
    export(built, plugin.name, output, form)
}

/// `exportResourceToFile`.
fn export_resource(ctx: &Ctx, selector: &str, output: &str, form: Form) -> R<Exported> {
    let resource: Resource = match resolve_resource(ctx, selector, ResolveMode::Display)? {
        ResourceLookup::Found { resource } => *resource,
        ResourceLookup::Ambiguous { .. } => {
            return Err(format!("Ambiguous resource selector: {selector}"));
        }
        ResourceLookup::NotFound => return Err(format!("Resource not found: {selector}")),
    };
    if resource.resource_type == "plugin" {
        return Err("Cannot export composition resource type: plugin".into());
    }
    let mut name = format!("{}:{}", resource.resource_type, resource.name);
    if !resource.namespace.is_empty() {
        name = format!("{name}@{}", resource.namespace);
    }
    export(resource_files(&resource), name, output, form)
}

/// A file name no earlier one is, on a disk that ignores case too.
fn unused(used: &mut HashSet<String>, name: &str) -> String {
    let mut candidate = name.to_owned();
    let mut suffix = 2;
    while !used.insert(candidate.to_lowercase()) {
        candidate = format!("{name}-{suffix}");
        suffix += 1;
    }
    candidate
}

fn text(value: &Value) -> Vec<u8> {
    emit_rs::json::stringify(value, "  ").into_bytes()
}

/// `formatEnvironmentToml` of an environment: its variables and secret references.
fn environment_toml(ctx: &Ctx, environment: &env_model::Environment) -> R<String> {
    let refs = env_model::get_environment_secret_refs(ctx, &environment.id)?;
    let mut values = Map::new();
    for attached in env_model::get_environment_resources(ctx, &environment.id)? {
        let resource = attached.resource;
        if resource.resource_type != "env_var" {
            continue;
        }
        let field = |key: &str| resource.metadata.get(key).and_then(Value::as_str);
        let (Some(key), Some(value)) = (field("key"), field("value")) else {
            return Err(format!(
                "Environment {} holds a variable without a name or a value: {}",
                environment.name, resource.name
            ));
        };
        if !refs.iter().any(|secret| secret.key == key) {
            values.insert(key.into(), value.into());
        }
    }
    let mut document = Map::new();
    document.insert("name".into(), environment.name.as_str().into());
    document.insert("values".into(), values.into());
    if !refs.is_empty() {
        let refs: Map<String, Value> = refs
            .into_iter()
            .map(|r| (r.key, json!({ "provider": r.provider, "ref": r.reference })))
            .collect();
        document.insert("secret_refs".into(), refs.into());
    }
    host_plugins_rs::spec_mcp::format_transport_toml(&document)
}

/// A workspace that was exported.
struct ExportedWorkspace {
    pub manifest: Value,
    pub warnings: Vec<String>,
}

/// `exportMigrationState` to `output`. A plugin whose manifest the format does not take is left
/// out, with a warning.
fn export_workspace(
    ctx: &Ctx,
    harnesstap_dir: &str,
    tmp: &str,
    output: &str,
    include_plugins: bool,
) -> R<ExportedWorkspace> {
    let plugins = list_plugins(ctx)?;
    let mut warnings = Vec::new();
    let mut packages = Vec::new();
    let mut used = HashSet::new();
    for plugin in &plugins {
        match plugin_files(ctx, &plugin.id, None) {
            Ok(built) => {
                warnings.extend(built.warnings);
                packages.push((
                    unused(&mut used, &slugify_ap_name(&plugin.name)),
                    built.files,
                ));
            }
            Err(BuildError::Invalid(_)) => warnings.push(format!(
                "Skipped plugin \"{}\". Its version is not valid semver.",
                plugin.name
            )),
            Err(e) => return Err(format!("Plugin {}: {}", plugin.name, e.message())),
        }
    }
    let mut environments = Vec::new();
    let mut used = HashSet::new();
    for environment in env_model::list_environments(ctx)? {
        let name = &environment.name;
        let plain = !name.starts_with('.') && !name.contains(['/', '\0']) && name.len() < 200;
        let file = unused(&mut used, if plain { name } else { "environment" });
        environments.push((file, environment_toml(ctx, &environment)?));
    }
    let harness = models_rs::harness::get_harness_preference(ctx)?.map(
        |h| json!({ "registered_harnesses": h.registered_harnesses, "updated_at": h.updated_at }),
    );
    let config = settings_rs::load_settings(harnesstap_dir).to_value();
    let profile_path = posix_join(&[harnesstap_dir, "active-profile.json"]);
    let profile = match fs::read(&profile_path) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(node_error(&e, "open", &profile_path)),
    };
    let names: Vec<&str> = packages.iter().map(|(name, _)| name.as_str()).collect();
    let manifest = json!({
        "version": MANIFEST_VERSION,
        "exported_at": ctx.clock.now_iso(),
        "plugin_count": plugins.len(),
        "environment_count": environments.len(),
        "plugins": names,
        "include_plugins": include_plugins,
        "includes_active_profile": profile.is_some(),
    });

    if is_json_state(output) {
        let profile: Option<Value> = match &profile {
            Some(bytes) => Some(
                serde_json::from_slice(bytes)
                    .map_err(|e| format!("{profile_path} is not valid JSON: {e}"))?,
            ),
            None => None,
        };
        let state = json!({
            "manifest": manifest,
            "harness": harness,
            "config": config,
            "active_profile": profile,
            "plugins": packages.iter().map(|(_, files)| envelope(files)).collect::<Vec<_>>(),
            "environments": environments.iter().map(|(_, toml)| toml).collect::<Vec<_>>(),
        });
        replace_private(output, &text(&state))?;
        return Ok(ExportedWorkspace { manifest, warnings });
    }

    let base = TempDir::new(tmp)?;
    let work = base.at("w");
    let at = |name: &str| posix_join(&[&work, name]);
    for folder in ["plugins", "environments"] {
        fs::create_dir_all(at(folder)).map_err(|e| node_error(&e, "mkdir", folder))?;
    }
    for (name, files) in &packages {
        let files = bytes_from_package_files(files).map_err(|e| e.message())?;
        write_folder(&files, &at(&format!("plugins/{name}")))?;
    }
    for (name, toml) in &environments {
        replace_file(&at(&format!("environments/{name}.toml")), toml.as_bytes())?;
    }
    if let Some(harness) = &harness {
        replace_file(&at("harness.json"), &text(harness))?;
    }
    replace_file(&at("config.json"), &text(&config))?;
    if let Some(profile) = &profile {
        replace_file(&at("active-profile.json"), profile)?;
    }
    replace_file(&at("manifest.json"), &text(&manifest))?;
    let archive = base.at("out.tar.gz");
    // Without it, the tar of macOS adds a `._` file for each extended attribute.
    let packed = Command::new("tar")
        .env("COPYFILE_DISABLE", "1")
        .args(["-czf", &archive, "-C", &work, "."])
        .stdin(Stdio::null())
        .output();
    tar_output(packed)?;
    let bytes = fs::read(&archive).map_err(|e| node_error(&e, "open", &archive))?;
    replace_private(output, &bytes)?;
    Ok(ExportedWorkspace { manifest, warnings })
}

fn tar_output(run: std::io::Result<std::process::Output>) -> R<String> {
    let output = run.map_err(|e| format!("Could not run tar: {e}"))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let error = String::from_utf8_lossy(&output.stderr);
    Err(format!(
        "tar could not read or write the archive: {}",
        error.lines().next().unwrap_or("no reason given").trim()
    ))
}

/// `detectImportScopeFromFile(resolved)` for a path that exists.
pub fn detect_import_scope(resolved: &str) -> R<Scope> {
    if Path::new(resolved).is_dir() {
        if !Path::new(resolved).join("plugin.json").exists() {
            return Err(format!(
                "{resolved} is a directory but has no plugin.json: expected an Agent Plugins package."
            ));
        }
        return Ok(Scope::Plugin);
    }
    if is_ap_envelope_path(resolved) || is_zip_bundle_path(resolved) {
        return Ok(Scope::Plugin);
    }
    // The manifest of a package is no workspace: its folder is what can be imported.
    if is_workspace_path(resolved) && !resolved.ends_with("/plugin.json") {
        return Ok(Scope::Workspace);
    }
    if is_legacy_toml_transport_path(resolved) {
        return Err(legacy_toml_transport_rejection(resolved));
    }
    Err(format!(
        "Cannot tell what {resolved} is. Pass an Agent Plugins package directory, \
         an .ap.json envelope, or a .tar.gz workspace archive."
    ))
}

/// The scope to import `resolved` with: what the file holds, which `forced` has to agree with.
pub fn import_scope(resolved: &str, forced: Option<&str>) -> R<Scope> {
    let detected = detect_import_scope(resolved)?;
    match forced {
        Some(forced) if forced != detected.name() => Err(format!(
            "Import file looks like {} data but --{forced} was specified.",
            detected.name()
        )),
        _ => Ok(detected),
    }
}

/// What an export was asked for (`MigrateExportCliOpts`), scope flags already checked.
#[derive(Clone, Debug, Default)]
pub struct ExportRequest<'a> {
    pub workspace: bool,
    pub plugin: Option<&'a str>,
    pub resource: Option<&'a str>,
    /// Absolute.
    pub output: Option<String>,
    pub single_file: bool,
    pub archive: bool,
    pub include_plugins: bool,
    /// Also write the vendor files of a plugin, reading `~` in a hook's command as this folder.
    pub vendor_home: Option<String>,
}

#[derive(Debug)]
enum Wanted<'a> {
    Workspace {
        include_plugins: bool,
    },
    Plugin {
        selector: &'a str,
        form: Form,
        vendor_home: Option<String>,
    },
    Resource {
        selector: &'a str,
        form: Form,
    },
}

/// An export that can start: nothing about its options is left to refuse.
#[derive(Debug)]
pub struct ExportPlan<'a> {
    output: String,
    wanted: Wanted<'a>,
}

/// `resolveExportScope`; without a path, a package goes to `cwd`, named after what it holds.
pub fn resolve_export<'a>(request: ExportRequest<'a>, cwd: &str) -> R<ExportPlan<'a>> {
    let given = |ends: fn(&str) -> bool| request.output.as_deref().is_some_and(ends);
    let archive = request.archive || given(is_zip_bundle_path);
    if request.single_file && archive {
        return Err("Choose a package directory, a .zip, or a .ap.json envelope.".into());
    }
    let form = if archive {
        Form::Zip
    } else if request.single_file || given(is_ap_envelope_path) {
        Form::Envelope
    } else {
        Form::Folder
    };
    let named = |name: &str| {
        let extension = match form {
            Form::Folder => "",
            Form::Envelope => ".ap.json",
            Form::Zip => ".zip",
        };
        posix_join(&[cwd, &format!("{}{extension}", slugify_ap_name(name))])
    };
    let present = |value: Option<&'a str>| value.filter(|v| !v.is_empty());
    if let Some(plugins) = present(request.plugin) {
        let mut names = plugins.split(',').map(str::trim).filter(|n| !n.is_empty());
        let selector = names.next().ok_or("A plugin name is required.")?;
        if names.next().is_some() {
            return Err("A package holds one plugin. Choose only one to export.".into());
        }
        return Ok(ExportPlan {
            output: request.output.unwrap_or_else(|| named(selector)),
            wanted: Wanted::Plugin {
                selector,
                form,
                vendor_home: request.vendor_home,
            },
        });
    }
    if let Some(selector) = present(request.resource) {
        if form == Form::Zip {
            return Err("Resource export writes a directory or a .ap.json envelope.".into());
        }
        let name = selector.split_once(':').map_or(selector, |(_, name)| name);
        let name = name.split('@').next().unwrap_or(name);
        return Ok(ExportPlan {
            output: request.output.unwrap_or_else(|| named(name)),
            wanted: Wanted::Resource { selector, form },
        });
    }
    match request.output {
        None if request.workspace => Err("Output path is required for workspace export.".into()),
        Some(output) if request.workspace || is_workspace_path(&output) => Ok(ExportPlan {
            output,
            wanted: Wanted::Workspace {
                include_plugins: request.include_plugins,
            },
        }),
        _ => Err(
            "Specify export scope: --workspace, --plugin <name>, or --resource <selector>.".into(),
        ),
    }
}

/// What an export wrote.
#[derive(Debug)]
pub enum Written {
    Workspace(Value),
    Plugin { name: String, files: Vec<String> },
    Resource { name: String, files: Vec<String> },
}

/// `ScopedExportResult`.
#[derive(Debug)]
pub struct ScopedExport {
    pub output: String,
    pub written: Written,
    pub warnings: Vec<String>,
}

impl ScopedExport {
    pub fn to_value(&self) -> Value {
        let output = &self.output;
        let mut value = match &self.written {
            Written::Workspace(manifest) => {
                let mut result = manifest.clone();
                result["output"] = output.as_str().into();
                result["scope"] = Scope::Workspace.name().into();
                result
            }
            Written::Plugin { name, files } => {
                json!({ "scope": "plugin", "output": output, "plugins": [name], "files": files })
            }
            Written::Resource { name, files } => {
                json!({ "scope": "resource", "output": output, "resource": name, "files": files })
            }
        };
        // Among them, every script copied from outside the library.
        if !self.warnings.is_empty() {
            value["warnings"] = json!(self.warnings);
        }
        value
    }
}

impl ExportPlan<'_> {
    /// `exportScopedMigration`; `tmp` as [`node_tmpdir`] gives it.
    pub fn run(self, ctx: &Ctx, harnesstap_dir: &str, tmp: &str) -> R<ScopedExport> {
        let ExportPlan { output, wanted } = self;
        let (written, warnings) = match wanted {
            Wanted::Workspace { include_plugins } => {
                let done = export_workspace(ctx, harnesstap_dir, tmp, &output, include_plugins)?;
                (Written::Workspace(done.manifest), done.warnings)
            }
            Wanted::Plugin {
                selector,
                form,
                vendor_home,
            } => {
                let done = export_plugin(ctx, selector, &output, form, vendor_home.as_deref())?;
                let (name, files) = (done.name, done.files);
                (Written::Plugin { name, files }, done.warnings)
            }
            Wanted::Resource { selector, form } => {
                let done = export_resource(ctx, selector, &output, form)?;
                let (name, files) = (done.name, done.files);
                (Written::Resource { name, files }, done.warnings)
            }
        };
        Ok(ScopedExport {
            output,
            written,
            warnings,
        })
    }
}

/// `PackageImportDiagnostics`: what a package holds and what the library takes of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Diagnostics {
    pub skipped: Vec<ApLoadSkipped>,
    /// `(type, discovered, imported)`; the type `plugin` counts dependencies.
    pub counts: Vec<(&'static str, usize, usize)>,
}

impl Diagnostics {
    /// `diagnosePackageFiles`.
    fn of(files: &ApPackageFiles) -> R<Diagnostics> {
        let parsed = parse_ap_package_files(files).map_err(|e| e.message())?;
        let skipped = parsed.load_report.skipped;
        let mut counts = Vec::new();
        for kind in RESOURCE_TYPES {
            let imported = parsed
                .resources
                .iter()
                .filter(|r| r.resource_type == kind)
                .count();
            let component = if kind == "mcp_server" { "mcp" } else { kind };
            let left = skipped.iter().filter(|s| s.component == component).count();
            if imported + left > 0 {
                counts.push((kind, imported + left, imported));
            }
        }
        let dependencies = parsed.dependencies.len();
        if dependencies > 0 {
            counts.push(("plugin", dependencies, dependencies));
        }
        Ok(Diagnostics { skipped, counts })
    }

    /// `formatSkippedEntry` of each file.
    pub fn skipped_lines(&self) -> Vec<String> {
        self.skipped
            .iter()
            .map(|item| format!("{}: {}", item.path, item.reason))
            .collect()
    }

    /// `formatResourceCounts`.
    pub fn counts_line(&self) -> String {
        if self.counts.is_empty() {
            return "none".into();
        }
        let counts = self.counts.iter().map(|(kind, discovered, imported)| {
            let label = if *kind == "plugin" {
                "dependency"
            } else {
                kind
            };
            format!("{} {imported} of {discovered}", label.replace('_', " "))
        });
        counts.collect::<Vec<_>>().join(", ")
    }

    /// `(skipped, resource_counts)` as JSON.
    fn to_values(&self) -> (Value, Value) {
        let skipped = self.skipped.iter().map(|item| {
            json!({
                "component": item.component,
                "name": item.name,
                "path": item.path,
                "reason": item.reason,
            })
        });
        let counts = self.counts.iter().map(|(kind, discovered, imported)| {
            json!({ "type": kind, "discovered": discovered, "imported": imported })
        });
        (skipped.collect(), counts.collect())
    }
}

/// Why a package was not imported.
#[derive(Debug)]
pub enum ImportError {
    Failed(String),
    /// Strict: these files would be left out.
    Skipped(Diagnostics),
}

/// A package the library now holds.
#[derive(Debug)]
pub struct ImportedPlugin {
    pub name: String,
    pub resources: usize,
    pub diagnostics: Diagnostics,
}

/// The plugin scope of `importScopedMigration`. `strict`: refuse a package with files the
/// library does not take, before anything is written.
pub fn import_plugin(ctx: &Ctx, path: &str, strict: bool) -> Result<ImportedPlugin, ImportError> {
    let failed = ImportError::Failed;
    let files = load_verified_package_files(path).map_err(|e| failed(e.message()))?;
    let diagnostics = Diagnostics::of(&files).map_err(failed)?;
    if strict && !diagnostics.skipped.is_empty() {
        return Err(ImportError::Skipped(diagnostics));
    }
    if let Some(held) = already_held(ctx, &files).map_err(|e| failed(e.message()))? {
        return Err(failed(format!("{held} is already in the library.")));
    }
    let imported = import_ap_package_files(ctx, &files, &ImportApPackageOptions::default())
        .map_err(|e| failed(e.message()))?;
    let resources = get_plugin_resources(ctx, &imported.plugin.id).map_err(failed)?;
    Ok(ImportedPlugin {
        name: imported.plugin.name,
        resources: resources.len(),
        diagnostics,
    })
}

impl ImportedPlugin {
    /// `PluginImportResult`.
    pub fn to_value(&self) -> Value {
        let (skipped, counts) = self.diagnostics.to_values();
        json!({
            "scope": "plugin",
            "plugin": self.name,
            "plugins": [self.name],
            "resources_imported": self.resources,
            "skipped": skipped,
            "resource_counts": counts,
        })
    }
}

impl Diagnostics {
    /// What a strict import that refuses prints with `--format json`.
    pub fn refusal(&self) -> Value {
        let (skipped, counts) = self.to_values();
        json!({
            "scope": "plugin",
            "imported": false,
            "error": "skipped_files",
            "skipped": skipped,
            "resource_counts": counts,
        })
    }
}

/// A workspace archive, read and checked.
struct Archive {
    manifest: Value,
    plugins: Vec<(String, ApPackageFiles)>,
    environments: Vec<EnvironmentDocument>,
    harnesses: Option<Vec<String>>,
    settings: Option<HarnesstapSettings>,
    active_profile: Option<Value>,
}

/// `DeckJsonEnvironment`.
#[derive(Debug, PartialEq)]
struct EnvironmentDocument {
    name: String,
    values: Vec<(String, String)>,
    /// `(key, provider, reference)`.
    secret_refs: Vec<(String, String, String)>,
}

/// `parseEnvironmentToml`.
fn parse_environment(raw: &str) -> R<EnvironmentDocument> {
    let document =
        config_edit_rs::parse_toml(raw).map_err(|e| format!("Invalid environment TOML: {e}"))?;
    let named = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_owned);
    let (name, entry, optional) = match document.get("environments") {
        Some(Value::Object(environments)) => {
            let name = named(document.get("name")).or_else(|| environments.keys().next().cloned());
            let entry = name
                .as_ref()
                .and_then(|name| environments.get(name)?.as_object());
            let entry =
                entry.ok_or("Environment import payload must include a named environment")?;
            (name, entry, true)
        }
        _ => (named(document.get("name")), &document, false),
    };
    let name = name
        .filter(|name| !name.is_empty() && !name.contains(char::is_control))
        .ok_or("Environment import payload must include a non-empty name")?;
    let values = match entry.get("values") {
        Some(Value::Object(values)) => values
            .iter()
            .map(|(key, value)| (key.clone(), emit_rs::js::to_string(value)))
            .collect(),
        _ if optional => Vec::new(),
        _ => return Err("Environment import payload must include values table".into()),
    };
    let mut secret_refs = Vec::new();
    if let Some(Value::Object(refs)) = entry.get("secret_refs") {
        for (key, secret) in refs {
            let field = |field: &str| named(secret.get(field));
            let (Some(provider), Some(reference)) = (field("provider"), field("ref")) else {
                return Err(format!(
                    "Environment {name}: the secret reference {key} needs a provider and a ref"
                ));
            };
            secret_refs.push((key.clone(), provider, reference));
        }
    }
    Ok(EnvironmentDocument {
        name,
        values,
        secret_refs,
    })
}

/// `selectionFromArchive`.
fn harnesses(raw: &Value) -> Vec<String> {
    let strings = |key: &str| -> Option<Vec<String>> {
        let items = raw.get(key)?.as_array()?;
        Some(
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect(),
        )
    };
    let mut all = strings("registered_harnesses").unwrap_or_else(|| {
        let main = raw.get("main_harness").and_then(Value::as_str);
        let main = main.map(str::to_owned).into_iter();
        main.chain(strings("alias_harnesses").unwrap_or_default())
            .collect()
    });
    all = models_rs::harness::normalize_registered_harnesses(&all);
    all
}

fn object(name: &str, value: Value) -> R<Option<Value>> {
    match value {
        Value::Null => Ok(None),
        Value::Object(_) => Ok(Some(value)),
        _ => Err(format!("{name} in the archive is not a JSON object")),
    }
}

fn parse_json(name: &str, bytes: &[u8]) -> R<Value> {
    serde_json::from_slice(bytes)
        .map_err(|e| format!("{name} in the archive is not valid JSON: {e}"))
}

fn check_version(manifest: &Value) -> R<()> {
    match manifest.get("version").unwrap_or(&Value::Null) {
        Value::Number(n) if n.as_f64() == Some(f64::from(MANIFEST_VERSION)) => Ok(()),
        Value::Number(n) if n.as_f64() == Some(1.0) => Err(
            "This archive uses manifest version 1, which stored plugins as TOML. \
             Version 1 archives were never released and are not supported."
                .into(),
        ),
        other => Err(format!("Unsupported migration manifest version: {other}")),
    }
}

impl Archive {
    /// The parts every archive has besides its plugins and environments.
    fn new(
        manifest: Value,
        harness: Value,
        config: Value,
        profile: Value,
        base: &TempDir,
    ) -> R<Archive> {
        check_version(&manifest)?;
        // Read as this machine's own settings are: unknown keys are dropped, bad values default.
        let settings = match object("config.json", config)? {
            Some(config) => {
                let folder = base.at("settings");
                replace_file(&posix_join(&[&folder, "config.json"]), &text(&config))?;
                Some(settings_rs::load_settings(&folder))
            }
            None => None,
        };
        Ok(Archive {
            manifest,
            plugins: Vec::new(),
            environments: Vec::new(),
            harnesses: object("harness.json", harness)?.as_ref().map(harnesses),
            settings,
            active_profile: object("active-profile.json", profile)?,
        })
    }

    fn read(path: &str, tmp: &str) -> R<Archive> {
        let base = TempDir::new(tmp)?;
        if is_json_state(path) {
            let bytes = fs::read(path).map_err(|e| node_error(&e, "open", path))?;
            let mut state: Value = serde_json::from_slice(&bytes)
                .map_err(|e| format!("{path} is not valid JSON: {e}"))?;
            if !state.get("manifest").is_some_and(Value::is_object) {
                return Err(format!("{path} is not a workspace export."));
            }
            let mut take = |key: &str| state.get_mut(key).map(Value::take).unwrap_or_default();
            let (manifest, harness) = (take("manifest"), take("harness"));
            let (config, profile) = (take("config"), take("active_profile"));
            let (plugins, environments) = (take("plugins"), take("environments"));
            let mut archive = Archive::new(manifest, harness, config, profile, &base)?;
            for (i, plugin) in plugins.as_array().into_iter().flatten().enumerate() {
                let label = format!("archive plugin {i}");
                let raw = emit_rs::json::stringify(plugin, "");
                let files = parse_ap_envelope(&raw, &label).map_err(|e| e.message())?;
                archive.plugins.push((label, files));
            }
            for environment in environments.as_array().into_iter().flatten() {
                let toml = environment.as_str().unwrap_or_default();
                archive.environments.push(parse_environment(toml)?);
            }
            return Ok(archive);
        }

        let work = base.at("w");
        fs::create_dir(&work).map_err(|e| node_error(&e, "mkdir", &work))?;
        // From standard input: GNU tar reads a name holding `:` as another machine's.
        let tar = |args: &[&str]| -> R<String> {
            let file = fs::File::open(path).map_err(|e| node_error(&e, "open", path))?;
            let mut command = Command::new("tar");
            command.env("LC_ALL", "C").args(args).stdin(file);
            tar_output(command.output())
        };
        // A link or a device never starts with `-` or `d`.
        if tar(&["-tvzf", "-"])?
            .lines()
            .any(|line| !line.is_empty() && !line.starts_with(['-', 'd']))
        {
            return Err(format!(
                "{path} holds something other than files and folders, such as a link. It was not imported."
            ));
        }
        for member in tar(&["-tzf", "-"])?.lines().filter(|l| !l.is_empty()) {
            if os_rs::is_absolute(member) || has_parent_traversal_segment(member) {
                return Err(format!("Path escapes the archive: {member}"));
            }
        }
        tar(&["-xzf", "-", "-C", &work])?;

        let read = |name: &str| -> R<Value> {
            let file = posix_join(&[&work, name]);
            match fs::read(&file) {
                Ok(bytes) => parse_json(name, &bytes),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(Value::Null),
                Err(e) => Err(node_error(&e, "open", name)),
            }
        };
        let manifest = read("manifest.json")?;
        if manifest.is_null() {
            return Err(format!(
                "{path} is not a workspace export: it has no manifest.json."
            ));
        }
        let mut archive = Archive::new(
            manifest,
            read("harness.json")?,
            read("config.json")?,
            read("active-profile.json")?,
            &base,
        )?;
        let list = |folder: &str| -> R<Vec<String>> {
            let folder = posix_join(&[&work, folder]);
            let entries = match fs::read_dir(&folder) {
                Ok(entries) => entries,
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
                Err(e) => return Err(node_error(&e, "scandir", &folder)),
            };
            let mut names = Vec::new();
            for entry in entries {
                let entry = entry.map_err(|e| node_error(&e, "scandir", &folder))?;
                names.push(entry.file_name().to_string_lossy().into_owned());
            }
            names.sort();
            Ok(names)
        };
        for entry in list("plugins")? {
            let folder = format!("{work}/plugins/{entry}");
            if !Path::new(&folder).is_dir() {
                if entry.to_lowercase().ends_with(".toml") {
                    return Err("This archive stores plugins as TOML, which is no longer supported. Re-export with a current CLI to produce Agent Plugins packages.".into());
                }
                continue;
            }
            if !Path::new(&folder).join("plugin.json").exists() {
                return Err(format!(
                    "Archive plugin directory {entry} is missing plugin.json"
                ));
            }
            let files = files_from_directory(&folder).and_then(|files| to_package_files(&files));
            archive
                .plugins
                .push((entry, files.map_err(|e| e.message())?));
        }
        for entry in list("environments")? {
            if entry.ends_with(".toml") {
                let file = format!("{work}/environments/{entry}");
                let toml = fs::read_to_string(&file).map_err(|e| format!("{entry}: {e}"))?;
                let parsed = parse_environment(&toml).map_err(|e| format!("{entry}: {e}"))?;
                archive.environments.push(parsed);
            }
        }
        Ok(archive)
    }

    /// The plugins the library already had, which are left as they are there.
    fn write(
        &self,
        ctx: &Ctx,
        harnesstap_dir: &str,
        created: &mut Vec<CreatedFiles>,
    ) -> R<Vec<String>> {
        let mut kept = Vec::new();
        for (name, files) in &self.plugins {
            let held = already_held(ctx, files).map_err(|e| format!("{name}: {}", e.message()))?;
            if let Some(held) = held {
                kept.push(held);
                continue;
            }
            let options = ImportApPackageOptions::default();
            let imported = import_ap_package_files(ctx, files, &options)
                .map_err(|e| format!("{name}: {}", e.message()))?;
            created.push(imported.created);
        }
        for environment in &self.environments {
            import_environment(ctx, environment)?;
        }
        if let Some(harnesses) = &self.harnesses {
            models_rs::harness::set_harness_preference(ctx, harnesses)?;
        }
        if let Some(settings) = &self.settings {
            settings_rs::save_settings(harnesstap_dir, settings)?;
        }
        if let Some(profile) = &self.active_profile {
            let path = posix_join(&[harnesstap_dir, "active-profile.json"]);
            replace_file(&path, &text(profile))?;
        }
        Ok(kept)
    }
}

/// `importEnvironmentToml`: a key that is a secret reference is never stored as text.
fn import_environment(ctx: &Ctx, document: &EnvironmentDocument) -> R<()> {
    let name = &document.name;
    let id = match env_model::get_environment_by_name(ctx, name)? {
        Some(existing) => existing.id,
        None => {
            let description = format!("imported environment {name}");
            env_model::create_environment(ctx, name, Some(&description))?.id
        }
    };
    for (key, value) in &document.values {
        if !document.secret_refs.iter().any(|(k, _, _)| k == key) {
            env_model::upsert_environment_env_var(ctx, &id, key, value)?;
        }
    }
    for (key, provider, reference) in &document.secret_refs {
        env_model::add_secret_ref_to_environment(ctx, &id, key, provider, reference)?;
    }
    Ok(())
}

/// What a workspace import took.
#[derive(Debug)]
pub struct ImportedWorkspace {
    pub manifest: Value,
    pub plugins: usize,
    /// `name@version` of those the library already had: its own were kept.
    pub kept: Vec<String>,
    pub environments: usize,
}

/// `importMigrationState`: all of the archive, or nothing.
pub fn import_workspace(
    ctx: &Ctx,
    harnesstap_dir: &str,
    tmp: &str,
    path: &str,
) -> R<ImportedWorkspace> {
    let archive = Archive::read(path, tmp)?;
    let kept: Vec<(String, Option<Vec<u8>>)> = ["config.json", "active-profile.json"]
        .iter()
        .map(|name| posix_join(&[harnesstap_dir, name]))
        .map(|path| match fs::read(&path) {
            Ok(bytes) => Ok((path, Some(bytes))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok((path, None)),
            Err(e) => Err(node_error(&e, "open", &path)),
        })
        .collect::<R<_>>()?;
    ctx.db.exec("SAVEPOINT ht_workspace_import")?;
    let mut created = Vec::new();
    let result = archive
        .write(ctx, harnesstap_dir, &mut created)
        .and_then(|left| {
            ctx.db.exec("RELEASE ht_workspace_import")?;
            Ok(left)
        });
    let left = match result {
        Ok(left) => left,
        Err(message) => {
            for files in created.into_iter().rev() {
                files.undo();
            }
            let _ = ctx.db.exec("ROLLBACK TO ht_workspace_import");
            let _ = ctx.db.exec("RELEASE ht_workspace_import");
            for (path, bytes) in kept {
                let _ = match bytes {
                    Some(bytes) if fs::read(&path).ok().as_ref() != Some(&bytes) => {
                        replace_file(&path, &bytes)
                    }
                    Some(_) => Ok(()),
                    None => {
                        let _ = fs::remove_file(&path);
                        Ok(())
                    }
                };
            }
            return Err(message);
        }
    };
    Ok(ImportedWorkspace {
        manifest: archive.manifest,
        plugins: archive.plugins.len() - left.len(),
        kept: left,
        environments: archive.environments.len(),
    })
}

impl ImportedWorkspace {
    /// `WorkspaceImportResult`.
    pub fn to_value(&self) -> Value {
        json!({
            "scope": "workspace",
            "manifest": self.manifest,
            "plugins_imported": self.plugins,
            "plugins_kept": self.kept,
            "environments_imported": self.environments,
        })
    }
}
