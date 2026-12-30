//! `applyProfilePlugin` (`src/services/profile-apply.ts`): applying a profile to the home, and
//! its dry run (what that would write, keep, skip and take away; nothing is written).
//!
//! Held (`Held:`), always before anything is written: a profile whose root pins host plugins (the
//! original registers and syncs them first; in a real run, pins of any plugin of the profile), a
//! published dependency to pull (the network), and `planPluginFolders` with pins.
//!
//! `warnings` gets the warnings the original prints to stderr on the way, also when it then
//! throws: the caller prints them first.

use crate::HELD_PREFIX;
use crate::applier::{ApplyResult, GenerateFilesOptions, generate_files};
use crate::base::SerializerTarget;
use crate::environment_cascade::resolve_environment_cascade_for_apply;
use crate::global_profile_cleanup::{
    collect_other_profiles_snapshot_tracked_files, remove_stale_global_profile_files,
};
use crate::harness_union_sync::{generated_file, owned_file};
use crate::js::resolve;
use crate::materialize::{
    ConflictPolicy, MaterializationResult, MaterializeOptions,
    claude_settings_only_json_parse_reads, materialize_files,
};
use apm_rs::deploy_gate::{DeployGateError, DeployGateOptions, DeployedFile, gate_deploy_files};
use apm_rs::targets::{
    TargetError, assert_supported_harness_targets, parse_platform_filter, unique_harness_targets,
};
use db_rs::paths::harnesstap_dir;
use fs_layer_rs::capture::{CaptureInput, GeneratedPlatform, capture_managed_snapshot_state};
use fs_layer_rs::host_plugin_views::{
    WrittenHash, host_plugin_view_written_hash, is_host_plugin_cache_file_path,
    is_in_host_plugin_view_created_by_harness_tap, recorded_host_plugin_view_paths,
};
use fs_layer_rs::marketplace_plugin_trees::{
    TreeReconcileOptions, reconcile_marketplace_plugin_trees,
};
use fs_layer_rs::materialization_ownership::{
    PlatformWriteResult, persist_written_materializations,
};
use fs_layer_rs::safe_removal::{
    PlannedRemovals, SafeFileRemovalOptions, SafeFileRemovalResult, SafeRemovalPlan,
    SafeRemovalSkip, format_removal_backup_notice, group_planned_removals,
    has_harness_tap_materialization, hash_file_or_link, merge_safe_removal_skips,
    skipped_write_keeps_for_ownership,
};
use models_rs::Ctx;
use models_rs::environment::get_environment;
use models_rs::global_apply_snapshot::{
    create_global_apply_snapshot, get_latest_global_apply_snapshot_for_profile,
    list_global_apply_snapshot_heads, list_global_apply_snapshot_installs,
    record_global_apply_snapshot_install,
};
use models_rs::harness::get_harness_preference;
use plugin_model_rs::claude_pins::resolve_home_root;

use plugin_model_rs::profile::{
    active_profile_name, collect_profile_plugin_ids, is_profile_plugin,
};
use plugin_model_rs::resolve::{
    ParsedPluginSelector, ResolutionResult, ResolveError, parse_plugin_selector,
    resolve_composition,
};
use plugin_model_rs::{Plugin, merge_plugins_by_id, resolve_plugin_selector};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

/// `CLEARED_GLOBAL_PROFILE_NAME`.
pub const CLEARED_GLOBAL_PROFILE_NAME: &str = "empty";
/// `CLEARED_GLOBAL_PROFILE_PLUGIN_ID`.
const CLEARED_GLOBAL_PROFILE_PLUGIN_ID: &str = "builtin:empty";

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

impl std::fmt::Display for ProfileApplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            ProfileApplyError::Held(message) | ProfileApplyError::Thrown { message, .. } => {
                f.write_str(message)
            }
        }
    }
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

/// `ApplyProfilePluginOptions`. `pin_skill_emits`, `merge_live_skill_markdown` and
/// `plan_plugin_folders` are for a dry run only.
#[derive(Debug, Clone, Copy)]
pub struct ProfileApplyOptions<'a> {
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

