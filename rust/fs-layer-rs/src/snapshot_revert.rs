//! The port of `src/services/snapshot-revert.ts`: put a snapshot back.
//!
//! What keeps user data safe, as in the original:
//! - a file is written only where nothing is (`write`), where HarnessTap
//!   wrote what is there now (`owned`), and every overwrite is backed up
//!   first (`backup_and_rewrite_file`); a file that changed since, one
//!   HarnessTap never wrote, or a folder (or a file in the way of the path)
//!   is skipped with a warning;
//! - a link is made only where nothing is: whatever is at the path stays;
//! - nothing is written or removed outside the root once links are followed (ADR-024);
//! - a path the snapshot did not have goes through the safe file removal
//!   (only owned, unmodified files, each backed up; folders only when empty);
//! - a changed Claude `settings.json` gets the snapshot's plugin and
//!   marketplace keys it lacks, key by key, never a key it has changed;
//! - a plugin is restored whole or not at all (`revert_plugin_registry`).

use crate::capture::{
    RestoreFile, SnapshotLink, flatten_live_restore_files, snapshot_absent_paths, snapshot_links,
    text_restore_file,
};
use crate::claude_enabled_keys::{is_claude_settings_path, restore_forgotten_enabled_keys};
use crate::claude_marketplace_registration::{
    HARNESSTAP_CLAUDE_MARKETPLACES_ROOT, harness_tap_claude_marketplace_manifest_path,
};
use crate::claude_marketplaces::restore_forgotten_settings_marketplaces;
use crate::hash::hash_generated_content;
use crate::marketplace_plugin_trees::{TreeReconcileOptions, reconcile_marketplace_plugin_trees};
use crate::removed_ownership::{restore_removed_host_plugin_views, restore_removed_ownership};
use crate::restore_blocker::{
    RestoreKind, file_leaves_root, folder_leaves_root, leaves_root_message,
    restore_blocked_group_message, restore_blocked_message, restore_blocker, tree_leaves_root,
    write_leaves_root,
};
use crate::revert_plugin_registry::{
    held_back_by_registry, registers_no_plugin, with_snapshot_settings_keys, without_enabled_keys,
    without_installed_records,
};
use crate::safe_removal::{
    Ownership, RemovalMode, SafeFileRemovalOptions, SafeRemovalSkip, SkipReason,
    backup_and_rewrite_file, classify_managed_path_ownership, execute_safe_file_removals,
    hash_file_or_link, hash_on_disk_file, is_shared_merged_config_path, normalize_relative,
    restore_safe_removal_backup,
};
use crate::{dirname, node_error, resolve};
use models_rs::Ctx;
use models_rs::apply_removal_backup::list_apply_removal_backups;
use models_rs::global_apply_snapshot::{get_global_apply_snapshot, list_global_apply_snapshots};
use models_rs::project::get_project;
use models_rs::resource_materialization::clear_managed_entries_at;
use models_rs::snapshot::find_snapshot_by_id;
use serde_json::Value;
use std::fs;
use std::os::unix::fs::symlink;

type Result<T> = std::result::Result<T, String>;

const PREFIX_MIN: usize = 8;

/// `RevertKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevertKind {
    Project,
    Global,
}

impl RevertKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RevertKind::Project => "project",
            RevertKind::Global => "global",
        }
    }
}

/// `RevertPlan`.
#[derive(Debug, Clone)]
pub struct RevertPlan {
    pub kind: RevertKind,
    pub id: String,
    pub root_path: String,
    pub label: String,
    pub created_at: String,
    pub restore_files: Vec<RestoreFile>,
    /// Links to put back as links.
    pub restore_links: Vec<SnapshotLink>,
    pub absent_paths: Vec<String>,
    pub has_captured_state: bool,
}

/// `RevertResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct RevertResult {
    pub restored: Vec<String>,
    pub removed: Vec<String>,
    pub skipped: Vec<SafeRemovalSkip>,
    pub warnings: Vec<String>,
}

