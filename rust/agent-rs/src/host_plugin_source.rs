//! The versions of a marketplace plugin, from its source (`src/services/host-plugin-source.ts`,
//! `src/services/marketplace-pin-cache.ts` and the writes of
//! `src/services/host-plugin-versions.ts`).
//!
//! A marketplace is read from HarnessTap's own copy of it; one that only Claude knows is read
//! where Claude keeps it, and never fetched or changed there.

use std::collections::BTreeMap;
use std::path::Path;

use db_rs::paths::{Env, harnesstap_dir, harnesstap_dir_for_home_root, posix_join};
use emit_rs::js::{trim, truthy};
use fs_layer_rs::claude_record_owner::is_harness_tap_claude_record;
use fs_layer_rs::host_plugin_views::record_host_plugin_view_files;
use fs_layer_rs::safe_removal::hash_on_disk_file;
use host_plugins_rs::claude_installed::{
    claude_plugins_dir, get_installed_plugin_record, read_manifest_version,
};
use host_plugins_rs::claude_installed_write::{WriteOptions, write_installed_plugin_record};
use host_plugins_rs::host_versions::sort_host_plugin_version_names;
use host_plugins_rs::install_root::{is_plugin_install_root, resolve_canonical_host_plugin_root};
use host_plugins_rs::manifest::parse_plugin_ref;
use node_semver_rs::Options;
use serde_json::{Map, Value, json};

use crate::marketplace_catalog::{self, Refreshing};
use crate::marketplace_tree::{Preview, inside, preview_target};
use crate::marketplaces::{content_root, visible_marketplace};
use crate::package_cache::{copy_tree, ingest, relative_dir};
use crate::plugin_resource_show::{
    MarketplacePluginSource, Roots, SNAPSHOT_FILE, VersionInfo, clone_url,
    list_host_plugin_versions, plugin_source_at, read_json_file,
};
use crate::{Ctx, git};

/// `HostPluginVersionError`.
#[derive(Debug, PartialEq)]
pub(crate) struct VersionError {
    pub(crate) code: &'static str,
    pub(crate) message: String,
}

fn fail<T>(code: &'static str, message: impl Into<String>) -> Result<T, VersionError> {
    let message = message.into();
    Err(VersionError { code, message })
}

/// Where the plugins and their marketplaces are.
pub(crate) struct Host<'a> {
    env: &'a dyn Env,
    catalogs: &'a Refreshing,
    pub(crate) home: String,
    pub(crate) cwd: String,
    pub(crate) dir: String,
    /// `harnesstapDirForHomeRoot(home)`.
    pub(crate) dot: String,
}

/// A marketplace on this disk.
struct Market {
    root: String,
    url: String,
}

fn semver(version: &str) -> bool {
    node_semver_rs::valid(version, Options::STRICT).is_some()
}

/// `declaredPluginVersion`: the version of the plugin's own manifest.
pub(crate) fn declared_version(root: &str) -> Option<String> {
    match read_manifest_version(root).ok()?.version {
        Value::String(v) if v != "unknown" && !trim(&v).is_empty() => Some(trim(&v).to_owned()),
        _ => None,
    }
}

/// The plugin name its own manifest declares.
fn declared_name(root: &str) -> Option<String> {
    let manifest = host_plugins_rs::manifest::read_first_host_plugin_manifest(root).ok()??;
    let name = manifest
        .get("name")?
        .as_str()
        .map(trim)
        .filter(|n| !n.is_empty())?;
    Some(name.to_owned())
}

/// The plugin's folder in a marketplace on this disk.
///
/// The tree preview treats source `.` / `./` as missing, matching the recorded sidecar.
/// Install still reads that plugin from the marketplace root.
fn plugin_dir(root: &str, name: &str) -> Option<String> {
    let dir = match preview_target(root, name) {
        Preview::Dir(dir) => dir,
        Preview::Remote | Preview::Missing => {
            let path = plugin_source_at(root, name)?.path?;
            let relative = trim(&path).trim_start_matches("./").trim_end_matches('/');
            if relative.is_empty() || relative == "." {
                root.to_owned()
            } else {
                return None;
            }
        }
    };
    (inside(root, &dir) && is_plugin_install_root(&dir) == Ok(true)).then_some(dir)
}

