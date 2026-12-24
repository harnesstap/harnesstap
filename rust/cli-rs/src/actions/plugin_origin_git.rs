//! The marketplace and git origins of `plugin check` and `plugin update`: `fetchMarketplaceOrigin`
//! and `fetchGitOrigin` (`src/services/plugin-origin-fetch.ts`), `scanOriginTree`, and
//! `applyCheckedPluginOrigin` for a checkout (`src/services/plugin-origin-apply.ts`).
//!
//! A repository is untrusted: a name that becomes a folder has to be one, a plugin folder has to
//! be inside the checkout, a plugin that links out of its folder is refused (ADR-028), and what
//! cannot be read is an error of its row. Nothing here is handed back.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use apm_bundle_rs::ap_package::parse_ap_package_files;
use db_rs::paths::posix_join;
use host_plugins_rs::install_root::is_plugin_install_root;
use models_rs::SystemClock;
use models_rs::resource::UpsertResourceInput;
use models_rs::services::resource_hash::hash_resource_body;
use plugin_model_rs::dependency::parse_dependency_ref;
use plugin_model_rs::git_constraint::parse_git_dependency_constraint;
use plugin_model_rs::origin_check::{OriginUpdateRow, apply_origin, update_row};
use plugin_model_rs::origin_locator::{OriginLocator, format_origin_locator};
use plugin_model_rs::{Plugin, StampOrigin, get_plugin_resources};
use serde_json::Value;
use serializers_rs::installed_packages::marketplace_plugin_directory;
use serializers_rs::plugin_source::{is_refused, path_outside, scan_plugin_source, take_refusal};
use serializers_rs::scan_persist::scanned_resources;

use super::Ctx;
use super::add::real_within;
use super::clone::{github_token, stage_pinned};
use super::marketplace::{known, stored_catalog};
use super::marketplace_refresh::{folder_name, prepare};

/// Where a manifest that lists plugins can be, in the original's order.
const MANIFESTS: [&str; 5] = [
    ".claude-plugin/marketplace.json",
    ".cursor-plugin/marketplace.json",
    ".github/plugin/marketplace.json",
    ".agents/plugins/marketplace.json",
    "marketplace.json",
];

const UNREADABLE: &str = "The plugin source has content that cannot be read.";

/// A checkout in the cache.
#[derive(Clone)]
pub(super) struct Fetched {
    root: String,
    pub(super) sha: String,
}

/// The remotes of one run: each is fetched once.
pub(super) struct Remotes<'a> {
    ctx: &'a Ctx<'a>,
    dir: String,
    token: Option<Option<String>>,
    done: HashMap<String, Result<Fetched, String>>,
    /// Which pin the folder of a git url holds.
    placed: HashMap<String, String>,
}

impl<'a> Remotes<'a> {
    pub(super) fn new(ctx: &'a Ctx<'a>) -> Self {
        Remotes {
            ctx,
            dir: db_rs::paths::harnesstap_dir(ctx),
            token: None,
            done: HashMap::new(),
            placed: HashMap::new(),
        }
    }

    fn token(&mut self) -> Option<String> {
        let ctx = self.ctx;
        self.token
            .get_or_insert_with(|| github_token(ctx).flatten())
            .clone()
    }

    /// The checkout of `locator`. `force`: a marketplace is fetched even when its cached copy is
    /// recent.
    pub(super) fn fetch(
        &mut self,
        locator: &OriginLocator,
        force: bool,
    ) -> Result<Fetched, String> {
        let key = match locator {
            OriginLocator::Marketplace { reference } => {
                format!("marketplace {}", parse_dependency_ref(reference).namespace)
            }
            _ => format!("git {}", format_origin_locator(locator)),
        };
        // Two pins of one url share a folder.
        let url = match locator {
            OriginLocator::Git { url, .. } => url.clone(),
            _ => key.clone(),
        };
        if let Some(done) = self.done.get(&key)
            && (done.is_err() || self.placed.get(&url) == Some(&key))
        {
            return done.clone();
        }
        let fetched = match locator {
            OriginLocator::Marketplace { reference } => {
                self.marketplace(&parse_dependency_ref(reference).namespace, force)
            }
            OriginLocator::Git { url, git_ref } => self.git(url, git_ref.as_deref()),
            OriginLocator::Catalog { .. } => Err("The origin is in a catalog".to_owned()),
        };
        if fetched.is_ok() {
            self.placed.insert(url, key.clone());
        }
        self.done.insert(key, fetched.clone());
        fetched
    }