/// The options of [`execute_revert`].
#[derive(Debug, Clone, Default)]
pub struct RevertOptions {
    pub dry_run: bool,
    pub force_remove: bool,
    pub apply_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Decision {
    Write,
    SkipUnmanaged,
    SkipModified,
    SkipBlocked,
    SkipOutside,
    Unchanged,
}

impl Decision {
    fn is_skip(self) -> bool {
        matches!(
            self,
            Decision::SkipUnmanaged
                | Decision::SkipModified
                | Decision::SkipBlocked
                | Decision::SkipOutside
        )
    }
}

/// `resolveHomeRoot`: `HOME`, else `USERPROFILE`, else the OS home folder.
fn resolve_home_root(ctx: &Ctx) -> String {
    ctx.env
        .var("HOME")
        .or_else(|| ctx.env.var("USERPROFILE"))
        .or_else(|| std::env::home_dir().map(|p| p.to_string_lossy().into_owned()))
        .unwrap_or_default()
}

/// `parseStoredState`: an object with a `platform_files` object.
fn parse_stored_state(raw: Option<&Value>) -> Option<&Value> {
    let raw = raw.filter(|r| r.is_object())?;
    match raw.get("platform_files") {
        Some(Value::Object(_) | Value::Array(_)) => Some(raw),
        _ => None,
    }
}

/// `Object.keys(value).length`, `None` for `null` and `undefined` (a TypeError).
fn key_count(value: Option<&Value>) -> Option<usize> {
    match value? {
        Value::Null => None,
        Value::Object(m) => Some(m.len()),
        Value::Array(a) => Some(a.len()),
        Value::String(s) => Some(s.encode_utf16().count()),
        _ => Some(0),
    }
}

/// `(value?.length ?? 0) > 0`.
fn has_length(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Object(m)) => match m.get("length") {
            Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n > 0.0),
            Some(Value::Bool(b)) => *b,
            _ => false,
        },
        _ => false,
    }
}

/// `capturedStateUseful`. A state that gets here is an object (the plan's
/// `flatten_live_restore_files` throws for any other, as the original does);
/// a project state whose `platform_files` is `null` errs as the original throws.
fn captured_state_useful(state: Option<&Value>) -> Result<bool> {
    let Some(state) = state else {
        return Ok(false);
    };
    let platform = key_count(state.get("platform_files"))
        .ok_or("Cannot convert undefined or null to object")?;
    let count = |key: &str| key_count(state.get(key)).unwrap_or(0) > 0;
    Ok(platform > 0
        || count("disk_files")
        || count("disk_files_base64")
        || has_length(state.get("absent_paths"))
        || count("harness_files")
        || count("disk_links")
        || has_length(state.get("trashed_files")))
}

/// What `resolveRevertPlan` returns: a plan, or the error to show.
#[derive(Debug, Clone)]
pub enum ResolvedRevert {
    Plan(Box<RevertPlan>),
    Error(String),
}

