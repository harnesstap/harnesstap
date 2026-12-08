//! The port of `src/services/claude-marketplace-plugin-trees.ts`: the
//! `plugins/<name>` trees of HarnessTap's Claude marketplace folders, made of
//! hard links to the files of the plugin's cache folder.
//!
//! Ownership, as in the original: the tree is derived from the cache folder.
//! A file in it is removed or replaced only when it is recorded in
//! `<harnesstap>/cache/marketplace-plugin-trees.json` and still has the
//! recorded hash. A file the user added, or one that changed since, stays,
//! and so does the folder around it; a folder is removed only when empty
//! (`rmdir`). A tree in a folder Claude Code cloned over is forgotten, never
//! touched. So is a recorded path that leaves its tree (absolute, or with a
//! `..` part) and a recorded tree outside the marketplace folders. Every file
//! removed or replaced is backed up first (a removal backup row and the
//! apply's trash folder).

use crate::claude_marketplace_registration::{
    HARNESSTAP_CLAUDE_MARKETPLACES_ROOT, MARKETPLACE_PLUGIN_TREE_DIR,
    harness_tap_claude_marketplace_manifest_path, has_harness_tap_marketplace_manifest,
    marketplace_plugin_source,
};
use crate::safe_removal::{
    backup_and_rewrite_file, backup_file_for_removal, hash_file_or_link, remove_file_or_link,
};
use crate::{dirname, join, js_assign, js_sort, parse_json, read_text, relative};
use db_rs::paths::{harnesstap_dir_for_home_root, posix_join};
use emit_rs::js::ordered_entries;
use models_rs::Ctx;
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};

type Result<T> = std::result::Result<T, String>;

/// `TreeRecords.trees`: target folder to recorded files (relative path to hash).
type Trees = Map<String, Value>;

fn records_path(ctx: &Ctx, home_root: &str) -> String {
    posix_join(&[
        &harnesstap_dir_for_home_root(ctx.env, home_root),
        "cache",
        "marketplace-plugin-trees.json",
    ])
}

fn read_records(ctx: &Ctx, home_root: &str) -> Trees {
    read_text(&records_path(ctx, home_root))
        .and_then(|t| parse_json(&t))
        .filter(|v| v.get("version").and_then(Value::as_f64) == Some(1.0) && v.is_object())
        .and_then(|v| v.get("trees").and_then(Value::as_object).cloned())
        .unwrap_or_default()
}

/// Best effort: an unrecorded file is only ever kept, never removed.
fn write_records(ctx: &Ctx, home_root: &str, trees: Trees) {
    let path = records_path(ctx, home_root);
    if fs::create_dir_all(dirname(&path)).is_err() {
        return;
    }
    let _ = fs::write(
        &path,
        emit_rs::json::to_file_string(&json!({ "version": 1, "trees": trees })),
    );
}

/// `Object.entries(recorded)` for whatever the record file holds there.
fn entries(recorded: &Value) -> Vec<(String, Value)> {
    match recorded {
        Value::Object(m) => ordered_entries(m)
            .into_iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        Value::Array(a) => a
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v.clone()))
            .collect(),
        Value::String(s) => s
            .encode_utf16()
            .enumerate()
            .map(|(i, u)| (i.to_string(), json!(String::from_utf16_lossy(&[u]))))
            .collect(),
        _ => Vec::new(),
    }
}

/// `recorded[rel]`, only where it can equal a hash (a string).
fn recorded_hash<'a>(recorded: &'a Value, rel: &str) -> Option<&'a str> {
    match recorded {
        Value::Object(m) => m.get(rel).and_then(Value::as_str),
        Value::Array(a) => rel
            .parse::<usize>()
            .ok()
            .filter(|i| i.to_string() == rel)
            .and_then(|i| a.get(i))
            .and_then(Value::as_str),
        _ => None,
    }
}

/// `readdirSync(dir, { withFileTypes: true })`, in the current [`emit_rs::listing`] order.
fn read_dir_entries(dir: &str) -> Option<Vec<(String, fs::FileType)>> {
    let mut out: Vec<(String, fs::FileType)> = fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let kind = e.file_type().ok()?;
            Some((e.file_name().to_string_lossy().into_owned(), kind))
        })
        .collect();
    emit_rs::listing::arrange(&mut out, |e| e.0.as_bytes());
    Some(out)
}

