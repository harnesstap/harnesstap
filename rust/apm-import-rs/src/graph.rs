//! `src/services/apm-graph.ts`: walks `dependencies.apm` breadth first, imports
//! each package into the plugin model and links it under its parent.
//!
//! Fetching a git package goes over the network and importing one runs the
//! scanner, so both go through [`ApmGraphHost`].

use std::collections::{HashMap, VecDeque};
use std::fs;

use apm_rs::dependencies::{ParsedApmDependency, SourceKind, is_filesystem_apm_dependency};
use apm_rs::git_resolve::{ApmGitResolution, canonical_apm_repo_url, is_apm_virtual_file_path};
use apm_rs::license::read_declared_license;
use apm_rs::manifest::read_package_runtime_apm_dependencies;
use apm_rs::path_containment::{assert_contained_path, posix_resolve};
use db_rs::paths::{harnesstap_dir, posix_join};
use indexmap::IndexMap;
use lockfile_rs::{ApmGitLockFields, Lockfile, read_lockfile};
use models_rs::Ctx;
use plugin_model_rs::claude_pins::resolve_home_root;
use plugin_model_rs::dependency::{AddDependencyOptions, add_dependency};
use plugin_model_rs::{Plugin, get_plugin_by_name};
use serde::Serialize;

use crate::{ApmError, Result};

/// `resolveAndFetchApmGitDependency`'s result: the resolution and where it was
/// checked out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchedApmGit {
    pub resolution: ApmGitResolution,
    pub checkout_root: String,
}

/// `peekApmPackageIdentity`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PeekedIdentity {
    pub name: Option<String>,
    pub version: Option<String>,
}

/// What the graph hands to code that is not ported: git over the network
/// (`apm-git-resolve.ts`) and the package import (`apm-git-import.ts`, which
/// runs the scanner).
pub trait ApmGraphHost {
    /// `resolveAndFetchApmGitDependency(dependency, harnesstapDir, { update, lock })`.
    fn fetch_git(
        &self,
        dependency: &ParsedApmDependency,
        harnesstap_dir: &str,
        update: bool,
        lock: Option<&Lockfile>,
    ) -> Result<FetchedApmGit>;
    /// `gitCheckoutPackageRoot(resolution, checkoutRoot)`.
    fn git_checkout_package_root(
        &self,
        resolution: &ApmGitResolution,
        checkout_root: &str,
    ) -> Result<String>;
    /// `peekApmPackageIdentity(packageRoot)`.
    fn peek_package_identity(&self, package_root: &str) -> PeekedIdentity;
    /// `importApmGitCheckout(fetched, checkoutRoot, { allowEmpty })`.
    fn import_git_checkout(
        &self,
        ctx: &Ctx,
        fetched: &FetchedApmGit,
        allow_empty: bool,
    ) -> Result<(Plugin, ApmGitResolution)>;
    /// `importApmLocalPackage(packageRoot, name, originRef, { allowEmpty })`.
    fn import_local_package(
        &self,
        ctx: &Ctx,
        package_root: &str,
        name: &str,
        origin_ref: &str,
        allow_empty: bool,
    ) -> Result<Plugin>;
}

/// `ImportedApmPackage`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedApmPackage {
    pub name: String,
    pub version: String,
    pub plugin_id: String,
}

/// `MaterializeApmGraphResult`. `imported` keeps the insertion order of the
/// original's `Map`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MaterializeApmGraphResult {
    pub imported: IndexMap<String, ImportedApmPackage>,
    pub git_locks: Vec<ApmGitLockFields>,
}

/// `materializeApmDependencyGraph`'s options, with the project config split
/// into the two fields it reads.
#[derive(Clone, Copy, Debug, Default)]
pub struct MaterializeOptions<'a> {
    pub update: bool,
    pub harnesstap_dir: Option<&'a str>,
}

fn graph_error(message: impl Into<String>) -> ApmError {
    ApmError::new("ApmGraphError", message)
}

/// `gitDependencyKey`.
pub fn git_dependency_key(origin_ref: &str, path: Option<&str>) -> String {
    match path.filter(|p| !p.is_empty()) {
        Some(p) => format!("{origin_ref}#{p}"),
        None => origin_ref.to_owned(),
    }
}

