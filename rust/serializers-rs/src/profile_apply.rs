//! `applyProfilePlugin` (`src/services/profile-apply.ts`) up to its dry run: what applying a
//! profile to the home would write, keep, skip and take away. Nothing is written.
//!
//! Held (`Held:`): a profile whose root pins host plugins (the original registers and syncs them
//! first), a published dependency to pull (the network), and `planPluginFolders` with pins.
//!
//! The lines the original prints to stderr on the way are returned, for the caller to print.

use crate::HELD_PREFIX;
use crate::applier::{GenerateFilesOptions, generate_files};
use crate::base::SerializerTarget;
use crate::environment_cascade::resolve_environment_cascade_for_apply;
use crate::global_profile_cleanup::{
    collect_other_profiles_snapshot_tracked_files, remove_stale_global_profile_files,
};
use crate::materialize::{ConflictPolicy, MaterializeOptions, materialize_files};
use apm_rs::deploy_gate::{DeployGateError, DeployGateOptions, DeployedFile, gate_deploy_files};
use apm_rs::targets::{
    TargetError, assert_supported_harness_targets, parse_platform_filter, unique_harness_targets,
};
use fs_layer_rs::safe_removal::{
    PlannedRemovals, SafeFileRemovalOptions, SafeFileRemovalResult, SafeRemovalPlan,
    SafeRemovalSkip, group_planned_removals, merge_safe_removal_skips,
    skipped_write_keeps_for_ownership,
};
use models_rs::Ctx;
use models_rs::environment::get_environment;
use models_rs::global_apply_snapshot::{
    get_latest_global_apply_snapshot_for_profile, list_global_apply_snapshot_heads,
    list_global_apply_snapshot_installs,
};
use models_rs::harness::get_harness_preference;
use plugin_model_rs::claude_pins::resolve_home_root;
use plugin_model_rs::dependency::{list_dependencies, parse_dependency_ref};
use plugin_model_rs::profile::{
    active_profile_name, collect_profile_plugin_ids, is_profile_plugin,
};
use plugin_model_rs::resolve::{
    ParsedPluginSelector, ResolutionResult, ResolveError, parse_plugin_selector,
    resolve_composition,
};
use plugin_model_rs::{merge_plugins_by_id, resolve_plugin_selector};
use serde_json::{Map, Value};
use std::collections::HashSet;

/// What the original throws, or a case this port does not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileApplyError {
    Held(String),
    Thrown {
        name: String,
        message: String,
        hints: Vec<String>,
    },
}

type Applied<T> = Result<T, ProfileApplyError>;

fn held(message: impl std::fmt::Display) -> ProfileApplyError {
    ProfileApplyError::Held(format!("{HELD_PREFIX}applying a profile {message}"))
}

/// A plain `Error`, or a hold when the message is one.
fn error(message: impl Into<String>) -> ProfileApplyError {
    thrown("Error", message.into(), Vec::new())
}

fn thrown(name: &str, message: String, hints: Vec<String>) -> ProfileApplyError {
    if message.starts_with("Held:") {
        return ProfileApplyError::Held(message);
    }
    ProfileApplyError::Thrown {
        name: name.to_owned(),
        message,
        hints,
    }
}

/// An error of this crate: `Name: message`.
fn named(text: String) -> ProfileApplyError {
    match text.split_once(": ") {
        Some((name, message)) if name == "Error" || name.ends_with("Error") => {
            thrown(name, message.to_owned(), Vec::new())
        }
        _ => error(text),
    }
}

fn resolve_error(e: ResolveError) -> ProfileApplyError {
    match e {
        ResolveError::Message(message) => error(message),
        ResolveError::Unsatisfiable(e) => thrown(e.name, e.message, e.hints),
        ResolveError::SingletonConflict(e) => thrown(e.name, e.message, e.hints),
    }
}

/// The `ApplyProfilePluginOptions` a dry run reads.
#[derive(Debug, Clone, Copy)]
pub struct ProfileDryRunOptions<'a> {
    pub harness: Option<&'a str>,
    pub conflict_policy: ConflictPolicy,
    /// `None` is `undefined`: the dependencies are pulled, the outgoing profile's are not.
    pub pull: Option<bool>,
    /// `recordActiveProfile: false`: the plugin need not be a profile.
    pub any_plugin: bool,
    pub force_unicode: bool,
    pub force_remove: bool,
    pub pin_skill_emits: Option<bool>,
    pub merge_live_skill_markdown: Option<bool>,
    pub plan_plugin_folders: bool,
    /// `process.cwd()`.
    pub cwd: &'a str,
}