/// `listFiles`: the files and links under `root`, without Claude Code's own
/// bookkeeping, sorted.
fn list_files(root: &str) -> Vec<String> {
    fn walk(dir: &str, prefix: &str, out: &mut Vec<String>) {
        let Some(entries) = read_dir_entries(dir) else {
            return;
        };
        for (name, kind) in entries {
            let full = join(dir, &name);
            let rel = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            if matches!(
                rel.as_str(),
                ".in_use" | ".orphaned_at" | ".git" | "node_modules"
            ) {
                continue;
            }
            if kind.is_dir() {
                walk(&full, &rel, out);
            } else if kind.is_file() || kind.is_symlink() {
                out.push(rel);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, "", &mut out);
    js_sort(&mut out);
    out
}

fn same_file(a: &str, b: &str) -> bool {
    match (fs::symlink_metadata(a), fs::symlink_metadata(b)) {
        (Ok(l), Ok(r)) => {
            l.is_file() && r.is_file() && l.ino() == r.ino() && l.dev() == r.dev() && l.ino() != 0
        }
        _ => false,
    }
}

fn present(path: &str) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// `placeTwin`: a link stays a link, a file becomes a hard link (a copy
/// across file systems).
fn place_twin(source: &str, dest: &str) -> bool {
    if fs::create_dir_all(dirname(dest)).is_err() {
        return false;
    }
    let Ok(meta) = fs::symlink_metadata(source) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        let Ok(target) = fs::read_link(source) else {
            return false;
        };
        return symlink(target.to_string_lossy().as_ref(), dest).is_ok();
    }
    fs::hard_link(source, dest).is_ok() || fs::copy(source, dest).is_ok()
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// `removeEmptyDirsUp`: `rmdir` upwards while under `stop`; a folder that is
/// not empty stops it.
fn remove_empty_dirs_up(from: &str, stop: &str) {
    let mut dir = from.to_owned();
    while utf16_len(&dir) > utf16_len(stop) && dir.starts_with(stop) {
        if fs::remove_dir(&dir).is_err() {
            return;
        }
        dir = dirname(&dir);
    }
}

fn record_hash(next: &mut Map<String, Value>, rel: &str, path: &str) {
    if let Some(hash) = hash_file_or_link(path) {
        js_assign(next, rel, json!(hash));
    }
}

/// `TreeReconcileOptions`: the apply the removal backups belong to (a new id,
/// made when first needed, when absent) and its snapshot.
#[derive(Debug, Clone, Default)]
pub struct TreeReconcileOptions {
    pub apply_id: Option<String>,
    pub snapshot_id: Option<String>,
}

/// Where tree removals are backed up.
struct TreeBackup<'a> {
    ctx: &'a Ctx<'a>,
    home_root: &'a str,
    apply_id: RefCell<Option<String>>,
    snapshot_id: Option<&'a str>,
}

impl TreeBackup<'_> {
    fn apply_id(&self) -> String {
        self.apply_id
            .borrow_mut()
            .get_or_insert_with(|| self.ctx.ids.ulid())
            .clone()
    }
}

/// `treeFile`: the file `rel` names in `target`, unless `rel` leaves the tree.
fn tree_file(target: &str, rel: &str) -> Option<String> {
    if rel.is_empty() || rel.starts_with('/') || rel.split(['/', '\\']).any(|part| part == "..") {
        return None;
    }
    let full = join(target, rel);
    full.starts_with(&format!("{target}/")).then_some(full)
}

/// `backUpAndRemove`: back the file up, then remove it. False (and the file
/// kept) when it is not under home or the backup fails.
fn back_up_and_remove(backup: &TreeBackup, full_path: &str) -> Result<bool> {
    let rel = relative(backup.home_root, full_path);
    if rel.is_empty() || rel == ".." || rel.starts_with("../") || rel.starts_with('/') {
        return Ok(false);
    }
    let apply_id = backup.apply_id();
    if backup_file_for_removal(
        backup.ctx,
        backup.home_root,
        &rel,
        &apply_id,
        backup.snapshot_id,
    )
    .is_err()
    {
        return Ok(false);
    }
    remove_file_or_link(full_path)?;
    Ok(true)
}