impl<'a> Host<'a> {
    pub(crate) fn of(ctx: &Ctx<'a>) -> Host<'a> {
        let home = crate::health::resolve_home_root_in(ctx.env);
        Host {
            env: ctx.env,
            catalogs: &ctx.state.catalogs,
            cwd: crate::process::cwd(),
            dir: harnesstap_dir(ctx.env),
            dot: harnesstap_dir_for_home_root(ctx.env, &home),
            home,
        }
    }

    fn versions(&self, origin_ref: &str) -> VersionInfo {
        let roots = Roots {
            home: &self.home,
            cwd: &self.cwd,
            harnesstap_dir: &self.dir,
            home_harnesstap_dir: &self.dot,
        };
        list_host_plugin_versions(origin_ref, &roots)
    }

    /// The marketplace `name`, fetched when there is no recent copy, or always with `force`.
    fn market(&self, name: &str, force: bool) -> Result<Market, String> {
        if let Some(entry) = marketplace_catalog::source(&self.dir, name) {
            let root = marketplace_catalog::folder(&self.dir, name)
                .ok_or_else(|| format!("Marketplace {name} cannot be read"))?;
            let done = marketplace_catalog::refresh(self.catalogs, self.env, name, force);
            if !done.ok && !Path::new(&root).exists() {
                return Err(done.message);
            }
            let url = clone_url(&entry.url);
            return Ok(Market { root, url });
        }
        visible_marketplace(&self.dir, &self.home, name)
            .and_then(|entry| {
                let root = content_root(&self.home, &self.dir, &entry)?;
                let url = clone_url(&entry.url);
                Some(Market { root, url })
            })
            .ok_or_else(|| format!("Marketplace {name} is not installed"))
    }

    /// `marketplaceIsResolvable`: whether the marketplace `name` has a known source.
    pub(crate) fn knows(&self, name: &str) -> bool {
        marketplace_catalog::source(&self.dir, name).is_some()
            || visible_marketplace(&self.dir, &self.home, name).is_some()
    }

    /// `marketplaceListsPlugin`; `None` when there is no copy of the marketplace to read, which
    /// is fetched first with `fetch`.
    pub(crate) fn lists(&self, marketplace: &str, plugin: &str, fetch: bool) -> Option<bool> {
        let root = if fetch {
            self.market(marketplace, false).ok()?.root
        } else if marketplace_catalog::source(&self.dir, marketplace).is_some() {
            marketplace_catalog::folder(&self.dir, marketplace)?
        } else {
            let entry = visible_marketplace(&self.dir, &self.home, marketplace)?;
            content_root(&self.home, &self.dir, &entry)?
        };
        Path::new(&root)
            .is_dir()
            .then(|| plugin_source_at(&root, plugin).is_some())
    }

    /// `pullHostPluginSourceVersions`, then the versions as listed.
    pub(crate) fn pull(&self, now: &str, origin_ref: &str) -> Result<VersionInfo, VersionError> {
        let (name, marketplace) = parse_plugin_ref(origin_ref);
        if marketplace.is_empty() {
            return fail(
                "missing_marketplace",
                format!(
                    "Plugin {origin_ref} has no marketplace, so source versions cannot be pulled"
                ),
            );
        }
        let failed = |message: String| VersionError {
            code: "pull_failed",
            message,
        };
        let market = self.market(marketplace, true).map_err(failed)?;
        let live = plugin_source_at(&market.root, name);
        let url = live
            .as_ref()
            .map(|live| live.url.clone().unwrap_or(market.url));
        let mut refs: BTreeMap<String, String> = BTreeMap::new();
        if let Some(url) = &url {
            let listed = git::ls_remote_tags(self.env, url);
            if !listed.ok {
                return fail(
                    "pull_failed",
                    format!("Couldn't list the tags of {}.", git::shown(url)),
                );
            }
            for tag in apm_rs::git_resolve::parse_ls_remote(&listed.stdout) {
                let tag = tag.name.strip_prefix("refs/tags/").unwrap_or(&tag.name);
                let version = tag.strip_prefix('v').unwrap_or(tag);
                if semver(version) && (tag != version || !refs.contains_key(version)) {
                    refs.insert(version.to_owned(), tag.to_owned());
                }
            }
        }
        let branches = marketplace_catalog::folder(&self.dir, marketplace)
            .and_then(|folder| marketplace_catalog::stored(&folder)?.remove("pluginVersions"));
        for row in branches.iter().filter_map(Value::as_array).flatten() {
            let text = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or("");
            if text("name") == name && !text("version").is_empty() {
                refs.entry(text("version").to_owned())
                    .or_insert_with(|| text("branch").to_owned());
            }
        }
        let version = live.as_ref().and_then(|live| live.version.clone());
        let source_ref = live.as_ref().and_then(|live| live.git_ref.clone());
        if let Some(version) = &version {
            let reference = source_ref.as_ref().unwrap_or(version).clone();
            refs.entry(version.clone()).or_insert(reference);
        }
        let names: Vec<String> = refs.keys().filter(|v| semver(v)).cloned().collect();
        let advertised = sort_host_plugin_version_names(&names)
            .into_iter()
            .next()
            .or(version);
        let snapshot = json!({
            "source_url": url.as_deref().map(git::shown),
            "source_ref": source_ref,
            "advertised_version": advertised,
            "git_refs": refs,
            "fetched_at": now,
        });
        self.store_snapshot(origin_ref, snapshot).map_err(failed)?;
        let info = self.versions(origin_ref);
        if info.available_versions.is_empty() {
            return fail(
                "source_unavailable",
                format!("No versions found for {origin_ref}"),
            );
        }
        Ok(info)
    }

    /// `writeHostPluginSourceSnapshot`: a cache, so a file that is no JSON object starts again.
    fn store_snapshot(&self, origin_ref: &str, snapshot: Value) -> Result<(), String> {
        let path = posix_join(&[&self.dot, SNAPSHOT_FILE]);
        if git::link_below(&self.dot, &path) {
            return Err(format!("{path} is a link"));
        }
        let mut all = match read_json_file(&path) {
            Some(Value::Object(all)) => all,
            _ => Map::new(),
        };
        all.insert(origin_ref.to_owned(), snapshot);
        let next = format!("{path}.{}.tmp", std::process::id());
        std::fs::write(&next, emit_rs::json::to_file_string(&Value::Object(all)))
            .and_then(|()| std::fs::rename(&next, &path))
            .map_err(|e| format!("Couldn't write {path}: {e}"))
    }

    /// The refs a version may be at: `true` for those whose plugin has to say it is that version.
    fn refs(
        &self,
        origin_ref: &str,
        version: &str,
        live: &MarketplacePluginSource,
    ) -> Vec<(Option<String>, bool)> {
        let (name, _) = parse_plugin_ref(origin_ref);
        let listed = self.versions(origin_ref).available_versions;
        let known = listed
            .iter()
            .find(|row| row["version"] == version)
            .and_then(|row| row["git_ref"].as_str())
            .map(str::to_owned);
        let advertised = live
            .git_ref
            .clone()
            .filter(|_| live.version.as_deref() == Some(version));
        let mut refs: Vec<(Option<String>, bool)> = Vec::new();
        let tags = [
            format!("v{version}"),
            version.to_owned(),
            format!("{name}-v{version}"),
        ];
        for reference in known.into_iter().chain(advertised).chain(tags) {
            if !refs.iter().any(|(r, _)| r.as_deref() == Some(&reference)) {
                refs.push((Some(reference), false));
            }
        }
        refs.push((live.git_ref.clone(), true));
        refs.push((None, true));
        refs
    }

    /// Clones the plugin at the first of `refs` that holds it, and stores it in the package
    /// cache. `version` is what it has to be, if known. `None`: no ref has it.
    fn download(
        &self,
        mctx: &models_rs::Ctx,
        origin_ref: &str,
        url: &str,
        subfolder: Option<&str>,
        refs: &[(Option<String>, bool)],
        version: Option<&str>,
    ) -> Result<Option<(String, String)>, String> {
        let target = posix_join(&[
            &self.dot,
            "cache/downloads",
            &uuid::Uuid::new_v4().to_string(),
        ]);
        for (reference, verified) in refs {
            if reference
                .as_deref()
                .is_some_and(|r| git::check_ref(r).is_err())
            {
                continue;
            }
            let staged = match git::stage(self.env, url, reference.as_deref(), &self.dot, &target) {
                Ok(staged) => staged,
                Err(message) if message.starts_with("Git ref ") => continue,
                Err(message) => return Err(message),
            };
            let checkout = staged.root();
            let plugin_name = parse_plugin_ref(origin_ref).0;
            let mut roots = vec![subfolder.map_or_else(
                || checkout.clone(),
                |folder| posix_join(&[&checkout, folder]),
            )];
            // The plugin may have moved: an older tag can keep it at the repository root.
            if subfolder.is_some() {
                roots.push(checkout.clone());
            }
            let mut picked = None;
            for root in roots {
                if !inside(&checkout, &root) || !is_plugin_install_root(&root)? {
                    continue;
                }
                if subfolder.is_some()
                    && root == checkout
                    && declared_name(&root).as_deref() != Some(plugin_name)
                {
                    continue;
                }
                let declared = declared_version(&root);
                let found = match version {
                    Some(version) => {
                        // A marketplace's own tags say nothing about each plugin in it.
                        let says = (*verified || subfolder.is_some()) || declared.is_some();
                        if says && declared.as_deref() != Some(version) {
                            continue;
                        }
                        version.to_owned()
                    }
                    None => declared.unwrap_or_else(|| staged.sha.chars().take(12).collect()),
                };
                picked = Some((found, root));
                break;
            }
            let Some((found, root)) = picked else {
                continue;
            };
            let path = ingest(mctx, &self.dot, origin_ref, &root, &found, None)?;
            return Ok(Some((found, path)));
        }
        Ok(None)
    }

    /// `ensureHostPluginVersionInstalled`: HarnessTap's copy of the plugin at `version`.
    fn ensure(
        &self,
        mctx: &models_rs::Ctx,
        origin_ref: &str,
        version: &str,
    ) -> Result<String, VersionError> {
        let (name, marketplace) = parse_plugin_ref(origin_ref);
        let failed = |message: String| VersionError {
            code: "download_failed",
            message: format!("Could not download {origin_ref}@{version}: {message}"),
        };
        relative_dir(origin_ref, version).map_err(failed)?;
        let cached = resolve_canonical_host_plugin_root(mctx, &self.dot, origin_ref, Some(version))
            .map_err(failed)?;
        if let Some(path) = cached {
            return Ok(path);
        }
        let copy = |source: &str| {
            ingest(mctx, &self.dot, origin_ref, source, version, None).map_err(failed)
        };
        let listed = self.versions(origin_ref).available_versions;
        let on_disk = listed
            .iter()
            .filter(|row| row["version"] == version)
            .find_map(|row| row["path"].as_str().filter(|path| !path.is_empty()));
        if let Some(path) = on_disk {
            return copy(path);
        }
        let missing = || VersionError {
            code: "version_not_found",
            message: format!("Version {version} is not available from the source for {origin_ref}"),
        };
        let market = self.market(marketplace, false).map_err(failed)?;
        let Some(live) = plugin_source_at(&market.root, name) else {
            return Err(missing());
        };
        let dir = plugin_dir(&market.root, name);
        if let Some(dir) = &dir
            && declared_version(dir).or(live.version.clone()).as_deref() == Some(version)
        {
            return copy(dir);
        }
        let refs = self.refs(origin_ref, version, &live);
        let subfolder = dir
            .as_deref()
            .and_then(|dir| dir.strip_prefix(&market.root))
            .map(|below| below.trim_matches('/'))
            .filter(|below| !below.is_empty());
        let url = match (&live.url, &dir) {
            (Some(url), _) => url,
            (None, Some(_)) => &market.url,
            (None, None) => return Err(missing()),
        };
        let subfolder = subfolder.filter(|_| live.url.is_none());
        match self.download(mctx, origin_ref, url, subfolder, &refs, Some(version)) {
            Ok(Some((_, path))) => return Ok(path),
            Ok(None) | Err(_) if live.url.is_none() => {}
            Ok(None) => return Err(missing()),
            Err(message) => return Err(failed(message)),
        }
        // The marketplace head moved on: 1.6.3 then walked git history for the pinned version.
        let source_path = dir
            .as_deref()
            .and_then(|dir| dir.strip_prefix(&market.root))
            .map(|below| below.trim_matches('/'))
            .filter(|below| !below.is_empty())
            .unwrap_or(".");
        let staged = posix_join(&[
            &self.dot,
            "cache/downloads",
            &uuid::Uuid::new_v4().to_string(),
        ]);
        crate::marketplace_plugin_history::checkout(
            self.env,
            &market.root,
            source_path,
            name,
            version,
            &self.dot,
            &staged,
        )
        .map_err(|_| missing())?;
        let ingested = ingest(mctx, &self.dot, origin_ref, &staged, version, None);
        let _ = std::fs::remove_dir_all(&staged);
        ingested.map_err(failed)
    }

    /// `installMarketplacePinIntoCache`: the version `constraint` asks for, and HarnessTap's copy
    /// of it.
    pub(crate) fn install_pin(
        &self,
        mctx: &models_rs::Ctx,
        origin_ref: &str,
        constraint: Option<&str>,
    ) -> Result<(String, String), String> {
        let (name, marketplace) = parse_plugin_ref(origin_ref);
        if marketplace.is_empty() {
            return Err(format!("Plugin {origin_ref} is not a marketplace pin"));
        }
        let constraint = constraint
            .map(trim)
            .filter(|c| !matches!(*c, "" | "*" | "latest"));
        let ensure = |version: &str| {
            self.ensure(mctx, origin_ref, version)
                .map(|path| (version.to_owned(), path))
                .map_err(|e| e.message)
        };
        let range = match constraint {
            Some(exact)
                if semver(exact)
                    || node_semver_rs::valid_range(exact, Options::STRICT).is_none() =>
            {
                return ensure(exact);
            }
            other => other,
        };
        let market = self.market(marketplace, false)?;
        let live = plugin_source_at(&market.root, name)
            .ok_or_else(|| format!("Plugin {name} was not found in marketplace {marketplace}"))?;
        let dir = plugin_dir(&market.root, name);
        let offered = live
            .version
            .clone()
            .or_else(|| dir.as_deref().and_then(declared_version));
        if let Some(range) = range {
            let mut known: Vec<String> = offered.iter().cloned().collect();
            let listed = self.versions(origin_ref).available_versions;
            known.extend(
                listed
                    .iter()
                    .filter_map(|r| r["version"].as_str().map(str::to_owned)),
            );
            known.retain(|v| semver(v) && node_semver_rs::satisfies(v, range, Options::STRICT));
            return match sort_host_plugin_version_names(&known).first() {
                Some(version) => ensure(version),
                None => Err(format!("No version of {origin_ref} satisfies {range}")),
            };
        }
        if let Some(dir) = &dir {
            let version = offered.unwrap_or_else(|| "0.0.0".to_owned());
            let path = ingest(mctx, &self.dot, origin_ref, dir, &version, None)?;
            return Ok((version, path));
        }
        if let Some(version) = offered.filter(|v| semver(v)) {
            return ensure(&version);
        }
        let url = live
            .url
            .as_deref()
            .ok_or_else(|| format!("Plugin {name} has no source in marketplace {marketplace}"))?;
        let refs = [(live.git_ref.clone(), false)];
        self.download(mctx, origin_ref, url, None, &refs, None)?
            .ok_or_else(|| format!("No plugin was found in {}", git::shown(url)))
    }

    /// `retargetHostPluginVersion`, with the version downloaded first: Claude's record names
    /// `version`, whose folder is in Claude's plugin cache. The folder.
    pub(crate) fn switch(
        &self,
        mctx: &models_rs::Ctx,
        origin_ref: &str,
        version: &str,
    ) -> Result<String, VersionError> {
        let (name, marketplace) = parse_plugin_ref(origin_ref);
        if marketplace.is_empty() {
            return fail(
                "missing_marketplace",
                format!(
                    "Plugin {origin_ref} has no marketplace, so its host cache version cannot be switched"
                ),
            );
        }
        let failed = |message: String| VersionError {
            code: "version_switch_failed",
            message,
        };
        let source = self.ensure(mctx, origin_ref, version)?;
        let info = self.versions(origin_ref);
        let plugins = claude_plugins_dir(&self.home);
        let relative = posix_join(&["cache", marketplace, name, version]);
        let view = posix_join(&[&plugins, &relative]);
        // The three names are folder names already: `ensure` made one of each.
        if !Path::new(&view).starts_with(&plugins)
            || [marketplace, name, version].iter().any(|s| s.contains('/'))
        {
            return Err(failed(format!(
                "{origin_ref} has no folder in Claude's plugin cache"
            )));
        }
        if info.current_version.as_deref() == Some(version) && Path::new(&view).is_dir() {
            return Ok(view);
        }
        // A missing folder of that shape passes for an install root.
        if !Path::new(&view).is_dir() || !is_plugin_install_root(&view).map_err(failed)? {
            if std::fs::symlink_metadata(&view).is_ok() {
                return Err(failed(format!("{view} is there and holds no plugin")));
            }
            copy_tree(&source, &self.home, &view).map_err(failed)?;
            let mut files = Map::new();
            hashes(Path::new(&view), &mut files);
            record_host_plugin_view_files(mctx, &view, true, &files, &[]);
        }
        let existing = get_installed_plugin_record(&self.home, origin_ref)
            .ok()
            .flatten()
            .unwrap_or_default();
        let mut record = Map::new();
        let scope = existing.get("scope").filter(|s| !s.is_null()).cloned();
        record.insert("scope".into(), scope.unwrap_or_else(|| json!("user")));
        record.insert("installPath".into(), json!(relative));
        record.insert("version".into(), json!(version));
        let ours = is_harness_tap_claude_record(mctx, &self.home, &Value::Object(existing.clone()));
        if existing.is_empty() || !ours {
            let keep = |key: &str| existing.get(key).filter(|v| truthy(v)).cloned();
            if let Some(at) = keep("installedAt") {
                record.insert("installedAt".into(), at);
            }
            record.insert("lastUpdated".into(), json!(mctx.clock.now_iso()));
            if let Some(sha) = keep("gitCommitSha") {
                record.insert("gitCommitSha".into(), sha);
            }
        }
        write_installed_plugin_record(
            mctx,
            &self.home,
            origin_ref,
            &record,
            WriteOptions::default(),
        )
        .map_err(failed)?;
        Ok(view)
    }
}

/// The hash of every file under `dir`, by path.
fn hashes(dir: &Path, files: &mut Map<String, Value>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            hashes(&path, files);
        } else if let Some(path) = path.to_str()
            && let Some(hash) = hash_on_disk_file(path)
        {
            files.insert(path.to_owned(), json!(hash));
        }
    }
}
