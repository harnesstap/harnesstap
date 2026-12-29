//! The plugins a profile takes from a marketplace or a git repository
//! (`src/services/plugin-pin-apply.ts`): installed into the library before the apply, or, for a
//! dry run, given the place an install would give them.
//!
//! A version the library already holds and the profile still accepts is kept: an apply does not
//! move it, `plugin update` does (ADR-033).

use std::collections::HashSet;
use std::path::Path;

use emit_rs::js::trim;
use host_plugins_rs::install_root::resolve_install_root;
use models_rs::Ctx as Model;
use models_rs::resource::{ConflictPolicy, Resource, ResourceUpdate, update_resource};
use node_semver_rs::Options as Semver;
use plugin_model_rs::composition::{
    CompositionHost, assert_no_marketplace_plugin_name_collision, ensure_plugin_resource,
    find_plugin_resource_by_pin,
};
use plugin_model_rs::dependency::{list_dependencies, parse_dependency_ref};
use plugin_model_rs::profile::is_profile_plugin;
use plugin_model_rs::{get_plugin_by_name, merge_plugins_by_id, resolve_plugin_selector};
use serde_json::{Value, json};

pub use crate::git::shown;
use crate::host_plugin_source::Host;
use crate::resource_sync::{Options, SidecarHost, bare, materialize, sync_plugin};
use crate::{Ctx, git, library_plugin_import, marketplace_catalog, marketplaces};

/// A pin of the profile, and the version it now has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    pub reference: String,
    pub version: String,
}

/// A pin the library does not hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Missing {
    pub reference: String,
    pub constraint: String,
    /// The marketplace that is added to the settings for it, when the profile declares one that
    /// is not there yet.
    pub marketplace: Option<String>,
}

impl Missing {
    /// Whether a yes to this one is a yes to `pin`: the marketplace may have been added since.
    fn covers(&self, pin: &Missing) -> bool {
        self.reference == pin.reference
            && self.constraint == pin.constraint
            && (pin.marketplace.is_none() || self.marketplace == pin.marketplace)
    }
}

impl std::fmt::Display for Missing {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", git::shown(&self.reference))?;
        if let Some(constraint) = wanted(&self.constraint) {
            write!(f, " {constraint}")?;
        }
        match &self.marketplace {
            Some(url) => write!(f, " (adds its marketplace {})", git::shown(url)),
            None => Ok(()),
        }
    }
}

/// Why the pins could not be made ready.
#[derive(Debug)]
pub enum PinError {
    /// These would be installed, which was not agreed to.
    NeedsYes(Vec<Missing>),
    Failed(String),
}

impl From<String> for PinError {
    fn from(message: String) -> Self {
        PinError::Failed(message)
    }
}

impl PinError {
    pub fn message(&self) -> &str {
        match self {
            PinError::NeedsYes(_) => "Pass --yes to install pinned plugins without a prompt.",
            PinError::Failed(message) => message,
        }
    }
}

/// Fetches the plugins a composition attaches with `--sync`, given as selector and version, then
/// runs it: a composition is one transaction, and the network has no place in it. `run` also gets
/// what could not be fetched; the sync then uses what is on this machine.
pub fn with_synced<T>(
    ctx: &Ctx,
    mctx: &Model,
    wanted: &[(String, Option<String>)],
    run: impl FnOnce(&dyn CompositionHost, &[String]) -> T,
) -> T {
    let sources = Host::of(ctx);
    let host = SidecarHost {
        host: &sources,
        mctx,
        fetched: Default::default(),
    };
    let failed: Vec<String> = wanted
        .iter()
        .filter_map(|(selector, version)| {
            let reason = host.prepare(selector, version.as_deref()).err()?;
            Some(format!(
                "Could not fetch {}: {reason}",
                shown(bare(selector))
            ))
        })
        .collect();
    run(&host, &failed)
}

/// How far to go.
#[derive(Clone, Copy)]
pub enum Mode<'a> {
    /// Install what is missing.
    Install,
    /// Install these, and refuse when something else is missing.
    Agreed(&'a [Missing]),
    /// A dry run: nothing is fetched. Call it in a transaction that is rolled back.
    Plan,
}