/// `syncTree`: make `target` hold twins of the files in `source`, touching
/// only the files it recorded with their recorded hash.
fn sync_tree(
    source: &str,
    target: &str,
    recorded: &Value,
    backup: &TreeBackup,
) -> Result<Map<String, Value>> {
    let mut next = Map::new();
    let wanted = list_files(source);
    for rel in &wanted {
        let from = join(source, rel);
        let to = join(target, rel);
        if !present(&to) {
            if place_twin(&from, &to) {
                record_hash(&mut next, rel, &to);
            }
            continue;
        }
        if same_file(&from, &to) {
            record_hash(&mut next, rel, &to);
            continue;
        }
        if let Some(was) = recorded_hash(recorded, rel)
            && hash_file_or_link(&to).as_deref() == Some(was)
        {
            if hash_file_or_link(&from).as_deref() == Some(was) {
                js_assign(&mut next, rel, json!(was));
                continue;
            }
            if !back_up_and_remove(backup, &to)? {
                js_assign(&mut next, rel, json!(was));
                continue;
            }
            if place_twin(&from, &to) {
                record_hash(&mut next, rel, &to);
            }
        }
        // Otherwise it is not ours, or changed since: leave it.
    }
    for (rel, was) in entries(recorded) {
        if wanted.contains(&rel) {
            continue;
        }
        // A path out of the tree is forgotten, never touched.
        let Some(to) = tree_file(target, &rel) else {
            continue;
        };
        if !present(&to) {
            continue;
        }
        if was.as_str().is_some()
            && hash_file_or_link(&to).as_deref() == was.as_str()
            && back_up_and_remove(backup, &to)?
        {
            remove_empty_dirs_up(&dirname(&to), target);
        } else {
            js_assign(&mut next, &rel, was);
        }
    }
    Ok(next)
}

/// `dropTree`: remove the recorded files that are unchanged, keep the rest.
fn drop_tree(
    target: &str,
    recorded: &Value,
    stop: &str,
    backup: &TreeBackup,
) -> Result<Map<String, Value>> {
    if recorded.is_null() {
        // `Object.entries(null)`.
        return Err("Cannot convert undefined or null to object".into());
    }
    let mut kept = Map::new();
    for (rel, was) in entries(recorded) {
        // A path out of the tree is forgotten, never touched.
        let Some(to) = tree_file(target, &rel) else {
            continue;
        };
        if !present(&to) {
            continue;
        }
        if was.as_str().is_some()
            && hash_file_or_link(&to).as_deref() == was.as_str()
            && back_up_and_remove(backup, &to)?
        {
            remove_empty_dirs_up(&dirname(&to), target);
        } else {
            js_assign(&mut kept, &rel, was);
        }
    }
    remove_empty_dirs_up(target, stop);
    Ok(kept)
}

/// `version.replace(/[\\/]/g, "-")`.
fn version_dir(version: &str) -> String {
    version.replace(['\\', '/'], "-")
}

fn plugin_cache_folder(home_root: &str, marketplace: &str, name: &str, version: &str) -> String {
    posix_join(&[
        home_root,
        ".claude",
        "plugins",
        "cache",
        marketplace,
        name,
        &version_dir(version),
    ])
}

