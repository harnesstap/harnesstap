//! `plugin pull` and `profile pull` (`handlePluginInstallCommand`,
//! `src/services/plugin-catalog-install.ts`), and the install from a catalog other commands
//! share. A package is checked whole before anything is stored, and each plugin is stored in
//! one transaction. A dependency that fails leaves the plugins stored before it: the next pull
//! goes on from there. Several matches for a bare name are an error on a terminal too.

use std::cmp::Reverse;
use std::collections::{HashSet, VecDeque};

use apm_bundle_rs::ap_import::{CreatedFiles, ImportApPackageOptions, import_ap_package_files};
use apm_bundle_rs::ap_package::parse_ap_package_files;
use apm_bundle_rs::parse_ap_envelope;
use cloud_rs::ListOptions;
use cloud_rs::catalog::Catalog;
use emit_rs::js::trim;
use node_semver_rs as semver;
use plugin_model_rs::dependency::{DependencyView, list_dependencies};
use plugin_model_rs::git_constraint::is_git_ref_constraint;
use plugin_model_rs::profile::PROFILE_PLUGIN_TAG;
use plugin_model_rs::resolve::{ParsedPluginSelector, parse_plugin_selector};
use plugin_model_rs::versioning::mark_plugin_clean;
use plugin_model_rs::{
    Plugin, StampOrigin, find_plugin_for_catalog_install, get_plugin, get_plugin_by_id,
    get_plugin_by_name, is_same_published_plugin_identity, list_plugin_versions, set_plugin_tags,
    stamp_plugin_origin, transaction, update_plugin_published_identity,
};
use resolve_rs::plugin_constraints::{
    VersionConstraint, parse_version_constraint, satisfies_constraint,
};
use serde_json::{Value, json};

use super::harness::ctx as model_ctx;
use super::mcp::{shell_safe, undriven, undriven_lines};
use super::plugin_write::danger;
use super::remote::{public_enabled, scope_orgs, with_catalog};
use super::resource::parse_iso_ms;
use super::scan::library;
use super::{Ctx, Format, Printed, opt_str, output_format, print_json};
use crate::catalog_config::CatalogConfig;
use crate::commander::ActionCall;
use crate::plugin_apply_source::{Installs, Refusal, is_plugin_export_file_path, is_plugin_url};

/// The plugins one pull may fetch: a catalog cannot make it go on for ever.
const MAX_FETCHED: usize = 200;
const LATEST: &str = "latest";

/// `ui.danger` with the hints, exit code 1.
fn refused(refusal: &Refusal) -> Printed {
    let hints: Vec<String> = refusal.hints.iter().map(|h| undriven(h)).collect();
    let hints: Vec<&str> = hints.iter().map(String::as_str).collect();
    danger(&undriven_lines(&refusal.message), &hints)
}

/// `ResolvedRemotePluginSelector`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    pub org: String,
    pub catalog: String,
    pub slug: String,
    pub version: Option<String>,
}

impl Remote {
    /// `org/catalog/slug`.
    fn key(&self) -> String {
        format!("{}/{}/{}", self.org, self.catalog, self.slug)
    }

    /// `formatPublishedSelector`.
    fn short(&self) -> String {
        match self.catalog.as_str() {
            "default" => format!("{}/{}", self.org, self.slug),
            _ => self.key(),
        }
    }
}

/// `--org`, `--catalog` and `--version`.
#[derive(Default)]
pub struct Given<'a> {
    pub org: Option<&'a str>,
    pub catalog: Option<&'a str>,
    pub version: Option<&'a str>,
}

/// What an install works with.
pub struct Source<'a, 'c> {
    pub catalog: &'a mut Catalog<'c>,
    pub config: &'a CatalogConfig,
    pub mctx: &'a models_rs::Ctx<'a>,
    /// What the packages held that was left out.
    pub left_out: Vec<String>,
    /// The package files the installs wrote.
    pub created: Vec<CreatedFiles>,
}