/// `apmDependencyIdentity`.
pub fn apm_dependency_identity(
    ctx: &Ctx,
    dependency: &ParsedApmDependency,
    declaring_root: &str,
) -> Result<String> {
    Ok(match dependency.source_kind {
        SourceKind::Git => format!(
            "git:{}::{}",
            canonical_apm_repo_url(&dependency.origin_ref),
            dependency.path.as_deref().unwrap_or("")
        ),
        SourceKind::Catalog => format!("catalog:{}", dependency.origin_ref),
        SourceKind::Marketplace => format!("marketplace:{}", dependency.origin_ref),
        SourceKind::Local if is_filesystem_apm_dependency(dependency) => format!(
            "path:{}",
            resolve_filesystem_package_root(ctx, declaring_root, dependency)?
        ),
        SourceKind::Local => format!("local:{}", dependency.name),
    })
}

fn expand_home(ctx: &Ctx, origin_ref: &str) -> String {
    if origin_ref.starts_with("~/") || origin_ref.starts_with("~\\") {
        return posix_join(&[&resolve_home_root(ctx.env), &origin_ref[2..]]);
    }
    origin_ref.to_owned()
}

/// `resolveFilesystemPackageRoot`.
pub fn resolve_filesystem_package_root(
    ctx: &Ctx,
    declaring_root: &str,
    dependency: &ParsedApmDependency,
) -> Result<String> {
    let expanded = expand_home(ctx, &dependency.origin_ref);
    if expanded.starts_with('/') {
        return Ok(posix_resolve(&[&expanded]));
    }
    let relative = expanded
        .strip_prefix("./")
        .unwrap_or(&expanded)
        .replace('\\', "/");
    assert_contained_path(declaring_root, &relative)?;
    Ok(posix_resolve(&[declaring_root, &relative]))
}

fn fail_closed_missing(label: &str) -> ApmError {
    graph_error(format!(
        "APM package {label} is missing: apply aborted closed"
    ))
}

/// `existsSync(p) && lstatSync(p).isDirectory()`: a directory that is not a
/// symlink (one `lstat` answers both).
fn is_real_directory(path: &str) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

#[derive(Clone)]
struct ClaimedPackage {
    identity: String,
    package: ImportedApmPackage,
}

struct WalkFrame {
    dependency: ParsedApmDependency,
    declaring_root: String,
    parent_plugin_id: Option<String>,
    ancestors: Vec<String>,
}

struct Walk<'a, 'c> {
    ctx: &'a Ctx<'c>,
    host: &'a dyn ApmGraphHost,
    result: MaterializeApmGraphResult,
    claimed_by_name: HashMap<String, ClaimedPackage>,
    claimed_by_identity: HashMap<String, ClaimedPackage>,
    queue: VecDeque<WalkFrame>,
    lock: Option<Lockfile>,
    harnesstap_dir: String,
    update: bool,
}

/// `materializeApmDependencyGraph(config, options)`.
pub fn materialize_apm_dependency_graph(
    ctx: &Ctx,
    host: &dyn ApmGraphHost,
    root_path: &str,
    apm_dependencies: &[ParsedApmDependency],
    options: MaterializeOptions,
) -> Result<MaterializeApmGraphResult> {
    let lock = if options.update {
        None
    } else {
        read_lockfile(root_path)?
    };
    let mut walk = Walk {
        ctx,
        host,
        result: MaterializeApmGraphResult::default(),
        claimed_by_name: HashMap::new(),
        claimed_by_identity: HashMap::new(),
        queue: apm_dependencies
            .iter()
            .map(|dependency| WalkFrame {
                dependency: dependency.clone(),
                declaring_root: root_path.to_owned(),
                parent_plugin_id: None,
                ancestors: Vec::new(),
            })
            .collect(),
        lock,
        harnesstap_dir: options
            .harnesstap_dir
            .map_or_else(|| harnesstap_dir(ctx.env), str::to_owned),
        update: options.update,
    };
    while let Some(frame) = walk.queue.pop_front() {
        walk.visit(&frame)?;
    }
    Ok(walk.result)
}