/// The constraint, without the words that mean any version.
pub(crate) fn wanted(constraint: &str) -> Option<&str> {
    Some(trim(constraint)).filter(|c| !matches!(*c, "" | "*" | "latest"))
}

fn accepts(git: bool, constraint: &str, version: &str) -> bool {
    // The pin's row is kept by constraint: for a git one, it is the commit that was fetched.
    git || wanted(constraint).is_none_or(|wanted| {
        wanted == version || node_semver_rs::satisfies(version, wanted, Semver::STRICT)
    })
}

/// The version the library holds for a pin, if it is still there and accepted.
fn held(
    mctx: &Model,
    reference: &str,
    constraint: &str,
    git: bool,
) -> Result<Option<String>, String> {
    let Some(row) = find_plugin_resource_by_pin(mctx, reference, Some(constraint))? else {
        return Ok(None);
    };
    let Some(version) = row.metadata["resolved_version"].as_str() else {
        return Ok(None);
    };
    let name = parse_dependency_ref(reference).name;
    let there = get_plugin_by_name(mctx, &name, Some(version))?.is_some();
    Ok((there && accepts(git, constraint, version)).then(|| version.to_owned()))
}

/// `registerDeclaredMarketplaces`: where the profile says the marketplace `name` is, when nobody
/// has that name yet.
pub(crate) fn declared(host: &Host, claude: Option<&Value>, name: &str) -> Option<String> {
    let source = &claude?["marketplaces"].as_object()?.get(name)?["source"];
    if marketplaces::visible_marketplace(&host.dir, &host.home, name).is_some()
        || marketplace_catalog::source(&host.dir, name).is_some()
        || marketplaces::has_dot_segment(name)
    {
        return None;
    }
    let text = |key: &str| source[key].as_str().map(trim).filter(|t| !t.is_empty());
    let url = match source["source"].as_str() {
        Some("github") => text("repo").map(|repo| {
            let repo = repo.strip_suffix(".git").unwrap_or(repo);
            format!("https://github.com/{repo}.git")
        }),
        Some("git" | "url") => text("url")
            .filter(|url| !git::is_local(url))
            .map(str::to_owned),
        // It only means something on the machine that has it.
        Some("directory") => text("path")
            .filter(|path| os_rs::is_absolute(path) && Path::new(path).is_dir())
            .map(str::to_owned),
        _ => None,
    };
    url.filter(|url| git::is_local(url) || git::check_url(url).is_ok())
}

/// What is known without the network of the version an install would take.
fn planned_version(host: &Host, reference: &str, constraint: &str, git: bool) -> Option<String> {
    let exact = |version: &str| node_semver_rs::valid(version, Semver::STRICT).is_some();
    if let Some(version) = wanted(constraint).filter(|c| exact(c)) {
        return Some(version.to_owned());
    }
    if git {
        return None;
    }
    let parsed = parse_dependency_ref(reference);
    marketplace_catalog::list(&host.dir, &parsed.namespace)
        .iter()
        .find(|plugin| plugin["name"] == parsed.name.as_str())
        .and_then(|plugin| plugin["version"].as_str())
        .filter(|version| exact(version) && accepts(false, constraint, version))
        .map(str::to_owned)
}

/// The library row of this pin. `*` and `latest` are stored as `marketplace#*` or
/// `marketplace#latest`; an install with no wanted version would otherwise write
/// the unconstrained row, and the apply would then find the stored pin unsynced.
/// The stored pin is looked up first, as `syncPluginPinsForApply` did.
fn pin_row(mctx: &Model, reference: &str, constraint: &str) -> Result<Resource, String> {
    let lookup = Some(constraint).filter(|c| !c.is_empty());
    if let Some(found) = find_plugin_resource_by_pin(mctx, reference, lookup)? {
        return Ok(found);
    }
    ensure_plugin_resource(mctx, reference, wanted(constraint), None)
}

