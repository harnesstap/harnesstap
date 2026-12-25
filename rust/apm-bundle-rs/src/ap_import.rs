//! `importApPackageFiles` (`agent-plugins/import.ts`), with `installAgentPluginPackage`
//! (`install-root.ts`) and `replaceOpaqueFiles` (`opaque.ts`): a package and the packages
//! embedded in it, written to the library and to `cache/agent-plugins/<name>/<version>`.
//!
//! The original commits each statement and file as it goes, so a late failure leaves half an
//! import. Here the rows are written in one savepoint and the files last, just before it is
//! released: a failure undoes both and is [`BundleError::Held`], so the original runs on the
//! same state and leaves what it leaves. Only a failure before its first write (a package it
//! refuses, a link that would be a cycle, a name and version already in the library) is
//! answered, with its message. A hold can leave content-addressed blobs in `blobs/`, which the
//! original writes again.
//!
//! Held before any write: an owned install file the original would back up, then replace or
//! remove.
//!
//! Refused before any write, where the original goes on (ADR-021):
//! - an embedded package that is refused, or embedded more than [`MAX_DEPTH`] deep;
//! - a symlink or a file in the place of a folder under the install root, and a dangling
//!   symlink: the original writes through those links, out of the install root;
//! - what is held above or fails later, once a package of the import has lost an MCP server to
//!   the checks of [`crate::ap_package`]: the original would import that server.
//!
//! The install warnings are dropped, as the original drops them, and so is the `--verbose`
//! line about `$schema`: a caller holds on `--verbose`, or prints `schema_notice` itself.

use crate::ap_package::{
    HT_EXTENSION_NAMESPACE, ParsedApPackage, REFUSED, parse_ap_package_files, sorted,
};
use crate::{
    ApEncoding, ApPackageFile, ApPackageFiles, BundleError, R, js_key_order, js_set, sha256_hex,
    utf16_cmp,
};
use db_rs::paths::{harnesstap_dir, posix_join};
use fs_layer_rs::js_bytes::from_base64;
use models_rs::Ctx;
use models_rs::environment::get_environment_by_name;
use models_rs::resource::create_resource;
use plugin_model_rs::dependency::{AddDependencyOptions, add_dependency, parse_dependency_ref};
use plugin_model_rs::extends::{assert_no_extends_cycle, write_plugin_excludes};
use plugin_model_rs::upstream::set_plugin_upstream;
use plugin_model_rs::{
    CreatePluginInput, Plugin, SpecMetadata, add_resource_to_plugin, create_plugin, list_plugins,
    set_plugin_resource_harness_scope, set_plugin_spec_metadata,
};
use serde_json::{Value, json};
use std::io::{ErrorKind, Write};
use std::path::Path;

/// `ImportApPackageOptions`.
#[derive(Clone, Copy, Debug, Default)]
pub struct ImportApPackageOptions<'a> {
    /// Refuses a package with a part that would be left out, here or in an embedded one.
    pub whole: bool,
    /// `as`: the local plugin name, instead of the package's source name.
    pub rename: Option<&'a str>,
    /// `authored` by default; the catalog installer passes `catalog`.
    pub origin: Option<&'a str>,
    /// `installPackage: false`: no copy in the install cache.
    pub skip_install: bool,
}

/// What [`import_ap_package_files`] did.
#[derive(Debug)]
pub struct ImportedPackage {
    pub plugin: Plugin,
    /// For a caller that rolls its own transaction back after the import.
    pub created: CreatedFiles,
}

/// The install files and folders an import created.
#[derive(Debug, Default)]
pub struct CreatedFiles {
    files: Vec<String>,
    folders: Vec<String>,
}

impl CreatedFiles {
    /// Removes the files, then the folders that are empty.
    pub fn undo(self) {
        for file in self.files {
            let _ = std::fs::remove_file(file);
        }
        for folder in self.folders.iter().rev() {
            let _ = std::fs::remove_dir(folder);
        }
    }