/// `resolveRemotePluginSelector`.
fn published(selector: &str, given: &Given) -> Result<Remote, String> {
    let version = |own: Option<String>| {
        match (own, given.version) {
        (Some(_), Some(_)) => Err("--version conflicts with version in selector. Remove --version or use selector without version.".to_owned()),
        (own, given) => Ok(own.or(given.map(str::to_owned))),
    }
    };
    match parse_plugin_selector(selector)? {
        ParsedPluginSelector::Local { name, version: own } => {
            let version = version(own)?;
            let Some(org) = given.org else {
                return Err("org is required. Provide it in the selector as org/catalog/plugin or use --org <slug>".to_owned());
            };
            Ok(Remote {
                org: org.to_owned(),
                catalog: given.catalog.unwrap_or("default").to_owned(),
                slug: name,
                version,
            })
        }
        ParsedPluginSelector::Published {
            org,
            catalog,
            name,
            version: own,
        } => {
            if given.org.is_some_and(|given| given != org) {
                return Err("--org conflicts with org in selector. Remove --org or use selector without org.".to_owned());
            }
            if given.catalog.is_some_and(|given| given != catalog) {
                return Err("--catalog conflicts with catalog in selector. Remove --catalog or use selector without catalog.".to_owned());
            }
            Ok(Remote {
                org,
                catalog,
                slug: name,
                version: version(own)?,
            })
        }
    }
}

/// A plugin a list of the catalog offers.
struct Row {
    remote: Remote,
    name: String,
    /// When it was last updated, 0 when unknown.
    updated: i64,
    /// How private the catalog is: the more private one of two equal rows is kept.
    rank: usize,
}

/// `normalizeCatalogPlugin`; `None` for a row that cannot be installed.
///
/// `None` as well when a part of its selector is more than letters, digits and `._+-`: it ends
/// up in commands the user is told to run.
fn row(plugin: &Value) -> Option<Row> {
    let text = |key: &str| plugin.get(key).and_then(Value::as_str);
    let plain = |key: &str| {
        text(key).is_none_or(|part| {
            !part.starts_with('-')
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c))
        })
    };
    if !["slug", "orgSlug", "catalogSlug", "latestVersion"]
        .into_iter()
        .all(plain)
    {
        return None;
    }
    let slug = text("slug")?.to_owned();
    let kinds = ["public", "shared", "organization"];
    let kind = text("visibility").unwrap_or("public");
    Some(Row {
        name: text("name").unwrap_or(&slug).to_owned(),
        updated: text("updatedAt").and_then(parse_iso_ms).unwrap_or(0),
        remote: Remote {
            org: text("orgSlug")?.to_owned(),
            catalog: text("catalogSlug").unwrap_or("default").to_owned(),
            slug,
            version: Some(text("latestVersion").filter(|v| !v.is_empty())?.to_owned()),
        },
        rank: kinds.iter().position(|k| *k == kind).unwrap_or(0),
    })
}

/// The one plugin of `rows` whose slug or name is `name`, in any case. Several are listed with the
/// closest slug first, then the latest updated.
fn pick(
    selector: &str,
    name: &str,
    version: Option<String>,
    rows: &[Value],
) -> Result<Remote, Refusal> {
    let wanted = trim(name).to_lowercase();
    let same = |text: &str| text.to_lowercase() == wanted;
    let mut found: Vec<Row> = Vec::new();
    for row in rows.iter().filter_map(row) {
        if !same(&row.remote.slug) && !same(&row.name) {
            continue;
        }
        match found
            .iter_mut()
            .find(|r| r.remote.key() == row.remote.key())
        {
            Some(kept) if row.rank > kept.rank => *kept = row,
            Some(_) => {}
            None => found.push(row),
        }
    }
    found.sort_by_cached_key(|r| {
        let slug = r.remote.slug.to_lowercase();
        let far = [slug == wanted, slug.starts_with(&wanted)];
        let far = far.iter().position(|near| *near).unwrap_or(2);
        // As localeCompare does: lower case first.
        let cased = Reverse(r.remote.slug.clone());
        (far, Reverse(r.updated), slug, cased)
    });
    match found.as_slice() {
        [] => Err(Refusal {
            message: format!("Plugin not found: {selector}"),
            hints: vec![
                "ht plugin list --search <query> --remote-only".to_owned(),
                "ht plugin pull org/catalog/slug".to_owned(),
                "ht plugin list".to_owned(),
            ],
        }),
        [one] => Ok(Remote {
            version: version.or_else(|| one.remote.version.clone()),
            ..one.remote.clone()
        }),
        several => {
            let mut message = format!("Ambiguous plugin name: {selector}");
            for row in several {
                let version = row.remote.version.as_deref().unwrap_or_default();
                message.push_str(&format!("\n  {}@{version}", row.remote.key()));
            }
            Err(Refusal {
                message,
                hints: vec!["Use a fully qualified selector: org/catalog/slug@version".to_owned()],
            })
        }
    }
}