impl Walk<'_, '_> {
    fn link_parent(
        &self,
        parent_plugin_id: Option<&str>,
        package: &ImportedApmPackage,
    ) -> Result<()> {
        let Some(parent) = parent_plugin_id.filter(|p| !p.is_empty()) else {
            return Ok(());
        };
        add_dependency(
            self.ctx,
            parent,
            &package.name,
            &AddDependencyOptions {
                version_constraint: Some(&package.version),
                ..Default::default()
            },
        )?;
        Ok(())
    }

    fn visit(&mut self, frame: &WalkFrame) -> Result<()> {
        let identity = apm_dependency_identity(self.ctx, &frame.dependency, &frame.declaring_root)?;
        if frame.ancestors.contains(&identity) {
            let mut chain = frame.ancestors.clone();
            chain.push(identity);
            return Err(graph_error(format!(
                "APM dependency cycle: {}: apply aborted closed",
                chain.join(" \u{2192} ")
            )));
        }
        if let Some(already) = self.claimed_by_identity.get(&identity) {
            return self.link_parent(frame.parent_plugin_id.as_deref(), &already.package);
        }
        match frame.dependency.source_kind {
            SourceKind::Git => self.visit_git(frame, &identity),
            SourceKind::Local => self.visit_local(frame, &identity),
            SourceKind::Catalog | SourceKind::Marketplace => {
                self.visit_library_package(frame, &identity)
            }
        }
    }

    fn claimed_by_other(&self, name: &str, identity: &str) -> bool {
        self.claimed_by_name
            .get(name)
            .is_some_and(|c| c.identity != identity)
    }

    fn claim_and_enqueue(
        &mut self,
        frame: &WalkFrame,
        identity: &str,
        package: ImportedApmPackage,
        package_root: Option<&str>,
        walk_nested: bool,
    ) -> Result<bool> {
        // Root (or the first claimant) wins; do not replace or attach the loser.
        if self.claimed_by_other(&package.name, identity) {
            return Ok(false);
        }
        let claimed = ClaimedPackage {
            identity: identity.to_owned(),
            package: package.clone(),
        };
        self.claimed_by_identity
            .insert(identity.to_owned(), claimed.clone());
        self.claimed_by_name.insert(package.name.clone(), claimed);
        let dependency = &frame.dependency;
        self.result.imported.insert(
            git_dependency_key(&dependency.origin_ref, dependency.path.as_deref()),
            package.clone(),
        );
        if is_filesystem_apm_dependency(dependency) {
            self.result
                .imported
                .insert(identity.to_owned(), package.clone());
        }
        self.link_parent(frame.parent_plugin_id.as_deref(), &package)?;

        let Some(package_root) = package_root.filter(|_| walk_nested) else {
            return Ok(true);
        };
        let mut ancestors = frame.ancestors.clone();
        ancestors.push(identity.to_owned());
        for nested in read_package_runtime_apm_dependencies(package_root.as_ref())? {
            self.queue.push_back(WalkFrame {
                dependency: nested,
                declaring_root: package_root.to_owned(),
                parent_plugin_id: Some(package.plugin_id.clone()),
                ancestors: ancestors.clone(),
            });
        }
        Ok(true)
    }

