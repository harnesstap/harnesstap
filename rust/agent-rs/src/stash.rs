//! The profile stash (`src/agent/profile-stash-handlers.ts`,
//! `src/agent/parity-handlers/stash-apply.ts`, `src/services/profile-stash.ts`): the routes under
//! `/v1/profiles/stash` and the services the CLI's `profile stash` and `profile use --changes`
//! share with them.
//!
//! Nothing is removed before its copy is in the stash file, and an entry leaves the stash file
//! only once its files are back. A dry run writes nothing. Shared configuration files, files that
//! are not UTF-8 text and files outside the home folder stay where they are. A stash file that
//! does not parse is never written over (ADR-033). The stash file is readable by its owner only,
//! and a stashed file comes back with the permissions it had.

use std::io::Write;
use std::path::Path;

use db_rs::paths::{posix_join, posix_resolve};
use fs_layer_rs::profile_apply_lock::{LockRefused, ProfileApplyLock};
use fs_layer_rs::safe_removal::{
    RemovalMode, SafeFileRemovalOptions, apply_trash_root, is_shared_merged_config_path,
};
use js_json_rs::JsonValue;
use serde_json::{Map, Value, json};
use serializers_rs::applier::{GenerateFilesOptions, generate_files};
use serializers_rs::base::SerializerTarget;
use serializers_rs::materialize::{
    is_cursor_host_managed_skills_path, remove_global_materialized_files,
};
use serializers_rs::profile_owned_paths::{normalize_managed_path, profile_owned_paths};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::profile_add_resource::{
    contents, filter_results, persist, scan_targets, untracked_scan,
};
use crate::profile_discard::{Input, is_material, is_merged_container, text};
use crate::profile_restore_file::restore_file;
use crate::scope_path::{outside, stays_inside};
use crate::{Ctx, Request, Response};

/// Why a stash command did nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// What was asked does not apply (`ProfileStashError`).
    Refused(String),
    Failed(String),
}

impl Failure {
    pub fn message(&self) -> &str {
        match self {
            Failure::Refused(message) | Failure::Failed(message) => message,
        }
    }
}

type Outcome<T> = Result<T, Failure>;

fn refused<T>(message: impl Into<String>) -> Outcome<T> {
    Err(Failure::Refused(message.into()))
}

fn failed(message: impl ToString) -> Failure {
    Failure::Failed(message.to_string())
}

/// A shared service that could not read what it needs.
fn unread() -> Failure {
    failed("Could not read the library or the live files of the home folder.")
}

fn is_string(value: Option<&JsonValue>) -> bool {
    matches!(value, Some(JsonValue::String(_)))
}

/// `entry.<key>` when it is an array, kept to the items `keep` accepts; `[]` otherwise.
fn filtered(entry: &JsonValue, key: &str, keep: impl Fn(&JsonValue) -> bool) -> Vec<JsonValue> {
    match entry.get(key) {
        Some(JsonValue::Array(items)) => items.iter().filter(|i| keep(i)).cloned().collect(),
        _ => Vec::new(),
    }
}

/// A stashed file: its path, its text and its permissions when they are not the usual ones.
fn stashed_file(home: &str, path: &str) -> Option<Value> {
    let mut file = json!({ "path": path, "content": read_home_file(home, path)? });
    if let Some(mode) = unusual_mode(&posix_resolve(home, path)) {
        file["mode"] = mode.into();
    }
    Some(file)
}

/// `buildContentsFromResources`.
fn contents_of(resources: Vec<Value>) -> Value {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for resource in &resources {
        let kind = text(resource, "type");
        match counts.iter_mut().find(|(k, _)| k == kind) {
            Some((_, count)) => *count += 1,
            None => counts.push((kind.to_owned(), 1)),
        }
    }
    let type_counts: Map<String, Value> = counts
        .iter()
        .map(|(kind, count)| (kind.clone(), json!(count)))
        .collect();
    counts.sort();
    let summary: Vec<String> = counts
        .iter()
        .map(|(kind, count)| format!("{count} {kind}{}", if *count == 1 { "" } else { "s" }))
        .collect();
    json!({
        "plugins": [],
        "stack_resource_count": resources.len(),
        "stack_summary": (!summary.is_empty()).then(|| summary.join(", ")),
        "type_counts": type_counts,
        "resources": resources,
        "plugin_pins": [],
        "mcp_servers": [],
    })
}