/// `resolveInstallSelector`: a bare name is looked up in the user's catalogs.
pub fn resolve(
    ctx: &Ctx,
    catalog: &mut Catalog,
    config: &CatalogConfig,
    selector: &str,
    given: &Given,
) -> Result<Remote, Refusal> {
    let bare = !is_plugin_url(selector)
        && !is_plugin_export_file_path(selector)
        && !selector.contains('/');
    let told = given.org.is_some() || given.catalog.is_some() || given.version.is_some();
    if !bare || told || !public_enabled(ctx.host, config) {
        return Ok(published(selector, given)?);
    }
    let ParsedPluginSelector::Local { name, version } = parse_plugin_selector(selector)? else {
        return Ok(published(selector, given)?);
    };
    let orgs = scope_orgs(config);
    let orgs: Vec<&str> = orgs.iter().map(String::as_str).collect();
    let alone = &config.settings.connected_plugins;
    let alone: Vec<&str> = alone.iter().map(String::as_str).collect();
    let rows = catalog.list_in_scope(&ListOptions {
        q: Some(&name),
        limit: Some(100),
        sort: Some("name"),
        orgs: &orgs,
        selectors: &alone,
        ..Default::default()
    })?;
    pick(selector, &name, version, &rows)
}

/// `assertInstallPluginNameAvailable`.
fn assert_name_free(
    mctx: &models_rs::Ctx,
    remote: &Remote,
    rename: Option<&str>,
) -> Result<(), String> {
    let name = rename.unwrap_or(&remote.slug);
    let Some(existing) = get_plugin(mctx, name)? else {
        return Ok(());
    };
    if rename.is_none()
        && is_same_published_plugin_identity(&existing, &remote.org, &remote.catalog, &remote.slug)
    {
        return Ok(());
    }
    let label = match (existing.org_slug.as_str(), existing.catalog_slug.as_str()) {
        ("", _) | (_, "") => existing.name.clone(),
        (org, catalog) => format!("{org}/{catalog}/{}", existing.name),
    };
    Err(format!(
        "Plugin name already exists: {name} (published as {label}). Use --as to install under a different name."
    ))
}

/// `ensureProfileTag`.
fn tag_profile(mctx: &models_rs::Ctx, id: &str) -> Result<(), String> {
    if let Some(plugin) = get_plugin_by_id(mctx, id)?
        && !plugin.tags.iter().any(|t| t == PROFILE_PLUGIN_TAG)
    {
        let mut tags = plugin.tags;
        tags.push(PROFILE_PLUGIN_TAG.to_owned());
        set_plugin_tags(mctx, id, &tags)?;
    }
    Ok(())
}