    /// `writeOwnedFile` for a path that does not exist yet.
    fn write(&mut self, file: &NewFile) -> std::io::Result<()> {
        let parent = Path::new(&file.path).parent().unwrap_or(Path::new("."));
        let mut missing: Vec<String> = parent
            .ancestors()
            .take_while(|folder| !folder.exists())
            .map(|folder| folder.to_string_lossy().into_owned())
            .filter(|folder| !folder.is_empty())
            .collect();
        missing.reverse();
        self.folders.extend(missing);
        std::fs::create_dir_all(parent)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(if file.executable { 0o755 } else { 0o644 });
        }
        let mut handle = options.open(&file.path)?;
        self.files.push(file.path.clone());
        handle.write_all(&file.bytes)?;
        #[cfg(unix)]
        if file.executable {
            use std::os::unix::fs::PermissionsExt;
            handle.set_permissions(std::fs::Permissions::from_mode(0o755))?;
        }
        Ok(())
    }
}

struct NewFile {
    path: String,
    bytes: Vec<u8>,
    #[cfg_attr(not(unix), allow(dead_code))]
    executable: bool,
}

/// What `installAgentPluginPackage` would do to one install root.
#[derive(Default)]
struct InstallPlan {
    files: Vec<NewFile>,
    /// `(relative path, content hash)` rows for `files`.
    rows: Vec<(String, String)>,
    /// Rows of files the package no longer has and that are gone.
    stale_rows: Vec<String>,
}

/// How deep packages may embed packages.
const MAX_DEPTH: usize = 8;

/// A package to import, read and checked, with the packages embedded in it.
struct Package {
    name: String,
    files: ApPackageFiles,
    parsed: ParsedApPackage,
    install: InstallPlan,
    /// By folder name under `com.harnesstap/embedded/`.
    embedded: Vec<(String, Package)>,
}

impl Package {
    /// The original would import an MCP server this port skipped, here or in an embedded package.
    fn stricter(&self) -> bool {
        self.parsed.stricter || self.embedded.iter().any(|(_, child)| child.stricter())
    }

    /// Refuses a link in the way of any install of this import. Before [`Self::plan_installs`],
    /// so a hold there cannot hide one from the caller.
    fn check_links(&self, ctx: &Ctx) -> R<()> {
        for (_, child) in &self.embedded {
            child.check_links(ctx)?;
        }
        let (name, version) = (&self.name, &self.parsed.version);
        let root = plugin_install_root_path(ctx, name, version);
        if !std::fs::symlink_metadata(&root).is_ok_and(|meta| meta.is_dir()) {
            return on_disk(&root).map(|_| ());
        }
        let owned = install_rows(ctx, name, version).map_err(held)?;
        let owned = owned.iter().map(|(path, _)| path);
        self.files
            .iter()
            .map(|(path, _)| path)
            .chain(owned)
            .filter(|path| is_contained(path))
            .try_for_each(|path| in_install_root(&root, path).map(|_| ()))
    }

    /// Plans the install of this package, after those of the packages embedded in it.
    fn plan_installs(&mut self, ctx: &Ctx) -> R<()> {
        for (_, child) in &mut self.embedded {
            child.plan_installs(ctx)?;
        }
        self.install = plan_install(ctx, &self.name, &self.parsed.version, &self.files)?;
        Ok(())
    }
}

fn held(message: impl Into<String>) -> BundleError {
    BundleError::Held(message.into())
}

fn refused(reason: impl std::fmt::Display) -> BundleError {
    BundleError::Error(format!("{REFUSED}{reason}"))
}

// --- install-root.ts ---