/// `hydrateStashEntry`. `None` drops the entry: it has no id, profile or date, or holds a number
/// JSON cannot write. An entry without its contents reads as one with none.
fn hydrate(raw: &JsonValue) -> Option<Value> {
    for key in ["id", "profile_name", "created_at"] {
        if !is_string(raw.get(key)) {
            return None;
        }
    }
    // `isProfileContents`: an object whose `resources` is an array.
    let contents = match raw.get("contents") {
        Some(c @ JsonValue::Object(_))
            if matches!(c.get("resources"), Some(JsonValue::Array(_))) =>
        {
            c.to_value()?
        }
        _ => contents_of(Vec::new()),
    };
    let file_changes = filtered(raw, "file_changes", |c| {
        is_string(c.get("path")) && is_string(c.get("type"))
    });
    let stashed_files = filtered(raw, "stashed_files", |f| {
        is_string(f.get("path")) && is_string(f.get("content"))
    });
    Some(json!({
        "id": raw.get("id")?.to_value()?,
        "profile_name": raw.get("profile_name")?.to_value()?,
        "created_at": raw.get("created_at")?.to_value()?,
        "contents": contents,
        "file_changes": JsonValue::Array(file_changes).to_value()?,
        "stashed_files": JsonValue::Array(stashed_files).to_value()?,
    }))
}

fn stash_path(ctx: &Ctx) -> String {
    posix_join(&[&db_rs::paths::harnesstap_dir(ctx.env), "profile-stash.json"])
}

/// The raw entries of the stash file, for a command that rewrites it. No file: no entries.
fn read_raw(path: &str) -> Outcome<Vec<JsonValue>> {
    let unreadable = || {
        failed(format!(
            "The stash file does not read as a list of entries: {path}. Fix it or move it away, then try again."
        ))
    };
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(failed(fs_layer_rs::node_error(&e, "open", path))),
    };
    let text = String::from_utf8(bytes).map_err(|_| unreadable())?;
    match js_json_rs::parse_bounded(&text) {
        Some(Ok(parsed)) => match parsed.get("entries") {
            Some(JsonValue::Array(entries)) => Ok(entries.clone()),
            _ => Err(unreadable()),
        },
        _ => Err(unreadable()),
    }
}

/// Creates the file, which must not exist, for its owner only.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(bytes)
}

/// The permission bits of a file, unless they are the usual `0644`.
#[cfg(unix)]
fn unusual_mode(path: &str) -> Option<u32> {
    let mode =
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(path).ok()?.permissions());
    Some(mode & 0o777).filter(|m| *m != 0o644)
}

#[cfg(not(unix))]
fn unusual_mode(_: &str) -> Option<u32> {
    None
}

/// Writes a stashed file back. One that has to be created gets the permissions it had, never
/// wider ones on the way; one that exists keeps its own.
fn put_back(path: &Path, content: &str, mode: Option<u32>) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let Some(mode) = mode.filter(|_| !path.exists()) else {
        return std::fs::write(path, content);
    };
    write_private(path, content.as_bytes())?;
    #[cfg(unix)]
    std::fs::set_permissions(
        path,
        std::os::unix::fs::PermissionsExt::from_mode(mode & 0o777),
    )?;
    #[cfg(not(unix))]
    let _ = mode;
    Ok(())
}

/// Replaces the stash file in one step, so a write that fails leaves it as it was.
fn write_raw(path: &str, entries: Vec<Value>) -> Outcome<()> {
    let text = emit_rs::json::to_file_string(&json!({ "entries": entries }));
    // The file a link points to, not the link.
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.into());
    let mut aside = target.clone().into_os_string();
    aside.push(format!(".{}", std::process::id()));
    let written = (|| {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Left by a process that stopped; the apply lock is held.
        let _ = std::fs::remove_file(&aside);
        write_private(Path::new(&aside), text.as_bytes())?;
        std::fs::rename(&aside, &target)
    })();
    written.map_err(|e| {
        let _ = std::fs::remove_file(&aside);
        failed(fs_layer_rs::node_error(&e, "open", path))
    })
}