/// One plugin of a catalog, without its dependencies.
fn install_one(
    source: &mut Source,
    remote: &Remote,
    rename: Option<&str>,
    profile: bool,
) -> Result<Plugin, String> {
    let mctx = source.mctx;
    assert_name_free(mctx, remote, rename)?;
    let Remote {
        org, catalog, slug, ..
    } = remote;
    let asked = remote.version.as_deref().unwrap_or(LATEST);
    let in_scope = source.config.in_scope(org, catalog, slug);
    let package = source
        .catalog
        .download([org, catalog, slug], asked, in_scope)?;
    let files = parse_ap_envelope(&package.text, &package.url).map_err(|e| e.message())?;
    let parsed = parse_ap_package_files(&files).map_err(|e| e.message())?;
    if parsed.stricter {
        let skipped = parsed.load_report.skipped.iter();
        source
            .left_out
            .extend(skipped.map(|s| format!("{} skipped: {}", s.name, s.reason)));
    }
    let known = semver::valid(parsed.version.as_str(), semver::Options::STRICT).is_some();
    let version = match asked {
        LATEST if known => parsed.version.as_str(),
        asked => asked,
    };
    let origin = StampOrigin {
        locator: remote.key(),
        ..Default::default()
    };
    let existing = match rename {
        Some(_) => None,
        None => find_plugin_for_catalog_install(mctx, org, catalog, slug, version)?,
    };
    let mut created = None;
    let stored = transaction(mctx, || {
        let id = match &existing {
            Some(plugin) => plugin.id.clone(),
            None => {
                let options = ImportApPackageOptions {
                    rename: Some(rename.unwrap_or(slug)),
                    origin: Some("catalog"),
                    ..Default::default()
                };
                let imported =
                    import_ap_package_files(mctx, &files, &options).map_err(|e| e.message())?;
                created = Some(imported.created);
                imported.plugin.id
            }
        };
        if existing.is_none() {
            update_plugin_published_identity(mctx, &id, org, catalog, Some(version))?;
        }
        stamp_plugin_origin(mctx, &id, &origin)?;
        if profile {
            tag_profile(mctx, &id)?;
        }
        if existing.is_none() {
            mark_plugin_clean(mctx, &id)?;
        }
        get_plugin_by_id(mctx, &id)?.ok_or_else(|| "The plugin was not stored".to_owned())
    });
    if let Some(created) = created {
        if stored.is_ok() {
            source.created.push(created);
        } else {
            created.undo();
        }
    }
    stored
}

/// Whether a constraint takes any version.
fn any(constraint: &str) -> bool {
    matches!(constraint, "" | "*" | LATEST)
}

/// `findLocalSatisfyingPlugin`.
fn find_local(
    mctx: &models_rs::Ctx,
    dep: &DependencyView,
    constraint: &str,
) -> Result<Option<Plugin>, String> {
    let versions = list_plugin_versions(mctx, &dep.name)?;
    if versions.is_empty() {
        return Ok(None);
    }
    let git = dep.source_kind.as_str() == Some("git") && is_git_ref_constraint(Some(constraint));
    if any(constraint) || git {
        return get_plugin_by_name(mctx, &dep.name, None);
    }
    for version in versions {
        if satisfies_constraint(constraint, &version)? {
            return get_plugin_by_name(mctx, &dep.name, Some(&version));
        }
    }
    Ok(None)
}

/// `catalogTargetForDependency`: `None` for a dependency no catalog holds.
fn target(parent: &Plugin, dep: &DependencyView) -> Option<Remote> {
    let kind = dep.source_kind.as_str().unwrap_or_default();
    if kind == "catalog"
        && let Ok(ParsedPluginSelector::Published {
            org, catalog, name, ..
        }) = parse_plugin_selector(&dep.reference)
    {
        return Some(Remote {
            org,
            catalog,
            slug: name,
            version: None,
        });
    }
    let path = dep.reference.starts_with("./") || dep.reference.starts_with("../");
    if matches!(kind, "marketplace" | "git")
        || path
        || parent.org_slug.is_empty()
        || parent.catalog_slug.is_empty()
    {
        return None;
    }
    Some(Remote {
        org: parent.org_slug.clone(),
        catalog: parent.catalog_slug.clone(),
        slug: dep.name.clone(),
        version: None,
    })
}

