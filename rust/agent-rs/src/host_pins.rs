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

/// Why the pins could not be made ready.
#[derive(Debug)]
pub enum PinError {
    /// These would be installed, which was not agreed to.
    NeedsYes(Vec<String>),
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
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Install what is missing.
    Install,
    /// Refuse when something is missing.
    Ask,
    /// A dry run: nothing is fetched. Call it in a transaction that is rolled back.
    Plan,
}

/// The constraint, without the words that mean any version.
fn wanted(constraint: &str) -> Option<&str> {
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

/// `registerDeclaredMarketplaces`: the marketplaces the profile declares, under names nobody
/// has yet.
fn register_declared(ctx: &Ctx, host: &Host, claude: Option<&Value>) {
    let declared = claude.and_then(|claude| claude["marketplaces"].as_object());
    for (name, entry) in declared.into_iter().flatten() {
        if marketplaces::visible_marketplace(&host.dir, &host.home, name).is_some()
            || marketplace_catalog::source(&host.dir, name).is_some()
            || marketplaces::has_dot_segment(name)
        {
            continue;
        }
        let source = &entry["source"];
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
                .filter(|path| path.starts_with('/') && Path::new(path).is_dir())
                .map(str::to_owned),
            _ => None,
        };
        if let Some(url) = url.filter(|url| git::is_local(url) || git::check_url(url).is_ok()) {
            // A marketplace that cannot be added shows when a plugin of it is installed.
            let _ = marketplaces::register(ctx, &host.dir, name, &url);
        }
    }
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

/// `syncPluginPinsForApply` for one pin: its version.
fn install(
    ctx: &Ctx,
    mctx: &Model,
    host: &Host,
    reference: &str,
    constraint: &str,
    git: bool,
) -> Result<String, String> {
    let row = ensure_plugin_resource(mctx, reference, wanted(constraint), None)?;
    if git {
        let plugin =
            library_plugin_import::from_git_dependency(ctx, mctx, reference, wanted(constraint))
                .map_err(|message| {
                    let at = wanted(constraint)
                        .map(|c| format!(" at {c}"))
                        .unwrap_or_default();
                    format!(
                        "Could not fetch git dependency {}{at}: {message}",
                        git::shown(reference)
                    )
                })?;
        let expected = parse_dependency_ref(reference).name;
        if plugin.name != expected {
            return Err(format!(
                "The repository {} holds the plugin {}, not {expected}.",
                git::shown(reference),
                plugin.name
            ));
        }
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
    prepare(ctx, mctx, &plugin.id, Mode::Install)
        .map(drop)
        .map_err(|e| e.message().to_owned())
}

/// Makes the pins of the plugin `root` and of all it depends on ready to resolve: the ones that
/// were not in the library.
pub fn prepare(ctx: &Ctx, mctx: &Model, root: &str, mode: Mode) -> Result<Vec<Pin>, PinError> {
    let host = Host::of(ctx);
    let mut done = Vec::new();
    let mut missing = Vec::new();
    let mut queue = vec![root.to_owned()];
    let mut seen = HashSet::new();
    while let Some(id) = queue.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        let dependencies = list_dependencies(mctx, &id)?;
        let mut registered = false;
        for dependency in dependencies {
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
                None if mode == Mode::Ask => {
                    missing.push(reference.to_owned());
                    continue;
                }
                None => {
                    let version = if mode == Mode::Plan {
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
                        if !std::mem::replace(&mut registered, true) {
                            let merged = merge_plugins_by_id(mctx, std::slice::from_ref(&id))?;
                            register_declared(ctx, &host, merged.claude.as_ref());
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
        Ok(done)
    } else {
        Err(PinError::NeedsYes(missing))
    }
}