    fn marketplace(&mut self, name: &str, force: bool) -> Result<Fetched, String> {
        let entry = known(self.ctx, name).ok_or(format!("Marketplace not found: {name}"))?;
        let staging = [".incoming", ".previous"];
        if !folder_name(name) || staging.iter().any(|end| name.ends_with(end)) {
            return Err("The marketplace name is not a folder name.".to_owned());
        }
        let root = posix_join(&[&self.dir, "cache", "marketplaces", name]);
        if !force
            && self.recent(&posix_join(&[&root, "catalog.json"]))
            && let Some(Some(stored)) = stored_catalog(&self.dir, name)
            && let Some(sha) = stored.get("sha").and_then(Value::as_str)
            && !sha.is_empty()
        {
            let sha = sha.to_owned();
            return Ok(Fetched { root, sha });
        }
        let token = self.token();
        let prepared = prepare(self.ctx, &self.dir, &entry, token.as_deref())
            .ok_or("The folder of the checkout cannot be made.")?;
        if let Some(failure) = &prepared.failure {
            prepared.discard();
            return Err(failure.clone());
        }
        let sha = prepared.sha().unwrap_or_default().to_owned();
        if prepared.commit().is_none() {
            prepared.discard();
            return Err("The cached copy of the marketplace cannot be replaced.".to_owned());
        }
        Ok(Fetched { root, sha })
    }

    /// Whether a marketplace's catalog is younger than the settings' limit.
    fn recent(&self, catalog: &str) -> bool {
        let minutes = settings_rs::load_settings(&self.dir).marketplace_refresh_max_age_minutes;
        let limit = settings_rs::marketplace_refresh_max_age_ms(minutes) / 1000.0;
        let written = fs::metadata(catalog).and_then(|m| m.modified());
        written.is_ok_and(|at| {
            let age = SystemTime::now().duration_since(at);
            age.unwrap_or(Duration::ZERO).as_secs_f64() < limit
        })
    }

    fn git(&mut self, url: &str, reference: Option<&str>) -> Result<Fetched, String> {
        let pin = parse_git_dependency_constraint(reference)?;
        let folder = apm_bundle_rs::sha256_hex(url.as_bytes());
        let root = posix_join(&[&self.dir, "cache", "git-origins", &folder]);
        let token = self.token();
        let staged = stage_pinned(self.ctx, url, &root, token.as_deref(), &pin)?;
        if staged.swap().is_none() {
            staged.discard();
            return Err("The cached copy of the repository cannot be replaced.".to_owned());
        }
        let sha = staged.sha.clone();
        Ok(Fetched { root, sha })
    }

    /// `applyCheckedPluginOrigin` for a checkout: the plugin is read and checked whole, then
    /// stored.
    pub(super) fn apply(
        &mut self,
        mctx: &models_rs::Ctx,
        plugin: &Plugin,
        locator: &OriginLocator,
    ) -> Result<OriginUpdateRow, String> {
        let fetched = self.fetch(locator, false)?;
        let marketplace = match locator {
            OriginLocator::Marketplace { reference } => Some(parse_dependency_ref(reference)),
            _ => None,
        };
        let root = &fetched.root;
        let found = if marketplace.is_none() && install_root(root) {
            Some(root.clone())
        } else {
            let listed = marketplace.as_ref().map(|m| m.name.as_str());
            let mut names = listed.into_iter().chain([plugin.name.as_str()]);
            names
                .find_map(|name| plugin_folder(root, name))
                .filter(|found| marketplace.is_some() || install_root(found))
        };
        let Some(found) = found else {
            let kind = marketplace.as_ref().map_or("git", |_| "marketplace");
            return Err(format!(
                "Could not resolve {kind} plugin directory for {}",
                plugin.name
            ));
        };
        let source = scan(&found, &plugin.name)?.ok_or("No plugin source found in the checkout")?;
        let version = plugin_semver_rs::port::semver_safe_plugin_version(
            source.version,
            Some(fetched.sha.clone()),
        )?;
        let stamp = StampOrigin {
            locator: format_origin_locator(locator),
            fingerprint: Some(fetched.sha),
            fingerprint_kind: Some("git_sha".to_owned()),
        };
        let after = apply_origin(mctx, plugin, &stamp, &version, &source.resources)?;
        let mut message = source.left_out;
        if let Some(marketplace) = marketplace
            && let Err(error) = refresh_host_copy(&self.dir, &marketplace, &found, &version)
        {
            let error = format!("The cached copy of the package was not refreshed: {error}");
            message = Some(message.map_or(error.clone(), |m| format!("{m}; {error}")));
        }
        Ok(update_row(&after, "updated", message))
    }
}

fn install_root(path: &str) -> bool {
    is_plugin_install_root(path) == Ok(true)
}