/// The entries as they are in the file. One JSON cannot write back is an error, not a loss.
fn kept(entries: &[JsonValue]) -> Outcome<Vec<Value>> {
    entries
        .iter()
        .map(|e| {
            e.to_value()
                .ok_or_else(|| failed("The stash file holds a number that cannot be written back."))
        })
        .collect()
}

fn push_entry(ctx: &Ctx, entry: &Value) -> Outcome<()> {
    let path = stash_path(ctx);
    let mut entries = kept(&read_raw(&path)?)?;
    entries.insert(0, entry.clone());
    write_raw(&path, entries)
}

fn lock(ctx: &Ctx) -> Outcome<ProfileApplyLock> {
    ProfileApplyLock::acquire(ctx.env).map_err(|e| match e {
        LockRefused::Busy(message) => failed(message),
        LockRefused::Io(e) => failed(e),
    })
}

fn home_root(ctx: &Ctx) -> Outcome<String> {
    let home = crate::health::resolve_home_root_in(ctx.env);
    if home.starts_with('/') {
        Ok(home)
    } else {
        Err(failed(format!(
            "The home folder is not an absolute path: {home}"
        )))
    }
}

/// `resolveStashableActiveProfile`; its `empty` branch is unreachable, as `getActiveProfileName`
/// already reads `empty` as no profile.
fn active_profile(ctx: &Ctx, mctx: &models_rs::Ctx) -> Outcome<(String, plugin_model_rs::Plugin)> {
    let Some(name) =
        crate::library_resource_detail::active_profile_name(ctx.env).ok_or_else(unread)?
    else {
        return refused("No active profile to stash. Set one with profile use <name> first.");
    };
    match plugin_model_rs::resolve_plugin_selector(mctx, &name).map_err(failed)? {
        Some(plugin) if plugin_model_rs::profile::is_profile_plugin(&plugin) => Ok((name, plugin)),
        _ => refused(format!("Profile not found: {name}")),
    }
}

/// `readHomeFile`: the UTF-8 text of a file inside the home folder.
fn read_home_file(home: &str, path: &str) -> Option<String> {
    let full = posix_resolve(home, path);
    if !stays_inside(home, &full) {
        return None;
    }
    String::from_utf8(std::fs::read(full).ok()?).ok()
}

fn stash_entry(
    mctx: &models_rs::Ctx,
    name: &str,
    contents: Value,
    files: &[Value],
    dry_run: bool,
) -> Value {
    let changes: Vec<Value> = files
        .iter()
        .map(|file| {
            let mut change = json!({ "path": file["path"], "type": "added" });
            if let Some(platform) = file.get("platform") {
                change["platform"] = platform.clone();
            }
            change
        })
        .collect();
    json!({
        "id": if dry_run { "dry-run".to_owned() } else { mctx.ids.ulid() },
        "profile_name": name,
        "created_at": mctx.clock.now_iso(),
        "contents": contents,
        "file_changes": changes,
        "stashed_files": files,
    })
}

fn stash_result(entry: Value, name: &str, removed: &[String], dry_run: bool) -> Value {
    json!({
        "entry": entry,
        "cleared": { "dry_run": dry_run, "profile_name": name, "removed_files": removed },
    })
}

/// `listProfileStashEntries`: a file that is missing or does not parse reads as no entries.
pub fn entries(ctx: &Ctx) -> Vec<Value> {
    read_raw(&stash_path(ctx))
        .unwrap_or_default()
        .iter()
        .filter_map(hydrate)
        .collect()
}