/// `pathSegment`.
fn path_segment(value: &str) -> String {
    let safe = |s: &str| {
        s.len() <= 128
            && s.starts_with(|c: char| c.is_ascii_alphanumeric())
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    let trimmed = emit_rs::js::trim(value);
    if safe(trimmed) {
        return trimmed.to_owned();
    }
    // One `_` per UTF-16 unit: the original's regex has no `u` flag.
    let replaced: String = trimmed
        .encode_utf16()
        .map(|unit| match char::from_u32(u32::from(unit)) {
            Some(c) if c.is_ascii_alphanumeric() || "._-".contains(c) => c,
            _ => '_',
        })
        .collect();
    let mut replaced = replaced.trim_start_matches('_').to_owned();
    if !replaced.starts_with(|c: char| c.is_ascii_alphanumeric()) {
        replaced.insert(0, 'p');
    }
    replaced.truncate(128);
    replaced
}

/// `pluginInstallRootPath`.
pub fn plugin_install_root_path(ctx: &Ctx, name: &str, version: &str) -> String {
    posix_join(&[
        &harnesstap_dir(ctx.env),
        "cache",
        "agent-plugins",
        &path_segment(name),
        &path_segment(version),
    ])
}

/// `containedDest(root, path) !== undefined`.
fn is_contained(path: &str) -> bool {
    !(path.contains('\0')
        || path.starts_with("..")
        || path.split('/').any(|part| matches!(part, "" | "." | ".."))
        || cfg!(windows) && path.contains('\\'))
}

enum OnDisk {
    Missing,
    File,
    Other,
}

/// What is at `path`, refusing a symlink whose target is missing.
fn on_disk(path: &str) -> R<OnDisk> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(OnDisk::File),
        Ok(meta) if meta.is_symlink() && std::fs::metadata(path).is_err() => {
            Err(refused(format!("{path} is a symlink to nothing")))
        }
        Ok(_) => Ok(OnDisk::Other),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(OnDisk::Missing),
        Err(e) => Err(held(format!("{path}: {e}"))),
    }
}

/// What is at `relative` under `root`, refusing where a folder on the way is something else.
fn in_install_root(root: &str, relative: &str) -> R<OnDisk> {
    for (at, _) in relative.match_indices('/') {
        let folder = format!("{root}/{}", &relative[..at]);
        match std::fs::symlink_metadata(&folder) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(refused(format!("{folder} is not a folder"))),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(OnDisk::Missing),
            Err(e) => return Err(held(format!("{folder}: {e}"))),
        }
    }
    on_disk(&format!("{root}/{relative}"))
}

fn hash_bytes(bytes: &[u8]) -> String {
    format!("sha256:{}", sha256_hex(bytes))
}

fn hash_on_disk(path: &str) -> R<String> {
    std::fs::read(path)
        .map(|bytes| hash_bytes(&bytes))
        .map_err(|e| held(format!("{path}: {e}")))
}

/// `listInstallRows`.
fn install_rows(ctx: &Ctx, name: &str, version: &str) -> Result<Vec<(String, String)>, String> {
    let mut statement = ctx
        .db
        .conn
        .prepare(
            "SELECT relative_path, content_hash FROM plugin_install_files WHERE plugin_name = ? AND plugin_version = ? ORDER BY relative_path",
        )
        .map_err(|e| e.to_string())?;
    statement
        .query_map([name, version], |row| Ok((row.get(0)?, row.get(1)?)))
        .and_then(Iterator::collect)
        .map_err(|e| e.to_string())
}

/// Whether the plugin `name` was installed from a package with these files and no other.
pub fn installed_from(
    ctx: &Ctx,
    name: &str,
    version: &str,
    files: &ApPackageFiles,
) -> Result<bool, String> {
    let mut packed: Vec<(String, String)> = files
        .iter()
        .map(|(path, entry)| (path.clone(), hash_bytes(&entry_bytes(entry))))
        .collect();
    packed.sort();
    let mut held = install_rows(ctx, name, version)?;
    held.sort();
    Ok(held == packed)
}

fn entry_bytes(entry: &ApPackageFile) -> Vec<u8> {
    match entry.encoding {
        ApEncoding::Base64 => from_base64(&entry.content),
        ApEncoding::Utf8 => entry.content.as_bytes().to_vec(),
    }
}