/// `CatalogDependencyVersionError`.
fn version_error(
    remote: &Remote,
    version: &str,
    available: Option<&str>,
    requirer: &str,
) -> String {
    let name = &remote.slug;
    let catalog = format!("{}/{}", remote.org, remote.catalog);
    let version = if version.is_empty() { "*" } else { version };
    let available = available.unwrap_or("(none known)");
    format!(
        "Catalog {catalog} has no version {version} of {name}.\n  requested: {name}@{version}\n  catalog: {catalog}\n  available: {available}\n  required by: {requirer} → {name} {version}\n  fix: pin an available version, or publish {name}@{version} to {catalog}"
    )
}

/// `ensureMissingCatalogDependencies`: fetches what `ids` depend on and the library does not
/// hold, from the catalog that names it.
pub fn ensure_dependencies(source: &mut Source, ids: Vec<String>) -> Result<Vec<String>, String> {
    let mctx = source.mctx;
    let mut queue: VecDeque<String> = ids.into();
    let (mut seen, mut fetched) = (HashSet::new(), HashSet::new());
    let mut pulled = Vec::new();
    while let Some(id) = queue.pop_front() {
        if !seen.insert(id.clone()) {
            continue;
        }
        let Some(plugin) = get_plugin_by_id(mctx, &id)? else {
            continue;
        };
        for dep in list_dependencies(mctx, &id)? {
            let constraint = trim(dep.version_constraint.as_str().unwrap_or_default()).to_owned();
            if let Some(local) = find_local(mctx, &dep, &constraint)? {
                queue.push_back(local.id);
                continue;
            }
            let Some(mut remote) = target(&plugin, &dep) else {
                continue;
            };
            let requirer = format!("{}@{}", plugin.name, plugin.version);
            // The list can fail where the download works.
            let listed = source
                .catalog
                .latest_version(&remote.org, &remote.catalog, &remote.slug)
                .ok();
            let pinned = match parse_version_constraint(&constraint) {
                Ok(VersionConstraint::Exact { version }) if !any(&constraint) => Some(version),
                _ => None,
            };
            let fits =
                |v: &str| any(&constraint) || satisfies_constraint(&constraint, v).unwrap_or(false);
            let Some(version) = pinned.or_else(|| listed.clone().filter(|v| fits(v))) else {
                return Err(version_error(
                    &remote,
                    &constraint,
                    listed.as_deref(),
                    &requirer,
                ));
            };
            if !fetched.insert(format!("{}@{version}", remote.key())) {
                continue;
            }
            if fetched.len() > MAX_FETCHED {
                return Err(format!(
                    "{requirer} depends on more than {MAX_FETCHED} plugins that are not in the library"
                ));
            }
            remote.version = Some(version.clone());
            match install_one(source, &remote, None, false) {
                Ok(installed) => {
                    pulled.push(label(&installed));
                    queue.push_back(installed.id);
                }
                Err(e) if !e.starts_with("Catalog package not found: ") => return Err(e),
                Err(_) if listed.is_some() => {
                    return Err(version_error(
                        &remote,
                        &version,
                        listed.as_deref(),
                        &requirer,
                    ));
                }
                // Not a plugin of that catalog: whoever applies the parent says what is missing.
                Err(_) => {}
            }
        }
    }
    Ok(pulled)
}

/// `installPluginFromCatalog`.
pub fn install(
    source: &mut Source,
    remote: &Remote,
    rename: Option<&str>,
    profile: bool,
) -> Result<Plugin, String> {
    let plugin = install_one(source, remote, rename, profile)?;
    ensure_dependencies(source, vec![plugin.id.clone()])?;
    Ok(plugin)
}