/// `stashProfileCommand`: the live resources the active profile does not have go to the stash
/// file, then their files are removed (backed up first, as every removal is).
pub fn push(ctx: &Ctx, harness: Option<&str>, dry_run: bool) -> Outcome<Value> {
    const NOTHING: &str = "No untracked resources to stash.";
    let _lock = lock(ctx)?;
    let db = open_library(ctx.env).map_err(failed)?;
    let mctx = model(&db, ctx.env);
    let (name, profile) = active_profile(ctx, &mctx)?;
    let home = home_root(ctx)?;
    let input = Input {
        selector: name.clone(),
        project: false,
        project_path: None,
        harness: harness.filter(|h| !h.is_empty()).map(str::to_owned),
    };
    let harnesses =
        scan_targets(&mctx, input.harness.as_deref(), &home).map_err(Failure::Refused)?;
    let (origin, tracked, scanned) =
        untracked_scan(&input, ctx, &mctx, &profile).map_err(Failure::Refused)?;
    // A resource the profile has is never stashed, and one inside a shared file has no file of
    // its own to take away.
    let results = filter_results(scanned, |r| {
        let key = format!("{}:{}", text(r, "type"), text(r, "name"));
        let source = text(r, "source");
        !tracked.iter().any(|(k, _)| *k == key)
            && !is_merged_container(text(r, "type"), source, &home)
            && !is_shared_merged_config_path(&normalize_managed_path(source, Some(&home)))
            && !is_cursor_host_managed_skills_path(source)
    });
    if results.is_empty() {
        return refused(NOTHING);
    }
    let tx = db.conn.unchecked_transaction().map_err(failed)?;
    let material: Vec<_> = persist(&mctx, &results, &origin)
        .map_err(failed)?
        .into_iter()
        .filter(|r| is_material(&r.resource_type))
        .collect();
    let owned = profile_owned_paths(&mctx, &name, &home, &harnesses, SerializerTarget::Global)
        .map_err(failed)?;
    let values: Vec<Value> = material
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<_, _>>()
        .map_err(failed)?;
    let cwd = std::env::current_dir().ok();
    let generated = generate_files(
        &mctx,
        &values,
        &harnesses,
        &home,
        &GenerateFilesOptions {
            target: Some(SerializerTarget::Global),
            cwd: cwd.as_deref().and_then(Path::to_str),
            ..Default::default()
        },
    )
    .map_err(failed)?;
    let mut files: Vec<Value> = Vec::new();
    for result in &generated {
        for path in result.files.iter().map(|f| text(f, "path")) {
            let normalized = normalize_managed_path(path, Some(&home));
            if files.iter().any(|f| f["path"] == path)
                || is_cursor_host_managed_skills_path(path)
                || is_shared_merged_config_path(&normalized)
                || owned.contains(&normalized)
            {
                continue;
            }
            if let Some(mut file) = stashed_file(&home, path) {
                file["platform"] = json!(result.platform_id);
                files.push(file);
            }
        }
    }
    if files.is_empty() {
        return refused(NOTHING);
    }
    let resources = material
        .into_iter()
        .map(|r| contents(&mctx, ctx, r))
        .collect::<Result<Vec<Value>, String>>()
        .map_err(failed)?;
    let entry = stash_entry(&mctx, &name, contents_of(resources), &files, dry_run);
    let paths: Vec<String> = files.iter().map(|f| text(f, "path").to_owned()).collect();
    if dry_run {
        // Dropping the transaction leaves the library as it was.
        return Ok(stash_result(entry, &name, &paths, true));
    }
    push_entry(ctx, &entry)?;
    tx.commit().map_err(failed)?;
    let options = SafeFileRemovalOptions {
        mode: RemovalMode::Listed,
        ..Default::default()
    };
    let removal =
        remove_global_materialized_files(&mctx, &home, &paths, &options).map_err(failed)?;
    Ok(stash_result(entry, &name, &removal.removed, false))
}