fn set_resolved(mctx: &Model, pin: &Resource, version: &str) -> Result<(), String> {
    let mut metadata = pin.metadata.as_object().cloned().unwrap_or_default();
    metadata.insert("resolved_version".into(), json!(version));
    metadata.insert("sync_status".into(), json!("synced"));
    let update = ResourceUpdate {
        name: None,
        description: None,
        content: None,
        metadata: Some(Value::Object(metadata)),
    };
    update_resource(mctx, &pin.id, &update)?;
    Ok(())
}

/// The marketplace plugins of `root` that a harness already installed, put in the library from
/// that copy: nothing is fetched. One that cannot be read stays missing. The messages are why.
pub(crate) fn adopt(ctx: &Ctx, mctx: &Model, root: &str) -> Vec<String> {
    let host = Host::of(ctx);
    let options = Options {
        policy: ConflictPolicy::Overwrite,
        dry_run: false,
        force: false,
    };
    let dependencies = match list_dependencies(mctx, root) {
        Ok(dependencies) => dependencies,
        Err(message) => return vec![message],
    };
    let mut errors = Vec::new();
    for dependency in dependencies {
        let parsed = parse_dependency_ref(&dependency.reference);
        if parsed.source_kind != "marketplace" || parsed.namespace == "local" {
            continue;
        }
        let reference = parsed.origin_ref.as_str();
        let constraint = dependency.version_constraint.as_str().unwrap_or("");
        match held(mctx, reference, constraint, false) {
            Ok(Some(_)) => continue,
            Err(message) => {
                errors.push(could_not_add(reference, &message));
                continue;
            }
            Ok(None) => {}
        }
        // The library keeps one plugin per name: a second marketplace copy is not an error.
        if get_plugin_by_name(mctx, &parsed.name, None)
            .ok()
            .flatten()
            .is_some()
            && assert_no_marketplace_plugin_name_collision(mctx, reference).is_err()
        {
            continue;
        }
        let path = match resolve_install_root(mctx, reference, &host.home, &host.cwd) {
            Ok(Some(path)) => path,
            Ok(None) => continue,
            Err(message) => {
                errors.push(could_not_add(reference, &message));
                continue;
            }
        };
        let row = match pin_row(mctx, reference, constraint) {
            Ok(row) => row,
            Err(message) => {
                errors.push(could_not_add(reference, &message));
                continue;
            }
        };
        match sync_plugin(mctx, &host, &row, Some(path), &options) {
            Err(message) => errors.push(could_not_add(
                reference,
                &crate::profile_discard::plain(message),
            )),
            Ok(synced) => {
                if matches!(held(mctx, reference, constraint, false), Ok(None)) {
                    let reason = synced
                        .stale
                        .first()
                        .map(|(_, reason)| reason.as_str())
                        .unwrap_or("its folder holds no plugin");
                    errors.push(could_not_add(reference, reason));
                }
            }
        }
    }
    errors
}

/// Why a missing marketplace plugin of `root` could not be read from the copy a harness installed.
/// Nothing is written.
pub(crate) fn explain_missing(ctx: &Ctx, mctx: &Model, root: &str) -> Vec<String> {
    let host = Host::of(ctx);
    let Ok(dependencies) = list_dependencies(mctx, root) else {
        return Vec::new();
    };
    let mut errors = Vec::new();
    for dependency in dependencies {
        let parsed = parse_dependency_ref(&dependency.reference);
        if parsed.source_kind != "marketplace" || parsed.namespace == "local" {
            continue;
        }
        let reference = parsed.origin_ref.as_str();
        let constraint = dependency.version_constraint.as_str().unwrap_or("");
        if !matches!(held(mctx, reference, constraint, false), Ok(None)) {
            continue;
        }
        if get_plugin_by_name(mctx, &parsed.name, None)
            .ok()
            .flatten()
            .is_some()
        {
            continue;
        }
        let Ok(Some(path)) = resolve_install_root(mctx, reference, &host.home, &host.cwd) else {
            continue;
        };
        if let Err(message) = crate::resource_sync::scan(mctx, &path) {
            errors.push(could_not_add(
                reference,
                &crate::profile_discard::plain(message),
            ));
        }
    }
    errors
}

fn could_not_add(reference: &str, reason: &str) -> String {
    format!("Could not add {}: {reason}", git::shown(reference))
}

