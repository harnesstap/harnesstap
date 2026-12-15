//! The port of `src/services/global-profile-cleanup.ts`: which files a global profile apply
//! leaves behind, and of `removeStaleGlobalProfileFiles` (`profile-apply.ts`), which takes them
//! away: each only while its bytes match what HarnessTap wrote, backed up first.
//! `collectOrphanSkillFilesOnDisk` has no caller in the original outside its tests and is not
//! ported.

use crate::host_config_strip::{RewriteOptions, rewrite_stale_mergeable_host_configs};
use crate::js::JsResult;
use crate::materialize::{is_cursor_host_managed_skills_path, remove_global_materialized_files};
use fs_layer_rs::claude_marketplace_registration::{
    HARNESSTAP_CLAUDE_MARKETPLACES_ROOT, harness_tap_claude_marketplace_manifest_path,
};
use fs_layer_rs::host_plugin_views::{
    forget_host_plugin_view, is_host_plugin_cache_file_path, recorded_host_plugin_view_paths,
};
use fs_layer_rs::marketplace_plugin_trees::{
    PruneManifestOptions, prune_kept_marketplace_manifest,
};
use fs_layer_rs::merged_host_config::is_mergeable_host_config_path;
use fs_layer_rs::safe_removal::{
    SafeFileRemovalOptions, SafeFileRemovalResult, SafeRemovalSkip, SkipReason,
    is_harness_tap_owned_path,
};
use host_plugins_rs::claude_prune::{
    PruneOnDiskOptions, claude_changed_marketplaces, holds_only_leaving_harness_tap_registrations,
    is_claude_plugin_registry_path, plan_stale_claude_registrations,
    prune_stale_claude_registrations_on_disk, user_held_claude_plugins,
    written_harness_tap_marketplaces,
};
use models_rs::Ctx;
use models_rs::global_apply_snapshot::{
    list_global_apply_snapshot_heads, list_global_apply_snapshot_installs,
};
use models_rs::preexisting_path::is_preexisting_path;
use std::collections::HashSet;

/// Paths in insertion order, each once: the original's `Set`.
#[derive(Default)]
struct PathSet {
    paths: Vec<String>,
    seen: HashSet<String>,
}

impl PathSet {
    fn add(&mut self, path: String) {
        if self.seen.insert(path.clone()) {
            self.paths.push(path);
        }
    }

    fn has(&self, path: &str) -> bool {
        self.seen.contains(path)
    }
}

impl FromIterator<String> for PathSet {
    fn from_iter<I: IntoIterator<Item = String>>(paths: I) -> Self {
        let mut set = PathSet::default();
        paths.into_iter().for_each(|p| set.add(p));
        set
    }
}

/// `collectOtherProfilesSnapshotTrackedFiles`: the files the newest snapshot of every other
/// profile lists.
pub fn collect_other_profiles_snapshot_tracked_files(
    ctx: &Ctx,
    incoming_profile_name: &str,
) -> models_rs::Result<Vec<String>> {
    let mut tracked = PathSet::default();
    let mut seen_profiles = HashSet::new();
    for head in list_global_apply_snapshot_heads(ctx)? {
        if head.profile_name == incoming_profile_name || !seen_profiles.insert(head.profile_name) {
            continue;
        }
        for install in list_global_apply_snapshot_installs(ctx, &head.id)? {
            for file in install.files.as_array().into_iter().flatten() {
                if let Some(file) = file.as_str() {
                    tracked.add(file.to_owned());
                }
            }
        }
    }
    Ok(tracked.paths)
}

/// The skill a `skills/<name>/SKILL.md` path belongs to.
fn skill_name_of(path: &str) -> Option<&str> {
    let mut segments = path.rsplit('/');
    let file = segments.next()?;
    let name = segments.next().filter(|n| !n.is_empty())?;
    let dir = segments.next()?;
    (file.eq_ignore_ascii_case("SKILL.md") && dir.eq_ignore_ascii_case("skills")).then_some(name)
}

/// `expandStaleSkillHubMirrors`: the `~/.agents/skills` copy of each skill that goes.
fn expand_stale_skill_hub_mirrors(stale: Vec<String>, desired: &HashSet<String>) -> PathSet {
    let desired_skills: HashSet<&str> = desired.iter().filter_map(|p| skill_name_of(p)).collect();
    let mirrors: Vec<String> = stale
        .iter()
        .filter_map(|p| skill_name_of(p))
        .filter(|name| !desired_skills.contains(name))
        .map(|name| format!(".agents/skills/{name}/SKILL.md"))
        .collect();
    stale.into_iter().chain(mirrors).collect()
}