/// `stashManagedDriftChanges`: the changed files go to the stash file, then those whose last
/// applied content is known get it back (the original writes what was there before that apply).
/// No path is ever removed.
pub fn stash_changes(ctx: &Ctx, changes: &[String]) -> Outcome<Value> {
    let _lock = lock(ctx)?;
    let db = open_library(ctx.env).map_err(failed)?;
    let mctx = model(&db, ctx.env);
    let (name, profile) = active_profile(ctx, &mctx)?;
    let home = home_root(ctx)?;
    let files: Vec<Value> = changes
        .iter()
        .filter_map(|path| stashed_file(&home, path))
        .collect();
    if files.is_empty() {
        return refused("No unsaved changes to stash.");
    }
    let snapshot = models_rs::global_apply_snapshot::get_latest_global_apply_snapshot_for_profile(
        &mctx, &name,
    )
    .map_err(failed)?;
    // What the last apply generated: the snapshot's `disk_files` are from before it.
    let state = snapshot.as_ref().and_then(|s| s.state.as_ref());
    let generated: Map<String, Value> = ["platform_files", "harness_files"]
        .into_iter()
        .filter_map(|key| Some((key.to_owned(), state?.get(key)?.clone())))
        .collect();
    let applied = fs_layer_rs::capture::flatten_snapshot_files(&Value::Object(generated));
    let mut previous = Vec::new();
    for path in files.iter().map(|f| text(f, "path")) {
        // An apply merges a shared file key by key: the user's own keys stay in place.
        if is_shared_merged_config_path(&normalize_managed_path(path, Some(&home))) {
            continue;
        }
        if let Some(file) = applied.iter().find(|a| a.path == path) {
            let file = fs_layer_rs::capture::as_restore_file(file);
            previous.push((
                posix_resolve(&home, path),
                file.bytes(&mctx).map_err(failed)?,
            ));
        }
    }
    let resources = crate::profile_add_resource::stack_resources(&mctx, &profile)
        .map_err(Failure::Refused)?
        .into_iter()
        .filter(|r| is_material(&r.resource_type))
        .map(|r| contents(&mctx, ctx, r))
        .collect::<Result<Vec<Value>, String>>()
        .map_err(failed)?;
    let entry = stash_entry(&mctx, &name, contents_of(resources), &files, false);
    push_entry(ctx, &entry)?;
    for (full, bytes) in previous {
        std::fs::write(&full, bytes)
            .map_err(|e| failed(fs_layer_rs::node_error(&e, "open", &full)))?;
    }
    Ok(stash_result(entry, &name, &[], false))
}

/// Whether writing `path` (with its missing folders) plainly succeeds: an existing target is a
/// writable file, else the nearest existing folder above it is a writable folder.
fn plainly_writable(path: &Path) -> bool {
    if let Ok(meta) = std::fs::metadata(path) {
        return meta.is_file() && !meta.permissions().readonly();
    }
    let mut dir = path.parent();
    while let Some(d) = dir {
        if let Ok(meta) = std::fs::metadata(d) {
            return meta.is_dir() && !meta.permissions().readonly();
        }
        dir = d.parent();
    }
    false
}

/// `popProfileStashCommand` (`remove`) and `applyProfileStashCommand`: the files of the newest
/// entry come back, and a pop then drops the entry. Nothing is written unless every path can be.
pub fn restore(ctx: &Ctx, remove: bool, dry_run: bool) -> Outcome<Value> {
    let _lock = lock(ctx)?;
    let stash = stash_path(ctx);
    let raw = read_raw(&stash)?;
    let Some((at, entry)) = raw
        .iter()
        .enumerate()
        .find_map(|(i, e)| Some((i, hydrate(e)?)))
    else {
        return refused("No stashed profile to restore.");
    };
    let home = home_root(ctx)?;
    let mut targets = Vec::new();
    for file in entry["stashed_files"].as_array().into_iter().flatten() {
        let path = text(file, "path");
        let full = posix_resolve(&home, path);
        if full == posix_resolve("/", &home) || !stays_inside(&home, &full) {
            return refused(outside(path));
        }
        if !plainly_writable(Path::new(&full)) {
            return Err(failed(format!("Cannot write the stashed file: {path}")));
        }
        let mode = file["mode"].as_u64().and_then(|m| u32::try_from(m).ok());
        targets.push((
            path.to_owned(),
            full,
            text(file, "content").to_owned(),
            mode,
        ));
    }
    let mut rest = kept(&raw)?;
    rest.remove(at);
    if !dry_run {
        let db = open_library(ctx.env).map_err(failed)?;
        let mctx = model(&db, ctx.env);
        let backup = format!("{}/{}", apply_trash_root(&mctx), mctx.ids.ulid());
        for (path, full, content, mode) in &targets {
            let target = Path::new(full);
            let written = match target.exists() {
                true => restore_file(&backup, path, target, content.as_bytes()),
                false => put_back(target, content, *mode),
            };
            written
                .map_err(|e| failed(fs_layer_rs::node_error(&e, "open", path)))?;
        }
        if remove {
            write_raw(&stash, rest)?;
        }
    }
    let restored: Vec<&str> = targets.iter().map(|(p, ..)| p.as_str()).collect();
    Ok(json!({
        "entry": entry,
        "restored": {
            "dry_run": dry_run,
            "profile_name": entry["profile_name"],
            "restored_files": restored,
            "cancelled": false,
        },
        "removed": remove && !dry_run,
    }))
}