/// `ApplyProfilePluginResult`.
#[derive(Debug, Clone)]
pub struct ProfileApply {
    pub profile_name: String,
    pub profile_plugin_id: String,
    pub configured_plugin_ids: Vec<String>,
    pub harnesses: Vec<String>,
    /// The snapshot a real run took (none when it changed nothing).
    pub snapshot_id: Option<String>,
    pub cancelled: bool,
    pub files: Vec<String>,
    pub written_files: Vec<String>,
    pub skipped_files: Vec<String>,
    pub conflicts: Vec<String>,
    /// The generated files, `{ path, content, encoding? }` and what the serializers add. The
    /// original returns them from a dry run only.
    pub expected_files: Vec<Value>,
    pub default_environment_name: Option<String>,
    pub resolution: ResolutionResult,
    /// `None` for a cancelled real run.
    pub removal: Option<RemovalFields>,
    /// The `ui.info` line (stdout) of a real run that removed files.
    pub removal_notice: Option<String>,
}

impl ProfileApply {
    /// The payload as the original builds it, key for key.
    pub fn to_value(&self, dry_run: bool) -> Value {
        let mut o = json!({
            "profile_name": self.profile_name,
            "profile_plugin_id": self.profile_plugin_id,
            "configured_plugin_ids": self.configured_plugin_ids,
            "harnesses": self.harnesses,
            "dry_run": dry_run,
        });
        if let Some(id) = &self.snapshot_id {
            o["snapshot_id"] = json!(id);
        }
        o["cancelled"] = json!(self.cancelled);
        o["files"] = json!(self.files);
        o["written_files"] = json!(self.written_files);
        o["skipped_files"] = json!(self.skipped_files);
        o["conflicts"] = json!(self.conflicts);
        if dry_run {
            o["expected_files"] = self
                .expected_files
                .iter()
                .map(|f| {
                    let mut file = json!({ "path": f["path"], "content": f["content"] });
                    if f["encoding"] == "base64" {
                        file["encoding"] = json!("base64");
                    }
                    file
                })
                .collect();
        }
        if let Some(name) = &self.default_environment_name {
            o["default_environment_name"] = json!(name);
        }
        o["resolution"] = json!(self.resolution);
        let Some(removal) = &self.removal else {
            return o;
        };
        removal.write_to(&mut o);
        o
    }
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

impl RemovalFields {
    fn write_to(&self, o: &mut Value) {
        if !self.removed_files.is_empty() {
            o["removed_files"] = json!(self.removed_files);
        }
        if !self.skipped_removals.is_empty() {
            o["skipped_removals"] = self
                .skipped_removals
                .iter()
                .map(SafeRemovalSkip::to_value)
                .collect();
        }
        if let Some(backup) = &self.removal_backup {
            o["removal_backup"] = json!(backup);
        }
        o["removals"] = json!({
            "owned_unmodified": self.removals.owned_unmodified,
            "owned_modified": self.removals.owned_modified,
            "unmanaged": self.removals.unmanaged,
        });
    }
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
    options: &ProfileApplyOptions,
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
                &ProfileApplyOptions {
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
                warnings,
            )?;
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

/// The published dependency `message`, from [`collect_profile_plugin_ids`], says is not in the
/// library, and the profile that has it.
pub fn missing_published_dependency(message: &str) -> Option<(&str, &str)> {
    let (dependency, profile) = message
        .strip_prefix("Missing local plugin dependency \"")
        .and_then(|rest| rest.split_once("\" referenced by profile \""))?;
    let published = matches!(
        parse_plugin_selector(dependency),
        Ok(ParsedPluginSelector::Published { .. })
    );
    published.then_some((dependency, profile.strip_suffix('"').unwrap_or(profile)))
}

/// `message` in the words of the original for a published dependency: the callers pull it first.
fn missing_dependency(message: String, pull: Option<bool>) -> ProfileApplyError {
    let Some((dependency, profile)) = missing_published_dependency(&message) else {
        return error(message);
    };
    let next = if pull == Some(false) {
        "Re-run without --no-pull.".to_owned()
    } else {
        format!("Pull it first with ht plugin pull {dependency}.")
    };
    error(format!(
        "Missing published dependency \"{dependency}\" for profile \"{profile}\". {next}"
    ))
}

/// What a profile emits, before anything is written.
struct Prepared {
    profile: Plugin,
    home_root: String,
    resolution: ResolutionResult,
    configured_plugin_ids: Vec<String>,
    harnesses: Vec<String>,
    default_environment_name: Option<String>,
    /// What an earlier apply left in the home.
    previous: Vec<String>,
    generated: Vec<ApplyResult>,
    /// Every generated file, and its path.
    files: Vec<Value>,
    paths: Vec<String>,
}

/// `applyProfilePlugin` up to the generated files.
fn prepare(
    ctx: &Ctx,
    selector: &str,
    options: &ProfileApplyOptions,
    dry_run: bool,
    warnings: &mut Vec<String>,
) -> Applied<Prepared> {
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
    // By its id: another plugin may have the same name.
    let resolution =
        resolve_composition(ctx, std::slice::from_ref(&profile.id), None).map_err(resolve_error)?;
    warnings.extend(resolution.warnings.iter().cloned());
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

    let previous = resolve_previous_tracked_files(ctx, &profile.name, options, warnings)?;
    if !dry_run {
        crate::installed_packages::ensure_plugin_data_dirs_for_resources(
            ctx,
            &resources,
            Some(options.cwd),
        )
        .map_err(named)?;
    }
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
            // The original passes these two to the dry run only.
            pin_skill_emits: options.pin_skill_emits.filter(|_| dry_run),
            merge_live_skill_markdown: options.merge_live_skill_markdown.filter(|_| dry_run),
            cwd: Some(options.cwd),
            ..Default::default()
        },
    )
    .map_err(named)?;
    let files: Vec<Value> = generated.iter().flat_map(|r| r.files.clone()).collect();
    let paths = files.iter().map(|f| text(f, "path").to_owned()).collect();
    Ok(Prepared {
        profile,
        home_root,
        resolution,
        configured_plugin_ids,
        harnesses,
        default_environment_name,
        previous,
        generated,
        files,
        paths,
    })
}

