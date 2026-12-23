//! The port of `src/services/safe-file-removal.ts`, with
//! `utils/remove-file-or-link.ts` and `utils/home-path.ts`.
//!
//! The rules that keep user data safe, as in the original:
//! - only a path an apply row (or a host plugin folder record) says HarnessTap
//!   wrote, whose bytes still hash to what it wrote, is removed (`owned`);
//! - a real folder, a path that was there before HarnessTap, an unmanaged or a
//!   modified file is skipped with a warning (`--force-remove` takes unmanaged
//!   and modified files, never folders, preexisting paths or files a host
//!   plugin folder record says HarnessTap did not write);
//! - every removed file is backed up first (a removal backup row, and the
//!   file in the apply's trash folder);
//! - only folders left empty are removed, never past a container folder
//!   (`skills`, `agents`, ...) or the root.
//!
//! Hashes are always computed from disk (`hashFileContentStreaming`): the
//! original's status-computation cache returns the same values.

use crate::claude_enabled_keys::{forget_missing_enabled_keys, is_claude_settings_path};
use crate::claude_marketplaces::forget_missing_settings_marketplaces;
use crate::file_mode::{backup_file_mode, permission_bits, restore_file_mode};
use crate::hash::{hash_file_content_streaming, hash_generated_content};
use crate::host_plugin_views::{
    WrittenHash, host_plugin_view_written_hash, prune_created_host_plugin_views,
};
use crate::merged_host_config::is_mergeable_host_config_path;
use crate::removed_ownership::{save_removed_host_plugin_views, save_removed_ownership};
use crate::restore_blocker::{
    RestoreKind, folder_leaves_root, leaves_root_message, restore_blocked_message, restore_blocker,
};
use crate::{basename, dirname, node_error, read_dir_names, resolve};
use db_rs::paths::harnesstap_dir;
use models_rs::Ctx;
use models_rs::apply_removal_backup::{
    list_apply_removal_backups, list_trash_pinned_apply_ids, record_apply_removal_backup,
    record_trashed_apply_removal_backup, removal_backup_trash_file,
};
use models_rs::preexisting_path::is_preexisting_path;
use models_rs::resource_materialization::{
    delete_materializations_for_root_paths, list_materializations_for_root_path,
};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, symlink};
use std::time::UNIX_EPOCH;

/// `APPLY_TRASH_KEEP`.
pub const APPLY_TRASH_KEEP: usize = 10;
const CONTAINER_DIR_NAMES: &[&str] = &["skills", "agents", "commands", "hooks", "rules", "plugins"];
const S_IFMT: i64 = 0o170000;
const S_IFLNK: i64 = 0o120000;
const HOST_PLUGIN_CACHE_SEGMENT: &str = "plugins/cache/";

type Result<T> = std::result::Result<T, String>;

/// `SafeRemovalSkipReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    Preexisting,
    Unmanaged,
    Modified,
    Missing,
}

impl SkipReason {
    pub fn as_str(self) -> &'static str {
        match self {
            SkipReason::Preexisting => "preexisting",
            SkipReason::Unmanaged => "unmanaged",
            SkipReason::Modified => "modified",
            SkipReason::Missing => "missing",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "preexisting" => SkipReason::Preexisting,
            "unmanaged" => SkipReason::Unmanaged,
            "modified" => SkipReason::Modified,
            "missing" => SkipReason::Missing,
            _ => return None,
        })
    }
}

/// `SafeRemovalSkip`.
#[derive(Debug, Clone, PartialEq)]
pub struct SafeRemovalSkip {
    pub path: String,
    pub reason: SkipReason,
    /// A revert left the path alone because this path is in the way.
    pub blocked_by: Option<String>,
    pub message: String,
    /// `Some(false)` when `--force-remove` would not remove the path either.
    pub forceable: Option<bool>,
}

impl SafeRemovalSkip {
    pub fn to_value(&self) -> Value {
        let mut o = json!({ "path": self.path, "reason": self.reason.as_str() });
        if let Some(b) = &self.blocked_by {
            o["blockedBy"] = json!(b);
        }
        o["message"] = json!(self.message);
        if let Some(f) = self.forceable {
            o["forceable"] = json!(f);
        }
        o
    }
}

/// `SafeRemovalForced`: a file `--force-remove` removed that would have been kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafeRemovalForced {
    pub path: String,
    /// `unmanaged` or `modified`.
    pub reason: SkipReason,
}

/// `SafeRemovalPlan`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SafeRemovalPlan {
    pub remove: Vec<String>,
    pub skip: Vec<SafeRemovalSkip>,
    /// `None` when nothing was forced (the original leaves the key out).
    pub forced: Option<Vec<SafeRemovalForced>>,
}