/// `plugin pull` and `profile pull`.
pub(super) fn pull(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let profile = ctx
        .args
        .iter()
        .find(|a| !a.starts_with('-'))
        .is_some_and(|a| a == "profile");
    let selector = call
        .args
        .first()
        .and_then(Value::as_str)
        .unwrap_or_default();
    let option = |key: &str| opt_str(call, key).filter(|v| !v.is_empty());
    let given = Given {
        org: option("org"),
        catalog: option("catalog"),
        version: option("version"),
    };
    let env = |n: &str| ctx.host.var(n);
    library(ctx, |db| {
        let Ok(format) = output_format(call) else {
            let given = opt_str(call, "format").unwrap_or_default();
            let message = format!("Invalid --format value: {given}. Use human or json.");
            return Some(refused(&message.into()));
        };
        // Refused before the catalog is asked.
        if let Err(message) = parse_plugin_selector(selector) {
            return Some(refused(&message.into()));
        }
        let mctx = model_ctx(db, &env);
        let mut left_out = Vec::new();
        let mut refusal = None;
        let done = with_catalog(
            ctx,
            option("account"),
            option("baseUrl"),
            |catalog, config| {
                let remote = match resolve(ctx, catalog, config, selector, &given) {
                    Ok(remote) => remote,
                    Err(why) => {
                        refusal = Some(why);
                        return Err(String::new());
                    }
                };
                let mut source = Source {
                    catalog,
                    config,
                    mctx: &mctx,
                    left_out: Vec::new(),
                    created: Vec::new(),
                };
                let plugin = install(&mut source, &remote, option("as"), profile);
                left_out = source.left_out;
                Ok((plugin?, remote))
            },
        );
        let (plugin, remote) = match done {
            Ok(done) => done,
            Err(message) => return Some(refused(&refusal.unwrap_or(message.into()))),
        };
        let mut out = match format {
            Format::Json => print_json(&json!({
                "plugin_name": plugin.name,
                "org_slug": remote.org,
                "catalog_slug": remote.catalog,
                "plugin_slug": remote.slug,
                "version": plugin.version,
            })),
            Format::Human => {
                let mut out = Printed::styled();
                let from = format!("{} from {}", plugin.name, remote.short());
                out.success(&format!("Installed plugin {}", undriven(&from)));
                out
            }
        };
        for line in &left_out {
            out.warn(&undriven(line));
        }
        Some(out)
    })
}

/// Installs what an apply names and the library does not hold.
pub(crate) struct Installer<'a> {
    pub ctx: &'a Ctx<'a>,
    pub mctx: &'a models_rs::Ctx<'a>,
    /// What was installed, for the lines the command prints.
    pub fetched: Vec<String>,
    /// What the packages held that was left out.
    pub left_out: Vec<String>,
    created: Vec<CreatedFiles>,
}

impl<'a> Installer<'a> {
    pub(crate) fn new(ctx: &'a Ctx<'a>, mctx: &'a models_rs::Ctx<'a>) -> Self {
        Installer {
            ctx,
            mctx,
            fetched: Vec::new(),
            left_out: Vec::new(),
            created: Vec::new(),
        }
    }

    /// Removes the package files, for a caller that rolls the rows back.
    pub(crate) fn undo(self) {
        for created in self.created.into_iter().rev() {
            created.undo();
        }
    }

    /// `go` with the user's catalogs.
    fn with<T>(
        &mut self,
        go: impl FnOnce(&Ctx, &mut Source) -> Result<T, Refusal>,
    ) -> Result<T, Refusal> {
        let (ctx, mctx) = (self.ctx, self.mctx);
        let (mut refusal, mut left_out, mut created) = (None, Vec::new(), Vec::new());
        let done = with_catalog(ctx, None, None, |catalog, config| {
            let mut source = Source {
                catalog,
                config,
                mctx,
                left_out: Vec::new(),
                created: Vec::new(),
            };
            let done = go(ctx, &mut source);
            (left_out, created) = (source.left_out, source.created);
            done.map_err(|refused| {
                refusal = Some(refused);
                String::new()
            })
        });
        self.left_out.extend(left_out);
        self.created.extend(created);
        done.map_err(|message| refusal.unwrap_or(Refusal::from(message)))
    }

    /// `ensureMissingCatalogDependencies(ids)`.
    pub(crate) fn dependencies(&mut self, ids: &[String]) -> Result<(), String> {
        let mctx = self.mctx;
        // Nothing is asked, and no account is read, when the library holds them all.
        if !missing_dependencies(mctx, ids)? {
            return Ok(());
        }
        let pulled = self.with(|_, source| Ok(ensure_dependencies(source, ids.to_vec())?));
        self.fetched.extend(pulled.map_err(|e| e.message)?);
        Ok(())
    }
}