/// `gateDeployFiles` on some of the generated files.
fn gate<'f>(
    files: impl Iterator<Item = &'f Value>,
    home_root: &str,
    force_unicode: bool,
) -> Applied<()> {
    let deployed: Vec<DeployedFile> = files
        .map(|file| DeployedFile {
            path: text(file, "path").to_owned(),
            content: text(file, "content").to_owned(),
            managed_keys: None,
        })
        .collect();
    gate_deploy_files(
        &deployed,
        &DeployGateOptions {
            force_unicode,
            verify_hashes: false,
            expected_hashes: None,
            expected_managed_hashes: None,
            root_path: Some(home_root),
        },
    )
    .map(|_| ())
    .map_err(|e| match e {
        DeployGateError::Unicode(e) => thrown("CriticalUnicodeError", e.message(), Vec::new()),
        DeployGateError::Lock(_) => held("that compares a lockfile"),
    })
}

impl Prepared {
    fn materialize(
        &self,
        ctx: &Ctx,
        options: &ProfileApplyOptions,
        dry_run: bool,
        warnings: &mut Vec<String>,
    ) -> Applied<MaterializationResult> {
        let mut materialize = MaterializeOptions {
            conflict_policy: Some(options.conflict_policy),
            dry_run,
            ..Default::default()
        };
        let done = materialize_files(ctx, &self.files, &self.home_root, &mut materialize, None);
        warnings.append(&mut materialize.stderr);
        done.map_err(named)
    }

    fn remove_stale(
        &self,
        ctx: &Ctx,
        removal: &SafeFileRemovalOptions,
    ) -> Applied<SafeFileRemovalResult> {
        remove_stale_global_profile_files(
            ctx,
            &self.home_root,
            &self.paths,
            &self.previous,
            &self.harnesses,
            removal,
        )
        .map_err(named)
    }

    fn result(self, materialized: MaterializationResult) -> ProfileApply {
        ProfileApply {
            profile_name: self.profile.name,
            profile_plugin_id: self.profile.id,
            configured_plugin_ids: self.configured_plugin_ids,
            harnesses: self.harnesses,
            snapshot_id: None,
            cancelled: materialized.cancelled,
            files: self.paths,
            written_files: materialized.written_files,
            skipped_files: materialized.skipped_files,
            conflicts: materialized.conflicts.into_iter().map(|c| c.path).collect(),
            expected_files: self.files,
            default_environment_name: self.default_environment_name,
            resolution: self.resolution,
            removal: None,
            removal_notice: None,
        }
    }
}