/// The dry run's `ApplyProfilePluginResult`.
#[derive(Debug, Clone)]
pub struct ProfileDryRun {
    pub profile_name: String,
    pub profile_plugin_id: String,
    pub configured_plugin_ids: Vec<String>,
    pub harnesses: Vec<String>,
    pub cancelled: bool,
    pub files: Vec<String>,
    pub written_files: Vec<String>,
    pub skipped_files: Vec<String>,
    pub conflicts: Vec<String>,
    /// The generated files, `{ path, content, encoding? }` and what the serializers add.
    pub expected_files: Vec<Value>,
    pub default_environment_name: Option<String>,
    pub resolution: ResolutionResult,
    pub removal: RemovalFields,
    /// What the original prints to stderr, in order.
    pub warnings: Vec<String>,
}

/// `removalFields`. The original leaves out `removed_files`, `skipped_removals` and
/// `removal_backup` when nothing is removed or skipped.
#[derive(Debug, Clone, PartialEq)]
pub struct RemovalFields {
    pub removed_files: Vec<String>,
    pub skipped_removals: Vec<SafeRemovalSkip>,
    pub removal_backup: Option<String>,
    pub removals: PlannedRemovals,
}

/// `removalFields(result, extraSkips)`.
pub fn removal_fields(result: SafeFileRemovalResult, extra: &[SafeRemovalSkip]) -> RemovalFields {
    let skipped = merge_safe_removal_skips(&[&result.skipped, extra]);
    let removals = group_planned_removals(&SafeRemovalPlan {
        remove: result.removed.clone(),
        skip: skipped.clone(),
        forced: None,
    });
    RemovalFields {
        removal_backup: (!result.removed.is_empty()).then_some(result.backup_dir),
        removed_files: result.removed,
        skipped_removals: skipped,
        removals,
    }
}

/// `resolveRegisteredGlobalApplyHarnesses`: `--harness`, else the registered set.
pub fn resolve_registered_global_apply_harnesses(
    ctx: &Ctx,
    harness_option: Option<&str>,
) -> Applied<Vec<String>> {
    let explicit =
        unique_harness_targets(&parse_platform_filter(harness_option).unwrap_or_default());
    let targets = if explicit.is_empty() {
        let preference = get_harness_preference(ctx).map_err(error)?;
        unique_harness_targets(
            &preference
                .map(|p| p.registered_harnesses)
                .unwrap_or_default(),
        )
    } else {
        explicit
    };
    if targets.is_empty() {
        return Err(thrown(
            "CliUsageError",
            "Not set up for any harness yet.".into(),
            vec!["Run ht harness set, or pass --harness <slugs>.".into()],
        ));
    }
    assert_supported_harness_targets(&targets).map_err(|e| match e {
        TargetError::Flag(message) | TargetError::Unsupported(message) => error(message),
    })?;
    Ok(targets)
}