/// `installAgentPluginPackage`, decided without writing.
fn plan_install(ctx: &Ctx, name: &str, version: &str, files: &ApPackageFiles) -> R<InstallPlan> {
    let mut plan = InstallPlan::default();
    let root = plugin_install_root_path(ctx, name, version);
    let root_is_folder = std::fs::symlink_metadata(&root).is_ok_and(|meta| meta.is_dir());
    if !root_is_folder && !matches!(on_disk(&root)?, OnDisk::Missing) {
        return Ok(plan);
    }
    let owned = install_rows(ctx, name, version).map_err(held)?;
    for (relative, entry) in sorted(files) {
        if !is_contained(relative) {
            continue;
        }
        let bytes = entry_bytes(entry);
        let path = format!("{root}/{relative}");
        let hash = hash_bytes(&bytes);
        match in_install_root(&root, relative)? {
            OnDisk::Missing => {
                plan.rows.push((relative.to_owned(), hash));
                plan.files.push(NewFile {
                    path,
                    bytes,
                    executable: relative.starts_with("bin/"),
                });
            }
            OnDisk::Other => {}
            OnDisk::File => {
                // A file with no row, or changed since, is the user's: left in place.
                let disk = hash_on_disk(&path)?;
                if disk != hash && owned.iter().any(|(p, h)| p == relative && *h == disk) {
                    return Err(held(format!("{path} would be replaced")));
                }
            }
        }
    }
    for (relative, hash) in owned {
        if files.iter().any(|(path, _)| *path == relative) && is_contained(&relative) {
            continue;
        }
        if !is_contained(&relative) {
            plan.stale_rows.push(relative);
            continue;
        }
        match in_install_root(&root, &relative)? {
            OnDisk::Missing => plan.stale_rows.push(relative),
            OnDisk::Other => {}
            OnDisk::File => {
                if hash_on_disk(&format!("{root}/{relative}"))? == hash {
                    return Err(held(format!("{root}/{relative} would be removed")));
                }
            }
        }
    }
    Ok(plan)
}

// --- import.ts ---

/// `collectEmbeddedPackageNames` and `extractEmbeddedFiles`.
fn embedded_packages(files: &ApPackageFiles) -> R<Vec<(String, ApPackageFiles)>> {
    let prefix = format!("{HT_EXTENSION_NAMESPACE}/embedded/");
    let mut packages: Vec<(String, Vec<(String, ApPackageFile)>)> = Vec::new();
    for (path, entry) in sorted(files) {
        let Some(rest) = path.strip_prefix(&prefix) else {
            continue;
        };
        let (name, inner) = match rest.split_once('/') {
            Some((name, inner)) => (name, Some(inner)),
            None => (rest, None),
        };
        if name.is_empty() {
            continue;
        }
        let at = match packages.iter().position(|(n, _)| n == name) {
            Some(at) => at,
            None => {
                packages.push((name.to_owned(), Vec::new()));
                packages.len() - 1
            }
        };
        if let Some(inner) = inner {
            js_set(&mut packages[at].1, inner, entry.clone())?;
        }
    }
    packages.sort_by(|a, b| utf16_cmp(&a.0, &b.0));
    Ok(packages
        .into_iter()
        .map(|(name, files)| (name, js_key_order(files)))
        .collect())
}

/// Reads a package and those embedded in it.
fn read_package(files: &ApPackageFiles, rename: Option<&str>, depth: usize) -> R<Package> {
    if depth > MAX_DEPTH {
        return Err(refused(format!(
            "packages are embedded more than {MAX_DEPTH} deep"
        )));
    }
    let parsed = parse_ap_package_files(files)?;
    let mut embedded = Vec::new();
    for (name, files) in embedded_packages(files)? {
        let package = read_package(&files, None, depth + 1).map_err(|e| {
            let reason = e.message();
            let reason = reason.strip_prefix(REFUSED).unwrap_or(&reason);
            refused(format!("embedded package {name}: {reason}"))
        })?;
        embedded.push((name, package));
    }
    Ok(Package {
        name: rename.unwrap_or(&parsed.source_name).to_owned(),
        files: files.clone(),
        parsed,
        install: InstallPlan::default(),
        embedded,
    })
}

