//! `handleProjectApplyCommand` (`src/cli/commands/plugin.ts`): the plugins named on the command
//! line, or the ones `apm.yml` yields, resolved, gated, generated and written into a project with
//! the lock, the ownership rows, the project link and the snapshot.
//!
//! What the library does not hold is installed first: catalog plugins and dependencies, then,
//! once agreed to, plugins of marketplaces and git repositories (`pins.rs`). Every refusal comes
//! before the first file is written. A dry run leaves nothing in the library. Files are written
//! through the ported materialization (which refuses links out of the root).

use std::cell::RefCell;
use std::collections::HashSet;

use apm_import_rs::project_plugin::{
    ManifestApplyOptions, resolve_apply_selectors_from_project_manifest,
};
use apm_rs::apply_gate::{
    ApplyPolicyInput, TrustGateInput, apply_executable_trust_gate, evaluate_apply_policy,
    overlapping_deployed_hashes,
};
use apm_rs::deploy_gate::{
    DeployGateError, DeployGateOptions, gate_deploy_files, unicode_gate_warnings,
};
use apm_rs::executable_trust::{format_approve_remedy, quote_cli_arg};
use apm_rs::plugin_lookup::ModelLookup;
use apm_rs::policy::{Enforcement, assert_policy_allows_apply};
use apm_rs::project_config::find_project_config;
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
    ApmGitLockFields, DeployedFile, LockError, LockfileExtras, lock_is_usable,
    locked_versions_from, lockfile_from_resolution, read_lockfile, write_lockfile,
};
use models_rs::resource::Resource;
use resolve_rs::types::{ResolutionResult, display_constraint};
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
use super::pack::shell_quote;
use super::pins::{self, Consent};
use super::plugin_pull::Installer;
use super::profile::ask_conflicts;
use super::scan::library;
use super::{Ctx, Format, Printed, fail, print_json};
use crate::apply_resolve::{
    ApplyError, approved_claude, resolve_apply_conflict_policy, resolve_apply_harness_targets,
    resolve_apply_plugins, resolve_apply_root_selectors, resolved_claude, told,
};
use crate::apply_summary::{
    ApplyKeptFile, ApplySuccess, HostPluginView, KeptReason, Line, apply_dry_run, apply_success,
    removal_skip_reason,
};
use crate::commander::ActionCall;
use crate::manifest_host::ManifestHost;
use crate::plugin_apply_source::Installs;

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
    /// `--explain`: how the graph was resolved, printed too.
    pub explain: bool,
    /// Plugins of marketplaces and git repositories are installed without a question.
    pub yes: bool,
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
            yes: flag("yes"),
        }
    }
}

/// What to apply: selectors from the command line, or the ones `apm.yml` yields.
pub(super) enum Selectors<'a> {
    Given(&'a [String]),
    Manifest,
}

