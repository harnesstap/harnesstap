//! `handleProjectApplyCommand` (`src/cli/commands/plugin.ts`) for selectors given on the command
//! line that name plugins of the local library, or the project plugin `apm.yml` builds from its
//! `.apm/` primitives: resolve, gate, generate, then write the harness files, the lock, the
//! ownership rows, the project link and the snapshot.
//!
//! A plugin the library does not hold, or a dependency of one, is installed from its catalog
//! first. Every other outcome is decided before the first write. Handed back before any write: a
//! plugin with pins (host plugin syncs), a Claude plugin config, the
//! errors the original follows with a recovery prompt, `--explain` once the roots resolve,
//! telemetry on (the original reports the apply), a conflict policy that prompts, a project
//! keyed by its git origin, and anything the ported services hold. Files are written through
//! the ported materialization (which refuses links out of the root); the database rows go in
//! one transaction committed once the output is built.

use std::collections::HashSet;

use apm_import_rs::git_import::{PluginSourceScanner, ScannedPluginSource};
use apm_import_rs::graph::{ApmGraphHost, FetchedApmGit};
use apm_import_rs::project_plugin::{
    ManifestApplyOptions, ProfilePullOptions, ProjectPluginHost, ResolvedMcpDependency,
    resolve_apply_selectors_from_project_manifest,
};
use apm_import_rs::{ApmError, Result as ApmResult};
use apm_rs::apply_gate::{
    ApplyPolicyInput, TrustGateInput, apply_executable_trust_gate, evaluate_apply_policy,
    overlapping_deployed_hashes,
};
use apm_rs::dependencies::{McpTransport, ParsedApmDependency, ParsedMcpDependency};
use apm_rs::deploy_gate::{
    DeployGateError, DeployGateOptions, gate_deploy_files, unicode_gate_warnings,
};
use apm_rs::executable_trust::quote_cli_arg;
use apm_rs::plugin_lookup::ModelLookup;
use apm_rs::policy::{Enforcement, assert_policy_allows_apply};
use apm_rs::project_config::{ProjectProfileEntry, ResolvedProjectConfig, find_project_config};
use fs_layer_rs::capture::{
    CaptureInput, Encoding, GeneratedFile, GeneratedPlatform, SerializedFile,
    capture_managed_snapshot_state,
};
use fs_layer_rs::materialization_ownership::{
    OwnedFile, PlatformWriteResult, ResourceOwnership, persist_written_materializations,
};
use fs_layer_rs::safe_removal::SafeFileRemovalOptions;
use harness_rs::project_identity::{
    Identity, ensure_project_for_root, find_project_for_root, move_to_origin,
    resolve_project_identity,
};
use lockfile_rs::{
    DeployedFile, LockError, Lockfile, LockfileExtras, lock_is_usable, locked_versions_from,
    lockfile_from_resolution, read_lockfile, write_lockfile,
};
use models_rs::resource::Resource;
use serde_json::{Map, Value, json};
use serializers_rs::applier::{ApplyResult, GenerateFilesOptions, generate_files};
use serializers_rs::environment_cascade::resolve_environment_cascade_for_apply;
use serializers_rs::materialize::{
    ConflictPolicy, MaterializeOptions, claude_settings_only_json_parse_reads, materialize_files,
    plan_materialization_across_harnesses, remove_stale_project_deployed_files,
};
use serializers_rs::shared_emit_paths::skill_placements_from_paths;

use super::harness::ctx as model_ctx;
use super::mcp::{undriven, undriven_lines};
use super::plugin_pull::Installer;
use super::scan::library;
use super::{Ctx, Format, Printed, fail, print_json};
use crate::apply_resolve::{
    ApplyError, collect_plugin_pins_for_prepare, resolve_apply_conflict_policy,
    resolve_apply_harness_targets, resolve_apply_plugins, resolve_apply_root_selectors,
};
use crate::apply_summary::{
    ApplyKeptFile, ApplySuccess, HostPluginView, KeptReason, Line, apply_dry_run, apply_success,
    removal_skip_reason,
};
use crate::commander::ActionCall;

/// The options of `apply` this path reads.
pub(super) struct Opts<'a> {
    pub format: Format,
    pub dry_run: bool,
    pub update: bool,
    pub strict: bool,
    pub force: bool,
    pub force_remove: bool,
    pub on_conflict: Option<&'a str>,
    pub target: Option<&'a str>,
    pub all: bool,
    pub harness: Option<&'a str>,
    /// `--strict-plugin-versions` with `--ignore-plugin-versions`.
    pub both_version_flags: bool,
    /// `--explain`: printed after the resolution (not ported).
    pub explain: bool,
}