/// `isDedicatedMcpConfigPath`.
fn is_dedicated_mcp_config_path(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    [
        "mcp.json",
        ".mcp.json",
        "mcp-config.json",
        "mcp_config.json",
    ]
    .iter()
    .any(|n| name.eq_ignore_ascii_case(n))
}

/// `collectGlobalDedicatedMcpConfigPaths`: the MCP-only global configs of these harnesses.
pub fn collect_global_dedicated_mcp_config_paths(platform_ids: &[String]) -> Vec<String> {
    platform_ids
        .iter()
        .filter_map(|id| platforms_rs::get_platform(id))
        .flat_map(|p| [p.global_paths.mcp, p.global_paths.settings])
        .flatten()
        .filter_map(|path| path.strip_prefix("~/"))
        .map(|path| path.strip_suffix('/').unwrap_or(path))
        .filter(|path| is_dedicated_mcp_config_path(path))
        .map(str::to_owned)
        .collect::<PathSet>()
        .paths
}

/// With an MCP config among `leaving`, the other harnesses' MCP configs HarnessTap wrote.
fn add_owned_mcp_configs(
    ctx: &Ctx,
    home_root: &str,
    leaving: &mut PathSet,
    desired: &HashSet<String>,
    harnesses: &[String],
    also: impl Fn(&str) -> bool,
) {
    if home_root.is_empty()
        || !leaving
            .paths
            .iter()
            .any(|p| is_dedicated_mcp_config_path(p))
    {
        return;
    }
    for path in collect_global_dedicated_mcp_config_paths(harnesses) {
        if !desired.contains(&path)
            && !leaving.has(&path)
            && also(&path)
            && is_harness_tap_owned_path(ctx, home_root, &path)
        {
            leaving.add(path);
        }
    }
}

/// `planStaleMergeableHostConfigFiles`: shared configs that lose only HarnessTap's keys.
pub fn plan_stale_mergeable_host_config_files(
    ctx: &Ctx,
    home_root: &str,
    desired_files: &[String],
    previous_tracked_files: &[String],
    harnesses: &[String],
) -> Vec<String> {
    let desired: HashSet<String> = desired_files.iter().cloned().collect();
    let mut files: PathSet = previous_tracked_files
        .iter()
        .filter(|path| {
            !desired.contains(*path)
                && is_mergeable_host_config_path(path)
                && !is_host_plugin_cache_file_path(path)
                && !is_cursor_host_managed_skills_path(path)
        })
        .cloned()
        .collect();
    add_owned_mcp_configs(
        ctx,
        home_root,
        &mut files,
        &desired,
        harnesses,
        is_mergeable_host_config_path,
    );
    files.paths
}

/// `planStaleGlobalProfileFiles`: whole files to remove on a profile switch or re-apply.
pub fn plan_stale_global_profile_files(
    ctx: &Ctx,
    home_root: &str,
    desired_files: &[String],
    previous_tracked_files: &[String],
    harnesses: &[String],
) -> Vec<String> {
    // A host plugin folder still in use keeps every file HarnessTap wrote into it.
    let desired: HashSet<String> = desired_files
        .iter()
        .cloned()
        .chain(recorded_host_plugin_view_paths(
            ctx,
            home_root,
            desired_files,
        ))
        .collect();
    let leaving: Vec<String> = previous_tracked_files
        .iter()
        .filter(|path| !desired.contains(*path))
        .cloned()
        .collect();
    // Of a folder left behind, also the files an older manifest did not list.
    let recorded = recorded_host_plugin_view_paths(ctx, home_root, &leaving);
    let stale: PathSet = leaving
        .into_iter()
        .chain(recorded)
        .filter(|path| {
            !desired.contains(path)
                && (is_host_plugin_cache_file_path(path) || !is_mergeable_host_config_path(path))
                && !is_cursor_host_managed_skills_path(path)
        })
        .collect();
    let mut stale = expand_stale_skill_hub_mirrors(stale.paths, &desired);
    add_owned_mcp_configs(ctx, home_root, &mut stale, &desired, harnesses, |_| true);
    stale.paths
}