/// `resolveMarketplacePluginDirectory`, inside the checkout.
fn plugin_folder(root: &str, name: &str) -> Option<String> {
    if !name.split('/').all(folder_name) {
        return None;
    }
    let found = marketplace_plugin_directory(root, name).ok()??;
    let real = real_within(&found, &fs::canonicalize(root).ok()?)?;
    real.to_str().map(str::to_owned)
}

/// What a scan found of one plugin.
struct Source {
    version: Option<String>,
    resources: Vec<UpsertResourceInput>,
    /// The servers of an Agent Plugins package the checks refuse (ADR-021).
    left_out: Option<String>,
}

/// The plugin called `name` in the source at `path`, else its first one. `Err` when the source
/// leads out of its folder or cannot be read.
fn scan(path: &str, name: &str) -> Result<Option<Source>, String> {
    if let Some(outside) = path_outside(path) {
        return Err(format!(
            "Refusing to read a plugin source that leads outside its folder: {outside}"
        ));
    }
    let scans = match scan_plugin_source(path, &SystemClock) {
        Ok(scans) => scans,
        Err(error) => {
            // Told in this row, not at the end of the run.
            take_refusal();
            if !is_refused(&error)
                && let Some(package) = agent_plugin(path)
            {
                return package.map(Some);
            }
            return Err(match error.strip_prefix("Error: ") {
                Some(message) => message.to_owned(),
                None => UNREADABLE.to_owned(),
            });
        }
    };
    let named = |scan: &&Value| scan.get("plugin_name").and_then(Value::as_str) == Some(name);
    let Some(scan) = scans.iter().find(named).or(scans.first()) else {
        return Ok(None);
    };
    let version = scan.get("plugin_version").and_then(Value::as_str);
    Ok(Some(Source {
        version: version.map(str::to_owned),
        resources: scanned_resources(scan).map_err(|_| UNREADABLE)?,
        left_out: None,
    }))
}

/// An Agent Plugins package, which the scan does not read. `None` when `path` is not one.
fn agent_plugin(path: &str) -> Option<Result<Source, String>> {
    let manifest = fs::read_to_string(posix_join(&[path, "plugin.json"])).ok()?;
    let manifest: Value = serde_json::from_str(&manifest).ok()?;
    let schema = manifest.get("$schema").and_then(Value::as_str);
    if schema != Some(host_plugins_rs::schema_registry::AP_SCHEMA_URL) {
        return None;
    }
    let parsed = apm_bundle_rs::read_contained_package_files(path)
        .and_then(|files| parse_ap_package_files(&files))
        .map_err(|e| e.message());
    Some(parsed.map(|parsed| {
        let skipped = parsed.load_report.skipped.iter();
        let skipped = skipped.map(|s| format!("{} skipped: {}", s.name, s.reason));
        let left_out: Vec<String> = skipped.filter(|_| parsed.stricter).collect();
        Source {
            version: Some(parsed.version),
            resources: parsed.resources,
            left_out: (!left_out.is_empty()).then(|| left_out.join("; ")),
        }
    }))
}

/// `originTreeSignature`: what a set of resources holds, without when it was imported.
fn signature<'r>(resources: impl Iterator<Item = (&'r str, &'r str, &'r Value)>) -> Vec<String> {
    let hash = |(kind, content, metadata): (&str, &str, &Value)| {
        let mut metadata = metadata.clone();
        if let Some(Value::Object(from)) = metadata.get_mut("imported_from") {
            from.shift_remove("imported_at");
        }
        hash_resource_body(kind, content, &metadata)
    };
    let mut hashes: Vec<String> = resources.map(hash).collect();
    hashes.sort();
    hashes
}

/// Whether the checkout holds what the plugin does. What cannot be read does not match.
pub(super) fn holds(mctx: &models_rs::Ctx, plugin: &Plugin, fetched: &Fetched) -> bool {
    let Ok(attached) = get_plugin_resources(mctx, &plugin.id) else {
        return false;
    };
    let mine = signature(attached.iter().map(|a| {
        let r = &a.resource;
        (r.resource_type.as_str(), r.content.as_str(), &r.metadata)
    }));
    origin_tree(&fetched.root, &plugin.name).is_some_and(|source| {
        let theirs = source.resources.iter();
        mine == signature(
            theirs.map(|r| (r.resource_type.as_str(), r.content.as_str(), &r.metadata)),
        )
    })
}

/// `scanOriginTree`.
fn origin_tree(root: &str, name: &str) -> Option<Source> {
    let real = fs::canonicalize(root).ok()?;
    for manifest in MANIFESTS {
        let path = posix_join(&[root, manifest]);
        if real_within(&path, &real).is_some()
            && let Ok(Some(source)) = scan(&path, name)
        {
            return Some(source);
        }
    }
    let folder = match install_root(root) {
        true => None,
        false => plugin_folder(root, name),
    };
    scan(folder.as_deref().unwrap_or(root), name).ok().flatten()
}