impl<'a> Opts<'a> {
    pub fn from(call: &'a ActionCall, format: Format) -> Self {
        let flag = |key: &str| call.opts().get(key).is_some_and(emit_rs::js::truthy);
        let text = |key: &str| {
            call.opts()
                .get(key)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        };
        Opts {
            format,
            dry_run: flag("dryRun"),
            update: flag("update"),
            strict: flag("strict"),
            force: flag("force"),
            force_remove: flag("forceRemove"),
            on_conflict: text("onConflict"),
            target: text("target"),
            all: flag("all"),
            harness: text("harness"),
            both_version_flags: flag("strictPluginVersions") && flag("ignorePluginVersions"),
            explain: flag("explain"),
        }
    }
}

/// What to apply: selectors from the command line, or the ones `apm.yml` yields.
pub(super) enum Selectors<'a> {
    Given(&'a [String]),
    Manifest,
}

/// The name of the error [`Unported`] throws, which hands the run back.
const HELD: &str = "cli-rs:held";

fn held() -> ApmError {
    ApmError::new(HELD, "not ported")
}

/// The services `resolveApplySelectorsFromProjectManifest` reaches that are not ported: git
/// fetches and the scanner (`dependencies.apm`), the MCP registry, importing environments and
/// installing a profile. `apply.rs` hands those manifests back before the database opens, so
/// these only guard. MCP servers defined inline need no registry.
struct Unported;

impl PluginSourceScanner for Unported {
    fn is_plugin_install_root(&self, _: &str) -> bool {
        false
    }
    fn scan_plugin_source(&self, _: &models_rs::Ctx, _: &str) -> ApmResult<ScannedPluginSource> {
        Err(held())
    }
}

impl ApmGraphHost for Unported {
    fn fetch_git(
        &self,
        _: &ParsedApmDependency,
        _: &str,
        _: bool,
        _: Option<&Lockfile>,
    ) -> ApmResult<FetchedApmGit> {
        Err(held())
    }
}

impl ProjectPluginHost for Unported {
    fn resolve_mcp_dependencies(
        &self,
        deps: &[ParsedMcpDependency],
    ) -> ApmResult<Vec<ResolvedMcpDependency>> {
        deps.iter()
            .map(|dep| {
                if mcp_dependency_needs_registry(dep) {
                    return Err(held());
                }
                Ok(ResolvedMcpDependency {
                    name: dep.name.clone(),
                    registry_id: dep.registry_id.clone(),
                    metadata: metadata_from_inline(dep),
                })
            })
            .collect()
    }
    fn import_project_config_environments(
        &self,
        _: &models_rs::Ctx,
        config: &ResolvedProjectConfig,
    ) -> ApmResult<()> {
        if config.config.environments.is_empty() {
            Ok(())
        } else {
            Err(held())
        }
    }
    fn resolve_project_profile_plugin_name(
        &self,
        _: &models_rs::Ctx,
        _: &ResolvedProjectConfig,
        _: &ProjectProfileEntry,
        _: ProfilePullOptions,
    ) -> ApmResult<String> {
        Err(held())
    }
}

/// `mcpDependencyNeedsRegistry(dep)` (`mcp-registry-resolve.ts`).
pub fn mcp_dependency_needs_registry(dep: &ParsedMcpDependency) -> bool {
    let set = |v: &Option<String>| v.as_deref().is_some_and(|s| !s.is_empty());
    !dep.self_defined && !set(&dep.command) && !set(&dep.url) && set(&dep.registry_id)
}

/// `metadataFromInline(dep)` (`mcp-registry-resolve.ts`): the keys in its order, `command` and
/// `url` only when not empty.
pub fn metadata_from_inline(dep: &ParsedMcpDependency) -> Value {
    let text = |v: &Option<String>| v.clone().filter(|s| !s.is_empty());
    let pairs = |v: &[(String, String)]| {
        Value::Object(
            v.iter()
                .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                .collect(),
        )
    };
    let transport = match dep.transport {
        Some(McpTransport::Stdio) => "stdio",
        Some(McpTransport::Http) => "http",
        None if text(&dep.url).is_some() => "http",
        None => "stdio",
    };
    let mut metadata = Map::new();
    metadata.insert("transport".into(), json!(transport));
    if let Some(command) = text(&dep.command) {
        metadata.insert("command".into(), json!(command));
    }
    if let Some(args) = &dep.args {
        metadata.insert("args".into(), json!(args));
    }
    if let Some(url) = text(&dep.url) {
        metadata.insert("url".into(), json!(url));
    }
    if let Some(env) = &dep.env {
        metadata.insert("env".into(), pairs(env));
    }
    if let Some(headers) = &dep.headers {
        metadata.insert("headers".into(), pairs(headers));
    }
    Value::Object(metadata)
}