impl Installs for Installer<'_> {
    fn install(&mut self, selector: &str) -> Result<String, Refusal> {
        let plugin = self.with(|ctx, source| {
            let bare = !selector.contains('/');
            if bare && !public_enabled(ctx.host, source.config) {
                return Err(Refusal {
                    message: format!("Plugin not found: {selector}"),
                    hints: vec![
                        "Enable catalog.publicCatalog in ~/.harnesstap/config.jsonc".to_owned(),
                        "Or use a published selector: org/catalog/slug".to_owned(),
                    ],
                });
            }
            let remote = resolve(
                ctx,
                source.catalog,
                source.config,
                selector,
                &Given::default(),
            )?;
            Ok(install(source, &remote, None, false)?)
        })?;
        self.fetched.push(label(&plugin));
        Ok(plugin.id)
    }

    fn import(&mut self, source: &str) -> Result<String, Refusal> {
        let (id, created) = super::plugin_package::import(self.ctx, self.mctx, source)?;
        self.created.extend(created);
        Ok(id)
    }
}

/// `sourceLabel`: `org/slug@version`.
fn label(plugin: &Plugin) -> String {
    let slug = plugin.origin_locator.as_deref().unwrap_or(&plugin.name);
    let parts: Vec<&str> = slug.split('/').collect();
    match parts[..] {
        [org, "default", slug] => format!("{org}/{slug}@{}", plugin.version),
        _ => format!("{slug}@{}", plugin.version),
    }
}

/// Whether a catalog has to be asked for something `ids` depend on.
fn missing_dependencies(mctx: &models_rs::Ctx, ids: &[String]) -> Result<bool, String> {
    let (mut queue, mut seen) = (ids.to_vec(), HashSet::new());
    while let Some(id) = queue.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        let Some(plugin) = get_plugin_by_id(mctx, &id)? else {
            continue;
        };
        for dep in list_dependencies(mctx, &id)? {
            let constraint = trim(dep.version_constraint.as_str().unwrap_or_default()).to_owned();
            match find_local(mctx, &dep, &constraint)? {
                Some(local) => queue.push(local.id),
                None if target(&plugin, &dep).is_some() => return Ok(true),
                None => {}
            }
        }
    }
    Ok(false)
}

/// Pulls the profile `name` names for `profile use`, with where it comes from. `Err`: the step
/// that failed, and why.
pub(super) fn pull_profile(
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    name: &str,
    account: Option<&str>,
    base_url: Option<&str>,
) -> Result<(Plugin, String), (String, Refusal)> {
    let mut failure = None;
    let lookup = || "the catalog lookup".to_owned();
    let done = with_catalog(ctx, account, base_url, |catalog, config| {
        let remote = resolve(ctx, catalog, config, name, &Given::default());
        let remote = remote.map_err(|refusal| failure = Some((lookup(), refusal)));
        let Ok(remote) = remote else {
            return Err(String::new());
        };
        let mut source = Source {
            catalog,
            config,
            mctx,
            left_out: Vec::new(),
            created: Vec::new(),
        };
        let plugin = install(&mut source, &remote, None, true).map_err(|message| {
            // formatCanonicalPublishedSelectorWithVersion
            let asked = match &remote.version {
                Some(version) => format!("{}@{version}", remote.key()),
                None => remote.key(),
            };
            let hint = format!("Pull it first: ht profile pull {asked}");
            let refusal = Refusal {
                message,
                hints: Some(hint)
                    .filter(|_| shell_safe(&asked))
                    .into_iter()
                    .collect(),
            };
            failure = Some((format!("pulling {asked}"), refusal));
            String::new()
        })?;
        let source = label(&plugin);
        Ok((plugin, source))
    });
    done.map_err(|message| failure.unwrap_or_else(|| (lookup(), message.into())))
}