/// `applyProfilePlugin(selector, { ...options, dryRun: true })`.
pub fn dry_run_profile(
    ctx: &Ctx,
    selector: &str,
    options: &ProfileApplyOptions,
    warnings: &mut Vec<String>,
) -> Applied<ProfileApply> {
    let prepared = prepare(ctx, selector, options, true, warnings)?;
    let mut materialized = prepared.materialize(ctx, options, true, warnings)?;
    let writing: HashSet<&str> = materialized
        .written_files
        .iter()
        .map(String::as_str)
        .collect();
    gate(
        prepared
            .files
            .iter()
            .filter(|f| writing.contains(text(f, "path"))),
        &prepared.home_root,
        options.force_unicode,
    )?;
    let planned = prepared.remove_stale(
        ctx,
        &SafeFileRemovalOptions {
            dry_run: true,
            force_remove: options.force_remove,
            ..Default::default()
        },
    )?;
    let keeps =
        skipped_write_keeps_for_ownership(ctx, &prepared.home_root, &materialized.skipped_files);
    if options.plan_plugin_folders {
        // Merged with the folders' writes as a set: a file two harnesses share counts once.
        let mut seen = HashSet::new();
        materialized
            .written_files
            .retain(|file| seen.insert(file.clone()));
    }
    let mut run = prepared.result(materialized);
    run.removal = Some(removal_fields(planned, &keeps));
    Ok(run)
}

/// `applyProfilePlugin(selector, options)` for real. Recording the active profile and the apply
/// lock are the caller's, as in the original.
pub fn apply_profile(
    ctx: &Ctx,
    selector: &str,
    options: &ProfileApplyOptions,
    warnings: &mut Vec<String>,
) -> Applied<ProfileApply> {
    let prepared = prepare(ctx, selector, options, false, warnings)?;
    let home = prepared.home_root.clone();
    gate(prepared.files.iter(), &home, options.force_unicode)?;

    // What the writes and the removal would hold on, while nothing is written yet.
    let only_holds = |e: ProfileApplyError| match e {
        ProfileApplyError::Held(_) => Err(e),
        ProfileApplyError::Thrown { .. } => Ok(()),
    };
    if claude_settings_only_json_parse_reads(&home, &prepared.files) {
        return Err(held(
            "over Claude settings with JSON HarnessTap cannot read",
        ));
    }
    let removal = |dry_run: bool, snapshot_id: Option<&str>| SafeFileRemovalOptions {
        dry_run,
        force_remove: options.force_remove,
        apply_id: snapshot_id.map(str::to_owned),
        snapshot_id: snapshot_id.map(str::to_owned),
        ..Default::default()
    };
    prepared
        .remove_stale(ctx, &removal(true, None))
        .map(|_| ())
        .or_else(only_holds)?;

    let emitted: HashSet<&str> = prepared.paths.iter().map(String::as_str).collect();
    let (kept, leaving): (Vec<String>, Vec<String>) = prepared
        .previous
        .iter()
        .cloned()
        .partition(|path| emitted.contains(path.as_str()));
    let generated: Vec<GeneratedPlatform> = prepared
        .generated
        .iter()
        .map(|r| GeneratedPlatform {
            platform_id: r.platform_id.clone(),
            files: r.files.iter().map(generated_file).collect(),
        })
        .collect();
    let state = capture_managed_snapshot_state(&CaptureInput {
        root_path: &home,
        generated: &generated,
        extra_paths: Some(&kept),
        removal_backed_paths: Some(&leaving),
        created_for_apply: Some(&host_plugin_files_created_for_apply(
            ctx,
            &home,
            &prepared.paths,
        )),
        ..Default::default()
    });

    // The first write. It holds before it writes anything.
    let materialized = prepared.materialize(ctx, options, false, warnings)?;
    // A hold from here on would hand the original a half-written home: it is a failure instead.
    write_rest(ctx, prepared, materialized, &state, removal, warnings).map_err(|e| match e {
        ProfileApplyError::Held(message) => ProfileApplyError::Thrown {
            name: "Error".to_owned(),
            message: message
                .strip_prefix(HELD_PREFIX)
                .unwrap_or(&message)
                .to_owned(),
            hints: Vec::new(),
        },
        thrown => thrown,
    })
}

/// What [`clear_global_profile_apply`] did, or would do.
#[derive(Debug, Clone)]
pub struct ClearedApply {
    pub harnesses: Vec<String>,
    /// The snapshot a real run took.
    pub snapshot_id: Option<String>,
    pub removal: RemovalFields,
    /// The `ui.info` line (stdout) of a real run that removed files.
    pub removal_notice: Option<String>,
}