/// `mode` of [`SafeFileRemovalOptions`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RemovalMode {
    /// Only HarnessTap-tracked files whose hash still matches.
    #[default]
    Owned,
    /// The exact listed files (explicit user actions such as stash), backed up first.
    Listed,
}

/// `SafeFileRemovalOptions`.
#[derive(Debug, Clone, Default)]
pub struct SafeFileRemovalOptions {
    pub apply_id: Option<String>,
    pub snapshot_id: Option<String>,
    pub force_remove: bool,
    pub dry_run: bool,
    pub mode: RemovalMode,
}

/// `SafeFileRemovalResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct SafeFileRemovalResult {
    pub apply_id: String,
    pub backup_dir: String,
    pub removed: Vec<String>,
    pub skipped: Vec<SafeRemovalSkip>,
    pub warnings: Vec<String>,
    pub forced: Option<Vec<SafeRemovalForced>>,
}

/// `applyTrashRoot`.
pub fn apply_trash_root(ctx: &Ctx) -> String {
    format!("{}/trash", harnesstap_dir(ctx.env))
}

/// `isApplyTrashTarget`.
pub fn is_apply_trash_target(ctx: &Ctx, target: &str) -> bool {
    let root = resolve(&[&apply_trash_root(ctx)]);
    let resolved = resolve(&[target]);
    resolved == root || resolved.starts_with(&format!("{root}/"))
}

/// `hashOnDiskFile`.
pub fn hash_on_disk_file(full_path: &str) -> Option<String> {
    hash_file_content_streaming(full_path)
}

fn is_real_directory(full_path: &str) -> bool {
    fs::symlink_metadata(full_path).is_ok_and(|m| m.is_dir())
}

/// `isSymlinkPath`: a symbolic link, dangling or not.
pub fn is_symlink_path(full_path: &str) -> bool {
    fs::symlink_metadata(full_path).is_ok_and(|m| m.file_type().is_symlink())
}

fn read_link_text(full_path: &str) -> Option<String> {
    fs::read_link(full_path)
        .ok()
        .map(|t| String::from_utf8_lossy(t.as_os_str().as_bytes()).into_owned())
}

fn realpath(path: &str) -> Option<String> {
    fs::canonicalize(path)
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
}

/// `leafLinkLeavesRoot`: the path is a link whose target is outside the root.
pub fn leaf_link_leaves_root(root_path: &str, full_path: &str) -> bool {
    if !is_symlink_path(full_path) {
        return false;
    }
    let Some(root) = realpath(root_path) else {
        return true;
    };
    let target = match realpath(full_path) {
        Some(t) => t,
        None => match read_link_text(full_path) {
            // Dangling: judge where it points.
            Some(link) => resolve(&[&dirname(full_path), &link]),
            None => return true,
        },
    };
    target != root && !target.starts_with(&format!("{root}/"))
}

/// `hashFileOrLink`: a link hashes as its target, never followed.
pub fn hash_file_or_link(full_path: &str) -> Option<String> {
    if is_symlink_path(full_path) {
        return read_link_text(full_path).map(|t| hash_generated_content(&format!("symlink:{t}")));
    }
    hash_on_disk_file(full_path)
}

pub(crate) fn normalize_relative(path: &str) -> String {
    let p = path.replace('\\', "/");
    p.strip_prefix("./").unwrap_or(&p).to_owned()
}

/// `ManagedPathOwnership`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ownership {
    Unowned,
    Owned,
    Modified,
}

impl Ownership {
    pub fn as_str(self) -> &'static str {
        match self {
            Ownership::Unowned => "unowned",
            Ownership::Owned => "owned",
            Ownership::Modified => "modified",
        }
    }
}

fn host_plugin_view_says_not_written(ctx: &Ctx, root_path: &str, relative_path: &str) -> bool {
    let normalized = normalize_relative(relative_path);
    normalized.contains(HOST_PLUGIN_CACHE_SEGMENT)
        && host_plugin_view_written_hash(ctx, &resolve(&[root_path, &normalized]))
            == WrittenHash::NotWritten
}