/// Whether `resolveApplySelectorsFromProjectManifest` needs only ported code for `config`: no
/// `dependencies.apm`, no MCP dependency from the registry, no environment to import (a dry run imports none) and
/// no default profile to install (a dry run only names it).
pub(super) fn manifest_is_local(config: &ResolvedProjectConfig, dry_run: bool) -> bool {
    config.apm_dependencies.is_empty()
        && !config
            .mcp_dependencies
            .iter()
            .any(mcp_dependency_needs_registry)
        && (dry_run || config.config.environments.is_empty())
        && config
            .config
            .default_profile
            .as_deref()
            .is_none_or(|p| dry_run && !p.is_empty())
}

/// What the run printed so far: `console.log` and `ui.*` lines on stdout, `console.warn` and
/// `fail` lines on stderr.
pub(super) fn lines(out: &mut Printed, lines: Vec<Line>) {
    for line in lines {
        match line {
            Line::Log(text) => out.log(&text),
            Line::Warn(text) => out.warn(&text),
        }
    }
}

/// `fail(message, { hints })` added to what was printed, exit code `code`.
fn failed(mut out: Printed, message: &str, hints: &[&str], code: u8) -> Printed {
    let hints: Vec<String> = hints.iter().map(|hint| undriven_lines(hint)).collect();
    let hints: Vec<&str> = hints.iter().map(String::as_str).collect();
    let f = fail(&undriven_lines(message), &hints);
    out.stderr.push_str(&f.stderr);
    out.code = code;
    out
}

/// An apply error the original reports with `fail`; `None` for held ones. Off a terminal the
/// recovery offers after `UnsatisfiableConstraintError` and `SingletonConflictError` print
/// nothing, so those are plain failures here (a wizard run was handed back already).
fn reported(out: Printed, error: ApplyError) -> Option<Printed> {
    match error {
        ApplyError::Held(_) => None,
        ApplyError::Thrown { message, hints, .. } => {
            let hints: Vec<&str> = hints.iter().map(String::as_str).collect();
            Some(failed(out, &message, &hints, 1))
        }
    }
}

/// A generated file with who owns what in it; `None` when it is not one.
pub fn owned_file(file: &Value) -> Option<OwnedFile> {
    let ownership = match file.get("ownership") {
        None => None,
        Some(Value::Array(list)) => Some(
            list.iter()
                .map(|o| {
                    Some(ResourceOwnership {
                        resource_id: o.get("resource_id")?.as_str()?.to_owned(),
                        action: match o.get("action")?.as_str()? {
                            "delete-file" => "delete-file",
                            "edit-file" => "edit-file",
                            _ => return None,
                        },
                        ownership_key: o.get("ownership_key")?.as_str()?.to_owned(),
                        managed_container: o.get("managed_container")?.as_bool()?,
                    })
                })
                .collect::<Option<Vec<_>>>()?,
        ),
        Some(_) => return None,
    };
    Some(OwnedFile {
        file: serialized_file(file)?,
        ownership,
    })
}

/// The encoding of a generated file; `None` when it is unknown.
pub fn encoding(file: &Value) -> Option<Option<Encoding>> {
    match file.get("encoding") {
        None => Some(None),
        // Skill companions that are not UTF-8 text; nothing generates `utf8`.
        Some(Value::String(s)) if s == "base64" => Some(Some(Encoding::Base64)),
        Some(_) => None,
    }
}

fn serialized_file(file: &Value) -> Option<SerializedFile> {
    Some(SerializedFile {
        path: file.get("path")?.as_str()?.to_owned(),
        content: file.get("content")?.as_str()?.to_owned(),
        encoding: encoding(file)?,
        managed_keys: file.get("managedKeys").cloned(),
        managed_entries: file
            .get("managedEntries")
            .and_then(Value::as_object)
            .cloned(),
    })
}

/// `{ path, content, managedKeys? }` of every generated file, for the gate and the lock.
pub fn deployed(generated: &[ApplyResult]) -> Option<Vec<DeployedFile>> {
    generated
        .iter()
        .flat_map(|r| &r.files)
        .map(|f| {
            Some(DeployedFile {
                path: f.get("path")?.as_str()?.to_owned(),
                content: f.get("content")?.as_str()?.to_owned(),
                managed_keys: f.get("managedKeys").cloned(),
            })
        })
        .collect()
}

fn kept_value(kept: &[ApplyKeptFile]) -> Value {
    Value::Array(
        kept.iter()
            .map(|k| {
                json!({
                    "path": k.path,
                    "reason": match k.reason {
                        KeptReason::Modified => "modified",
                        KeptReason::Unmanaged => "unmanaged",
                    },
                })
            })
            .collect(),
    )
}

/// `applyCancelledMessage(paths, scope)`, the scope as its `lead`, for a cancelled plan: at least one conflict, one per
/// path (the plan groups the files by path), so its empty and duplicate cases do not arise.
pub(super) fn apply_cancelled_message(lead: &str, conflicts: &[String]) -> String {
    let listed: Vec<String> = conflicts.iter().map(|p| quote_cli_arg(p)).collect();
    match listed.len() {
        1 => format!("{lead} {} would change.", listed[0]),
        _ => format!("{lead} These files would change: {}.", listed.join(", ")),
    }
}