/// `syncPluginPinsForApply` for one pin: its version.
pub(crate) fn install(
    ctx: &Ctx,
    mctx: &Model,
    host: &Host,
    reference: &str,
    constraint: &str,
    git: bool,
) -> Result<String, String> {
    let row = pin_row(mctx, reference, constraint)?;
    if git {
        let name = parse_dependency_ref(reference).name;
        let wanted = wanted(constraint);
        let plugin =
            library_plugin_import::from_git_dependency(ctx, mctx, reference, wanted, &name)
                .map_err(|message| {
                    let at = wanted.map(|c| format!(" at {c}")).unwrap_or_default();
                    format!(
                        "Could not fetch git dependency {}{at}: {message}",
                        git::shown(reference)
                    )
                })?;
        set_resolved(mctx, &row, &plugin.version)?;
        return Ok(plugin.version);
    }
    assert_no_marketplace_plugin_name_collision(mctx, reference)?;
    let fetched = host.install_pin(mctx, reference, wanted(constraint));
    let root = match &fetched {
        Ok((_, path)) => Some(path.clone()),
        // A copy a harness installed will do.
        Err(_) => resolve_install_root(mctx, reference, &host.home, &host.cwd)?,
    };
    let Some(root) = root else {
        let reason = fetched.err().unwrap_or_default();
        return Err(format!("Could not install {reference}: {reason}"));
    };
    let options = Options {
        policy: ConflictPolicy::Overwrite,
        dry_run: false,
        force: false,
    };
    sync_plugin(mctx, host, &row, Some(root), &options)?;
    let version = held(mctx, reference, constraint, false)?;
    version.ok_or_else(|| match fetched {
        Ok(_) => format!("Could not install {reference}: its folder holds no plugin"),
        Err(reason) => format!("Could not install {reference}: {reason}"),
    })
}

/// [`prepare`] of what `selector` names, before it is applied to the home. What the apply refuses
/// installs nothing: the apply says why.
pub fn install_for(
    ctx: &Ctx,
    mctx: &Model,
    selector: &str,
    any_plugin: bool,
) -> Result<(), String> {
    let Ok(Some(plugin)) = resolve_plugin_selector(mctx, selector) else {
        return Ok(());
    };
    if !any_plugin && !is_profile_plugin(&plugin) {
        return Ok(());
    }
    // Copies a harness already installed, including profiles created before that was done.
    let _ = adopt(ctx, mctx, &plugin.id);
    prepare(ctx, mctx, &plugin.id, Mode::Install)
        .map(drop)
        .map_err(|e| e.message().to_owned())
}

/// Makes the pins of the plugin `root` and of all it depends on ready to resolve: the ones that
/// were not in the library.
pub fn prepare(ctx: &Ctx, mctx: &Model, root: &str, mode: Mode) -> Result<Vec<Pin>, PinError> {
    let mut done = Vec::new();
    round(ctx, mctx, root, mode, &mut done).map(|()| done)
}

/// [`prepare`] that installs only what `agree` says yes to: it is asked again when an installed
/// plugin has pins of its own. `NeedsYes`: what it said no to.
pub fn prepare_agreed(
    ctx: &Ctx,
    mctx: &Model,
    root: &str,
    agree: &mut dyn FnMut(&[Missing]) -> bool,
) -> Result<Vec<Pin>, PinError> {
    let mut done = Vec::new();
    let mut agreed = Vec::new();
    loop {
        match round(ctx, mctx, root, Mode::Agreed(&agreed), &mut done) {
            Ok(()) => return Ok(done),
            Err(PinError::NeedsYes(missing)) if agree(&missing) => agreed.extend(missing),
            Err(e) => return Err(e),
        }
    }
}