/// `createPlugin`, after the cycle check: what can fail before the original's first write.
fn create(ctx: &Ctx, package: &Package, origin: &str) -> R<Plugin> {
    let parsed = &package.parsed;
    let mut tags = parsed.keywords.clone();
    if parsed.profile && !tags.iter().any(|t| t == "profile") {
        tags.push("profile".into());
    }
    let default_environment_id = match &parsed.default_environment {
        Some(name) => get_environment_by_name(ctx, name)
            .map_err(held)?
            .map(|environment| environment.id),
        None => None,
    };
    if let Some(upstream) = &parsed.upstream {
        // `{ id: "", name }`: the check reads nothing else.
        let target: Plugin = serde_json::from_value(json!({
            "id": "", "name": package.name, "version": "", "org_slug": "", "catalog_slug": "",
            "origin": "", "description": "", "tags": [], "dirty": false,
            "created_at": "", "updated_at": "",
        }))
        .map_err(|e| held(e.to_string()))?;
        assert_no_extends_cycle(ctx, &target, upstream, None).map_err(|e| {
            if e.contains(" cannot extend ") {
                BundleError::Error(e)
            } else {
                held(e)
            }
        })?;
    }
    create_plugin(
        ctx,
        &CreatePluginInput {
            name: package.name.clone(),
            version: Some(parsed.version.clone()),
            description: Some(parsed.description.clone()),
            tags: Some(tags),
            claude: parsed.claude.clone(),
            needs: Some(parsed.needs.clone()),
            origin: Some(origin.to_owned()),
            default_environment_id,
            ..CreatePluginInput::default()
        },
    )
    .map_err(|e| {
        if e.starts_with("UNIQUE constraint failed") {
            BundleError::Error(e)
        } else {
            held(e)
        }
    })
}

/// The rows of a package whose plugin row exists, and those of the packages embedded in it.
fn fill(
    ctx: &Ctx,
    plugin: &Plugin,
    package: &Package,
    origin: &str,
    nested: bool,
) -> Result<(), String> {
    let parsed = &package.parsed;
    let non_empty = |text: &Option<String>| text.clone().filter(|t| !t.is_empty());
    let metadata = SpecMetadata {
        author: parsed.author.clone(),
        homepage: non_empty(&parsed.homepage),
        repository: non_empty(&parsed.repository),
        license: non_empty(&parsed.license),
        opaque_extensions: Some(parsed.opaque_extensions.clone()).filter(|e| !e.is_empty()),
    };
    if metadata.author.is_some()
        || metadata.homepage.is_some()
        || metadata.repository.is_some()
        || metadata.license.is_some()
        || metadata.opaque_extensions.is_some()
    {
        set_plugin_spec_metadata(ctx, &plugin.id, &metadata)?;
    }
    // The plugin is new: `replaceOpaqueFiles` has nothing to delete.
    for (path, entry) in sorted(&parsed.opaque_files) {
        ctx.db.run(
            "INSERT INTO plugin_opaque_files (plugin_id, relative_path, encoding, content) VALUES (?, ?, ?, ?)",
            [&plugin.id, path, entry.encoding.as_str(), &entry.content],
        )?;
    }
    if let Some(upstream) = &parsed.upstream {
        set_plugin_upstream(ctx, &plugin.id, upstream, "")?;
        if !parsed.exclude.is_empty() && !nested {
            write_plugin_excludes(ctx, &plugin.id, &parsed.exclude)?;
        }
    }
    for (path, hash) in &package.install.rows {
        ctx.db.run(
            "INSERT INTO plugin_install_files (plugin_name, plugin_version, relative_path, content_hash) VALUES (?, ?, ?, ?) ON CONFLICT (plugin_name, plugin_version, relative_path) DO UPDATE SET content_hash = excluded.content_hash",
            [&plugin.name, &plugin.version, path, hash],
        )?;
    }
    for path in &package.install.stale_rows {
        ctx.db.run(
            "DELETE FROM plugin_install_files WHERE plugin_name = ? AND plugin_version = ? AND relative_path = ?",
            [&plugin.name, &plugin.version, path],
        )?;
    }
    for input in &parsed.resources {
        let resource = create_resource(ctx, input)?;
        add_resource_to_plugin(ctx, &plugin.id, &resource.id, None)?;
        let key = format!("{}:{}", resource.resource_type, resource.name);
        if let Some(harnesses) = parsed.harness_scopes.get(&key) {
            let scope = json!({ "kind": "subset", "harnesses": harnesses });
            set_plugin_resource_harness_scope(ctx, &plugin.id, &resource.id, &scope)?;
        }
    }
    for (_, child) in &package.embedded {
        let row = create(ctx, child, origin).map_err(|e| e.message())?;
        fill(ctx, &row, child, origin, true)?;
    }
    for dependency in &parsed.dependencies {
        let bare = parse_dependency_ref(&dependency.name).name;
        let options = AddDependencyOptions {
            version_constraint: Some(&dependency.constraint),
            embed_on_export: package
                .embedded
                .iter()
                .any(|(name, _)| *name == dependency.name || *name == bare),
            mark_dirty: Some(false),
        };
        add_dependency(ctx, &plugin.id, &dependency.name, &options)?;
    }
    if !parsed.version_overrides.is_empty() || !parsed.resource_overrides.is_empty() {
        // `setPluginVersionOverride` and `setPluginResourceOverride`, one write for all.
        let overrides: Value = json!({
            "versions": parsed.version_overrides, "resources": parsed.resource_overrides,
        });
        ctx.db.run(
            "UPDATE plugins SET overrides = ?, updated_at = ? WHERE id = ?",
            [
                &emit_rs::json::stringify(&overrides, ""),
                &ctx.clock.now_iso(),
                &plugin.id,
            ],
        )?;
    }
    Ok(())
}