/// `classifyManagedPathOwnership`: a manifest row plus the current hash. A
/// tracked path whose bytes no longer match what HarnessTap wrote is `modified`.
pub fn classify_managed_path_ownership(
    ctx: &Ctx,
    root_path: &str,
    relative_path: &str,
) -> Ownership {
    let normalized = normalize_relative(relative_path);
    let full_path = resolve(&[root_path, &normalized]);
    // A link out of the root is the user's: hash the link, never what it points at.
    let link_leaves_root = leaf_link_leaves_root(root_path, &full_path);
    if normalized.contains(HOST_PLUGIN_CACHE_SEGMENT) {
        match host_plugin_view_written_hash(ctx, &full_path) {
            WrittenHash::NotWritten => return Ownership::Unowned,
            WrittenHash::Hash(written) => {
                // Records from before links were kept as links hold the linked bytes.
                let same = Some(&written) == hash_file_or_link(&full_path).as_ref()
                    || (is_symlink_path(&full_path)
                        && !link_leaves_root
                        && Some(&written) == hash_on_disk_file(&full_path).as_ref());
                return if same {
                    Ownership::Owned
                } else {
                    Ownership::Modified
                };
            }
            WrittenHash::Unknown => {}
        }
    }
    let owned = list_materializations_for_root_path(ctx, root_path, &normalized);
    if owned.is_empty() {
        return Ownership::Unowned;
    }
    let disk_hash = if link_leaves_root {
        hash_file_or_link(&full_path)
    } else {
        hash_on_disk_file(&full_path)
    };
    if owned
        .iter()
        .any(|row| Some(&row.generated_hash) == disk_hash.as_ref())
    {
        Ownership::Owned
    } else {
        Ownership::Modified
    }
}

/// `hasHarnessTapMaterialization`.
pub fn has_harness_tap_materialization(ctx: &Ctx, root_path: &str, relative_path: &str) -> bool {
    !list_materializations_for_root_path(ctx, root_path, &normalize_relative(relative_path))
        .is_empty()
}

/// `hasCurrentHarnessTapMaterialization`: an apply row records the bytes now on disk.
pub fn has_current_harness_tap_materialization(
    ctx: &Ctx,
    root_path: &str,
    relative_path: &str,
) -> bool {
    let normalized = normalize_relative(relative_path);
    let disk_hash = hash_on_disk_file(&resolve(&[root_path, &normalized]));
    list_materializations_for_root_path(ctx, root_path, &normalized)
        .iter()
        .any(|row| Some(&row.generated_hash) == disk_hash.as_ref())
}

/// `isHarnessTapOwnedPath`.
pub fn is_harness_tap_owned_path(ctx: &Ctx, root_path: &str, relative_path: &str) -> bool {
    classify_managed_path_ownership(ctx, root_path, relative_path) == Ownership::Owned
}

/// `isSharedMergedConfigPath`: JSON and TOML host configs an apply merges by
/// key (instruction markdown is written whole).
pub fn is_shared_merged_config_path(path: &str) -> bool {
    let lower = path.to_lowercase();
    is_mergeable_host_config_path(path) && !(lower.ends_with(".md") || lower.ends_with(".mdc"))
}

fn skip_message(path: &str, reason: SkipReason) -> String {
    match reason {
        SkipReason::Preexisting => {
            format!("Skipped removing {path} (present before HarnessTap managed it).")
        }
        SkipReason::Unmanaged => format!("Skipped removing {path} (not managed by HarnessTap)."),
        SkipReason::Modified => {
            format!("Skipped removing {path} (modified since HarnessTap wrote it).")
        }
        SkipReason::Missing => format!("Skipped removing {path} (already missing)."),
    }
}

fn skip(path: &str, reason: SkipReason) -> SafeRemovalSkip {
    SafeRemovalSkip {
        path: path.to_owned(),
        reason,
        blocked_by: None,
        message: skip_message(path, reason),
        forceable: None,
    }
}

/// `skippedWriteKeepsForOwnership`: the skipped writes to keep as `modified`.
/// Shared merged configs are merged key by key, never kept for a hash mismatch.
pub fn skipped_write_keeps_for_ownership(
    ctx: &Ctx,
    root_path: &str,
    skipped_files: &[String],
) -> Vec<SafeRemovalSkip> {
    let mut seen = HashSet::new();
    let mut skips = Vec::new();
    for raw in skipped_files {
        let relative_path = normalize_relative(raw);
        if relative_path.is_empty() || !seen.insert(relative_path.clone()) {
            continue;
        }
        if is_shared_merged_config_path(&relative_path) {
            continue;
        }
        if classify_managed_path_ownership(ctx, root_path, &relative_path) != Ownership::Modified {
            continue;
        }
        skips.push(skip(&relative_path, SkipReason::Modified));
    }
    skips
}

/// `mergeSafeRemovalSkips`: first of each path and reason.
pub fn merge_safe_removal_skips(lists: &[&[SafeRemovalSkip]]) -> Vec<SafeRemovalSkip> {
    let mut seen = HashSet::new();
    let mut merged = Vec::new();
    for list in lists {
        for s in *list {
            if seen.insert(format!("{}:{}", s.path, s.reason.as_str())) {
                merged.push(s.clone());
            }
        }
    }
    merged
}