fn round(
    ctx: &Ctx,
    mctx: &Model,
    root: &str,
    mode: Mode,
    done: &mut Vec<Pin>,
) -> Result<(), PinError> {
    let host = Host::of(ctx);
    let mut missing = Vec::new();
    let mut queue = vec![root.to_owned()];
    let mut seen = HashSet::new();
    while let Some(id) = queue.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        let dependencies = list_dependencies(mctx, &id)?;
        let mut merged = None;
        for dependency in &dependencies {
            let parsed = parse_dependency_ref(&dependency.reference);
            let reference = parsed.origin_ref.as_str();
            let constraint = dependency.version_constraint.as_str().unwrap_or("");
            let git = parsed.source_kind == "git";
            if !git && parsed.source_kind != "marketplace" {
                let at = wanted(constraint).map(|c| format!("{reference}@{c}"));
                let found = match at {
                    Some(at) => resolve_plugin_selector(mctx, &at).ok().flatten(),
                    None => None,
                };
                let found = match found {
                    Some(plugin) => Some(plugin),
                    None => resolve_plugin_selector(mctx, reference).ok().flatten(),
                };
                queue.extend(found.map(|plugin| plugin.id));
                continue;
            }
            // The mark an imported plugin keeps of itself.
            if parsed.namespace == "local" {
                continue;
            }
            let version = match held(mctx, reference, constraint, git)? {
                Some(version) => version,
                // A home can have one name from two marketplaces. The library keeps one of
                // them, and the profile that lists both gets that one.
                None if !git
                    && dependencies.iter().any(|other| {
                        other.name == parsed.name && other.reference != dependency.reference
                    })
                    && assert_no_marketplace_plugin_name_collision(mctx, reference).is_err() =>
                {
                    continue;
                }
                None => {
                    let version = if matches!(mode, Mode::Plan) {
                        let version = planned_version(&host, reference, constraint, git)
                            .ok_or_else(|| {
                                format!(
                                    "{} is not in the library yet, and which version it would get is only known once it is installed. Run without --dry-run to install it.",
                                    git::shown(reference)
                                )
                            })?;
                        materialize(mctx, reference, &parsed.name, &version)?;
                        version
                    } else {
                        if merged.is_none() {
                            merged = Some(merge_plugins_by_id(mctx, std::slice::from_ref(&id))?);
                        }
                        let claude = merged.as_ref().and_then(|merged| merged.claude.as_ref());
                        let pin = Missing {
                            reference: reference.to_owned(),
                            constraint: constraint.to_owned(),
                            marketplace: (!git)
                                .then(|| declared(&host, claude, &parsed.namespace))
                                .flatten(),
                        };
                        if let Mode::Agreed(agreed) = mode
                            && !agreed.iter().any(|agreed| agreed.covers(&pin))
                        {
                            if !missing.contains(&pin) {
                                missing.push(pin);
                            }
                            continue;
                        }
                        if let Some(url) = &pin.marketplace {
                            marketplaces::register(ctx, &host.dir, &parsed.namespace, url)?;
                        }
                        install(ctx, mctx, &host, reference, constraint, git)?
                    };
                    done.push(Pin {
                        reference: reference.to_owned(),
                        version: version.clone(),
                    });
                    version
                }
            };
            let plugin = get_plugin_by_name(mctx, &parsed.name, Some(&version))?;
            queue.extend(plugin.map(|plugin| plugin.id));
        }
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(PinError::NeedsYes(missing))
    }
}

#[cfg(test)]
mod tests {
    use plugin_model_rs::dependency::ensure_dependency_resource;

    use super::*;
    use crate::boot::{model, open_library};
    use crate::test_support::Home;

    #[test]
    fn a_star_or_latest_pin_row_is_the_stored_constraint_row() {
        let home = Home::new("pin-row");
        home.sql("SELECT 1");
        let path = home.at("").to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| path.clone());
        let db = open_library(&env).unwrap();
        let mctx = model(&db, &env);
        for constraint in ["*", "latest"] {
            ensure_dependency_resource(&mctx, "docs@market", Some(constraint), None).unwrap();
            let row = pin_row(&mctx, "docs@market", constraint).unwrap();
            assert_eq!(row.namespace, format!("market#{constraint}"));
        }
        ensure_dependency_resource(&mctx, "plain@market", None, None).unwrap();
        let row = pin_row(&mctx, "plain@market", "").unwrap();
        assert_eq!(row.namespace, "market");
    }
}