fn write_installs(package: &Package, created: &mut CreatedFiles) -> Result<(), String> {
    for file in &package.install.files {
        created
            .write(file)
            .map_err(|e| format!("{}: {e}", file.path))?;
    }
    package
        .embedded
        .iter()
        .try_for_each(|(_, child)| write_installs(child, created))
}

/// `importApPackageFiles(files, options)`. Works inside a caller's transaction too; a caller
/// that rolls it back after an `Ok` also calls [`CreatedFiles::undo`].
pub fn import_ap_package_files(
    ctx: &Ctx,
    files: &ApPackageFiles,
    options: &ImportApPackageOptions,
) -> R<ImportedPackage> {
    // Nothing is checked yet where reading fails: never a hold.
    let mut package = read_package(files, options.rename, 0).map_err(|e| match e {
        BundleError::Held(reason) => refused(reason),
        e => e,
    })?;
    let stricter = package.stricter();
    if stricter && options.whole {
        return Err(refused(
            "it holds a part HarnessTap does not import".to_owned(),
        ));
    }
    write_package(ctx, &mut package, options).map_err(|e| match e {
        BundleError::Held(reason) if stricter => refused(reason),
        e => e,
    })
}

/// `name@version` when the library already holds the plugin these files would be imported as.
pub fn already_held(ctx: &Ctx, files: &ApPackageFiles) -> R<Option<String>> {
    let package = read_package(files, None, 0)?;
    let (name, version) = (&package.name, &package.parsed.version);
    let found = list_plugins(ctx).map_err(held)?.into_iter().any(|p| {
        p.name == *name
            && p.version == *version
            && p.org_slug.is_empty()
            && p.catalog_slug.is_empty()
    });
    Ok(found.then(|| format!("{name}@{version}")))
}

/// The import of a package that is read. A failure leaves the library and the files as they were.
fn write_package(
    ctx: &Ctx,
    package: &mut Package,
    options: &ImportApPackageOptions,
) -> R<ImportedPackage> {
    if !options.skip_install {
        package.check_links(ctx)?;
        package.plan_installs(ctx)?;
    }
    let package = &*package;
    let origin = options.origin.unwrap_or("authored");
    let mut created = CreatedFiles::default();
    ctx.db.exec("SAVEPOINT ht_package_import").map_err(held)?;
    let result = create(ctx, package, origin).and_then(|plugin| {
        fill(ctx, &plugin, package, origin, false)
            .and_then(|()| write_installs(package, &mut created))
            .and_then(|()| ctx.db.exec("RELEASE ht_package_import"))
            .map_err(held)?;
        Ok(plugin)
    });
    match result {
        Ok(plugin) => Ok(ImportedPackage { plugin, created }),
        Err(e) => {
            created.undo();
            let _ = ctx.db.exec("ROLLBACK TO ht_package_import");
            let _ = ctx.db.exec("RELEASE ht_package_import");
            Err(e)
        }
    }
}