/// `handleProjectApplyCommand(selectors, opts)` after the option checks and the destination
/// line, which `out` already holds.
pub(super) fn apply_local(
    ctx: &Ctx,
    out: Printed,
    root: &str,
    selectors: Selectors,
    opts: &Opts,
) -> Option<Printed> {
    let host = ctx.host;
    if !ctx.draws_progress() {
        return None;
    }
    // `trackPluginApplied` reports the apply when telemetry is on.
    if telemetry_rs::is_telemetry_enabled(
        &|n: &str| host.var(n),
        &db_rs::paths::harnesstap_dir(ctx),
    ) {
        return None;
    }
    let cwd = host.cwd()?;
    let identity = resolve_project_identity(&cwd, root);
    if !ctx.answers(out.themed) {
        return None;
    }
    library(ctx, |db| {
        let env = |name: &str| host.var(name);
        let mctx = model_ctx(db, &env);
        if !opts.dry_run {
            // Before the transaction, inside which the library cannot be copied. A move that
            // fails leaves the project on its path, where it is found.
            let _ = move_to_origin(&mctx, &identity);
        }
        let tx = db.conn.unchecked_transaction().ok()?;
        // `apply` has no `--account` or `--base-url`.
        let mut catalog = Installer::new(ctx, &mctx);
        // Every answered run commits: the original writes as it goes, its errors included.
        let printed = match selectors {
            Selectors::Given(selectors) => run(
                ctx,
                &mut catalog,
                out,
                root,
                selectors,
                opts,
                &identity,
                &cwd,
            ),
            Selectors::Manifest => {
                from_manifest(ctx, &mut catalog, out, root, opts, &identity, &cwd)
            }
        };
        let printed = printed.filter(|_| tx.commit().is_ok());
        if printed.is_none() {
            // The rows of what was installed are rolled back: its files go too.
            catalog.undo();
        }
        printed
    })
}

/// The start of `handleProjectApplyCommand` with no selector: build the project plugin from
/// `apm.yml` (rows written even on a dry run), print the manifest's warnings, refuse both
/// version flags, then apply what it yields.
fn from_manifest(
    ctx: &Ctx,
    catalog: &mut Installer,
    mut out: Printed,
    root: &str,
    opts: &Opts,
    identity: &Identity,
    cwd: &str,
) -> Option<Printed> {
    let mctx = catalog.mctx;
    // The dependency graph reads the lock (not with `--update`); a lock it cannot read throws
    // Node's `EISDIR`/`EACCES` texts, which differ from Rust's, and reaches `fail` below as a
    // plain error. Hand those back.
    if !opts.update
        && matches!(
            read_lockfile(root),
            Err(LockError::Io(_) | LockError::Model(_))
        )
    {
        return None;
    }
    let options = ManifestApplyOptions {
        dry_run: opts.dry_run,
        update: opts.update,
        ..Default::default()
    };
    let selectors =
        match resolve_apply_selectors_from_project_manifest(mctx, &Unported, root, options) {
            Ok(Some(found)) if found.git_locks.is_empty() => found.selectors,
            // No selector comes only after importing environments, and git locks only from
            // `dependencies.apm`: both held.
            Ok(_) => return None,
            // Lock YAML errors read differently here; a `Held: ` error is a hold.
            Err(e)
                if e.name == HELD
                    || e.name == "YAMLParseError"
                    || e.message.starts_with("Held: ") =>
            {
                return None;
            }
            Err(e) => return Some(failed(out, &e.message, &[], 1)),
        };
    if !matches!(opts.format, Format::Json) {
        for warning in find_project_config(std::path::Path::new(root))
            .ok()?
            .iter()
            .flat_map(|m| &m.warnings)
        {
            out.warn(&undriven_lines(warning));
        }
    }
    if opts.both_version_flags {
        return Some(failed(
            out,
            "Choose either --strict-plugin-versions or --ignore-plugin-versions, not both.",
            &[],
            1,
        ));
    }
    run(ctx, catalog, out, root, &selectors, opts, identity, cwd)
}