impl ClearedApply {
    /// The payload as the original builds it, key for key.
    pub fn to_value(&self) -> Value {
        let mut o = json!({
            "profile_name": CLEARED_GLOBAL_PROFILE_NAME,
            "profile_plugin_id": CLEARED_GLOBAL_PROFILE_PLUGIN_ID,
            "configured_plugin_ids": [],
            "harnesses": self.harnesses,
            "dry_run": self.snapshot_id.is_none(),
        });
        if let Some(id) = &self.snapshot_id {
            o["snapshot_id"] = json!(id);
        }
        o["cancelled"] = json!(false);
        for key in ["files", "written_files", "skipped_files", "conflicts"] {
            o[key] = json!([]);
        }
        if self.snapshot_id.is_none() {
            o["expected_files"] = json!([]);
        }
        self.removal.write_to(&mut o);
        o
    }
}

/// `clearGlobalProfileApply`: takes away what the profiles applied before left in the home.
/// Recording the active profile and the apply lock are the caller's. The whole removal is
/// planned first, so what it holds or throws on comes before the first write.
pub fn clear_global_profile_apply(
    ctx: &Ctx,
    options: &ProfileApplyOptions,
    dry_run: bool,
    warnings: &mut Vec<String>,
) -> Applied<ClearedApply> {
    let harnesses = resolve_registered_global_apply_harnesses(ctx, options.harness)?;
    let home = resolve_home_root(ctx.env);
    let previous =
        resolve_previous_tracked_files(ctx, CLEARED_GLOBAL_PROFILE_NAME, options, warnings)?;
    let remove = |snapshot_id: Option<&str>| {
        remove_stale_global_profile_files(
            ctx,
            &home,
            &[],
            &previous,
            &harnesses,
            &SafeFileRemovalOptions {
                dry_run: snapshot_id.is_none(),
                force_remove: options.force_remove,
                apply_id: snapshot_id.map(str::to_owned),
                snapshot_id: snapshot_id.map(str::to_owned),
                ..Default::default()
            },
        )
        .map_err(named)
    };
    let planned = remove(None)?;
    if dry_run {
        return Ok(ClearedApply {
            harnesses,
            snapshot_id: None,
            removal: removal_fields(planned, &[]),
            removal_notice: None,
        });
    }
    let snapshot =
        create_global_apply_snapshot(ctx, CLEARED_GLOBAL_PROFILE_NAME, &json!([]), None, None)
            .map_err(error)?;
    let removed = remove(Some(&snapshot.id))?;
    // `warnSkippedRemovals`: what the summary lists as skipped is not warned about.
    let listed: HashSet<&str> = removed.skipped.iter().map(|s| s.message.as_str()).collect();
    warnings.extend(
        removed
            .warnings
            .iter()
            .filter(|w| !listed.contains(w.as_str()))
            .cloned(),
    );
    let removal_notice = format_removal_backup_notice(&removed, &home);
    reconcile_marketplace_plugin_trees(
        ctx,
        &home,
        &TreeReconcileOptions {
            apply_id: Some(snapshot.id.clone()),
            snapshot_id: Some(snapshot.id.clone()),
        },
    )
    .map_err(|e| error(e.to_string()))?;
    Ok(ClearedApply {
        harnesses,
        snapshot_id: Some(snapshot.id),
        removal: removal_fields(removed, &[]),
        removal_notice,
    })
}