/// `resolveRevertPlan`: a project snapshot by id or unique prefix, else a
/// global apply snapshot by id or unique prefix.
pub fn resolve_revert_plan(ctx: &Ctx, snapshot_id: &str) -> Result<ResolvedRevert> {
    let trimmed = models_rs::js_trim(snapshot_id);
    if trimmed.is_empty() {
        return Ok(ResolvedRevert::Error("Error: Pass a snapshot id.".into()));
    }
    if let Some(snap) = find_snapshot_by_id(ctx, trimmed, PREFIX_MIN)? {
        let Some(project) = get_project(ctx, &snap.project_id)? else {
            return Ok(ResolvedRevert::Error(
                "Error: Snapshot project not found.".into(),
            ));
        };
        let restore_files = flatten_live_restore_files(ctx, &snap.state, None)?;
        let has_captured_state = captured_state_useful(Some(&snap.state))?;
        return Ok(ResolvedRevert::Plan(Box::new(RevertPlan {
            kind: RevertKind::Project,
            id: snap.id.clone(),
            root_path: project.local_path.clone(),
            label: snap.label.clone(),
            created_at: snap.created_at.clone(),
            restore_files,
            restore_links: snapshot_links(&snap.state),
            absent_paths: snapshot_absent_paths(&snap.state),
            has_captured_state,
        })));
    }
    let global = match get_global_apply_snapshot(ctx, trimmed)? {
        Some(g) => Some(g),
        None if trimmed.encode_utf16().count() >= PREFIX_MIN => {
            let mut matches: Vec<_> = list_global_apply_snapshots(ctx)?
                .into_iter()
                .filter(|row| row.id.starts_with(trimmed))
                .collect();
            if matches.len() == 1 {
                matches.pop()
            } else {
                None
            }
        }
        None => None,
    };
    let Some(global) = global else {
        return Ok(ResolvedRevert::Error(format!(
            "Error: No snapshot named \"{trimmed}\"."
        )));
    };
    let state = parse_stored_state(global.state.as_ref());
    let restore_files = match state {
        Some(state) => flatten_live_restore_files(ctx, state, Some(&global.id))?,
        None => Vec::new(),
    };
    Ok(ResolvedRevert::Plan(Box::new(RevertPlan {
        kind: RevertKind::Global,
        id: global.id.clone(),
        root_path: resolve_home_root(ctx),
        label: global.profile_name.clone(),
        created_at: global.created_at.clone(),
        restore_files,
        restore_links: state.map(snapshot_links).unwrap_or_default(),
        absent_paths: state.map(snapshot_absent_paths).unwrap_or_default(),
        has_captured_state: captured_state_useful(state)?,
    })))
}

/// `readLive`.
fn read_live(root_path: &str, path: &str) -> Option<String> {
    crate::read_text(&resolve(&[root_path, path]))
}

/// `readFileSync(path)`, with Node's error text.
fn read_file(path: &str) -> Result<Vec<u8>> {
    fs::read(path).map_err(|e| {
        let syscall = if e.raw_os_error() == Some(21) {
            "read"
        } else {
            "open"
        };
        node_error(&e, syscall, path)
    })
}

/// `shouldRestorePath`.
fn should_restore_path(ctx: &Ctx, root_path: &str, file: &RestoreFile) -> Result<Decision> {
    let full_path = resolve(&[root_path, &file.path]);
    if restore_blocker(root_path, &file.path).is_some() {
        return Ok(Decision::SkipBlocked);
    }
    if file_leaves_root(root_path, &file.path) {
        return Ok(Decision::SkipOutside);
    }
    if fs::metadata(&full_path).is_err() {
        return Ok(Decision::Write);
    }
    let wanted = file.bytes(ctx)?;
    if read_file(&full_path)? == wanted {
        return Ok(Decision::Unchanged);
    }
    match classify_managed_path_ownership(ctx, root_path, &file.path) {
        Ownership::Unowned => return Ok(Decision::SkipUnmanaged),
        Ownership::Owned => return Ok(Decision::Write),
        Ownership::Modified => {}
    }
    let wanted_text = String::from_utf8_lossy(&wanted);
    if hash_on_disk_file(&full_path) == Some(hash_generated_content(&wanted_text)) {
        return Ok(Decision::Unchanged);
    }
    Ok(Decision::SkipModified)
}

enum LinkOutcome {
    Present,
    Make,
    Skip(SafeRemovalSkip),
}

fn link_outcome(root_path: &str, link: &SnapshotLink) -> LinkOutcome {
    let full_path = resolve(&[root_path, &link.path]);
    if let Some(blocker) = restore_blocker(root_path, &link.path) {
        return LinkOutcome::Skip(SafeRemovalSkip {
            path: link.path.clone(),
            reason: SkipReason::Unmanaged,
            message: restore_blocked_message(&link.path, &blocker, RestoreKind::Link),
            blocked_by: Some(blocker),
            forceable: None,
        });
    }
    if folder_leaves_root(root_path, &link.path) {
        return LinkOutcome::Skip(outside_skip("restoring the link", &link.path));
    }
    // `undefined` when nothing is there, `null` for anything but a link.
    let current: Option<Option<String>> = match fs::symlink_metadata(&full_path) {
        Err(_) => None,
        Ok(m) if m.file_type().is_symlink() => match fs::read_link(&full_path) {
            Ok(t) => Some(Some(t.to_string_lossy().into_owned())),
            Err(_) => None,
        },
        Ok(_) => Some(None),
    };
    match current {
        Some(Some(target)) if target == link.target => LinkOutcome::Present,
        None => LinkOutcome::Make,
        // Something else is there now: it is never removed to put the link back.
        _ => LinkOutcome::Skip(SafeRemovalSkip {
            path: link.path.clone(),
            reason: SkipReason::Modified,
            blocked_by: None,
            message: format!(
                "Skipped restoring the link {} (something else is at that path now).",
                link.path
            ),
            forceable: None,
        }),
    }
}