#[allow(clippy::too_many_arguments)]
fn run(
    ctx: &Ctx,
    catalog: &mut Installer,
    mut out: Printed,
    root: &str,
    selectors: &[String],
    opts: &Opts,
    identity: &Identity,
    cwd: &str,
) -> Option<Printed> {
    let mctx = catalog.mctx;
    let host = ctx.host;
    let env = |name: &str| host.var(name);
    let json = matches!(opts.format, Format::Json);
    let recorded = read_lockfile(root).ok()?;
    let existing = if opts.update { None } else { recorded.as_ref() };
    let previous_paths: Vec<String> = recorded
        .as_ref()
        .and_then(|l| l.deployed_file_hashes.as_ref())
        .map(|h| h.iter().map(|(p, _)| p.clone()).collect())
        .unwrap_or_default();
    let first = selectors.first()?.as_str();
    let resolving = format!("Resolving {}...", selectors.join(" + "));
    let progress = out.progress(ctx, &resolving);
    out.stop(progress);
    let locked: Option<std::collections::HashMap<String, String>> = existing
        .filter(|l| lock_is_usable(l, first))
        .map(|l| locked_versions_from(l).into_iter().collect());

    let roots = match resolve_apply_root_selectors(
        mctx,
        selectors,
        false,
        Some(&mut *catalog),
        Some(cwd),
    ) {
        // The explanation (not ported) is printed once the roots resolve.
        Ok(_) if opts.explain => return None,
        Ok(roots) => roots,
        Err(e) => return reported(out, e),
    };
    if let Err(message) = catalog.dependencies(&roots.root_plugin_ids) {
        return Some(failed(out, &message, &[], 1));
    }
    if !json {
        for source in &catalog.fetched {
            out.info(&undriven(&format!("Fetched {source} from catalog")));
        }
    }
    for left_out in &catalog.left_out {
        out.warn(&undriven(left_out));
    }
    if !collect_plugin_pins_for_prepare(mctx, &roots.root_plugin_ids)
        .ok()?
        .is_empty()
    {
        return None;
    }
    let bundle = match resolve_apply_plugins(mctx, roots, locked.as_ref()) {
        Ok(bundle) => bundle,
        // `offerConstraintRecovery` and `offerConflictScaffold` ask what to do.
        Err(_) if super::resource::wizard(ctx, json) => return None,
        Err(e) => return reported(out, e),
    };
    if !collect_plugin_pins_for_prepare(mctx, &bundle.configured_plugin_ids)
        .ok()?
        .is_empty()
    {
        return None;
    }
    // `preparePluginPinsForApply` registers the marketplaces a Claude config declares
    // (`Object.entries(config.marketplaces)`); with none declared it does nothing.
    if bundle.claude.as_ref().is_some_and(declares_marketplaces) {
        return None;
    }
    for warning in &bundle.resolution.warnings {
        out.warn(&undriven_lines(warning));
    }
    let primary = bundle
        .plugins
        .iter()
        .find(|p| p.id == bundle.primary_configured_plugin_id)
        .or_else(|| bundle.plugins.first());
    let Some(primary) = primary else {
        return Some(failed(out, "No plugin resolved for apply", &[], 1));
    };

    let platforms =
        match resolve_apply_harness_targets(mctx, cwd, root, opts.target, opts.all, opts.harness) {
            Ok((platforms, warnings)) => {
                for warning in &warnings {
                    out.warn(&undriven_lines(warning));
                }
                platforms
            }
            // `fail` exits 1, a `TargetFlagError` included.
            Err(ApplyError::Thrown { message, .. }) => {
                return Some(failed(
                    out,
                    &message,
                    &[
                        "ht targets",
                        "Declare targets: in apm.yml or pass --target / --harness",
                    ],
                    1,
                ));
            }
            Err(ApplyError::Held(_)) => return None,
        };
    // The rest of a Claude Code apply with a Claude config (the registration prune, the
    // installs) is not ported.
    if bundle.claude.as_ref().is_some_and(emit_rs::js::truthy)
        && platforms.iter().any(|p| p == "claude-code")
    {
        return None;
    }
    if platforms.is_empty() {
        out.warn("No harness targets configured. Declare targets: in apm.yml or pass --target / --harness.");
        out.code = 1;
        return Some(out);
    }

    let environment =
        resolve_environment_cascade_for_apply(mctx, &bundle.configured_plugin_ids).ok()?;
    let resources: Vec<Map<String, Value>> = bundle
        .resources
        .iter()
        .map(|r| match serde_json::to_value(r) {
            Ok(Value::Object(map)) => Some(map),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let (resources, missing) =
        serializer_services_rs::mcp_config_bridge::substitute_resources_for_apply(
            &resources,
            &environment.vars,
        )
        .ok()?;
    if opts.strict && !missing.is_empty() {
        let hints: Vec<&str> = missing.iter().map(String::as_str).collect();
        return Some(failed(
            out,
            "Strict mode failed: unresolved environment variables.",
            &hints,
            1,
        ));
    }
    let typed: Vec<Resource> = resources
        .iter()
        .map(|r| serde_json::from_value(Value::Object(r.clone())).ok())
        .collect::<Option<_>>()?;

    let manifest = find_project_config(std::path::Path::new(root)).ok()?;
    let harnesstap_dir = db_rs::paths::harnesstap_dir(ctx);
    let trust = apply_executable_trust_gate(
        mctx,
        TrustGateInput {
            project_root: root,
            resolution: &bundle.resolution,
            resources: &typed,
            git_locks: &[],
            loaded: None,
            harnesstap_dir: &harnesstap_dir,
            cwd,
        },
    )
    .ok()?;
    let evaluation = evaluate_apply_policy(
        mctx,
        ApplyPolicyInput {
            project_root: root,
            resolution: &bundle.resolution,
            resources: &typed,
            apm_dependencies: manifest.as_ref().map_or(&[], |m| &m.apm_dependencies),
            mcp_dependencies: manifest.as_ref().map_or(&[], |m| &m.mcp_dependencies),
            git_locks: &[],
            pin: manifest.as_ref().and_then(|m| m.policy_pin.clone()),
        },
    )
    .ok()?;
    if !json {
        for warning in evaluation.warnings.iter().chain(&trust.warnings) {
            out.warn(&undriven_lines(warning));
        }
        for violation in &evaluation.violations {
            if evaluation.blocks {
                out.stderr
                    .push_str(&fail(&undriven_lines(&violation.message), &[]).stderr);
            } else if evaluation.enforcement != Enforcement::Off {
                out.warn(&undriven_lines(&violation.message));
            }
        }
    }
    if let Err(e) = assert_policy_allows_apply(&evaluation) {
        return Some(failed(
            out,
            &e.message,
            &["Fix apm-policy.yml or the install plan, then re-apply"],
            1,
        ));
    }
    let resources: Vec<Value> = trust
        .resources
        .iter()
        .map(|&i| Value::Object(resources[i].clone()))
        .collect();
    // Only dependencies park executables, and those were handed back above.
    if !trust.parked.is_empty() {
        return None;
    }

    let project = find_project_for_root(mctx, identity).ok()?;
    let harness_config = match &project {
        Some(p) => models_rs::harness::get_project_harness_config(mctx, &p.id).ok()?,
        None => None,
    };
    let placements = existing
        .and_then(|l| l.deployed_file_hashes.as_ref())
        .map(|h| skill_placements_from_paths(h.iter().map(|(p, _)| p.as_str())));
    let environment_value = environment.to_value();
    let progress = out.progress(ctx, "Generating harness files...");
    out.stop(progress);
    let generated = generate_files(
        mctx,
        &resources,
        &platforms,
        root,
        &GenerateFilesOptions {
            claude_config: bundle.claude.as_ref(),
            resolved_environment: Some(&environment_value),
            skill_source_root: Some(root),
            skill_cursor_mode: harness_config
                .as_ref()
                .and_then(|c| c.cursor_skill_mode.as_deref()),
            previous_managed_placements: placements.as_ref(),
            cwd: Some(cwd),
            ..Default::default()
        },
    )
    .ok()?;

    let files = deployed(&generated)?;
    // `existing` is `None` with `--update`.
    let verify = existing.is_some_and(|l| {
        lock_is_usable(l, first)
            && l.deployed_file_hashes
                .as_ref()
                .is_some_and(|h| !h.is_empty())
    });
    let expected = existing.and_then(|l| l.deployed_file_hashes.clone());
    let expected = match (&expected, trust.opted_in) {
        (Some(hashes), true) => {
            let paths: Vec<String> = files.iter().map(|f| f.path.clone()).collect();
            Some(overlapping_deployed_hashes(hashes, &paths))
        }
        _ => expected,
    };
    let managed = existing.and_then(|l| l.deployed_managed_hashes.clone());
    match gate_deploy_files(
        &files,
        &DeployGateOptions {
            force_unicode: opts.force,
            verify_hashes: verify,
            expected_hashes: expected.as_deref(),
            expected_managed_hashes: managed.as_deref(),
            root_path: Some(root),
        },
    ) {
        Ok(findings) => {
            if !json {
                for warning in unicode_gate_warnings(&findings, opts.force) {
                    out.warn(&undriven_lines(&warning));
                }
            }
        }
        Err(DeployGateError::Unicode(e)) => {
            return Some(failed(out, &e.message(), &["ht apply --force"], 1));
        }
        Err(DeployGateError::Lock(LockError::Integrity(message))) => {
            return Some(failed(out, &message, &["ht apply --update"], 1));
        }
        Err(DeployGateError::Lock(_)) => return None,
    }

    let pending = if !opts.dry_run && !bundle.resolution.root.ephemeral {
        let extras = LockfileExtras {
            environment: manifest
                .as_ref()
                .and_then(|m| m.config.default_environment.clone())
                .filter(|e| !e.is_empty()),
            deployed_files: Some(files.clone()),
            exec_statuses: trust
                .opted_in
                .then(|| trust.exec_statuses.iter().cloned().collect()),
            ..Default::default()
        };
        let lookup = ModelLookup { ctx: mctx };
        Some(
            lockfile_from_resolution(&bundle.resolution, &extras, &lookup, &mctx.clock.now_iso())
                .ok()?,
        )
    } else {
        None
    };

    let plugins: Vec<Value> = bundle
        .plugins
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<_, _>>()
        .ok()?;
    let platforms_generated: Vec<GeneratedPlatform> = generated
        .iter()
        .map(|r| {
            Some(GeneratedPlatform {
                platform_id: r.platform_id.clone(),
                files: r
                    .files
                    .iter()
                    .map(|f| {
                        Some(GeneratedFile {
                            path: f.get("path")?.as_str()?.to_owned(),
                            content: f.get("content").and_then(Value::as_str).map(str::to_owned),
                            encoding: encoding(f)?,
                        })
                    })
                    .collect::<Option<_>>()?,
            })
        })
        .collect::<Option<_>>()?;
    let captured = capture_managed_snapshot_state(&CaptureInput {
        root_path: root,
        plugins: Some(plugins),
        resources: Some(resources.clone()),
        generated: &platforms_generated,
        extra_paths: Some(&previous_paths),
        ..Default::default()
    });

    let desired: Vec<String> = generated
        .iter()
        .flat_map(|r| &r.files)
        .map(|f| f.get("path").and_then(Value::as_str).map(str::to_owned))
        .collect::<Option<_>>()?;
    let unique_desired = desired.iter().collect::<HashSet<_>>().len();
    let kept = |skipped: &[fs_layer_rs::safe_removal::SafeRemovalSkip]| -> Vec<ApplyKeptFile> {
        skipped
            .iter()
            .filter_map(|s| {
                removal_skip_reason(s.reason.as_str()).map(|reason| ApplyKeptFile {
                    path: s.path.clone(),
                    reason,
                    forceable: true,
                })
            })
            .collect()
    };
    let stale_plan = remove_stale_project_deployed_files(
        mctx,
        root,
        &previous_paths,
        &desired,
        &SafeFileRemovalOptions {
            dry_run: true,
            force_remove: opts.force_remove,
            ..Default::default()
        },
    )
    .ok()?;

    let all_files: Vec<Value> = generated.iter().flat_map(|r| r.files.clone()).collect();
    if opts.dry_run {
        let mut options = MaterializeOptions {
            dry_run: true,
            ..Default::default()
        };
        let dry = materialize_files(mctx, &all_files, root, &mut options, None).ok()?;
        let would_keep = kept(&stale_plan.skipped);
        if json {
            let printed = print_json(&json!({
                "scope": "project",
                "plugin": primary.name,
                "plugins": selectors,
                "project_root": root,
                "platforms": generated.iter().map(|r| json!({
                    "platform": r.platform_id,
                    "files": r.files.iter().map(|f| json!({ "path": f["path"] })).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
                "would_write": dry.written_files,
                "would_remove": stale_plan.removed,
                "would_keep": kept_value(&would_keep),
            }));
            out.stdout.push_str(&printed.stdout);
        } else {
            lines(
                &mut out,
                apply_dry_run(
                    &dry.written_files,
                    &stale_plan.removed,
                    &would_keep,
                    unique_desired.saturating_sub(dry.written_files.len()),
                    Some("Dry run. Nothing was changed."),
                ),
            );
        }
        out.stderr.push_str(&materialize_stderr(&options.stderr));
        return Some(out);
    }

    let mut prompts = false;
    let policy = match resolve_apply_conflict_policy(
        opts.on_conflict,
        // `opts.noInteractive`, which commander never sets: `--no-interactive` is `interactive`.
        false,
        &env,
        host.stdin_is_tty(),
        host.stdout_is_tty(),
    ) {
        Ok("replace") => ConflictPolicy::Replace,
        Ok("skip") => ConflictPolicy::Skip,
        Ok("cancel") => ConflictPolicy::Cancel,
        // Asks about a conflict only: planned as a cancel, which hands back.
        Ok("prompt") => {
            prompts = true;
            ConflictPolicy::Cancel
        }
        _ => return None,
    };
    let mut plan_options = MaterializeOptions {
        conflict_policy: Some(policy),
        ..Default::default()
    };
    let plan =
        plan_materialization_across_harnesses(mctx, &generated, root, &mut plan_options).ok()?;
    if plan.cancelled && prompts {
        return None;
    }
    if plan.cancelled {
        let paths: Vec<String> = plan.conflicts.iter().map(|c| c.path.clone()).collect();
        return Some(failed(
            out,
            &apply_cancelled_message("Apply cancelled.", &paths),
            &["Use --on-conflict replace to replace it."],
            1,
        ));
    }

    // materializeFiles would hold on it after other platforms' files are written.
    if generated
        .iter()
        .any(|r| claude_settings_only_json_parse_reads(root, &r.files))
    {
        return None;
    }

    // Writes from here on. Nothing hands back past this point: `library` would remove a database
    // this run created. An error is printed instead, and what was written stays recorded.
    let owned: Vec<Vec<OwnedFile>> = generated
        .iter()
        .map(|r| r.files.iter().map(owned_file).collect::<Option<_>>())
        .collect::<Option<_>>()?;
    out.stderr
        .push_str(&materialize_stderr(&plan_options.stderr));
    let written = (|| -> Result<Written, String> {
        let mut written_total = 0;
        let mut platform_rows = Vec::new();
        for (result, owned) in generated.iter().zip(owned) {
            let progress = out.progress(ctx, &format!("Applying {}", result.platform_id));
            let mut options = MaterializeOptions::default();
            let materialized =
                materialize_files(mctx, &result.files, root, &mut options, Some(plan.clone()));
            for line in &options.stderr {
                out.warn_above(&progress, line);
            }
            out.stop(progress);
            let materialized = materialized?;
            persist_written_materializations(
                mctx,
                "project",
                None,
                root,
                &[PlatformWriteResult {
                    platform_id: result.platform_id.clone(),
                    files: owned,
                    written_paths: materialized.written_files.clone(),
                    unchanged_paths: Vec::new(),
                }],
            )
            .map_err(|e| e.to_string())?;
            written_total += materialized.written_files.len();
            platform_rows.push(json!({
                "platform": result.platform_id,
                "written_files": materialized.written_files,
                "skipped_files": materialized.skipped_files,
            }));
        }
        let stale = remove_stale_project_deployed_files(
            mctx,
            root,
            &previous_paths,
            &desired,
            &SafeFileRemovalOptions {
                force_remove: opts.force_remove,
                ..Default::default()
            },
        )
        .map_err(|e| e.to_string())?;
        if let Some(lock) = &pending {
            write_lockfile(root, lock, &crate::package_version()).map_err(|e| e.to_string())?;
        }
        let has_changes = written_total > 0 || !stale.removed.is_empty();
        let project = ensure_project_for_root(mctx, identity).map_err(|e| e.to_string())?;
        models_rs::project::apply_plugin_to_project(
            mctx,
            &project.id,
            &bundle.primary_configured_plugin_id,
            &platforms,
        )
        .map_err(|e| e.to_string())?;
        let snapshot_id = if has_changes {
            let label = if selectors.len() > 1 {
                format!("Before applying: {}", selectors.join(" + "))
            } else {
                format!("Before applying: {}", primary.name)
            };
            Some(
                models_rs::snapshot::create_snapshot(mctx, &project.id, &label, &captured)
                    .map_err(|e| e.to_string())?
                    .id,
            )
        } else {
            None
        };
        Ok(Written {
            total: written_total,
            platform_rows,
            stale,
            snapshot_id,
        })
    })();
    let Written {
        total: written_total,
        platform_rows,
        stale,
        snapshot_id,
    } = match written {
        Ok(written) => written,
        Err(e) => return Some(failed(out, &e, &[], 1)),
    };
    for warning in &stale.warnings {
        out.warn(&undriven_lines(warning));
    }
    let kept_files = kept(&stale.skipped);
    let unchanged = unique_desired.saturating_sub(written_total);
    if json {
        let mut payload = json!({
            "scope": "project",
            "plugin": primary.name,
            "plugins": selectors,
            "project_root": root,
            "platforms": platform_rows,
            "removed_files": stale.removed,
            "kept_files": kept_value(&kept_files),
            "unchanged": unchanged,
        });
        if let Some(id) = &snapshot_id {
            payload["snapshot_id"] = json!(id);
        }
        out.stdout.push_str(&print_json(&payload).stdout);
    } else {
        lines(
            &mut out,
            apply_success(
                &ApplySuccess {
                    name: &primary.name,
                    harness_count: platforms.len(),
                    wrote: written_total,
                    removed: stale.removed.len(),
                    kept: &kept_files,
                    unchanged,
                    snapshot_id: snapshot_id.as_deref(),
                },
                &HostPluginView::default(),
            ),
        );
    }
    Some(out)
}

/// What the writes did, for the summary.
struct Written {
    total: usize,
    platform_rows: Vec<Value>,
    stale: fs_layer_rs::safe_removal::SafeFileRemovalResult,
    snapshot_id: Option<String>,
}

/// The `warning: ...` lines the materialization printed to stderr.
fn materialize_stderr(lines: &[String]) -> String {
    lines.iter().map(|l| format!("{l}\n")).collect()
}

/// Whether `Object.entries(config?.marketplaces ?? {})` has entries: a non-empty object, array
/// or string. A config that is not an object holds no `marketplaces`.
pub fn declares_marketplaces(config: &Value) -> bool {
    match config.get("marketplaces") {
        Some(Value::Object(m)) => !m.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::String(s)) => !s.is_empty(),
        _ => false,
    }
}
