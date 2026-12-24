//! The drift core of `detectGlobalProfileStatus` (`loadDriftCore` in
//! `src/services/global-profile-drift.ts`): whether the home still holds what applying the active
//! profile would write, and which files do not. Nothing is written.
//!
//! Held (`Held:`): what [`dry_run_profile`] holds, and JSON nested too deep to compare.
//! `affected_resources` is left out of the changes: the sidecar adds them.

use crate::HELD_PREFIX;
use crate::base::SerializerTarget;
use crate::harness_live_status::{StatusRow, declared_mcp_from_files, harness_live_status};
use crate::managed_paths::resource_key_from_managed_path;
use crate::materialize::{
    ConflictPolicy, file_contents_equivalent_for_drift, is_native_agent_plugin_cache_path,
};
use crate::plugin_folder_drift::{
    claude_changed_marketplace_entries, host_plugin_folder_changes, is_host_plugin_view_path,
};
use crate::profile_apply::{
    CLEARED_GLOBAL_PROFILE_NAME, ProfileApply, ProfileApplyError, ProfileApplyOptions,
    clear_global_profile_apply, dry_run_profile,
};
use crate::shared_emit_paths::{parse_skill_emit_path, skill_consume_dirs};
use fs_layer_rs::claude_marketplace_registration::HARNESSTAP_CLAUDE_MARKETPLACES_ROOT;
use fs_layer_rs::js_bytes::{from_base64, utf8_lossy};
use fs_layer_rs::safe_removal::hash_on_disk_file;
use harness_scope_rs::port::resource_harness_scope;
use models_rs::Ctx;
use models_rs::global_apply_snapshot::get_latest_global_apply_snapshot_for_profile;
use models_rs::resource_materialization::list_materializations_for_root_path;
use plugin_model_rs::apply_merge::merge_plugins_for_apply;
use plugin_model_rs::claude_pins::resolve_home_root;
use plugin_model_rs::profile::{
    active_profile_name, collect_profile_plugin_ids, status_warning_before_dry_run,
};
use plugin_model_rs::resolve_plugin_selector;
use serde_json::{Value, json};
use std::collections::HashMap;

/// `DriftFileChange`, without its `affected_resources`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DriftChange {
    pub path: String,
    /// `type`: `modified` or `deleted`.
    pub kind: &'static str,
    /// `owned_modified` or `unmanaged`: apply keeps the file.
    pub removal_group: Option<&'static str>,
    /// The harness that changed a file HarnessTap wrote.
    pub changed_by: Option<&'static str>,
    pub detail: Option<String>,
}

impl DriftChange {
    pub fn new(path: String, kind: &'static str) -> Self {
        DriftChange {
            path,
            kind,
            ..DriftChange::default()
        }
    }

    /// A file HarnessTap wrote that Claude Code changed since: apply keeps it.
    pub fn by_claude_code(path: String) -> Self {
        DriftChange {
            removal_group: Some("owned_modified"),
            changed_by: Some("claude-code"),
            ..DriftChange::new(path, "modified")
        }
    }

    /// `driftChangeIsKept`.
    pub fn is_kept(&self) -> bool {
        self.removal_group.is_some()
    }

    pub fn to_value(&self) -> Value {
        let mut o = json!({ "path": self.path, "type": self.kind });
        if let Some(group) = self.removal_group {
            o["removal_group"] = json!(group);
        }
        if let Some(by) = self.changed_by {
            o["changed_by"] = json!(by);
        }
        if let Some(detail) = &self.detail {
            o["detail"] = json!(detail);
        }
        o
    }
}

/// The fields `loadDriftCore` gives `buildBaseStatusFields`.
#[derive(Debug, Clone, Default)]
pub struct GlobalDrift {
    pub active_profile: Option<String>,
    pub profile_exists: bool,
    pub applied: bool,
    pub snapshot_id: Option<String>,
    pub snapshot_at: Option<String>,
    pub stack_in_sync: bool,
    pub has_drift: bool,
    pub changes: Vec<DriftChange>,
    pub warning: Option<String>,
    pub expected_apply: Option<ProfileApply>,
    pub plugin_ids: Vec<String>,
}

fn held(message: impl std::fmt::Display) -> ProfileApplyError {
    ProfileApplyError::Held(format!("{HELD_PREFIX}the profile drift {message}"))
}