fn answer(status: u16, body: &Value) -> Response {
    let mut response = Response::json(status, &Value::Null);
    response.body = emit_rs::json::stringify(body, "").into_bytes();
    response
}

fn respond(outcome: Outcome<Value>) -> Response {
    let status = match &outcome {
        Ok(result) => return answer(200, result),
        Err(Failure::Refused(_)) => 400,
        Err(Failure::Failed(_)) => 500,
    };
    let message = outcome.as_ref().err().map(Failure::message);
    answer(
        status,
        &json!({ "error": "stash_failed", "message": message }),
    )
}

pub(crate) fn handle_stash_list(request: &Request, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    answer(200, &json!({ "entries": entries(ctx) }))
}

/// The shared prologue: the token, a running switch, `invalid_json` (a body is read unless
/// `content-length` is `0`). Gives the body's `harness`.
fn prologue(request: &Request, ctx: &Ctx) -> Result<Option<String>, Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Err(denied);
    }
    if crate::switch::in_progress(ctx) {
        return Err(crate::switch::busy());
    }
    if request.header("content-length") == Some("0") {
        return Ok(None);
    }
    match request_json(request) {
        Some(body) => Ok(match body.get("harness") {
            Some(JsonValue::String(harness)) => Some(harness.to_string()),
            _ => None,
        }),
        None => Err(answer(400, &json!({ "error": "invalid_json" }))),
    }
}

/// `POST /v1/profiles/stash` (`handleProfileStashPush`).
pub(crate) fn handle_stash_push(request: &Request, ctx: &Ctx) -> Response {
    match prologue(request, ctx) {
        Ok(harness) => respond(push(ctx, harness.as_deref(), false)),
        Err(response) => response,
    }
}