/// `listedPlugins`: the `(name, version)` of the manifest entries whose
/// source is the tree folder of a plain name.
fn listed_plugins(manifest_path: &str) -> Vec<(String, String)> {
    let Some(parsed) = read_text(manifest_path).and_then(|t| parse_json(&t)) else {
        return Vec::new();
    };
    let Some(plugins) = parsed
        .as_object()
        .and_then(|m| m.get("plugins"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in plugins {
        let Some(entry) = entry.as_object() else {
            continue;
        };
        let (Some(name), Some(version)) = (
            entry.get("name").and_then(Value::as_str),
            entry.get("version").and_then(Value::as_str),
        ) else {
            continue;
        };
        if entry.get("source").and_then(Value::as_str) != Some(&marketplace_plugin_source(name)) {
            continue;
        }
        if name.is_empty() || name.contains(['/', '\\']) || name == "." || name == ".." {
            continue;
        }
        out.push((name.to_owned(), version.to_owned()));
    }
    out
}

/// `reconcileMarketplacePluginTrees`: bring the `plugins/<name>` trees of
/// every HarnessTap marketplace folder in line with its manifest and the
/// cache folders. Safe to run any number of times.
pub fn reconcile_marketplace_plugin_trees(
    ctx: &Ctx,
    home_root: &str,
    options: &TreeReconcileOptions,
) -> Result<()> {
    let root = join(home_root, HARNESSTAP_CLAUDE_MARKETPLACES_ROOT);
    let backup = TreeBackup {
        ctx,
        home_root,
        apply_id: RefCell::new(options.apply_id.clone()),
        snapshot_id: options.snapshot_id.as_deref(),
    };
    let records = read_records(ctx, home_root);
    let mut next = Trees::new();
    let mut handled: Vec<String> = Vec::new();
    let marketplaces: Vec<String> = read_dir_entries(&root)
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, kind)| kind.is_dir())
        .map(|(name, _)| name)
        .collect();
    for marketplace in &marketplaces {
        let dir = join(&root, marketplace);
        // A folder Claude Code cloned a marketplace into is not ours.
        if !has_harness_tap_marketplace_manifest(home_root, marketplace) {
            continue;
        }
        let manifest = posix_join(&[&dir, ".claude-plugin", "marketplace.json"]);
        for (name, version) in listed_plugins(&manifest) {
            let view = plugin_cache_folder(home_root, marketplace, &name, &version);
            let target = posix_join(&[&dir, MARKETPLACE_PLUGIN_TREE_DIR, &name]);
            if fs::metadata(&view).is_err() {
                continue;
            }
            handled.push(target.clone());
            let empty = Value::Object(Map::new());
            let recorded = records.get(&target).unwrap_or(&empty);
            let files = sync_tree(&view, &target, recorded, &backup)?;
            if !files.is_empty() {
                js_assign(&mut next, &target, Value::Object(files));
            }
        }
    }
    let stop = posix_join(&[home_root, ".claude", "plugins"]);
    for (target, recorded) in ordered_entries(&records) {
        if handled.contains(target) {
            continue;
        }
        // A tree outside the marketplace folders is forgotten, never touched.
        if !target.starts_with(&format!("{root}/")) {
            continue;
        }
        // The files there are the clone's now: forget them, touch nothing.
        if is_cloned_marketplace_folder(home_root, target) {
            continue;
        }
        let kept = drop_tree(target, recorded, &stop, &backup)?;
        if !kept.is_empty() {
            js_assign(&mut next, target, Value::Object(kept));
        }
    }
    write_records(ctx, home_root, next);
    Ok(())
}

/// `isClonedMarketplaceFolder`: `target` lies in a marketplace folder whose
/// manifest is there but is not HarnessTap's.
fn is_cloned_marketplace_folder(home_root: &str, target: &str) -> bool {
    let root = join(home_root, HARNESSTAP_CLAUDE_MARKETPLACES_ROOT);
    let rel = relative(&root, target);
    if rel.starts_with("..") {
        return false;
    }
    let marketplace = rel.split('/').next().unwrap_or("");
    if marketplace.is_empty() {
        return false;
    }
    fs::metadata(join(
        home_root,
        &harness_tap_claude_marketplace_manifest_path(marketplace),
    ))
    .is_ok()
        && !has_harness_tap_marketplace_manifest(home_root, marketplace)
}

/// Options of [`prune_kept_marketplace_manifest`].
#[derive(Debug, Clone, Default)]
pub struct PruneManifestOptions {
    pub apply_id: String,
    pub snapshot_id: Option<String>,
    pub dry_run: bool,
}