    fn preview_name(&self, package_root: Option<&str>, dependency: &ParsedApmDependency) -> String {
        package_root
            .and_then(|root| self.host.peek_package_identity(root).name)
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| dependency.name.clone())
    }

    fn visit_git(&mut self, frame: &WalkFrame, identity: &str) -> Result<()> {
        let fetched = self.host.fetch_git(
            &frame.dependency,
            &self.harnesstap_dir,
            self.update,
            self.lock.as_ref(),
        )?;
        let virtual_file = fetched
            .resolution
            .virtual_path
            .as_deref()
            .is_some_and(|p| !p.is_empty() && is_apm_virtual_file_path(p));
        let package_root = if virtual_file {
            None
        } else {
            Some(
                self.host
                    .git_checkout_package_root(&fetched.resolution, &fetched.checkout_root)?,
            )
        };
        if let Some(root) = package_root.as_deref()
            && !is_real_directory(root)
        {
            return Err(fail_closed_missing(&frame.dependency.origin_ref));
        }
        let preview = self.preview_name(package_root.as_deref(), &frame.dependency);
        if self.claimed_by_other(&preview, identity) {
            return Ok(());
        }
        let nested = match package_root.as_deref() {
            Some(root) => read_package_runtime_apm_dependencies(root.as_ref())?.len(),
            None => 0,
        };
        let (plugin, resolution) = self
            .host
            .import_git_checkout(self.ctx, &fetched, nested > 0)?;
        let name = plugin.name.clone();
        let claimed = self.claim_and_enqueue(
            frame,
            identity,
            ImportedApmPackage {
                name: plugin.name,
                version: plugin.version,
                plugin_id: plugin.id,
            },
            package_root.as_deref(),
            !virtual_file,
        )?;
        if claimed {
            push_git_lock(
                &mut self.result.git_locks,
                &name,
                &resolution,
                &fetched.checkout_root,
            );
        }
        Ok(())
    }

    fn visit_local(&mut self, frame: &WalkFrame, identity: &str) -> Result<()> {
        if !is_filesystem_apm_dependency(&frame.dependency) {
            return self.visit_library_package(frame, identity);
        }
        let dependency = &frame.dependency;
        let package_root =
            resolve_filesystem_package_root(self.ctx, &frame.declaring_root, dependency)?;
        if !is_real_directory(&package_root) {
            return Err(fail_closed_missing(&dependency.origin_ref));
        }
        // The original checks for a symlink here too, but `lstat` already said
        // directory, so it never is one.
        let preview = self.preview_name(Some(&package_root), dependency);
        if self.claimed_by_other(&preview, identity) {
            return Ok(());
        }
        let nested = read_package_runtime_apm_dependencies(package_root.as_ref())?.len();
        let plugin = self.host.import_local_package(
            self.ctx,
            &package_root,
            &dependency.name,
            &dependency.origin_ref,
            nested > 0,
        )?;
        self.claim_and_enqueue(
            frame,
            identity,
            ImportedApmPackage {
                name: plugin.name,
                version: plugin.version,
                plugin_id: plugin.id,
            },
            Some(&package_root),
            true,
        )?;
        Ok(())
    }

    /// Root catalog, marketplace and named local plugins stay on the apply
    /// selector path (they may be pulled later). Nested ones must already exist.
    fn visit_library_package(&mut self, frame: &WalkFrame, identity: &str) -> Result<()> {
        if frame.parent_plugin_id.as_deref().is_none_or(str::is_empty) {
            return Ok(());
        }
        let dependency = &frame.dependency;
        let plugin = match get_plugin_by_name(self.ctx, &dependency.name, None)? {
            Some(p) => p,
            None => get_plugin_by_name(self.ctx, &dependency.apply_selector, None)?
                .ok_or_else(|| fail_closed_missing(&dependency.apply_selector))?,
        };
        if self.claimed_by_other(&plugin.name, identity) {
            return Ok(());
        }
        self.claim_and_enqueue(
            frame,
            identity,
            ImportedApmPackage {
                name: plugin.name,
                version: plugin.version,
                plugin_id: plugin.id,
            },
            None,
            false,
        )?;
        Ok(())
    }
}

fn non_empty(v: &Option<String>) -> Option<String> {
    v.clone().filter(|s| !s.is_empty())
}

/// `pushGitLock`.
fn push_git_lock(
    git_locks: &mut Vec<ApmGitLockFields>,
    plugin_name: &str,
    resolution: &ApmGitResolution,
    checkout_root: &str,
) {
    let virtual_path = non_empty(&resolution.virtual_path);
    let license_root = match virtual_path.as_deref() {
        Some(p) => posix_join(&[checkout_root, p]),
        None => checkout_root.to_owned(),
    };
    git_locks.push(ApmGitLockFields {
        name: plugin_name.to_owned(),
        repo_url: resolution.repo_url.clone(),
        resolved_commit: resolution.commit.clone(),
        resolved_ref: non_empty(&resolution.resolved_ref),
        constraint: non_empty(&resolution.constraint),
        resolved_tag: non_empty(&resolution.resolved_tag),
        virtual_path,
        declared_license: read_declared_license(&license_root).filter(|l| !l.is_empty()),
    });
}