/// `POST /v1/profiles/stash/pop` (`handleProfileStashPop`) and, with `remove` false,
/// `POST /v1/profiles/stash/apply`.
pub(crate) fn handle_stash_restore(request: &Request, ctx: &Ctx, remove: bool) -> Response {
    match prologue(request, ctx) {
        Ok(_) => respond(restore(ctx, remove, false)),
        Err(response) => response,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRY: &str = r#""id":"i","profile_name":"p","created_at":"c""#;

    struct Home {
        root: std::path::PathBuf,
        state: crate::state::AgentState,
    }

    impl Home {
        fn new(name: &str) -> Home {
            let root =
                std::env::temp_dir().join(format!("agent-rs-stash-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("home/.claude/dir")).unwrap();
            // The scan needs the real path of the home folder.
            let root = std::fs::canonicalize(&root).unwrap();
            let home = Home {
                root,
                state: Default::default(),
            };
            home.with(|ctx| crate::boot::boot(ctx.env).map(|_| ()).unwrap());
            home
        }

        fn at(&self, path: &str) -> std::path::PathBuf {
            self.root.join("home").join(path)
        }

        fn write(&self, path: &str, text: impl AsRef<[u8]>) {
            let path = self.at(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        fn read(&self, path: &str) -> Option<String> {
            std::fs::read_to_string(self.at(path)).ok()
        }

        fn with<T>(&self, run: impl FnOnce(&Ctx) -> T) -> T {
            let home = self
                .at("")
                .to_string_lossy()
                .trim_end_matches('/')
                .to_owned();
            let env = |name: &str| (name == "HOME").then(|| home.clone());
            run(&Ctx {
                token: "t",
                port: 0,
                version: "0",
                first_run: false,
                state: &self.state,
                env: &env,
            })
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    const STASH: &str = ".harnesstap/profile-stash.json";
    const LOCK: &str = ".harnesstap/profile-apply.lock";
    const SKILL: &str = "---\nname: mine\ndescription: d\n---\n\nBody\n";

    #[test]
    fn an_entry_without_contents_has_none() {
        for contents in [
            "",
            r#","contents":{}"#,
            r#","contents":{"resources":{}}"#,
            r#","contents":[]"#,
        ] {
            let raw = js_json_rs::parse_bounded(&format!("{{{ENTRY}{contents}}}"))
                .unwrap()
                .unwrap();
            assert_eq!(
                hydrate(&raw).unwrap()["contents"],
                contents_of(Vec::new()),
                "{contents}"
            );
        }
    }

    #[test]
    fn contents_are_counted_and_summed_up_by_type() {
        let of = |kind: &str| json!({ "type": kind });
        let contents = contents_of(vec![of("skill"), of("agent"), of("skill")]);
        assert_eq!(contents["stack_summary"], "1 agent, 2 skills");
        assert_eq!(contents["type_counts"], json!({ "skill": 2, "agent": 1 }));
        assert_eq!(contents_of(Vec::new())["stack_summary"], Value::Null);
    }

    #[test]
    fn an_odd_stash_file_lists_nothing_and_is_never_written_over() {
        let home = Home::new("odd");
        home.write(".claude/skills/mine/SKILL.md", SKILL);
        let deep = "[".repeat(200_000);
        for text in ["null", "[]", r#"{"entries":{}}"#, "\"s\"", "{", &deep] {
            home.write(STASH, text);
            home.with(|ctx| {
                assert_eq!(entries(ctx), Vec::<Value>::new());
                assert!(matches!(push(ctx, None, false), Err(Failure::Failed(_))));
                assert!(matches!(restore(ctx, true, false), Err(Failure::Failed(_))));
            });
            assert_eq!(home.read(STASH).as_deref(), Some(text));
        }
        assert!(home.read(".claude/skills/mine/SKILL.md").is_some());
        assert!(!home.at(LOCK).exists());
    }

    #[test]
    fn a_push_takes_the_untracked_files_away_and_a_pop_brings_them_back() {
        let home = Home::new("round");
        let settings = r#"{"env":{"A":"b"}}"#;
        home.write(".claude/skills/mine/SKILL.md", SKILL);
        home.write(".claude/settings.json", settings);
        // An entry this version does not read is kept as it is.
        home.write(STASH, r#"{"entries":[{"later":true}]}"#);

        let would = home.with(|ctx| push(ctx, None, true)).unwrap();
        assert_eq!(would["entry"]["id"], "dry-run");
        assert!(home.read(".claude/skills/mine/SKILL.md").is_some());
        assert_eq!(
            home.read(STASH).as_deref(),
            Some(r#"{"entries":[{"later":true}]}"#)
        );

        let pushed = home.with(|ctx| push(ctx, None, false)).unwrap();
        assert_eq!(
            pushed["cleared"]["removed_files"],
            would["cleared"]["removed_files"]
        );
        assert_eq!(pushed["entry"]["contents"]["stack_summary"], "1 skill");
        assert_eq!(home.read(".claude/skills/mine/SKILL.md"), None);
        assert_eq!(
            home.read(".claude/settings.json").as_deref(),
            Some(settings)
        );
        assert!(matches!(
            home.with(|ctx| push(ctx, None, false)),
            Err(Failure::Refused(_))
        ));

        let kept = home.read(STASH);
        let shown = home.with(|ctx| restore(ctx, true, true)).unwrap();
        assert_eq!(shown["removed"], false);
        assert_eq!(home.read(STASH), kept);
        assert_eq!(home.read(".claude/skills/mine/SKILL.md"), None);

        let applied = home.with(|ctx| restore(ctx, false, false)).unwrap();
        assert_eq!(applied["removed"], false);
        assert_eq!(home.read(STASH), kept);
        assert_eq!(
            home.read(".claude/skills/mine/SKILL.md").as_deref(),
            Some(SKILL)
        );

        let popped = home.with(|ctx| restore(ctx, true, false)).unwrap();
        assert_eq!(popped["entry"], pushed["entry"]);
        assert_eq!(
            home.read(".claude/skills/mine/SKILL.md").as_deref(),
            Some(SKILL)
        );
        let left: Value = serde_json::from_str(&home.read(STASH).unwrap()).unwrap();
        assert_eq!(left, json!({ "entries": [{ "later": true }] }));
        assert!(!home.at(LOCK).exists());
    }

    #[cfg(unix)]
    #[test]
    fn the_stash_is_private_and_a_file_comes_back_with_its_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let home = Home::new("modes");
        let skill = ".claude/skills/mine/SKILL.md";
        let mode = |path: &str| {
            std::fs::metadata(home.at(path))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        let set = |path: &str, mode: u32| {
            std::fs::set_permissions(home.at(path), std::fs::Permissions::from_mode(mode)).unwrap();
        };
        home.write(skill, SKILL);
        set(skill, 0o600);
        // A stash file others could read is narrowed.
        home.write(STASH, r#"{"entries":[]}"#);
        set(STASH, 0o644);
        home.with(|ctx| push(ctx, None, false)).unwrap();
        assert_eq!(home.read(skill), None);
        assert_eq!(mode(STASH), 0o600);
        home.with(|ctx| restore(ctx, false, false)).unwrap();
        assert_eq!(mode(skill), 0o600);
        // A file that is there keeps its own.
        set(skill, 0o640);
        home.with(|ctx| restore(ctx, true, false)).unwrap();
        assert_eq!((mode(skill), mode(STASH)), (0o640, 0o600));
    }

    #[test]
    fn changed_files_are_stashed_and_never_removed() {
        let home = Home::new("changes");
        home.write(".claude/CLAUDE.md", "mine\n");
        home.write(".claude/image.bin", [0xff, 0xfe]);
        let paths = |list: &[&str]| list.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>();
        home.with(|ctx| {
            for none in [&["../x", ".claude/missing", ".claude/image.bin"][..], &[]] {
                assert!(matches!(
                    stash_changes(ctx, &paths(none)),
                    Err(Failure::Refused(_))
                ));
            }
            let stashed = stash_changes(ctx, &paths(&[".claude/CLAUDE.md"])).unwrap();
            assert_eq!(stashed["entry"]["stashed_files"][0]["content"], "mine\n");
        });
        assert_eq!(home.read(".claude/CLAUDE.md").as_deref(), Some("mine\n"));
    }

    #[test]
    fn a_refused_restore_touches_nothing() {
        let home = Home::new("refused");
        std::fs::create_dir(home.root.join("outside")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(home.root.join("outside"), home.at(".claude/link")).unwrap();
        let outside = home.root.join("outside/x").to_string_lossy().into_owned();
        for path in ["../escape", &outside, "", ".claude/link/x", ".claude/dir"] {
            let text = format!(
                r#"{{"entries":[{{{ENTRY},"stashed_files":[{{"path":".claude/ok.md","content":"x"}},{{"path":{},"content":"x"}}]}}]}}"#,
                Value::from(path),
            );
            home.write(STASH, &text);
            assert!(
                home.with(|ctx| restore(ctx, true, false)).is_err(),
                "{path}"
            );
            assert_eq!(home.read(STASH).as_deref(), Some(text.as_str()));
        }
        assert!(!home.root.join("escape").exists() && !home.root.join("outside/x").exists());
        assert!(!home.at(".claude/ok.md").exists() && !home.at(LOCK).exists());

        // Another process holds the lock.
        home.write(LOCK, "1\n");
        for path in ["/v1/profiles/stash", "/v1/profiles/stash/pop"] {
            let request = Request {
                method: "POST".into(),
                target: path.into(),
                headers: vec![("Authorization".into(), "Bearer t".into())],
                body: b"{}".to_vec(),
            };
            let response = home.with(|ctx| crate::handle(&request, ctx)).unwrap();
            assert_eq!(response.status, 500, "{path}");
        }
        assert_eq!(home.read(LOCK).as_deref(), Some("1\n"));
    }
}