fn outside_skip(verb: &str, path: &str) -> SafeRemovalSkip {
    SafeRemovalSkip {
        path: path.to_owned(),
        reason: SkipReason::Unmanaged,
        blocked_by: None,
        message: leaves_root_message(verb, path),
        forceable: None,
    }
}

/// The marketplace trees of a project.
fn project_trees_leave_root(plan: &RevertPlan) -> bool {
    plan.kind == RevertKind::Project
        && tree_leaves_root(&plan.root_path, HARNESSTAP_CLAUDE_MARKETPLACES_ROOT)
}

/// Whether writing a file, or with `link` a link, lands outside the root once the links this
/// revert makes are there.
fn restore_leaves_root(plan: &RevertPlan, path: &str, link: bool) -> bool {
    let root = plan.root_path.as_str();
    write_leaves_root(root, path, !link, &|at| {
        plan.restore_links
            .iter()
            .find(|l| resolve(&[root, &l.path]) == resolve(&[root, at]))
            .filter(|l| matches!(link_outcome(root, l), LinkOutcome::Make))
            .map(|l| l.target.clone())
    })
}

/// [`restore_leaves_root`] for a path to remove, read as the removal reads it.
fn removal_leaves_root(plan: &RevertPlan, path: &str) -> bool {
    restore_leaves_root(plan, &normalize_relative(path), true)
}

/// Whether a path of this plan is outside the root once links are followed (ADR-024).
pub fn revert_leaves_root(plan: &RevertPlan) -> bool {
    plan.restore_files
        .iter()
        .any(|f| restore_leaves_root(plan, &f.path, false))
        || plan
            .restore_links
            .iter()
            .any(|l| restore_leaves_root(plan, &l.path, true))
        || plan
            .absent_paths
            .iter()
            .any(|p| removal_leaves_root(plan, p))
        || project_trees_leave_root(plan)
}

/// `skippedWarnings`: one warning per skip, except that the paths held up by
/// the same file or folder share one.
fn skipped_warnings(skipped: &[SafeRemovalSkip]) -> Vec<String> {
    let mut by_blocker: Vec<(String, Vec<&SafeRemovalSkip>)> = Vec::new();
    let mut warnings = Vec::new();
    for entry in skipped {
        if entry.reason == SkipReason::Missing {
            continue;
        }
        let Some(blocker) = &entry.blocked_by else {
            warnings.push(entry.message.clone());
            continue;
        };
        match by_blocker.iter_mut().find(|(b, _)| b == blocker) {
            Some((_, list)) => list.push(entry),
            None => by_blocker.push((blocker.clone(), vec![entry])),
        }
    }
    for (blocker, entries) in by_blocker {
        if entries.len() == 1 {
            warnings.push(entries[0].message.clone());
            continue;
        }
        let paths: Vec<String> = entries.iter().map(|e| e.path.clone()).collect();
        warnings.push(restore_blocked_group_message(&blocker, &paths));
    }
    warnings
}

fn unique(list: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in list {
        if !out.contains(item) {
            out.push(item.clone());
        }
    }
    out
}

/// The files a revert reads as JSON: the plugin registries, the settings whose
/// `enabledPlugins` and marketplaces it merges and records, and the marketplace manifests the
/// tree reconcile reads.
fn read_as_json(path: &str) -> bool {
    path.ends_with("/settings.json")
        || path.ends_with("/plugins/installed_plugins.json")
        || path.ends_with("/plugins/known_marketplaces.json")
        || path.ends_with("/.claude-plugin/marketplace.json")
}