/// What the run printed so far: `console.log` and `ui.*` lines on stdout, `console.warn` and
/// `fail` lines on stderr. The summary has no colors, so nothing in it may drive the terminal.
pub(super) fn lines(out: &mut Printed, lines: Vec<Line>) {
    for line in lines {
        match line {
            Line::Log(text) => out.log(&undriven_lines(&text)),
            Line::Warn(text) => out.warn(&undriven_lines(&text)),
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

/// How a run ends before it is through.
enum End {
    /// `fail(message, { hints })`.
    Failed(String, Vec<String>),
    /// All is printed.
    Said(Printed),
}

fn ended(message: &str, hints: &[&str]) -> End {
    End::Failed(
        message.to_owned(),
        hints.iter().map(|h| (*h).to_owned()).collect(),
    )
}

impl From<String> for End {
    fn from(message: String) -> Self {
        End::Failed(told(&message), Vec::new())
    }
}

impl From<ApplyError> for End {
    fn from(error: ApplyError) -> Self {
        match error {
            ApplyError::Held(message) => message.into(),
            ApplyError::Thrown { message, hints, .. } => End::Failed(told(&message), hints),
        }
    }
}

fn text(error: impl std::fmt::Display) -> End {
    error.to_string().into()
}

fn unreadable() -> End {
    ended("A generated file could not be read back", &[])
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
    let cwd = ctx.host.cwd()?;
    let identity = resolve_project_identity(&cwd, root);
    library(ctx, |db| {
        let env = |name: &str| ctx.host.var(name);
        let mctx = model_ctx(db, &env);
        let mut out = out;
        if !opts.dry_run {
            // Before the transaction, inside which the library cannot be copied. A move that
            // fails leaves the project on its path, where it is found.
            let _ = move_to_origin(&mctx, &identity);
        }
        let tx = match db.conn.unchecked_transaction() {
            Ok(tx) => tx,
            Err(e) => return Some(failed(out, &e.to_string(), &[], 1)),
        };
        // `apply` has no `--account` or `--base-url`.
        let mut catalog = Installer::new(ctx, &mctx);
        let places = (root, cwd.as_str(), &identity);
        let done = match selectors {
            Selectors::Given(given) => run(ctx, &mut catalog, &mut out, places, given, &[], opts),
            Selectors::Manifest => from_manifest(ctx, &mut catalog, &mut out, places, opts),
        };
        let printed = match done {
            Ok(()) => out,
            Err(End::Said(printed)) => printed,
            Err(End::Failed(message, hints)) => {
                let hints: Vec<&str> = hints.iter().map(String::as_str).collect();
                failed(out, &message, &hints, 1)
            }
        };
        if opts.dry_run {
            // The rows of what was installed to plan are rolled back: its files go too.
            drop(tx);
            catalog.undo();
        } else if let Err(e) = tx.commit() {
            // What is installed or written before an error stays, and is recorded.
            catalog.undo();
            return Some(failed(printed, &e.to_string(), &[], 1));
        }
        Some(printed)
    })
}

/// The start of `handleProjectApplyCommand` with no selector: build the project plugin from
/// `apm.yml`, print the manifest's warnings, refuse both version flags, then apply what it yields.
fn from_manifest(
    ctx: &Ctx,
    catalog: &mut Installer,
    out: &mut Printed,
    places: (&str, &str, &Identity),
    opts: &Opts,
) -> Result<(), End> {
    let root = places.0;
    let options = ManifestApplyOptions {
        dry_run: opts.dry_run,
        update: opts.update,
        ..Default::default()
    };
    let found = {
        let mctx = catalog.mctx;
        let catalog = RefCell::new(&mut *catalog);
        let pull = |selector: &str| {
            let installed = catalog.borrow_mut().install(selector);
            installed.map_err(|refusal| refusal.message)
        };
        let host = ManifestHost {
            env: ctx,
            mctx,
            pull: Some(&pull),
        };
        resolve_apply_selectors_from_project_manifest(mctx, &host, root, options)
            .map_err(|e| End::from(e.message))?
    };
    let Some(found) = found.filter(|found| !found.selectors.is_empty()) else {
        return Err(ended(NOTHING_TO_APPLY, &NOTHING_HINTS));
    };
    if !matches!(opts.format, Format::Json) {
        let manifest =
            find_project_config(std::path::Path::new(root)).map_err(|e| End::from(e.message))?;
        for warning in manifest.iter().flat_map(|m| &m.warnings) {
            out.warn(&undriven_lines(warning));
        }
    }
    if opts.both_version_flags {
        return Err(ended(BOTH_VERSION_FLAGS, &[]));
    }
    let locks = &found.git_locks;
    run(ctx, catalog, out, places, &found.selectors, locks, opts)
}

pub(super) const NOTHING_TO_APPLY: &str = "Provide at least one plugin name, plugin export path, or URL, or declare dependencies in apm.yml.";
pub(super) const NOTHING_HINTS: [&str; 2] = ["ht apply <plugin>", "ht config init"];
pub(super) const BOTH_VERSION_FLAGS: &str =
    "Choose either --strict-plugin-versions or --ignore-plugin-versions, not both.";

/// A `kebab-case` reason of the resolver, in words.
fn reason(value: &impl serde::Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(reason)) => match reason.as_str() {
            "locked" => "lockfile".to_owned(),
            "declaration-order" => "declared last".to_owned(),
            other => other.replace('-', " "),
        },
        _ => String::new(),
    }
}

/// `renderExplain(resolution)`: which version of each plugin was taken and why, and which plugin
/// a resource several of them hold comes from.
pub(super) fn explain(out: &mut Printed, resolution: &ResolutionResult) {
    let muted = |text: &str| super::theme().style(ui_rs::Token::Muted, text);
    out.log(&muted("Versions"));
    let dependencies: Vec<_> = resolution
        .selected
        .iter()
        .filter(|p| p.depth > 0.0)
        .collect();
    if dependencies.is_empty() {
        out.log(&muted("  (no dependencies)"));
    }
    for plugin in dependencies {
        let why = format!("depth {} · {}", plugin.depth, reason(&plugin.reason));
        let name = undriven(&format!("{}@{}", plugin.name, plugin.version));
        out.log(&format!("  {name}  {}", muted(&why)));
        for asked in &plugin.constraints {
            let wanted = display_constraint(&asked.constraint, asked.declared.as_deref());
            let line = format!("    {} → {} {wanted}", asked.requirer, plugin.name);
            out.log(&muted(&undriven(&line)));
        }
    }
    out.log("");
    out.log(&muted("Resources"));
    let contested: Vec<_> = resolution
        .decisions
        .iter()
        .filter(|d| !d.losers.is_empty())
        .collect();
    if contested.is_empty() {
        out.log(&muted("  (no contested resources)"));
    }
    for decision in contested {
        let side =
            |s: &resolve_rs::types::ResourceSide| format!("{}@{}", s.plugin_name, s.plugin_version);
        let losers: Vec<String> = decision.losers.iter().map(side).collect();
        let why = format!(
            "{} wins over {} · {}",
            side(&decision.winner),
            losers.join(", "),
            reason(&decision.reason)
        );
        let key = undriven(&decision.key);
        out.log(&format!("  {key}  {}", muted(&undriven(&why))));
    }
    out.log("");
}

/// `explainPayload(resolution)`.
pub(super) fn explain_value(resolution: &ResolutionResult) -> Value {
    json!({
        "root": {
            "name": resolution.root.name,
            "version": resolution.root.version,
            "ephemeral": resolution.root.ephemeral,
        },
        "selected": resolution.selected.iter().map(|p| json!({
            "name": p.name,
            "version": p.version,
            "depth": p.depth,
            "reason": p.reason,
            "path": p.path,
            "constraints": p.constraints.iter().map(|c| {
                let mut constraint = json!({ "requirer": c.requirer, "constraint": c.constraint });
                if let Some(declared) = &c.declared {
                    constraint["declared"] = json!(declared);
                }
                constraint
            }).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "resources": resolution.decisions.iter().map(|d| json!({
            "key": d.key,
            "winner": d.winner,
            "losers": d.losers,
            "reason": d.reason,
        })).collect::<Vec<_>>(),
        "warnings": resolution.warnings,
    })
}

fn run(
    ctx: &Ctx,
    catalog: &mut Installer,
    out: &mut Printed,
    (root, cwd, identity): (&str, &str, &Identity),
    selectors: &[String],
    git_locks: &[ApmGitLockFields],
    opts: &Opts,
) -> Result<(), End> {
    let mctx = catalog.mctx;
    let host = ctx.host;
    let env = |name: &str| host.var(name);
    let json = matches!(opts.format, Format::Json);
    let recorded = read_lockfile(root).map_err(text)?;
    let existing = if opts.update { None } else { recorded.as_ref() };
    let previous_paths: Vec<String> = recorded
        .as_ref()
        .and_then(|l| l.deployed_file_hashes.as_ref())
        .map(|h| h.iter().map(|(p, _)| p.clone()).collect())
        .unwrap_or_default();
    let first = selectors.first().map_or("", String::as_str);
    let resolving = format!("Resolving {}...", selectors.join(" + "));
    let progress = out.progress(ctx, &resolving);
    out.stop(progress);
    let locked: Option<std::collections::HashMap<String, String>> = existing
        .filter(|l| lock_is_usable(l, first))
        .map(|l| locked_versions_from(l).into_iter().collect());

    let roots =
        resolve_apply_root_selectors(mctx, selectors, false, Some(&mut *catalog), Some(cwd))?;
    if let Err(message) = catalog.dependencies(&roots.root_plugin_ids) {
        return Err(message.into());
    }
    if !json {
        for source in &catalog.fetched {
            out.info(&undriven(&format!("Fetched {source} from catalog")));
        }
    }
    for left_out in &catalog.left_out {
        out.warn(&undriven(left_out));
    }
    let consent = Consent {
        yes: opts.yes,
        json,
    };
    let quoted: Vec<String> = selectors.iter().map(|s| shell_quote(s)).collect();
    let command = format!("ht apply {}", quoted.join(" "));
    for id in &roots.root_plugin_ids {
        pins::ready(ctx, mctx, out, id, consent, opts.dry_run, &command).map_err(End::Said)?;
    }
    let bundle = resolve_apply_plugins(mctx, roots, locked.as_ref())?;
    for warning in &bundle.resolution.warnings {
        out.warn(&undriven_lines(warning));
    }
    let primary = bundle
        .plugins
        .iter()
        .find(|p| p.id == bundle.primary_configured_plugin_id)
        .or_else(|| bundle.plugins.first());
    let Some(primary) = primary else {
        return Err(ended("No plugin resolved for apply", &[]));
    };

    let platforms =
        match resolve_apply_harness_targets(mctx, cwd, root, opts.target, opts.all, opts.harness) {
            Ok((platforms, warnings)) => {
                for warning in &warnings {
                    out.warn(&undriven_lines(warning));
                }
                platforms
            }
            Err(ApplyError::Thrown { message, .. }) => {
                return Err(ended(
                    &message,
                    &[
                        "ht targets",
                        "Declare targets: in apm.yml or pass --target / --harness",
                    ],
                ));
            }
            Err(e) => return Err(e.into()),
        };
    if platforms.is_empty() {
        out.warn("No harness targets configured. Declare targets: in apm.yml or pass --target / --harness.");
        out.code = 1;
        return Ok(());
    }
    if opts.explain && !json {
        explain(out, &bundle.resolution);
    }
    let environment =
        resolve_environment_cascade_for_apply(mctx, &bundle.configured_plugin_ids).map_err(text)?;
    let resources: Vec<Map<String, Value>> = bundle
        .resources
        .iter()
        .map(|r| match serde_json::to_value(r) {
            Ok(Value::Object(map)) => Some(map),
            _ => None,
        })
        .collect::<Option<_>>()
        .ok_or_else(unreadable)?;
    let (resources, missing) =
        serializer_services_rs::mcp_config_bridge::substitute_resources_for_apply(
            &resources,
            &environment.vars,
        )
        .map_err(text)?;
    if opts.strict && !missing.is_empty() {
        let hints: Vec<&str> = missing.iter().map(String::as_str).collect();
        return Err(ended(
            "Strict mode failed: unresolved environment variables.",
            &hints,
        ));
    }
    let typed: Vec<Resource> = resources
        .iter()
        .map(|r| serde_json::from_value(Value::Object(r.clone())))
        .collect::<Result<_, _>>()
        .map_err(text)?;

    let manifest =
        find_project_config(std::path::Path::new(root)).map_err(|e| End::from(e.message))?;
    let repositories: Vec<(String, String)> = git_locks
        .iter()
        .map(|lock| (lock.name.clone(), lock.repo_url.clone()))
        .collect();
    let harnesstap_dir = db_rs::paths::harnesstap_dir(ctx);
    let mut trust = apply_executable_trust_gate(
        mctx,
        TrustGateInput {
            project_root: root,
            resolution: &bundle.resolution,
            resources: &typed,
            git_locks: &repositories,
            loaded: None,
            harnesstap_dir: &harnesstap_dir,
            cwd,
        },
    )
    .map_err(|e| {
        End::from(format!(
            "The project's executable trust could not be read: {e}"
        ))
    })?;
    let claude = approved_claude(mctx, &bundle, &mut trust)?;
    let claude = claude.map(|config| resolved_claude(ctx, &config));
    let claude = claude.transpose()?;
    let evaluation = evaluate_apply_policy(
        mctx,
        ApplyPolicyInput {
            project_root: root,
            resolution: &bundle.resolution,
            resources: &typed,
            apm_dependencies: manifest.as_ref().map_or(&[], |m| &m.apm_dependencies),
            mcp_dependencies: manifest.as_ref().map_or(&[], |m| &m.mcp_dependencies),
            git_locks: &repositories,
            pin: manifest.as_ref().and_then(|m| m.policy_pin.clone()),
        },
    )
    .map_err(|e| End::from(e.to_string()))?;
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
        return Err(ended(
            &e.message,
            &["Fix apm-policy.yml or the install plan, then re-apply"],
        ));
    }
    let resources: Vec<Value> = trust
        .resources
        .iter()
        .map(|&i| Value::Object(resources[i].clone()))
        .collect();
    if !json && !trust.parked.is_empty() {
        for (package, types) in &trust.parked {
            let types = types.join(", ");
            out.warn(&undriven(&format!(
                "Parked unapproved executables from {package} ({types})"
            )));
        }
        let packages: Vec<String> = trust.parked.iter().map(|(name, _)| name.clone()).collect();
        out.hint(&undriven(&format_approve_remedy(&packages)));
    }

    let project = find_project_for_root(mctx, identity).map_err(text)?;
    let harness_config = match &project {
        Some(p) => models_rs::harness::get_project_harness_config(mctx, &p.id).map_err(text)?,
        None => None,
    };
    let placements = existing
        .and_then(|l| l.deployed_file_hashes.as_ref())
        .map(|h| skill_placements_from_paths(h.iter().map(|(p, _)| p.as_str())));
    let environment_value = environment.to_value();
    let progress = out.progress(ctx, "Generating harness files...");
    out.stop(progress);
    if !opts.dry_run {
        serializers_rs::installed_packages::ensure_plugin_data_dirs_for_resources(
            mctx,
            &resources,
            Some(cwd),
        )
        .map_err(text)?;
    }
    let generated = generate_files(
        mctx,
        &resources,
        &platforms,
        root,
        &GenerateFilesOptions {
            claude_config: claude.as_ref(),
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
    .map_err(text)?;

    let files = deployed(&generated).ok_or_else(unreadable)?;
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
            return Err(ended(&e.message(), &["ht apply --force"]));
        }
        Err(DeployGateError::Lock(LockError::Integrity(message))) => {
            return Err(ended(&message, &["ht apply --update"]));
        }
        Err(DeployGateError::Lock(e)) => return Err(text(e)),
    }

    let pending = if !opts.dry_run && !bundle.resolution.root.ephemeral {
        let extras = LockfileExtras {
            environment: manifest
                .as_ref()
                .and_then(|m| m.config.default_environment.clone())
                .filter(|e| !e.is_empty()),
            deployed_files: Some(files.clone()),
            git_locks: Some(git_locks.to_vec()),
            exec_statuses: trust
                .opted_in
                .then(|| trust.exec_statuses.iter().cloned().collect()),
            ..Default::default()
        };
        let lookup = ModelLookup { ctx: mctx };
        Some(
            lockfile_from_resolution(&bundle.resolution, &extras, &lookup, &mctx.clock.now_iso())
                .map_err(text)?,
        )
    } else {
        None
    };

    let plugins: Vec<Value> = bundle
        .plugins
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<_, _>>()
        .map_err(text)?;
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
        .collect::<Option<_>>()
        .ok_or_else(unreadable)?;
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
        .collect::<Option<_>>()
        .ok_or_else(unreadable)?;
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
    .map_err(text)?;

    let all_files: Vec<Value> = generated.iter().flat_map(|r| r.files.clone()).collect();
    if opts.dry_run {
        let mut options = MaterializeOptions {
            dry_run: true,
            ..Default::default()
        };
        let dry = materialize_files(mctx, &all_files, root, &mut options, None).map_err(text)?;
        let would_keep = kept(&stale_plan.skipped);
        if json {
            let mut payload = json!({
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
            });
            if opts.explain {
                payload["explain"] = explain_value(&bundle.resolution);
            }
            out.stdout.push_str(&print_json(&payload).stdout);
        } else {
            lines(
                out,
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
        return Ok(());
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
        // Asks about a conflict only: planned as a cancel first.
        Ok(_) => {
            prompts = true;
            ConflictPolicy::Cancel
        }
        Err(e) => return Err(ended(e.message(), &[])),
    };
    let mut plan_options = MaterializeOptions {
        conflict_policy: Some(policy),
        ..Default::default()
    };
    let mut plan = plan_materialization_across_harnesses(mctx, &generated, root, &mut plan_options)
        .map_err(text)?;
    if plan.cancelled && prompts {
        let paths: Vec<String> = plan.conflicts.iter().map(|c| c.path.clone()).collect();
        let answer = ask_conflicts(ctx, out, &paths);
        if answer != ConflictPolicy::Cancel {
            plan_options = MaterializeOptions {
                conflict_policy: Some(answer),
                ..Default::default()
            };
            plan = plan_materialization_across_harnesses(mctx, &generated, root, &mut plan_options)
                .map_err(text)?;
        }
    }
    if plan.cancelled {
        let paths: Vec<String> = plan.conflicts.iter().map(|c| c.path.clone()).collect();
        let hint = match paths.len() {
            1 => "Use --on-conflict replace to replace it.",
            _ => "Use --on-conflict replace to replace them.",
        };
        let message = apply_cancelled_message("Apply cancelled.", &paths);
        return Err(ended(&message, &[hint]));
    }

    // materializeFiles would hold on it after other platforms' files are written.
    if generated
        .iter()
        .any(|r| claude_settings_only_json_parse_reads(root, &r.files))
    {
        return Err(ended(
            "The project's Claude Code settings cannot be read, so nothing was applied",
            &[],
        ));
    }

    // Writes from here on. What was written before an error stays recorded.
    let owned: Vec<Vec<OwnedFile>> = generated
        .iter()
        .map(|r| r.files.iter().map(owned_file).collect::<Option<_>>())
        .collect::<Option<_>>()
        .ok_or_else(unreadable)?;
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
        Err(e) => return Err(e.into()),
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
        if opts.explain {
            payload["explain"] = explain_value(&bundle.resolution);
        }
        out.stdout.push_str(&print_json(&payload).stdout);
    } else {
        lines(
            out,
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
    Ok(())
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