/// A hold stays one; any other message is what the original throws.
fn thrown(message: String) -> ProfileApplyError {
    if message.starts_with("Held:") {
        return ProfileApplyError::Held(message);
    }
    ProfileApplyError::Thrown {
        name: "Error".to_owned(),
        message,
        hints: Vec::new(),
    }
}

/// `readGlobalFile`.
fn read_global_file(home: &str, path: &str) -> Option<String> {
    std::fs::read(format!("{home}/{path}"))
        .ok()
        .map(|bytes| utf8_lossy(&bytes))
}

fn consume_dirs(platform: &str) -> Vec<String> {
    let mut dirs = skill_consume_dirs(platform, SerializerTarget::Global);
    for dir in skill_consume_dirs(platform, SerializerTarget::Project) {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// `platformsConsumingSkillDir`, with the folders each reads.
fn platforms_consuming(dir: &str) -> Vec<(&'static str, Vec<String>)> {
    platforms_rs::get_platform_ids()
        .into_iter()
        .map(|id| (id, consume_dirs(id)))
        .filter(|(_, dirs)| dirs.iter().any(|d| d == dir))
        .collect()
}

/// `liveSkillCopiesForMissingPath`.
pub fn live_skill_copies(home: &str, path: &str, harnesses: &[String]) -> Vec<String> {
    let Some(parsed) = parse_skill_emit_path(path) else {
        return Vec::new();
    };
    let mut dirs: Vec<String> = Vec::new();
    for (id, read) in platforms_consuming(&parsed.skills_dir) {
        if !harnesses.iter().any(|h| h == id) {
            continue;
        }
        for dir in read {
            if dir != parsed.skills_dir && !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
    }
    dirs.into_iter()
        .map(|dir| format!("{dir}{}/{}", parsed.name, parsed.rest))
        .filter(|candidate| read_global_file(home, candidate).is_some())
        .collect()
}

/// `isTransparentCrossHarnessGap`: another copy on disk already covers the missing one. `scope`
/// is the subset of harnesses the resource is for, `None` for all of them.
pub fn covered_by_another_copy(path: &str, on_disk: &[String], scope: Option<&[String]>) -> bool {
    if on_disk.is_empty() {
        return false;
    }
    let Some(scope) = scope else {
        return true;
    };
    let Some(missing) = parse_skill_emit_path(path) else {
        return true;
    };
    platforms_consuming(&missing.skills_dir)
        .into_iter()
        .filter(|(id, _)| scope.iter().any(|s| s == id))
        .all(|(_, dirs)| {
            on_disk.iter().any(|copy| {
                parse_skill_emit_path(copy).is_some_and(|c| dirs.contains(&c.skills_dir))
            })
        })
}

/// `resourceScopesForPlugins`: by `type:name`, the harnesses of a resource that is not for all.
pub fn resource_scopes(
    ctx: &Ctx,
    plugin_ids: &[String],
) -> Result<HashMap<String, Option<Vec<String>>>, ProfileApplyError> {
    let merged = merge_plugins_for_apply(ctx, plugin_ids).map_err(thrown)?;
    let mut scopes = HashMap::new();
    for resource in &merged.resources {
        let value = serde_json::to_value(resource).map_err(|e| held(e.to_string()))?;
        let key = format!(
            "{}:{}",
            value["type"].as_str().unwrap_or_default(),
            value["name"].as_str().unwrap_or_default()
        );
        let scope = resource_harness_scope(value).map_err(thrown)?;
        let subset = (scope["kind"] != "all").then(|| {
            scope["harnesses"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        });
        scopes.insert(key, subset);
    }
    Ok(scopes)
}

/// The built-in `empty` profile: no file to expect.
fn empty_drift(
    ctx: &Ctx,
    base: GlobalDrift,
    harness: Option<&str>,
    cwd: &str,
    warnings: &mut Vec<String>,
) -> Result<GlobalDrift, ProfileApplyError> {
    let snapshot = get_latest_global_apply_snapshot_for_profile(ctx, CLEARED_GLOBAL_PROFILE_NAME)
        .map_err(thrown)?;
    let base = GlobalDrift {
        applied: snapshot.is_some(),
        snapshot_id: snapshot.as_ref().map(|s| s.id.clone()),
        snapshot_at: snapshot.as_ref().map(|s| s.created_at.clone()),
        ..base
    };
    match clear_global_profile_apply(ctx, &dry_run_options(harness, cwd), true, warnings) {
        Ok(_) => {}
        Err(held @ ProfileApplyError::Held(_)) => return Err(held),
        Err(ProfileApplyError::Thrown { message, .. }) => {
            return Ok(GlobalDrift {
                warning: Some(message),
                ..base
            });
        }
    }
    let stack_in_sync = snapshot.is_some_and(|s| s.plugin_ids == json!([]));
    Ok(GlobalDrift {
        stack_in_sync,
        has_drift: !base.applied || !stack_in_sync,
        ..base
    })
}

fn dry_run_options<'a>(harness: Option<&'a str>, cwd: &'a str) -> ProfileApplyOptions<'a> {
    ProfileApplyOptions {
        harness,
        conflict_policy: ConflictPolicy::Replace,
        pull: Some(false),
        any_plugin: false,
        force_unicode: false,
        force_remove: false,
        pin_skill_emits: Some(false),
        merge_live_skill_markdown: Some(false),
        plan_plugin_folders: false,
        cwd,
    }
}

/// `loadDriftCore({ harness })`. `warnings` gets what the dry run prints to stderr.
pub fn load_global_drift(
    ctx: &Ctx,
    harness: Option<&str>,
    cwd: &str,
    warnings: &mut Vec<String>,
) -> Result<GlobalDrift, ProfileApplyError> {
    let Some(active) = active_profile_name(ctx.env)
        .ok_or_else(|| held("with an active-profile.json nested too deep to read"))?
    else {
        return Ok(GlobalDrift::default());
    };
    let base = GlobalDrift {
        active_profile: Some(active.clone()),
        profile_exists: true,
        has_drift: true,
        ..GlobalDrift::default()
    };
    let missing = resolve_plugin_selector(ctx, &active)
        .map_err(thrown)?
        .is_none();
    if missing && active == CLEARED_GLOBAL_PROFILE_NAME {
        return empty_drift(ctx, base, harness, cwd, warnings);
    }
    if let Some((exists, warning)) = status_warning_before_dry_run(ctx, &active).map_err(thrown)? {
        return Ok(GlobalDrift {
            profile_exists: exists,
            warning: Some(warning),
            ..base
        });
    }
    let plugin = resolve_plugin_selector(ctx, &active)
        .map_err(thrown)?
        .ok_or_else(|| held("of a profile that went away"))?;
    let snapshot = get_latest_global_apply_snapshot_for_profile(ctx, &active).map_err(thrown)?;
    let base = GlobalDrift {
        applied: snapshot.is_some(),
        snapshot_id: snapshot.as_ref().map(|s| s.id.clone()),
        snapshot_at: snapshot.as_ref().map(|s| s.created_at.clone()),
        plugin_ids: collect_profile_plugin_ids(ctx, &plugin).map_err(thrown)?,
        ..base
    };
    let run = dry_run_profile(ctx, &active, &dry_run_options(harness, cwd), warnings);
    let run = match run {
        Ok(run) => run,
        Err(held @ ProfileApplyError::Held(_)) => return Err(held),
        Err(ProfileApplyError::Thrown { message, .. }) => {
            return Ok(GlobalDrift {
                warning: Some(message),
                ..base
            });
        }
    };
    let stack_in_sync = snapshot
        .as_ref()
        .is_some_and(|s| s.plugin_ids == json!(run.configured_plugin_ids));
    let changes = file_changes(ctx, &run, &base.plugin_ids)?;
    Ok(GlobalDrift {
        stack_in_sync,
        has_drift: !base.applied || !stack_in_sync || changes.iter().any(|c| !c.is_kept()),
        changes,
        expected_apply: Some(run),
        ..base
    })
}

/// A plugin or MCP server of the profile that a harness lacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingRow {
    pub harness: &'static str,
    /// `plugin` or `mcp`.
    pub kind: &'static str,
    pub id: String,
}

/// `listMissingHarnessRows` of a full status: the pinned plugins Claude Code or Cursor has not
/// installed, and the declared MCP servers their own configs lack or hold otherwise. Empty
/// without an apply to compare with: the status only prints its warning then.
pub fn missing_harness_rows(
    ctx: &Ctx,
    drift: &GlobalDrift,
) -> Result<Vec<MissingRow>, ProfileApplyError> {
    let Some(run) = &drift.expected_apply else {
        return Ok(Vec::new());
    };
    let pins = merge_plugins_for_apply(ctx, &drift.plugin_ids)
        .map_err(thrown)?
        .plugin_pins;
    let declared = declared_mcp_from_files(&run.harnesses, &run.expected_files);
    let home = resolve_home_root(ctx.env);
    let rows =
        harness_live_status(ctx, &home, &pins, Some(&run.resolution), &declared).map_err(thrown)?;
    let mut missing = Vec::new();
    for harness in rows {
        let mut add = |kind: &'static str, rows: Vec<StatusRow>| {
            missing.extend(
                rows.into_iter()
                    .filter(|r| ["missing", "mismatch"].contains(&r.state))
                    .map(|r| MissingRow {
                        harness: harness.harness,
                        kind,
                        id: r.id,
                    }),
            );
        };
        add("plugin", harness.plugins);
        add("mcp", harness.mcp);
    }
    Ok(missing)
}

/// The expected files the home does not hold as they are.
fn file_changes(
    ctx: &Ctx,
    run: &ProfileApply,
    plugin_ids: &[String],
) -> Result<Vec<DriftChange>, ProfileApplyError> {
    let home = resolve_home_root(ctx.env);
    let removals = run.removal.as_ref().map(|r| &r.removals);
    let kept = |path: &str| {
        let listed = |list: &Vec<String>| list.iter().any(|p| p == path);
        match removals {
            Some(r) if listed(&r.owned_modified) => Some("owned_modified"),
            Some(r) if listed(&r.unmanaged) => Some("unmanaged"),
            _ => None,
        }
    };
    let scopes = resource_scopes(ctx, plugin_ids)?;
    let key_of =
        |path: &str| resource_key_from_managed_path(path, "").map(|(t, n)| format!("{t}:{n}"));
    let mut by_resource: HashMap<String, Vec<&str>> = HashMap::new();
    for path in &run.files {
        if let Some(key) = key_of(path) {
            by_resource.entry(key).or_default().push(path);
        }
    }

    let mut changes = Vec::new();
    for file in &run.expected_files {
        let text = |key: &str| file.get(key).and_then(Value::as_str).unwrap_or_default();
        let (path, content) = (text("path"), text("content"));
        if is_native_agent_plugin_cache_path(path) {
            continue;
        }
        // Compared as whole folders below.
        if is_host_plugin_view_path(path) {
            continue;
        }
        let full = format!("{home}/{path}");
        if text("encoding") == "base64"
            && std::fs::read(&full).is_ok_and(|bytes| bytes == from_base64(content))
        {
            continue;
        }
        let current = read_global_file(&home, path);
        let owned = list_materializations_for_root_path(ctx, &home, path);
        let Some(current) = current else {
            // `isMissingExpectedFileTransparent`.
            let transparent = || {
                let Some(key) = key_of(path) else {
                    return true;
                };
                let mut on_disk: Vec<String> = by_resource
                    .get(&key)
                    .into_iter()
                    .flatten()
                    .filter(|p| **p != path && read_global_file(&home, p).is_some())
                    .map(|p| (*p).to_owned())
                    .collect();
                for live in live_skill_copies(&home, path, &run.harnesses) {
                    if !on_disk.contains(&live) {
                        on_disk.push(live);
                    }
                }
                let scope = scopes.get(&key).and_then(Option::as_deref);
                covered_by_another_copy(path, &on_disk, scope)
            };
            if !owned.is_empty() || !transparent() {
                changes.push(DriftChange::new(path.to_owned(), "deleted"));
            }
            continue;
        };
        if !owned.is_empty() {
            let on_disk = hash_on_disk_file(&full);
            if owned
                .iter()
                .any(|row| Some(&row.generated_hash) == on_disk.as_ref())
            {
                continue;
            }
        }
        if file_contents_equivalent_for_drift(path, &current, content)
            .ok_or_else(|| held(format!("of {path}, nested too deep to read")))?
        {
            continue;
        }
        // Apply keeps a marketplace file HarnessTap wrote that changed since.
        if !owned.is_empty() && path.starts_with(&format!("{HARNESSTAP_CLAUDE_MARKETPLACES_ROOT}/"))
        {
            changes.push(DriftChange::by_claude_code(path.to_owned()));
            continue;
        }
        changes.push(DriftChange {
            removal_group: kept(path),
            ..DriftChange::new(path.to_owned(), "modified")
        });
    }
    let folders =
        host_plugin_folder_changes(ctx, &home, &run.expected_files, &changes).map_err(thrown)?;
    changes.extend(folders);
    changes.extend(
        claude_changed_marketplace_entries(ctx, &home, &run.expected_files).map_err(thrown)?,
    );
    Ok(changes)
}