/// `hostPluginFolderOf`: `…plugins/cache/<marketplace>/<plugin>/<version>` of a file in one.
fn host_plugin_folder_of(path: &str) -> Option<String> {
    let path = path.replace('\\', "/");
    let segments: Vec<&str> = path.split('/').collect();
    let at = segments.windows(6).position(|w| {
        w[0] == "plugins" && w[1] == "cache" && w[2..5].iter().all(|s| !s.is_empty())
    })?;
    Some(segments[..at + 5].join("/"))
}

fn js_sort(names: &mut [String]) {
    names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
}

/// `listFolderEntries`: every file and link below `folder`; a link is never followed.
fn list_folder_entries(root_path: &str, folder: &str, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(format!("{root_path}/{folder}")) else {
        return;
    };
    let mut names: Vec<String> = entries
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    js_sort(&mut names);
    for name in names {
        let child = format!("{folder}/{name}");
        match std::fs::symlink_metadata(format!("{root_path}/{child}")) {
            Ok(m) if m.is_dir() => list_folder_entries(root_path, &child, out),
            Ok(_) => out.push(child),
            Err(_) => {}
        }
    }
}

/// `keptFilesInLeftHostPluginFolders`: the user's own files in a host plugin folder the apply
/// leaves behind, which the removal did not already report.
pub fn kept_files_in_left_host_plugin_folders(
    root_path: &str,
    desired_files: &[String],
    stale_files: &[String],
    removed: &[String],
    skipped: &[SafeRemovalSkip],
) -> Vec<SafeRemovalSkip> {
    let in_use: HashSet<String> = desired_files
        .iter()
        .filter_map(|p| host_plugin_folder_of(p))
        .collect();
    let mut left = stale_files
        .iter()
        .filter_map(|p| host_plugin_folder_of(p))
        .filter(|folder| !in_use.contains(folder))
        .collect::<PathSet>()
        .paths;
    js_sort(&mut left);
    let reported: HashSet<&str> = removed
        .iter()
        .map(String::as_str)
        .chain(
            skipped
                .iter()
                .filter(|s| s.reason != SkipReason::Missing)
                .map(|s| s.path.as_str()),
        )
        .collect();
    let mut entries = Vec::new();
    for folder in &left {
        list_folder_entries(root_path, folder, &mut entries);
    }
    entries
        .into_iter()
        .filter(|path| !reported.contains(path.as_str()))
        .map(|path| SafeRemovalSkip {
            message: format!("Skipped removing {path} (not managed by HarnessTap)."),
            path,
            reason: SkipReason::Unmanaged,
            blocked_by: None,
            // HarnessTap never wrote it, so `--force-remove` would not remove it either.
            forceable: Some(false),
        })
        .collect()
}

/// `removeStaleGlobalProfileFiles`: take away what the previous profiles left and this apply does
/// not write. Plugins the user installed with Claude Code keep their folder, their marketplace and
/// their `enabledPlugins` entry.
///
/// A real run goes through a dry one first, so whatever this port holds on (`Held:`) is found
/// before anything is removed.
pub fn remove_stale_global_profile_files(
    ctx: &Ctx,
    home_root: &str,
    desired_files: &[String],
    previous_tracked_files: &[String],
    harnesses: &[String],
    options: &SafeFileRemovalOptions,
) -> JsResult<SafeFileRemovalResult> {
    if !options.dry_run {
        let dry = SafeFileRemovalOptions {
            dry_run: true,
            ..options.clone()
        };
        remove_stale(
            ctx,
            home_root,
            desired_files,
            previous_tracked_files,
            harnesses,
            &dry,
        )?;
    }
    remove_stale(
        ctx,
        home_root,
        desired_files,
        previous_tracked_files,
        harnesses,
        options,
    )
}