/// `refreshCachedHostPluginVersion`: the package cache's copy of this version, when it has one,
/// gets the content of `source`.
fn refresh_host_copy(
    dir: &str,
    marketplace: &plugin_model_rs::dependency::ParsedDependencyRef,
    source: &str,
    version: &str,
) -> Result<(), String> {
    let declared = [".claude-plugin/plugin.json", "plugin.json"]
        .iter()
        .find_map(|manifest| {
            let text = fs::read_to_string(posix_join(&[source, manifest])).ok()?;
            let manifest: Value = serde_json::from_str(&text).ok()?;
            let version = emit_rs::js::trim(manifest.get("version")?.as_str()?).to_owned();
            (!version.is_empty()).then_some(version)
        });
    let version = declared.unwrap_or_else(|| version.to_owned());
    let (owner, name) = (&marketplace.namespace, &marketplace.name);
    if ![owner, name, &version].iter().all(|part| folder_name(part)) {
        return Ok(());
    }
    let cached = package_cache_paths_rs::port::host_plugin_package_dir(
        dir.to_owned(),
        owner.clone(),
        name.clone(),
        version,
    )?;
    let is_folder = fs::symlink_metadata(&cached).is_ok_and(|m| m.is_dir());
    if !is_folder || !install_root(&cached) || !install_root(source) {
        return Ok(());
    }
    let (cached, source) = (Path::new(&cached), Path::new(source));
    let failed = |e: std::io::Error| e.to_string();
    if same_tree(source, cached).map_err(failed)? {
        return Ok(());
    }
    let beside = |end: &str| cached.with_file_name(format!(".refresh-{}{end}", std::process::id()));
    let (next, previous) = (beside(""), beside(".previous"));
    let _ = fs::remove_dir_all(&next);
    let swapped = copy_tree(source, &next)
        .and_then(|()| links_stay_inside(&fs::canonicalize(&next)?, &next))
        .and_then(|()| fs::rename(cached, &previous))
        .and_then(|()| {
            fs::rename(&next, cached).inspect_err(|_| {
                let _ = fs::rename(&previous, cached);
            })
        });
    let _ = fs::remove_dir_all(&next);
    if swapped.is_ok() {
        let _ = fs::remove_dir_all(&previous);
    }
    swapped.map_err(failed)
}

/// The entries of a package folder, by name: git's own folder and installed modules are no part
/// of it.
fn package_entries(dir: &Path) -> std::io::Result<Vec<fs::DirEntry>> {
    let mut entries = fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.retain(|e| e.file_name() != ".git" && e.file_name() != "node_modules");
    entries.sort_by_key(fs::DirEntry::file_name);
    Ok(entries)
}

fn same_tree(a: &Path, b: &Path) -> std::io::Result<bool> {
    let (left, right) = (package_entries(a)?, package_entries(b)?);
    if left.len() != right.len() {
        return Ok(false);
    }
    for (l, r) in left.iter().zip(&right) {
        let kind = l.file_type()?;
        if l.file_name() != r.file_name() || kind != r.file_type()? {
            return Ok(false);
        }
        let (l, r) = (l.path(), r.path());
        let same = if kind.is_dir() {
            same_tree(&l, &r)?
        } else if kind.is_symlink() {
            fs::read_link(l)? == fs::read_link(r)?
        } else {
            fs::read(l)? == fs::read(r)?
        };
        if !same {
            return Ok(false);
        }
    }
    Ok(true)
}

/// An error when a link under `dir` is absolute, leads nowhere or leads out of `root`.
fn links_stay_inside(root: &Path, dir: &Path) -> std::io::Result<()> {
    for entry in package_entries(dir)? {
        let (kind, path) = (entry.file_type()?, entry.path());
        if kind.is_dir() {
            links_stay_inside(root, &path)?;
        } else if kind.is_symlink()
            && (fs::read_link(&path)?.is_absolute()
                || !fs::canonicalize(&path).is_ok_and(|to| to.starts_with(root)))
        {
            let name = entry.file_name();
            let message = format!("the link {} leaves the package", name.to_string_lossy());
            return Err(std::io::Error::other(message));
        }
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in package_entries(from)? {
        let (kind, to) = (entry.file_type()?, to.join(entry.file_name()));
        if kind.is_dir() {
            copy_tree(&entry.path(), &to)?;
        } else if kind.is_symlink() {
            std::os::unix::fs::symlink(fs::read_link(entry.path())?, to)?;
        } else {
            fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}