/// Holds when a file the revert reads, as the snapshot has it, as it is on disk or as a backup
/// would put it back, is one `serde_json` refuses and `JSON.parse` reads: the revert would read
/// it as absent and write or record otherwise than the original. Runs before any write.
fn hold_on_only_json_parse_reads(
    ctx: &Ctx,
    plan: &RevertPlan,
    root: &str,
    dry_run: bool,
) -> Result<()> {
    let held = |path: &str| format!("Held: revert would read {path}, which only JSON.parse reads");
    let odd = |text: Option<String>| text.is_some_and(|t| js_json_rs::only_json_parse_reads(&t));
    for file in plan.restore_files.iter().filter(|f| read_as_json(&f.path)) {
        if odd(Some(file.content(ctx)?)) || odd(read_live(root, &file.path)) {
            return Err(held(&file.path));
        }
    }
    // The manifests of the marketplace folders on disk, which the tree reconcile reads.
    for marketplace in crate::read_dir_names(&resolve(&[root, HARNESSTAP_CLAUDE_MARKETPLACES_ROOT]))
        .unwrap_or_default()
    {
        let path = harness_tap_claude_marketplace_manifest_path(&marketplace);
        if odd(read_live(root, &path)) {
            return Err(held(&path));
        }
    }
    // What `restore_safe_removal_backup` would put back, on a run that writes.
    if !dry_run && !plan.has_captured_state && plan.kind == RevertKind::Global {
        for backup in list_apply_removal_backups(ctx, None, Some(&plan.id))? {
            let path = &backup.relative_path;
            if (read_as_json(path) || is_claude_settings_path(path))
                && odd(backup
                    .content(ctx)
                    .ok()
                    .map(|b| String::from_utf8_lossy(&b).into_owned()))
            {
                return Err(held(path));
            }
        }
    }
    Ok(())
}