fn remove_stale(
    ctx: &Ctx,
    home_root: &str,
    desired_files: &[String],
    previous_tracked_files: &[String],
    harnesses: &[String],
    options: &SafeFileRemovalOptions,
) -> JsResult<SafeFileRemovalResult> {
    // Read before the removal deletes the plugin folder records and the marketplace folders.
    let stale_records = plan_stale_claude_registrations(ctx, home_root, desired_files)?;
    let changed_marketplaces = claude_changed_marketplaces(ctx, home_root)?;
    let user_held = user_held_claude_plugins(ctx, home_root)?;
    let planned = plan_stale_global_profile_files(
        ctx,
        home_root,
        desired_files,
        previous_tracked_files,
        harnesses,
    );
    let leaving_marketplaces = written_harness_tap_marketplaces(&planned);
    let mut held_folders = PathSet::default();
    let mut stale_files = Vec::new();
    for path in planned {
        if let Some(held) = user_held.folder_of(&path) {
            held_folders.add(held.folder.clone());
            continue;
        }
        // A registry that HarnessTap merged into, that changed since, or that holds anyone
        // else's entries loses only HarnessTap's keys (below), never the whole file.
        if is_claude_plugin_registry_path(&path)
            && (is_preexisting_path(ctx, home_root, &path)
                || !is_harness_tap_owned_path(ctx, home_root, &path)
                || !holds_only_leaving_harness_tap_registrations(
                    ctx,
                    home_root,
                    &path,
                    &stale_records,
                )?)
        {
            continue;
        }
        stale_files.push(path);
    }
    let merge_files = plan_stale_mergeable_host_config_files(
        ctx,
        home_root,
        desired_files,
        previous_tracked_files,
        harnesses,
    );
    let mut removed = remove_global_materialized_files(ctx, home_root, &stale_files, options)?;
    let snapshot_id = options.snapshot_id.as_deref();
    let rewritten = rewrite_stale_mergeable_host_configs(
        ctx,
        home_root,
        &merge_files,
        &RewriteOptions {
            apply_id: &removed.apply_id,
            snapshot_id,
            dry_run: options.dry_run,
            keep_plugin_refs: &user_held.refs,
        },
    )?;
    let mut held_sorted = held_folders.paths.clone();
    js_sort(&mut held_sorted);
    let mut held_warnings = Vec::new();
    for folder in &held_sorted {
        let Some(held) = user_held
            .folders
            .iter()
            .find(|f| f.folder == *folder && f.created)
        else {
            continue;
        };
        // Said once: from here on the folder is the user's like any other.
        if !options.dry_run && folder.starts_with(".claude/plugins/cache/") {
            forget_host_plugin_view(ctx, &format!("{home_root}/{folder}"));
        }
        let plugin_ref = &held.plugin_ref;
        held_warnings.push(format!(
            "Kept {folder}: you installed {plugin_ref} with Claude Code and it uses this folder. Run `claude plugin uninstall {plugin_ref}` if you no longer need it."
        ));
    }
    // A marketplace folder kept for the user still lists the plugins just removed.
    let mut updated: PathSet = rewritten.rewritten.into_iter().collect();
    let mut pruned_manifests = Vec::new();
    for folder in &held_folders.paths {
        let marketplace = folder
            .strip_prefix(HARNESSTAP_CLAUDE_MARKETPLACES_ROOT)
            .and_then(|rest| rest.strip_prefix('/'))
            .filter(|name| !name.is_empty() && !name.contains('/'));
        let Some(marketplace) = marketplace else {
            continue;
        };
        if prune_kept_marketplace_manifest(
            ctx,
            home_root,
            marketplace,
            &PruneManifestOptions {
                apply_id: removed.apply_id.clone(),
                snapshot_id: options.snapshot_id.clone(),
                dry_run: options.dry_run,
            },
        )? {
            pruned_manifests.push(harness_tap_claude_marketplace_manifest_path(marketplace));
        }
    }
    let pruned_claude = prune_stale_claude_registrations_on_disk(
        ctx,
        home_root,
        &stale_records,
        desired_files,
        &PruneOnDiskOptions {
            apply_id: &removed.apply_id,
            snapshot_id,
            dry_run: options.dry_run,
            changed_marketplaces: &changed_marketplaces,
            leaving_marketplaces: &leaving_marketplaces,
        },
    )?;
    let kept = kept_files_in_left_host_plugin_folders(
        home_root,
        desired_files,
        &stale_files,
        &removed.removed,
        &removed.skipped,
    );
    pruned_claude
        .rewritten
        .into_iter()
        .chain(pruned_manifests)
        .for_each(|path| updated.add(path));
    removed
        .warnings
        .extend(kept.iter().map(|skip| skip.message.clone()));
    removed.warnings.extend(
        updated
            .paths
            .iter()
            .map(|path| format!("Updated {path} (removed HarnessTap-managed keys).")),
    );
    removed.warnings.extend(pruned_claude.warnings);
    removed.warnings.extend(held_warnings);
    removed.removed.extend(rewritten.removed);
    removed.skipped.extend(kept);
    Ok(removed)
}