/// `pruneKeptMarketplaceManifest`: take the plugins a kept marketplace folder
/// no longer has a cache folder for out of HarnessTap's manifest (backed up
/// first), only when a listed plugin remains. True when it was (or, on a dry
/// run, would be) rewritten.
pub fn prune_kept_marketplace_manifest(
    ctx: &Ctx,
    home_root: &str,
    marketplace: &str,
    options: &PruneManifestOptions,
) -> Result<bool> {
    if !has_harness_tap_marketplace_manifest(home_root, marketplace) {
        return Ok(false);
    }
    let relative_path = harness_tap_claude_marketplace_manifest_path(marketplace);
    let Some(Value::Object(mut parsed)) =
        read_text(&join(home_root, &relative_path)).and_then(|t| parse_json(&t))
    else {
        return Ok(false);
    };
    let Some(plugins) = parsed.get("plugins").and_then(Value::as_array) else {
        return Ok(false);
    };
    let total = plugins.len();
    let remaining: Vec<Value> = plugins
        .iter()
        .filter(|entry| {
            let name = entry.get("name").and_then(Value::as_str);
            let version = entry.get("version").and_then(Value::as_str);
            match (entry.as_object(), name, version) {
                (Some(_), Some(name), Some(version)) => {
                    fs::metadata(plugin_cache_folder(home_root, marketplace, name, version)).is_ok()
                }
                _ => true,
            }
        })
        .cloned()
        .collect();
    if remaining.is_empty() || remaining.len() == total {
        return Ok(false);
    }
    if options.dry_run {
        return Ok(true);
    }
    parsed.insert("plugins".into(), Value::Array(remaining));
    let next = emit_rs::json::to_file_string(&Value::Object(parsed));
    backup_and_rewrite_file(
        ctx,
        home_root,
        &relative_path,
        Some(next.as_bytes()),
        &options.apply_id,
        options.snapshot_id.as_deref(),
        None,
    )?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::{TreeBackup, back_up_and_remove};
    use db_rs::connection::Db;
    use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
    use models_rs::{Clock, Ctx, Ids};
    use rusqlite::Connection;
    use std::cell::{Cell, RefCell};
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::Path;

    struct FixedClock;
    impl Clock for FixedClock {
        fn now_iso(&self) -> String {
            "2026-01-01T00:00:00.000Z".into()
        }
    }

    struct CountIds(Cell<u64>);
    impl Ids for CountIds {
        fn ulid(&self) -> String {
            self.0.set(self.0.get() + 1);
            ulid::Ulid::from_parts(1_767_225_600_000, u128::from(self.0.get())).to_string()
        }
    }

    fn exists(path: &str) -> bool {
        Path::new(path).symlink_metadata().is_ok()
    }

    /// `back_up_and_remove` never removes a path that is home itself or not
    /// under home, even one the removal could reach (a link).
    #[test]
    fn back_up_and_remove_keeps_paths_not_under_home() {
        let root = std::env::temp_dir().join(format!("ht-tree-guard-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let root = root.to_str().unwrap().to_owned();
        let real = format!("{root}/real");
        fs::create_dir_all(format!("{real}/home/.ht")).unwrap();
        fs::write(format!("{real}/outside.txt"), "keep").unwrap();
        fs::write(format!("{real}/home/inside.txt"), "managed").unwrap();
        symlink(format!("{real}/home"), format!("{root}/home-link")).unwrap();
        symlink(&real, format!("{root}/parent-link")).unwrap();

        let conn = Connection::open_in_memory().unwrap();
        initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
        let db = Db::from_connection(conn, ":memory:");
        let ht = format!("{root}/ht");
        let env = move |key: &str| (key == "HARNESSTAP_HOME").then(|| ht.clone());
        let ids = CountIds(Cell::new(0));
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &FixedClock,
            ids: &ids,
        };
        let backup_at = |home_root: &str, full_path: &str| {
            let backup = TreeBackup {
                ctx: &ctx,
                home_root,
                apply_id: RefCell::new(None),
                snapshot_id: None,
            };
            back_up_and_remove(&backup, full_path).unwrap()
        };

        let home = format!("{real}/home");
        // A file beside home (`../outside.txt`).
        assert!(!backup_at(&home, &format!("{real}/outside.txt")));
        assert!(exists(&format!("{real}/outside.txt")));
        // Home itself, a link here (relative path `""`).
        let home_link = format!("{root}/home-link");
        assert!(!backup_at(&home_link, &home_link));
        assert!(exists(&home_link));
        // The folder above home, a link here (relative path `..`).
        let parent_link = format!("{root}/parent-link");
        assert!(!backup_at(&format!("{parent_link}/home"), &parent_link));
        assert!(exists(&parent_link));
        // A file under home is backed up and removed.
        assert!(backup_at(&home, &format!("{home}/inside.txt")));
        assert!(!exists(&format!("{home}/inside.txt")));

        fs::remove_dir_all(&root).unwrap();
    }
}