/// `executeRevert`.
pub fn execute_revert(
    ctx: &Ctx,
    plan: &RevertPlan,
    options: &RevertOptions,
) -> Result<RevertResult> {
    let mut restored: Vec<String> = Vec::new();
    let mut skipped: Vec<SafeRemovalSkip> = Vec::new();
    let apply_id = options.apply_id.clone().unwrap_or_else(|| plan.id.clone());
    let root = plan.root_path.as_str();
    hold_on_only_json_parse_reads(ctx, plan, root, options.dry_run)?;

    if !plan.has_captured_state && plan.kind == RevertKind::Global && !options.dry_run {
        let mut on_skip = |skip: SafeRemovalSkip| skipped.push(skip);
        let back = restore_safe_removal_backup(ctx, None, Some(&plan.id), root, &mut on_skip)?;
        restored.extend(back);
    }

    let plan_files = &plan.restore_files;
    let mut decisions = Vec::with_capacity(plan_files.len());
    for file in plan_files {
        decisions.push(match should_restore_path(ctx, root, file)? {
            d if d.is_skip() => d,
            _ if restore_leaves_root(plan, &file.path, false) => Decision::SkipOutside,
            d => d,
        });
    }
    let mut kept: Vec<String> = Vec::new();
    for (file, decision) in plan_files.iter().zip(&decisions) {
        if decision.is_skip() && !kept.contains(&file.path) {
            kept.push(file.path.clone());
        }
    }
    let link_outcomes: Vec<(&SnapshotLink, LinkOutcome)> = plan
        .restore_links
        .iter()
        .map(|link| {
            let outcome = match link_outcome(root, link) {
                LinkOutcome::Make if restore_leaves_root(plan, &link.path, true) => {
                    LinkOutcome::Skip(outside_skip("restoring the link", &link.path))
                }
                outcome => outcome,
            };
            (link, outcome)
        })
        .collect();
    for (link, outcome) in &link_outcomes {
        if matches!(outcome, LinkOutcome::Skip(_)) && !kept.contains(&link.path) {
            kept.push(link.path.clone());
        }
    }
    let mut contents = Vec::with_capacity(plan_files.len());
    for file in plan_files {
        contents.push((file.path.clone(), file.content(ctx)?));
    }
    let held_back = held_back_by_registry(&contents, &kept);
    if let Some(held) = &held_back {
        skipped.extend(held.skips.iter().cloned());
    }
    let is_held_back = |path: &str| {
        held_back
            .as_ref()
            .is_some_and(|h| h.prefixes.iter().any(|p| path.starts_with(p.as_str())))
    };
    let enabled_keys = held_back
        .as_ref()
        .map(|h| h.enabled_keys.as_slice())
        .unwrap_or(&[]);
    let record_keys = held_back
        .as_ref()
        .map(|h| h.record_keys.as_slice())
        .unwrap_or(&[]);

    let mut to_write: Vec<RestoreFile> = Vec::new();
    for (planned, &decision) in plan_files.iter().zip(&decisions) {
        // A file that cannot be put back says why; the others of a held back plugin say nothing.
        let says_why = !record_keys.is_empty() && decision.is_skip();
        if is_held_back(&planned.path) && !says_why {
            continue;
        }
        let mut file = planned.clone();
        if !enabled_keys.is_empty() && planned.path.ends_with("/settings.json") {
            let text = without_enabled_keys(
                &planned.content(ctx)?,
                enabled_keys,
                read_live(root, &planned.path).as_deref(),
            );
            file = text_restore_file(&planned.path, text, planned.mode);
        } else if !record_keys.is_empty()
            && planned.path.ends_with("/plugins/installed_plugins.json")
        {
            let live = read_live(root, &planned.path);
            let text =
                without_installed_records(&planned.content(ctx)?, record_keys, live.as_deref());
            // Nothing left to register and no registry there: do not create an empty one.
            if live.is_none() && registers_no_plugin(&text) {
                continue;
            }
            file = text_restore_file(&planned.path, text, planned.mode);
        }
        match decision {
            Decision::Write => {
                restored.push(file.path.clone());
                to_write.push(file);
            }
            Decision::Unchanged => restored.push(file.path.clone()),
            Decision::SkipModified => {
                // settings.json changed since HarnessTap wrote it: add the
                // plugin and marketplace keys the switch removed, key by key,
                // and leave the rest of the file as it is.
                let live = if is_claude_settings_path(&file.path) {
                    read_live(root, &file.path)
                } else {
                    None
                };
                let merged = match &live {
                    Some(live) => with_snapshot_settings_keys(&file.content(ctx)?, live),
                    None => None,
                };
                if let Some(merged) = merged {
                    if Some(&merged) != live.as_ref() {
                        to_write.push(text_restore_file(&file.path, merged, None));
                    }
                    restored.push(file.path.clone());
                    continue;
                }
                skipped.push(SafeRemovalSkip {
                    path: file.path.clone(),
                    reason: SkipReason::Modified,
                    blocked_by: None,
                    message: format!(
                        "Skipped restoring {} (modified since HarnessTap wrote it).",
                        file.path
                    ),
                    forceable: None,
                });
            }
            Decision::SkipBlocked => {
                let blocker =
                    restore_blocker(root, &file.path).unwrap_or_else(|| file.path.clone());
                skipped.push(SafeRemovalSkip {
                    path: file.path.clone(),
                    reason: SkipReason::Unmanaged,
                    message: restore_blocked_message(&file.path, &blocker, RestoreKind::File),
                    blocked_by: Some(blocker),
                    forceable: None,
                });
            }
            Decision::SkipOutside => skipped.push(outside_skip("restoring", &file.path)),
            Decision::SkipUnmanaged => skipped.push(SafeRemovalSkip {
                path: file.path.clone(),
                reason: SkipReason::Unmanaged,
                blocked_by: None,
                message: format!(
                    "Skipped restoring {} (not managed by HarnessTap).",
                    file.path
                ),
                forceable: None,
            }),
        }
    }

    let mut links_to_make: Vec<&SnapshotLink> = Vec::new();
    for (link, outcome) in link_outcomes {
        let skip = matches!(outcome, LinkOutcome::Skip(_));
        if is_held_back(&link.path) && !skip {
            continue;
        }
        match outcome {
            LinkOutcome::Skip(s) => {
                skipped.push(s);
                continue;
            }
            LinkOutcome::Make => links_to_make.push(link),
            LinkOutcome::Present => {}
        }
        restored.push(link.path.clone());
    }

    // Removals held for something there, or for a link this revert makes: told before any write, so
    // that a dry run says the same.
    let held_removals: Vec<&String> = plan
        .absent_paths
        .iter()
        .filter(|path| {
            let at = normalize_relative(path);
            removal_leaves_root(plan, path)
                && (fs::symlink_metadata(resolve(&[root, &at])).is_ok()
                    || !folder_leaves_root(root, &at))
        })
        .collect();

    if !options.dry_run {
        // Checked again before each write: the ones before it may have made a link.
        for link in links_to_make {
            if folder_leaves_root(root, &link.path) {
                restored.retain(|p| *p != link.path);
                skipped.push(outside_skip("restoring the link", &link.path));
                continue;
            }
            let full_path = resolve(&[root, &link.path]);
            let parent = dirname(&full_path);
            fs::create_dir_all(&parent).map_err(|e| node_error(&e, "mkdir", &parent))?;
            symlink(&link.target, &full_path).map_err(|e| {
                let text = node_error(&e, "symlink", &link.target);
                format!("{text} -> '{full_path}'")
            })?;
        }
        for file in &to_write {
            if file_leaves_root(root, &file.path) {
                restored.retain(|p| *p != file.path);
                skipped.push(outside_skip("restoring", &file.path));
                continue;
            }
            let bytes = file.bytes(ctx)?;
            backup_and_rewrite_file(
                ctx,
                root,
                &file.path,
                Some(&bytes),
                &apply_id,
                Some(&plan.id),
                file.mode,
            )?;
        }
    }

    let (outside, absent): (Vec<String>, Vec<String>) = plan
        .absent_paths
        .iter()
        .cloned()
        .partition(|path| removal_leaves_root(plan, path));
    for path in &outside {
        if held_removals.contains(&path) {
            skipped.push(outside_skip("removing", path));
        }
    }
    let trees_leave = project_trees_leave_root(plan);
    if trees_leave {
        skipped.push(outside_skip("syncing", HARNESSTAP_CLAUDE_MARKETPLACES_ROOT));
    }

    let removal = execute_safe_file_removals(
        ctx,
        root,
        &absent,
        &SafeFileRemovalOptions {
            apply_id: Some(apply_id.clone()),
            snapshot_id: Some(plan.id.clone()),
            force_remove: options.force_remove,
            dry_run: options.dry_run,
            mode: RemovalMode::Owned,
        },
    )?;

    if !options.dry_run {
        let merged: &dyn Fn(&str) -> bool = &is_shared_merged_config_path;
        restore_removed_ownership(
            ctx,
            &plan.id,
            root,
            &restored,
            &hash_file_or_link,
            Some(merged),
        );
        restore_removed_host_plugin_views(ctx, &plan.id, root, &restored, &hash_file_or_link);
        // A restored file holds what it held before: forget the entries HarnessTap
        // recorded adding there, so none of them is removed later as its own.
        clear_managed_entries_at(ctx, root, &restored).map_err(|e| e.to_string())?;
        for path in unique(&restored) {
            if !is_claude_settings_path(&path) {
                continue;
            }
            let full = resolve(&[root, &path]);
            restore_forgotten_enabled_keys(ctx, &full, &plan.id);
            restore_forgotten_settings_marketplaces(ctx, &full, &plan.id);
        }
        if !trees_leave {
            reconcile_marketplace_plugin_trees(
                ctx,
                root,
                &TreeReconcileOptions {
                    apply_id: Some(apply_id.clone()),
                    snapshot_id: Some(plan.id.clone()),
                },
            )?;
        }
    }

    let mut warnings = skipped_warnings(&skipped);
    warnings.extend(removal.warnings);
    skipped.extend(removal.skipped);
    Ok(RevertResult {
        restored: unique(&restored),
        removed: removal.removed,
        skipped,
        warnings,
    })
}