/// The real apply after its files are written: the ownership rows, the snapshot, the removal of
/// what the profile leaves behind, the marketplace folders and the active environment.
fn write_rest(
    ctx: &Ctx,
    prepared: Prepared,
    materialized: MaterializationResult,
    state: &Value,
    removal: impl Fn(bool, Option<&str>) -> SafeFileRemovalOptions,
    warnings: &mut Vec<String>,
) -> Applied<ProfileApply> {
    if materialized.cancelled {
        return Ok(prepared.result(materialized));
    }
    let home = prepared.home_root.clone();
    let mut written = materialized.written_files.clone();
    written.extend(materialized.adopted_files.iter().flatten().cloned());
    let rows: Vec<PlatformWriteResult> = prepared
        .generated
        .iter()
        .map(|r| PlatformWriteResult {
            platform_id: r.platform_id.clone(),
            files: r.files.iter().map(owned_file).collect(),
            written_paths: written.clone(),
            unchanged_paths: materialized.unchanged_files.clone().unwrap_or_default(),
        })
        .collect();
    persist_written_materializations(ctx, "global", None, &home, &rows).map_err(error)?;

    let keeps = skipped_write_keeps_for_ownership(ctx, &home, &materialized.skipped_files);
    let planned = prepared.remove_stale(ctx, &removal(true, None))?;
    let name = prepared.profile.name.clone();
    let has_changes = !materialized.written_files.is_empty() || !planned.removed.is_empty();
    let already_applied = get_latest_global_apply_snapshot_for_profile(ctx, &name)
        .map_err(error)?
        .is_some();

    let mut snapshot_id = None;
    let mut removed = planned;
    let mut removal_notice = None;
    if has_changes || !already_applied {
        let resolved_set: Vec<Value> = prepared
            .resolution
            .selected
            .iter()
            .filter(|p| p.depth > 0.0)
            .map(|p| json!({ "name": p.name, "version": p.version }))
            .collect();
        let snapshot = create_global_apply_snapshot(
            ctx,
            &name,
            &json!(prepared.configured_plugin_ids),
            Some(&json!(resolved_set)),
            Some(state),
        )
        .map_err(error)?;
        removed = prepared.remove_stale(ctx, &removal(false, Some(&snapshot.id)))?;
        // `warnSkippedRemovals`: what the summary lists as skipped is not warned about.
        let skips = merge_safe_removal_skips(&[&removed.skipped, &keeps]);
        let listed: HashSet<&str> = skips.iter().map(|s| s.message.as_str()).collect();
        warnings.extend(
            removed
                .warnings
                .iter()
                .filter(|w| !listed.contains(w.as_str()))
                .cloned(),
        );
        removal_notice = format_removal_backup_notice(&removed, &home);
        for result in &prepared.generated {
            let mut files: Vec<String> = result
                .files
                .iter()
                .map(|f| text(f, "path").to_owned())
                .collect();
            files.extend(recorded_host_plugin_view_paths(ctx, &home, &files));
            let mut seen = HashSet::new();
            files.retain(|file| seen.insert(file.clone()));
            if !files.is_empty() {
                record_global_apply_snapshot_install(
                    ctx,
                    &snapshot.id,
                    &result.platform_id,
                    &json!(files),
                )
                .map_err(error)?;
            }
        }
        snapshot_id = Some(snapshot.id);
    }
    reconcile_marketplace_plugin_trees(
        ctx,
        &home,
        &TreeReconcileOptions {
            apply_id: snapshot_id.clone(),
            snapshot_id: snapshot_id.clone(),
        },
    )
    .map_err(|e| error(e.to_string()))?;
    if let Some(name) = &prepared.default_environment_name {
        write_home_active_environment(ctx, name)?;
    }
    let mut run = prepared.result(materialized);
    run.snapshot_id = snapshot_id;
    run.removal = Some(removal_fields(removed, &keeps));
    run.removal_notice = removal_notice;
    Ok(run)
}

/// `hostPluginFilesCreatedForApply` (`src/services/host-plugin-install-files.ts`): the files of
/// host plugin folders that are on disk only because HarnessTap wrote them for this apply.
fn host_plugin_files_created_for_apply(ctx: &Ctx, root: &str, emitted: &[String]) -> Vec<String> {
    let mut candidates: Vec<String> = emitted
        .iter()
        .filter(|path| is_host_plugin_cache_file_path(path))
        .cloned()
        .collect();
    candidates.extend(recorded_host_plugin_view_paths(ctx, root, emitted));
    let mut seen = HashSet::new();
    candidates.retain(|path| {
        let full = resolve(&[root, path]);
        seen.insert(path.clone())
            && is_in_host_plugin_view_created_by_harness_tap(ctx, &full)
            && matches!(
                host_plugin_view_written_hash(ctx, &full),
                WrittenHash::Hash(hash) if Some(&hash) == hash_file_or_link(&full).as_ref()
            )
            && !has_harness_tap_materialization(ctx, root, path)
    });
    candidates
}

/// `writeHomeActiveEnvironment`.
fn write_home_active_environment(ctx: &Ctx, name: &str) -> Applied<()> {
    let dir = harnesstap_dir(ctx.env);
    let text = format!(
        "{}\n",
        emit_rs::json::stringify(&json!({ "name": name }), "  ")
    );
    std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(format!("{dir}/active-environment.json"), text))
        .map_err(|e| error(format!("{dir}/active-environment.json: {e}")))
}

fn text<'v>(v: &'v Value, key: &str) -> &'v str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}