/// `collectProfileSnapshotTrackedFiles`.
fn profile_snapshot_files(ctx: &Ctx, profile: &str) -> Applied<Vec<String>> {
    let Some(snapshot) =
        get_latest_global_apply_snapshot_for_profile(ctx, profile).map_err(error)?
    else {
        return Ok(Vec::new());
    };
    let installs = list_global_apply_snapshot_installs(ctx, &snapshot.id).map_err(error)?;
    let mut seen = HashSet::new();
    Ok(installs
        .iter()
        .flat_map(|install| install.files.as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .filter(|file| seen.insert(*file))
        .map(str::to_owned)
        .collect())
}

/// `resolvePreviousTrackedFilesForApply`: what the active profile, or any profile applied
/// before, left in the home. `warnings` gets what the outgoing profile's dry run prints.
pub fn resolve_previous_tracked_files(
    ctx: &Ctx,
    incoming: &str,
    options: &ProfileDryRunOptions,
    warnings: &mut Vec<String>,
) -> Applied<Vec<String>> {
    let active = active_profile_name(ctx.env)
        .ok_or_else(|| held("with an active-profile.json nested too deep to read"))?;
    let mut tracked = Vec::new();
    if let Some(outgoing) = &active {
        tracked = profile_snapshot_files(ctx, outgoing)?;
        if outgoing != incoming {
            let run = dry_run_profile(
                ctx,
                outgoing,
                &ProfileDryRunOptions {
                    harness: options.harness,
                    conflict_policy: ConflictPolicy::Replace,
                    pull: Some(options.pull.unwrap_or(false)),
                    any_plugin: false,
                    force_unicode: false,
                    force_remove: false,
                    pin_skill_emits: None,
                    merge_live_skill_markdown: None,
                    plan_plugin_folders: false,
                    cwd: options.cwd,
                },
            )?;
            warnings.extend(run.warnings);
            tracked.extend(run.files);
        }
    }
    tracked.extend(collect_other_profiles_snapshot_tracked_files(ctx, incoming).map_err(error)?);
    if tracked.is_empty() {
        let heads = list_global_apply_snapshot_heads(ctx).map_err(error)?;
        return match heads.first() {
            Some(head) => profile_snapshot_files(ctx, &head.profile_name),
            None => Ok(tracked),
        };
    }
    let mut seen = HashSet::new();
    tracked.retain(|file| seen.insert(file.clone()));
    Ok(tracked)
}

/// Whether `error`, from [`collect_profile_plugin_ids`], is about a published dependency the
/// original pulls, or with `pull: false` refuses in its own words.
fn missing_dependency(message: String, pull: Option<bool>) -> ProfileApplyError {
    let names = message
        .strip_prefix("Missing local plugin dependency \"")
        .and_then(|rest| rest.split_once("\" referenced by profile \""));
    if let Some((dependency, profile)) = names
        && let Ok(ParsedPluginSelector::Published { .. }) = parse_plugin_selector(dependency)
    {
        if pull != Some(false) {
            return held("that pulls a dependency from the catalog");
        }
        let profile = profile.strip_suffix('"').unwrap_or(profile);
        return error(format!(
            "Missing published dependency \"{dependency}\" for profile \"{profile}\". Re-run without --no-pull."
        ));
    }
    error(message)
}

/// `applyProfilePlugin(selector, { ...options, dryRun: true })`.
pub fn dry_run_profile(
    ctx: &Ctx,
    selector: &str,
    options: &ProfileDryRunOptions,
) -> Applied<ProfileDryRun> {
    if emit_rs::js::trim(selector) == "empty" {
        return Err(thrown(
            "ProfileEmptyProfileRemovedError",
            "Profile \"empty\" is no longer available. Use \"profile stash\" to save the active profile and clear global harness files.".into(),
            Vec::new(),
        ));
    }
    let profile = resolve_plugin_selector(ctx, selector)
        .map_err(error)?
        .ok_or_else(|| error(format!("Plugin not found: {selector}")))?;
    if !options.any_plugin && !is_profile_plugin(&profile) {
        return Err(error(format!(
            "Plugin \"{}\" is not tagged as a profile",
            profile.name
        )));
    }
    // `ensureProfileDependenciesAvailable` walks the same tree as `collectProfilePluginIds`.
    collect_profile_plugin_ids(ctx, &profile).map_err(|e| missing_dependency(e, options.pull))?;

    let home_root = resolve_home_root(ctx.env);
    let pins_host_plugins = |reference: &str| {
        matches!(
            parse_dependency_ref(reference).source_kind,
            "marketplace" | "git"
        )
    };
    let root_pins = list_dependencies(ctx, &profile.id).map_err(error)?;
    if root_pins.iter().any(|d| pins_host_plugins(&d.reference)) {
        return Err(held("that pins host plugins"));
    }

    let resolution = resolve_composition(ctx, std::slice::from_ref(&profile.name), None)
        .map_err(resolve_error)?;
    let mut warnings = resolution.warnings.clone();
    // Deeper plugins first, so nearer ones win.
    let mut deepest_first: Vec<_> = resolution.selected.iter().collect();
    deepest_first.sort_by(|a, b| {
        b.depth
            .total_cmp(&a.depth)
            .then(b.declaration_index.total_cmp(&a.declaration_index))
    });
    let merge_order: Vec<&str> = deepest_first.iter().map(|p| p.plugin_id.as_str()).collect();
    let claude = merge_plugins_by_id(ctx, &merge_order)
        .map_err(error)?
        .claude;
    let configured_plugin_ids: Vec<String> = resolution
        .selected
        .iter()
        .map(|p| p.plugin_id.clone())
        .collect();
    if options.plan_plugin_folders {
        for id in &configured_plugin_ids {
            let dependencies = list_dependencies(ctx, id).map_err(error)?;
            if dependencies.iter().any(|d| pins_host_plugins(&d.reference)) {
                return Err(held("that plans the folders of pinned host plugins"));
            }
        }
    }
    let harnesses = resolve_registered_global_apply_harnesses(ctx, options.harness)?;
    let environment =
        resolve_environment_cascade_for_apply(ctx, &configured_plugin_ids).map_err(named)?;
    let default_environment_name = match &profile.default_environment_id {
        Some(id) if !id.is_empty() => Some(
            get_environment(ctx, id)
                .map_err(error)?
                .ok_or_else(|| {
                    error(format!(
                        "Default environment {id} not found for profile {}",
                        profile.name
                    ))
                })?
                .name,
        ),
        _ => None,
    };
    let resources: Vec<Map<String, Value>> = resolution
        .resources
        .iter()
        .map(|r| match serde_json::to_value(r) {
            Ok(Value::Object(map)) => Ok(map),
            _ => Err(held("with a resource that is no object")),
        })
        .collect::<Applied<_>>()?;
    let (resources, _) = serializer_services_rs::mcp_config_bridge::substitute_resources_for_apply(
        &resources,
        &environment.vars,
    )
    .map_err(named)?;
    let resources: Vec<Value> = resources.into_iter().map(Value::Object).collect();

    let previous = resolve_previous_tracked_files(ctx, &profile.name, options, &mut warnings)?;
    let generated = generate_files(
        ctx,
        &resources,
        &harnesses,
        &home_root,
        &GenerateFilesOptions {
            target: Some(SerializerTarget::Global),
            claude_config: claude.as_ref(),
            resolved_environment: Some(&environment.to_value()),
            replaces_harnesstap_registrations: Some(true),
            pin_skill_emits: options.pin_skill_emits,
            merge_live_skill_markdown: options.merge_live_skill_markdown,
            cwd: Some(options.cwd),
            ..Default::default()
        },
    )
    .map_err(named)?;
    let files: Vec<Value> = generated.into_iter().flat_map(|r| r.files).collect();
    let paths: Vec<String> = files.iter().map(|f| text(f, "path").to_owned()).collect();

    let mut materialize = MaterializeOptions {
        conflict_policy: Some(options.conflict_policy),
        dry_run: true,
        ..Default::default()
    };
    let materialized = materialize_files(ctx, &files, &home_root, &mut materialize, None);
    warnings.append(&mut materialize.stderr);
    let materialized = materialized.map_err(named)?;

    let writing: HashSet<&String> = materialized.written_files.iter().collect();
    let deployed: Vec<DeployedFile> = files
        .iter()
        .zip(&paths)
        .filter(|(_, path)| writing.contains(path))
        .map(|(file, path)| DeployedFile {
            path: path.clone(),
            content: text(file, "content").to_owned(),
            managed_keys: None,
        })
        .collect();
    gate_deploy_files(
        &deployed,
        &DeployGateOptions {
            force_unicode: options.force_unicode,
            verify_hashes: false,
            expected_hashes: None,
            expected_managed_hashes: None,
            root_path: Some(&home_root),
        },
    )
    .map_err(|e| match e {
        DeployGateError::Unicode(e) => thrown("CriticalUnicodeError", e.message(), Vec::new()),
        DeployGateError::Lock(_) => held("that compares a lockfile"),
    })?;

    let planned = remove_stale_global_profile_files(
        ctx,
        &home_root,
        &paths,
        &previous,
        &harnesses,
        &SafeFileRemovalOptions {
            dry_run: true,
            force_remove: options.force_remove,
            ..Default::default()
        },
    )
    .map_err(named)?;
    let keeps = skipped_write_keeps_for_ownership(ctx, &home_root, &materialized.skipped_files);
    let mut written_files = materialized.written_files;
    if options.plan_plugin_folders {
        // Merged with the folders' writes as a set: a file two harnesses share counts once.
        let mut seen = HashSet::new();
        written_files.retain(|file| seen.insert(file.clone()));
    }
    Ok(ProfileDryRun {
        profile_name: profile.name,
        profile_plugin_id: profile.id,
        configured_plugin_ids,
        harnesses,
        cancelled: materialized.cancelled,
        files: paths,
        written_files,
        skipped_files: materialized.skipped_files,
        conflicts: materialized
            .conflicts
            .iter()
            .map(|c| c.path.clone())
            .collect(),
        expected_files: files,
        default_environment_name,
        resolution,
        removal: removal_fields(planned, &keeps),
        warnings,
    })
}

fn text<'v>(v: &'v Value, key: &str) -> &'v str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}