/// `planSafeFileRemovals`.
pub fn plan_safe_file_removals(
    ctx: &Ctx,
    root_path: &str,
    relative_paths: &[String],
    options: &SafeFileRemovalOptions,
) -> SafeRemovalPlan {
    let mut remove = Vec::new();
    let mut skips = Vec::new();
    let mut forced = Vec::new();
    let mut seen = HashSet::new();
    for raw in relative_paths {
        let relative_path = normalize_relative(raw);
        if relative_path.is_empty() || !seen.insert(relative_path.clone()) {
            continue;
        }
        let full_path = resolve(&[root_path, &relative_path]);
        if fs::metadata(&full_path).is_err() && !is_symlink_path(&full_path) {
            skips.push(skip(&relative_path, SkipReason::Missing));
            continue;
        }
        if options.mode == RemovalMode::Listed {
            remove.push(relative_path);
            continue;
        }
        // A real folder at a tracked path is the user's, kept even with --force-remove.
        if is_real_directory(&full_path) {
            skips.push(SafeRemovalSkip {
                message: format!(
                    "Skipped removing {relative_path} (a folder HarnessTap didn't create)."
                ),
                forceable: Some(false),
                ..skip(&relative_path, SkipReason::Unmanaged)
            });
            continue;
        }
        if is_preexisting_path(ctx, root_path, &relative_path) {
            skips.push(SafeRemovalSkip {
                forceable: Some(false),
                ..skip(&relative_path, SkipReason::Preexisting)
            });
            continue;
        }
        let ownership = classify_managed_path_ownership(ctx, root_path, &relative_path);
        if ownership == Ownership::Unowned {
            // A file a host plugin folder record says HarnessTap did not write
            // is the user's, kept even with --force-remove.
            if options.force_remove
                && !host_plugin_view_says_not_written(ctx, root_path, &relative_path)
            {
                forced.push(SafeRemovalForced {
                    path: relative_path.clone(),
                    reason: SkipReason::Unmanaged,
                });
                remove.push(relative_path);
                continue;
            }
            let not_written = host_plugin_view_says_not_written(ctx, root_path, &relative_path);
            skips.push(SafeRemovalSkip {
                forceable: not_written.then_some(false),
                ..skip(&relative_path, SkipReason::Unmanaged)
            });
            continue;
        }
        if ownership == Ownership::Owned || options.force_remove {
            if ownership != Ownership::Owned {
                forced.push(SafeRemovalForced {
                    path: relative_path.clone(),
                    reason: SkipReason::Modified,
                });
            }
            remove.push(relative_path);
            continue;
        }
        skips.push(skip(&relative_path, SkipReason::Modified));
    }
    SafeRemovalPlan {
        remove,
        skip: skips,
        forced: (!forced.is_empty()).then_some(forced),
    }
}

fn path_exists(path: &str) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn mkdir_p(dir: &str) -> Result<()> {
    fs::create_dir_all(dir).map_err(|e| node_error(&e, "mkdir", dir))
}

fn copy_to_trash(ctx: &Ctx, apply_id: &str, relative_path: &str, bytes: &[u8]) -> Result<()> {
    let dest = removal_backup_trash_file(ctx, apply_id, relative_path);
    // A file already there may be the only copy of an earlier backup row.
    if path_exists(&dest) {
        return Ok(());
    }
    mkdir_p(&dirname(&dest))?;
    fs::write(&dest, bytes).map_err(|e| node_error(&e, "open", &dest))
}

/// A removed link goes into the trash as a link; where a link cannot be made
/// the target is kept as text.
fn link_to_trash(ctx: &Ctx, apply_id: &str, relative_path: &str, target: &[u8]) -> Result<()> {
    let dest = removal_backup_trash_file(ctx, apply_id, relative_path);
    if path_exists(&dest) {
        return Ok(());
    }
    mkdir_p(&dirname(&dest))?;
    if symlink(OsStr::from_bytes(target), &dest).is_err() {
        fs::write(&dest, target).map_err(|e| node_error(&e, "open", &dest))?;
    }
    Ok(())
}

fn mtime_ms(meta: &fs::Metadata) -> f64 {
    meta.modified()
        .ok()
        .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

/// `pruneApplyTrash`: trash folders past the newest `keep_last` are deleted,
/// except a folder that holds the only copy of a backup row. When the
/// database cannot be read nothing is pruned.
pub fn prune_apply_trash(ctx: &Ctx, keep_last: usize) {
    let root = apply_trash_root(ctx);
    if fs::metadata(&root).is_err() {
        return;
    }
    let Ok(pinned) = list_trash_pinned_apply_ids(ctx) else {
        return;
    };
    let Ok(entries) = read_dir_names(&root) else {
        return;
    };
    let mut dirs: Vec<(String, f64)> = entries
        .into_iter()
        .filter(|name| !pinned.contains(name))
        .filter_map(|name| {
            let full = format!("{root}/{name}");
            let meta = fs::metadata(&full).ok()?;
            meta.is_dir().then(|| {
                let m = mtime_ms(&meta);
                (full, m)
            })
        })
        .collect();
    dirs.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    for (full, _) in dirs.into_iter().skip(keep_last) {
        if fs::symlink_metadata(&full).is_ok_and(|m| m.is_dir()) {
            let _ = fs::remove_dir_all(&full);
        } else {
            let _ = fs::remove_file(&full);
        }
    }
}

/// `pruneEmptyAncestors`: remove the folders above `file_path` while they are
/// empty, stopping at `stop_at` and at container folders.
pub fn prune_empty_ancestors(file_path: &str, stop_at: &str) {
    let stop = resolve(&[stop_at]);
    let mut current = dirname(file_path);
    while current != stop {
        if resolve(&[&current]) == stop {
            break;
        }
        if CONTAINER_DIR_NAMES.contains(&basename(&current).as_str()) {
            break;
        }
        if fs::metadata(&current).is_err() {
            current = dirname(&current);
            continue;
        }
        match read_dir_names(&current) {
            Ok(names) if names.is_empty() => {
                if fs::remove_dir(&current).is_err() {
                    break;
                }
            }
            _ => break,
        }
        current = dirname(&current);
    }
}

fn copy_file(from: &str, to: &str) -> Result<()> {
    fs::copy(from, to)
        .map(|_| ())
        .map_err(|e| node_error(&e, "copyfile", &format!("{from}' -> '{to}")))
}

/// Puts an unchanged file of HarnessTap's into the trash without reading it:
/// moved when `move_file`, copied otherwise. `false` when the trash already has
/// a file there (nothing is overwritten).
fn stash_pristine_file(
    ctx: &Ctx,
    full_path: &str,
    relative_path: &str,
    apply_id: &str,
    snapshot_id: Option<&str>,
    mode: i64,
    move_file: bool,
) -> Result<bool> {
    let dest = removal_backup_trash_file(ctx, apply_id, relative_path);
    if path_exists(&dest) {
        return Ok(false);
    }
    mkdir_p(&dirname(&dest))?;
    if move_file {
        if let Err(e) = fs::rename(full_path, &dest) {
            // Another filesystem: copy; the caller removes the original.
            if e.raw_os_error() != Some(18) {
                return Err(node_error(
                    &e,
                    "rename",
                    &format!("{full_path}' -> '{dest}"),
                ));
            }
            copy_file(full_path, &dest)?;
        }
    } else {
        copy_file(full_path, &dest)?;
    }
    record_trashed_apply_removal_backup(ctx, apply_id, snapshot_id, relative_path, mode)?;
    Ok(true)
}

/// `backupFileForRemoval`: back the file or link up before it is removed or
/// replaced outside the safe removal (a removal backup row, the bytes in the
/// apply's trash folder).
pub fn backup_file_for_removal(
    ctx: &Ctx,
    root_path: &str,
    relative_path: &str,
    apply_id: &str,
    snapshot_id: Option<&str>,
) -> Result<()> {
    backup_on_disk_file(
        ctx,
        root_path,
        relative_path,
        apply_id,
        snapshot_id,
        false,
        false,
    )
}

/// Backs a file up before it goes. A pristine regular file costs no copy in
/// the database (its trash file is the backup); anything else keeps the full
/// copy in the database as well.
fn backup_on_disk_file(
    ctx: &Ctx,
    root_path: &str,
    relative_path: &str,
    apply_id: &str,
    snapshot_id: Option<&str>,
    pristine: bool,
    move_file: bool,
) -> Result<()> {
    let full_path = resolve(&[root_path, relative_path]);
    if is_symlink_path(&full_path) {
        // A link is backed up as its target, so it can be put back as a link.
        let target = fs::read_link(&full_path)
            .map_err(|e| node_error(&e, "readlink", &full_path))?
            .into_os_string()
            .into_vec();
        record_apply_removal_backup(
            ctx,
            apply_id,
            snapshot_id,
            relative_path,
            &target,
            S_IFLNK | 0o777,
        )?;
        return link_to_trash(ctx, apply_id, relative_path, &target);
    }
    let mode = fs::metadata(&full_path).map_or(0, |m| i64::from(m.mode()));
    if pristine
        && stash_pristine_file(
            ctx,
            &full_path,
            relative_path,
            apply_id,
            snapshot_id,
            mode,
            move_file,
        )?
    {
        return Ok(());
    }
    let bytes = fs::read(&full_path).map_err(|e| {
        let syscall = if e.raw_os_error() == Some(21) {
            "read"
        } else {
            "open"
        };
        node_error(&e, syscall, &full_path)
    })?;
    record_apply_removal_backup(ctx, apply_id, snapshot_id, relative_path, &bytes, mode)?;
    copy_to_trash(ctx, apply_id, relative_path, &bytes)
}

use std::os::unix::ffi::OsStringExt;

/// `removeFileOrLink`: one file or link, never what a link points to.
/// Folders are refused. `false` when nothing was there.
pub fn remove_file_or_link(full_path: &str) -> Result<bool> {
    let is_dir = match fs::symlink_metadata(full_path) {
        Ok(m) => m.is_dir(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(node_error(&e, "lstat", full_path)),
    };
    if is_dir {
        return Err(format!(
            "Refusing to remove {full_path}: it is a folder, not a file or link"
        ));
    }
    fs::remove_file(full_path).map_err(|e| node_error(&e, "unlink", full_path))?;
    Ok(true)
}

/// `backupAndRewriteFile`: back up what is on disk, then write `next_content`
/// (`None` removes the file). With nothing on disk the file is only written.
pub fn backup_and_rewrite_file(
    ctx: &Ctx,
    root_path: &str,
    relative_path: &str,
    next_content: Option<&[u8]>,
    apply_id: &str,
    snapshot_id: Option<&str>,
    mode: Option<u32>,
) -> Result<()> {
    let full_path = resolve(&[root_path, relative_path]);
    // The keys recorded after the write read it back: one only `JSON.parse` reads would read as
    // empty and forget them. A backstop: callers hold before their first write.
    if is_claude_settings_path(relative_path)
        && next_content
            .is_some_and(|c| js_json_rs::only_json_parse_reads(&String::from_utf8_lossy(c)))
    {
        return Err(format!(
            "Held: would record the keys of {relative_path}, which only JSON.parse reads"
        ));
    }
    if fs::metadata(&full_path).is_err() {
        // Nothing on disk to back up: a revert restoring a file an apply removed.
        let Some(content) = next_content else {
            return Ok(());
        };
        mkdir_p(&dirname(&full_path))?;
        fs::write(&full_path, content).map_err(|e| node_error(&e, "open", &full_path))?;
        restore_file_mode(&full_path, mode);
        return Ok(());
    }
    backup_on_disk_file(
        ctx,
        root_path,
        relative_path,
        apply_id,
        snapshot_id,
        false,
        false,
    )?;
    let paths = [relative_path.to_owned()];
    let Some(content) = next_content else {
        save_removed_host_plugin_views(ctx, snapshot_id, root_path, &paths);
        remove_file_or_link(&full_path)?;
        prune_empty_ancestors(&full_path, root_path);
        save_removed_ownership(ctx, snapshot_id, root_path, &paths);
        delete_materializations_for_root_paths(ctx, root_path, &paths)?;
        if is_claude_settings_path(relative_path) {
            forget_missing_enabled_keys(ctx, &full_path, snapshot_id);
            forget_missing_settings_marketplaces(ctx, &full_path, snapshot_id);
        }
        return Ok(());
    };
    fs::write(&full_path, content).map_err(|e| node_error(&e, "open", &full_path))?;
    restore_file_mode(&full_path, mode);
    if is_claude_settings_path(relative_path) {
        forget_missing_enabled_keys(ctx, &full_path, snapshot_id);
        forget_missing_settings_marketplaces(ctx, &full_path, snapshot_id);
    }
    Ok(())
}

/// `executeSafeFileRemovals`: plan, then back up and remove each planned path.
pub fn execute_safe_file_removals(
    ctx: &Ctx,
    root_path: &str,
    relative_paths: &[String],
    options: &SafeFileRemovalOptions,
) -> Result<SafeFileRemovalResult> {
    let apply_id = options.apply_id.clone().unwrap_or_else(|| ctx.ids.ulid());
    let plan = plan_safe_file_removals(ctx, root_path, relative_paths, options);
    let warnings: Vec<String> = plan
        .skip
        .iter()
        .filter(|s| s.reason != SkipReason::Missing)
        .map(|s| s.message.clone())
        .collect();
    let backup_dir = format!("{}/{apply_id}", apply_trash_root(ctx));
    let snapshot_id = options.snapshot_id.as_deref();
    if !options.dry_run {
        save_removed_host_plugin_views(ctx, snapshot_id, root_path, &plan.remove);
        let forced: HashSet<&str> = plan
            .forced
            .iter()
            .flatten()
            .map(|f| f.path.as_str())
            .collect();
        let mut removed_paths: Vec<String> = Vec::new();
        let outcome = (|| -> Result<()> {
            for relative_path in &plan.remove {
                let pristine = if forced.contains(relative_path.as_str()) {
                    false
                } else if options.mode == RemovalMode::Listed {
                    classify_managed_path_ownership(ctx, root_path, relative_path)
                        == Ownership::Owned
                } else {
                    true
                };
                let full_path = resolve(&[root_path, relative_path]);
                backup_on_disk_file(
                    ctx,
                    root_path,
                    relative_path,
                    &apply_id,
                    snapshot_id,
                    pristine,
                    true,
                )?;
                remove_file_or_link(&full_path)?;
                prune_empty_ancestors(&full_path, root_path);
                removed_paths.push(full_path);
            }
            Ok(())
        })();
        prune_created_host_plugin_views(ctx, &removed_paths);
        outcome?;
        save_removed_ownership(ctx, snapshot_id, root_path, &plan.remove);
        delete_materializations_for_root_paths(ctx, root_path, &plan.remove)?;
        prune_apply_trash(ctx, APPLY_TRASH_KEEP);
    }
    Ok(SafeFileRemovalResult {
        apply_id,
        backup_dir,
        removed: plan.remove,
        skipped: plan.skip,
        warnings,
        forced: plan.forced,
    })
}

/// `restoreSafeRemovalBackup`: put back what an apply removed, from its
/// backup rows, or from its trash folder when it has no rows. A path where
/// something is now is left alone and reported through `on_skip`.
pub fn restore_safe_removal_backup(
    ctx: &Ctx,
    apply_id: Option<&str>,
    snapshot_id: Option<&str>,
    root_path: &str,
    on_skip: &mut dyn FnMut(SafeRemovalSkip),
) -> Result<Vec<String>> {
    let mut free = |relative_path: &str, full_path: &str| -> bool {
        let blocker = restore_blocker(root_path, relative_path);
        let leaves = folder_leaves_root(root_path, relative_path);
        if blocker.is_none() && !leaves && !path_exists(full_path) {
            return true;
        }
        let message = match &blocker {
            None if leaves => leaves_root_message("restoring", relative_path),
            None => format!("Skipped restoring {relative_path} (something is at that path now)."),
            Some(b) => restore_blocked_message(relative_path, b, RestoreKind::File),
        };
        on_skip(SafeRemovalSkip {
            path: relative_path.to_owned(),
            reason: SkipReason::Unmanaged,
            blocked_by: blocker,
            message,
            forceable: None,
        });
        false
    };
    let backups = list_apply_removal_backups(ctx, apply_id, snapshot_id)?;
    let mut restored = Vec::new();
    for backup in &backups {
        let full_path = resolve(&[root_path, &backup.relative_path]);
        if !free(&backup.relative_path, &full_path) {
            continue;
        }
        mkdir_p(&dirname(&full_path))?;
        let content = backup.content(ctx)?;
        if (backup.mode & S_IFMT) == S_IFLNK {
            symlink(OsStr::from_bytes(&content), &full_path)
                .map_err(|e| node_error(&e, "symlink", &full_path))?;
        } else {
            fs::write(&full_path, &content).map_err(|e| node_error(&e, "open", &full_path))?;
            restore_file_mode(
                &full_path,
                backup_file_mode(ctx, backup.mode, &backup.apply_id, &backup.relative_path),
            );
        }
        restored.push(backup.relative_path.clone());
    }
    if !backups.is_empty() {
        return Ok(restored);
    }
    let Some(apply_id) = apply_id.filter(|s| !s.is_empty()) else {
        return Ok(restored);
    };
    let trash_dir = format!("{}/{apply_id}", apply_trash_root(ctx));
    if fs::metadata(&trash_dir).is_err() {
        return Ok(restored);
    }
    fn walk(
        dir: &str,
        prefix: &str,
        root_path: &str,
        free: &mut dyn FnMut(&str, &str) -> bool,
        restored: &mut Vec<String>,
    ) -> Result<()> {
        let names = read_dir_names(dir).map_err(|e| node_error(&e, "scandir", dir))?;
        for name in names {
            let full = format!("{dir}/{name}");
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let meta = fs::symlink_metadata(&full).map_err(|e| node_error(&e, "lstat", &full))?;
            if meta.is_dir() {
                walk(&full, &rel, root_path, free, restored)?;
                continue;
            }
            let dest = resolve(&[root_path, &rel]);
            if !free(&rel, &dest) {
                continue;
            }
            mkdir_p(&dirname(&dest))?;
            if meta.file_type().is_symlink() {
                // A link goes back as a link, never as the bytes it points to.
                let target = fs::read_link(&full).map_err(|e| node_error(&e, "readlink", &full))?;
                symlink(target, &dest).map_err(|e| node_error(&e, "symlink", &dest))?;
            } else {
                let bytes = fs::read(&full).map_err(|e| node_error(&e, "open", &full))?;
                fs::write(&dest, bytes).map_err(|e| node_error(&e, "open", &dest))?;
                restore_file_mode(&dest, Some(permission_bits(meta.mode())));
            }
            restored.push(rel);
        }
        Ok(())
    }
    walk(&trash_dir, "", root_path, &mut free, &mut restored)?;
    Ok(restored)
}

/// `PlannedRemovals`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlannedRemovals {
    pub owned_unmodified: Vec<String>,
    pub owned_modified: Vec<String>,
    pub unmanaged: Vec<String>,
}

/// `groupPlannedRemovals`.
pub fn group_planned_removals(plan: &SafeRemovalPlan) -> PlannedRemovals {
    let mut groups = PlannedRemovals {
        owned_unmodified: plan.remove.clone(),
        ..Default::default()
    };
    for s in &plan.skip {
        match s.reason {
            SkipReason::Modified => groups.owned_modified.push(s.path.clone()),
            SkipReason::Unmanaged | SkipReason::Preexisting => {
                groups.unmanaged.push(s.path.clone())
            }
            SkipReason::Missing => {}
        }
    }
    groups
}

/// `plannedRemovalsFromApplyFields`.
pub fn planned_removals_from_apply_fields(
    removed_files: &[String],
    skipped_removals: &[SafeRemovalSkip],
) -> PlannedRemovals {
    group_planned_removals(&SafeRemovalPlan {
        remove: removed_files.to_vec(),
        skip: skipped_removals.to_vec(),
        forced: None,
    })
}

/// `riskyRemovalPaths`.
pub fn risky_removal_paths(groups: &PlannedRemovals) -> Vec<String> {
    groups
        .owned_modified
        .iter()
        .chain(&groups.unmanaged)
        .cloned()
        .collect()
}

fn is_windows_style_path(path: &str) -> bool {
    let b = path.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
        || path.starts_with("\\\\")
}

/// `shortenHomePath`: a path under home as `~/...`; others unchanged.
pub fn shorten_home_path(path: &str, home: &str) -> String {
    let trimmed = emit_rs::js::trim(path);
    if trimmed.is_empty()
        || trimmed == "~"
        || trimmed.starts_with("~/")
        || trimmed.starts_with("~\\")
    {
        return trimmed.replace('\\', "/");
    }
    let normalized = trimmed.replace('\\', "/");
    let home_trim = emit_rs::js::trim(home);
    let home_norm = home_trim.replace('\\', "/");
    let home_norm = home_norm.trim_end_matches('/');
    if home_norm.encode_utf16().count() < 2 {
        return trimmed.to_owned();
    }
    let windows = is_windows_style_path(home_trim) || is_windows_style_path(trimmed);
    let (cmp_path, cmp_home) = if windows {
        (normalized.to_lowercase(), home_norm.to_lowercase())
    } else {
        (normalized.clone(), home_norm.to_owned())
    };
    if cmp_path == cmp_home {
        return "~".into();
    }
    if cmp_path.starts_with(&format!("{cmp_home}/")) {
        // `normalized.slice(homeNorm.length)`: UTF-16 units, which differ
        // from bytes when the two match only once lowercased.
        let units: Vec<u16> = normalized.encode_utf16().collect();
        let skip = home_norm.encode_utf16().count().min(units.len());
        return format!("~{}", String::from_utf16_lossy(&units[skip..]));
    }
    trimmed.to_owned()
}

/// `formatRemovalBackupNotice`.
pub fn format_removal_backup_notice(
    result: &SafeFileRemovalResult,
    home_root: &str,
) -> Option<String> {
    if result.removed.is_empty() {
        return None;
    }
    let count = result.removed.len();
    let noun = if count == 1 { "file" } else { "files" };
    let backup = format!(
        "Backup: {}",
        shorten_home_path(&result.backup_dir, home_root)
    );
    let forced = result.forced.clone().unwrap_or_default();
    if forced.is_empty() {
        return Some(format!("Removed {count} {noun}. {backup}"));
    }
    let listed = forced
        .iter()
        .map(|f| {
            let why = if f.reason == SkipReason::Modified {
                "you changed it"
            } else {
                "not made by HarnessTap"
            };
            format!("{} ({why})", f.path)
        })
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "Removed {count} {noun}, including {} only because of --force-remove: {listed}. {backup}",
        forced.len()
    ))
}
