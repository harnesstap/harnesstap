//! `/v1/profiles/stash`, `/stash/pop` and `/stash/apply` (`src/agent/profile-stash-handlers.ts`,
//! `src/services/profile-stash.ts`, the capture of `src/services/profile-untracked-resources.ts`):
//! the resources in the home the active profile does not have, set aside and put back.
//!
//! What a stash never touches: a file the profile wrote, a config file other settings live in, a
//! file reached through a link and a file that is not text. The stash entry is written before the
//! files are removed. A restore checks every file before it writes one, keeps a copy of what it
//! replaces in `~/.harnesstap/trash`, and drops the entry last.

use std::path::Path;

use fs_layer_rs::safe_removal::{
    RemovalMode, SafeFileRemovalOptions, apply_trash_root, is_symlink_path,
};
use js_json_rs::JsonValue;
use serde_json::{Value, json};
use serializers_rs::applier::{GenerateFilesOptions, generate_files};
use serializers_rs::base::SerializerTarget;
use serializers_rs::materialize::{
    assert_materialized_path_is_safe, is_cursor_host_managed_skills_path,
    remove_global_materialized_files,
};
use serializers_rs::profile_owned_paths::{normalize_managed_path, profile_owned_paths};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::profile_add_resource::{self as add, Thrown};
use crate::profile_discard::{Input, is_material, is_merged_container, lock_home, plain, text};
use crate::{Ctx, Request, Response, profile_contents};

/// What went wrong with a stash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StashErrorKind {
    /// Nothing to stash or restore, or a refusal (`ProfileStashError`): the caller's 400.
    Stash,
    /// Anything else.
    Other,
}

#[derive(Debug)]
pub(crate) struct StashError {
    pub(crate) kind: StashErrorKind,
    pub(crate) message: String,
}

fn refusal(message: impl Into<String>) -> StashError {
    StashError {
        kind: StashErrorKind::Stash,
        message: message.into(),
    }
}

fn other(message: impl std::fmt::Display) -> StashError {
    StashError {
        kind: StashErrorKind::Other,
        message: plain(message),
    }
}

fn is_string(value: Option<&JsonValue>) -> bool {
    matches!(value, Some(JsonValue::String(_)))
}

/// `entry.<key>` when it is an array, kept to the items `keep` accepts; `[]` otherwise.
fn filtered(entry: &JsonValue, key: &str, keep: impl Fn(&JsonValue) -> bool) -> JsonValue {
    JsonValue::Array(match entry.get(key) {
        Some(JsonValue::Array(items)) => items.iter().filter(|i| keep(i)).cloned().collect(),
        _ => Vec::new(),
    })
}

fn to_value(value: &JsonValue) -> Thrown<Value> {
    value
        .to_value()
        .ok_or_else(|| "The stash file holds a number that cannot be read".to_owned())
}

/// Rebuilds the contents of an entry that lacks them, from the name of its profile.
type Rebuild<'a> = &'a dyn Fn(&str) -> Thrown<Value>;

/// `hydrateStashEntry`: `None` drops the entry.
fn hydrate(raw: &JsonValue, rebuild: Rebuild) -> Thrown<Option<Value>> {
    let (id, name, created) = (
        raw.get("id"),
        raw.get("profile_name"),
        raw.get("created_at"),
    );
    let (Some(JsonValue::String(id)), Some(JsonValue::String(name)), Some(JsonValue::String(at))) =
        (id, name, created)
    else {
        return Ok(None);
    };
    // `isProfileContents`: an object whose `resources` is an array.
    let contents = match raw.get("contents") {
        Some(c @ JsonValue::Object(_))
            if matches!(c.get("resources"), Some(JsonValue::Array(_))) =>
        {
            to_value(c)?
        }
        _ => rebuild(name)?,
    };
    let file_changes = filtered(raw, "file_changes", |c| {
        is_string(c.get("path")) && is_string(c.get("type"))
    });
    let stashed_files = filtered(raw, "stashed_files", |f| {
        is_string(f.get("path")) && is_string(f.get("content"))
    });
    Ok(Some(json!({
        "id": id,
        "profile_name": name,
        "created_at": at,
        "contents": contents,
        "file_changes": to_value(&file_changes)?,
        "stashed_files": to_value(&stashed_files)?,
    })))
}

/// `buildProfileContents(name) ?? emptyProfileContents()`.
fn rebuild_contents(ctx: &Ctx, name: &str) -> Thrown<Value> {
    let db = open_library(ctx.env).map_err(plain)?;
    let built = profile_contents::build(&model(&db, ctx.env), ctx, name)?;
    Ok(built.unwrap_or_else(|| profile_contents::from_resources(Vec::new())))
}

/// `readProfileStashFile().entries`. A missing, unreadable or unparseable file, or one
/// without an `entries` array, reads as no entries.
fn list_entries(path: &str, rebuild: Rebuild) -> Thrown<Vec<Value>> {
    let Ok(bytes) = std::fs::read(path) else {
        return Ok(Vec::new());
    };
    let text = String::from_utf8_lossy(&bytes);
    let Some(Ok(parsed)) = js_json_rs::parse_bounded(&text) else {
        return Ok(Vec::new());
    };
    let Some(JsonValue::Array(entries)) = parsed.get("entries") else {
        return Ok(Vec::new());
    };
    let hydrated: Thrown<Vec<_>> = entries.iter().map(|e| hydrate(e, rebuild)).collect();
    Ok(hydrated?.into_iter().flatten().collect())
}

/// The entries as the file has them, for a change to it. A file that a rewrite would lose
/// something of is refused.
fn entries_to_change(path: &str) -> Thrown<Vec<JsonValue>> {
    let refused = |why: &str| {
        Err(format!(
            "The stash file {why}, so it was left as it is: {path}"
        ))
    };
    if is_symlink_path(path) {
        return refused("is a link");
    }
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(fs_layer_rs::node_error(&e, "open", path)),
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return refused("is not valid text");
    };
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let Some(Ok(parsed)) = js_json_rs::parse_bounded(&text) else {
        return refused("cannot be read");
    };
    let Some(JsonValue::Array(entries)) = parsed.get("entries") else {
        return refused("has no entries");
    };
    let broken = |s: &str| s.matches('\u{FFFD}').count();
    let rewritten = emit_rs::json::stringify(&to_value(&JsonValue::Array(entries.clone()))?, "");
    if broken(&rewritten) > broken(&text) {
        return refused("holds characters that are not valid text");
    }
    Ok(entries.clone())
}

/// `writeProfileStashFile`, through a new file: a failure leaves the old one whole.
fn write_entries(path: &str, entries: &[Value]) -> Thrown<()> {
    let failed = |e: std::io::Error| fs_layer_rs::node_error(&e, "open", path);
    let text = emit_rs::json::to_file_string(&json!({ "entries": entries }));
    let new = format!("{path}.{}.tmp", std::process::id());
    if let Some(dir) = Path::new(path).parent() {
        std::fs::create_dir_all(dir).map_err(failed)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    if let Ok(meta) = std::fs::metadata(path) {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(meta.permissions().mode() & 0o777);
    }
    let _ = std::fs::remove_file(&new);
    let written = options
        .open(&new)
        .and_then(|mut file| {
            std::io::Write::write_all(&mut file, text.as_bytes())?;
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&new, path));
    written.map_err(|e| {
        let _ = std::fs::remove_file(&new);
        failed(e)
    })
}

fn stash_path(ctx: &Ctx) -> String {
    db_rs::paths::posix_join(&[&db_rs::paths::harnesstap_dir(ctx.env), "profile-stash.json"])
}

/// A stash that was taken: `StashProfileResult`.
#[derive(Debug)]
pub(crate) struct Stashed {
    pub(crate) entry: Value,
    dry_run: bool,
    removed_files: Vec<String>,
}

impl Stashed {
    pub(crate) fn to_value(&self) -> Value {
        json!({
            "entry": self.entry,
            "cleared": {
                "dry_run": self.dry_run,
                "profile_name": self.entry["profile_name"],
                "removed_files": self.removed_files,
            },
        })
    }
}

/// `stashProfileCommand` without its lock, which the caller holds: sets aside what the active
/// profile does not have. A dry run changes nothing.
pub(crate) fn stash_profile(
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    harness: Option<&str>,
    dry_run: bool,
) -> Result<Stashed, StashError> {
    // `getActiveProfileName` reads the built-in `empty` as no profile.
    let name = plugin_model_rs::profile::active_profile_name(ctx.env)
        .ok_or_else(|| other("The active profile cannot be read"))?
        .ok_or_else(|| {
            refusal("No active profile to stash. Set one with profile use <name> first.")
        })?;
    let stash = stash_path(ctx);
    let old = if dry_run {
        Vec::new()
    } else {
        entries_to_change(&stash).map_err(other)?
    };
    let home = add::home_root(ctx).map_err(other)?;

    // The library writes of a dry run, and of a capture that fails, are rolled back.
    let tx = mctx.db.conn.unchecked_transaction().map_err(other)?;
    let (resources, files) = capture(ctx, mctx, &name, harness, &home).map_err(refusal)?;
    if resources.is_empty() || files.is_empty() {
        return Err(refusal("No untracked resources to stash."));
    }
    let paths: Vec<String> = files.iter().map(|f| text(f, "path").to_owned()).collect();
    let changes: Vec<Value> = files
        .iter()
        .map(|f| json!({ "path": f["path"], "type": "added", "platform": f["platform"] }))
        .collect();
    let entry = json!({
        "id": if dry_run { "dry-run".to_owned() } else { mctx.ids.ulid() },
        "profile_name": name,
        "created_at": mctx.clock.now_iso(),
        "contents": profile_contents::from_resources(resources),
        "file_changes": changes,
        "stashed_files": files,
    });
    if dry_run {
        return Ok(Stashed {
            entry,
            dry_run,
            removed_files: paths,
        });
    }
    tx.commit().map_err(other)?;

    let mut entries = vec![entry.clone()];
    for raw in &old {
        entries.push(to_value(raw).map_err(other)?);
    }
    write_entries(&stash, &entries).map_err(other)?;
    let options = SafeFileRemovalOptions {
        mode: RemovalMode::Listed,
        ..Default::default()
    };
    let removal = remove_global_materialized_files(mctx, &home, &paths, &options);
    let removed_files: Vec<String> = paths
        .iter()
        .filter(|p| std::fs::symlink_metadata(format!("{home}/{p}")).is_err())
        .cloned()
        .collect();
    if removed_files.is_empty() {
        // Nothing left the home, so nothing is stashed.
        let old = entries.split_off(1);
        write_entries(&stash, &old).map_err(other)?;
        return Err(match removal {
            Err(e) => other(e),
            Ok(done) => other(
                done.skipped
                    .first()
                    .map_or("The files could not be removed", |s| s.message.as_str()),
            ),
        });
    }
    Ok(Stashed {
        entry,
        dry_run,
        removed_files,
    })
}

/// `captureUntrackedResourcesForStash`: the resources and `{ path, content, platform }` of their
/// files, as they are on disk.
fn capture(
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    name: &str,
    harness: Option<&str>,
    home: &str,
) -> Thrown<(Vec<Value>, Vec<Value>)> {
    let profile = plugin_model_rs::resolve_plugin_selector(mctx, name)
        .map_err(plain)?
        .filter(plugin_model_rs::profile::is_profile_plugin)
        .ok_or_else(|| format!("Profile not found: {name}"))?;
    let harnesses = add::scan_targets(mctx, harness, home)?;
    let input = Input {
        selector: name.to_owned(),
        project: false,
        project_path: None,
        harness: harness.map(str::to_owned),
    };
    let tracked = add::tracked_map(mctx, &profile)?;
    let scanned = add::scan(&input, mctx, home, harness)?;
    let untracked = add::not_staged(&input, mctx, home, scanned, &tracked, add::Mode::Untracked)?;
    let untracked = add::filter_results(untracked, |resource| {
        let source = text(resource, "source");
        !is_merged_container(text(resource, "type"), source, home)
            && !is_cursor_host_managed_skills_path(source)
            && !add::is_shared_config_path(&normalize_managed_path(source, Some(home)))
    });
    if untracked.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let resolved: Vec<_> = add::persist(mctx, &untracked, home)?
        .into_iter()
        .filter(|r| is_material(&r.resource_type))
        .collect();
    let values = resolved
        .iter()
        .map(|r| serde_json::to_value(r).map_err(plain))
        .collect::<Thrown<Vec<Value>>>()?;
    let options = GenerateFilesOptions {
        target: Some(SerializerTarget::Global),
        cwd: Some(home),
        ..Default::default()
    };
    let generated = generate_files(mctx, &values, &harnesses, home, &options).map_err(plain)?;
    let owned = profile_owned_paths(mctx, name, home, &harnesses, SerializerTarget::Global)
        .map_err(plain)?;
    let mut files: Vec<Value> = Vec::new();
    for result in &generated {
        for file in &result.files {
            let path = normalize_managed_path(text(file, "path"), Some(home));
            if files.iter().any(|f| f["path"] == *path)
                || owned.contains(&path)
                || is_cursor_host_managed_skills_path(&path)
                || add::is_shared_config_path(&path)
            {
                continue;
            }
            if let Some(content) = plain_text_file(home, &path) {
                files.push(json!({
                    "path": path,
                    "content": content,
                    "platform": result.platform_id,
                }));
            }
        }
    }
    let resources = resolved
        .into_iter()
        .map(|r| add::contents(mctx, ctx, r))
        .collect::<Thrown<Vec<Value>>>()?;
    Ok((resources, files))
}

/// The text of a file that is at `path` in the home itself, not behind a link: removing one that
/// is would remove the file of another harness, or of the profile.
fn plain_text_file(home: &str, path: &str) -> Option<String> {
    let full = assert_materialized_path_is_safe(home, path).ok()?;
    let real_home = std::fs::canonicalize(home).ok()?;
    if std::fs::canonicalize(&full).ok()? != real_home.join(path)
        || !std::fs::symlink_metadata(&full).ok()?.is_file()
    {
        return None;
    }
    String::from_utf8(std::fs::read(&full).ok()?).ok()
}

/// `popProfileStashCommand`, or `applyProfileStashCommand` when `remove` is false. The caller
/// holds the lock.
fn restore(ctx: &Ctx, mctx: &models_rs::Ctx, remove: bool) -> Result<Value, StashError> {
    let stash = stash_path(ctx);
    let mut raw = entries_to_change(&stash).map_err(refusal)?;
    let rebuild = |name: &str| rebuild_contents(ctx, name);
    let mut found = None;
    for (at, entry) in raw.iter().enumerate() {
        if let Some(entry) = hydrate(entry, &rebuild).map_err(other)? {
            found = Some((at, entry));
            break;
        }
    }
    let Some((at, entry)) = found else {
        return Err(refusal("No stashed profile to restore."));
    };
    raw.remove(at);
    let left = raw.iter().map(to_value).collect::<Thrown<Vec<_>>>();
    let left = left.map_err(other)?;

    let home = add::home_root(ctx).map_err(other)?;
    let mut targets = Vec::new();
    for file in entry["stashed_files"].as_array().into_iter().flatten() {
        let (path, content) = (text(file, "path"), text(file, "content"));
        let full = assert_materialized_path_is_safe(&home, path).map_err(|e| refusal(plain(e)))?;
        if !plainly_writable(Path::new(&full)) {
            return Err(refusal(format!(
                "Cannot restore {path}: it is a link, a folder or cannot be written"
            )));
        }
        targets.push((path, full, content));
    }
    let backup = format!("{}/{}", apply_trash_root(mctx), mctx.ids.ulid());
    for (path, full, content) in &targets {
        restore_file(&backup, path, Path::new(full), content.as_bytes())
            .map_err(|e| other(fs_layer_rs::node_error(&e, "open", full)))?;
    }
    if remove {
        write_entries(&stash, &left).map_err(other)?;
    }
    let restored: Vec<&str> = targets.iter().map(|(path, _, _)| *path).collect();
    Ok(json!({
        "entry": entry,
        "restored": {
            "dry_run": false,
            "profile_name": entry["profile_name"],
            "restored_files": restored,
            "cancelled": false,
        },
        "removed": remove,
    }))
}

/// Writes one file back, with a copy of a different one it replaces.
pub(crate) fn restore_file(
    backup: &str,
    path: &str,
    full: &Path,
    content: &[u8],
) -> std::io::Result<()> {
    if full.exists() {
        if std::fs::read(full)? == content {
            return Ok(());
        }
        let kept = Path::new(backup).join(path);
        std::fs::create_dir_all(kept.parent().unwrap_or(Path::new(backup)))?;
        std::fs::copy(full, kept)?;
    } else if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(full, content)
}

/// Whether writing `path` plainly succeeds: an existing target is a writable file, else the
/// nearest existing folder above it is a writable folder. A link is neither.
pub(crate) fn plainly_writable(path: &Path) -> bool {
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        return meta.is_file() && !meta.permissions().readonly();
    }
    path.ancestors()
        .skip(1)
        .find_map(|dir| std::fs::metadata(dir).ok())
        .is_some_and(|meta| meta.is_dir() && !meta.permissions().readonly())
}

fn answer(status: u16, body: &Value) -> Response {
    let mut response = Response::json(status, &Value::Null);
    response.body = emit_rs::json::stringify(body, "").into_bytes();
    response
}

fn failed(error: &StashError) -> Response {
    let status = match error.kind {
        StashErrorKind::Stash => 400,
        StashErrorKind::Other => 500,
    };
    answer(
        status,
        &json!({ "error": "stash_failed", "message": error.message }),
    )
}

pub(crate) fn handle_stash_list(request: &Request, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    match list_entries(&stash_path(ctx), &|name| rebuild_contents(ctx, name)) {
        Ok(entries) => answer(200, &json!({ "entries": entries })),
        Err(message) => failed(&other(message)),
    }
}

/// What the three changing routes share: the token, a running switch, `invalid_json` (a body is
/// read unless `content-length` is `0`), then `work` with the `harness` under the lock.
fn change(
    request: &Request,
    ctx: &Ctx,
    work: impl FnOnce(&models_rs::Ctx, Option<&str>) -> Result<Value, StashError>,
) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    if crate::switch::in_progress(ctx) {
        return switch_in_progress();
    }
    let body = if request.header("content-length") == Some("0") {
        JsonValue::Object(Vec::new())
    } else {
        match request_json(request) {
            Some(body) => body,
            None => return answer(400, &json!({ "error": "invalid_json" })),
        }
    };
    let harness = match body.get("harness") {
        Some(JsonValue::String(harness)) if !harness.is_empty() => Some(harness.as_str()),
        _ => None,
    };
    let run = || {
        let _lock = lock_home(ctx).map_err(other)?;
        let db = open_library(ctx.env).map_err(other)?;
        work(&model(&db, ctx.env), harness)
    };
    match run() {
        Ok(done) => answer(200, &done),
        Err(e) => failed(&e),
    }
}

/// The answer of a route that writes what a running switch writes.
pub(crate) fn switch_in_progress() -> Response {
    answer(
        409,
        &json!({
            "error": "switch_in_progress",
            "message": "Another profile switch is already running",
        }),
    )
}

pub(crate) fn handle_stash_push(request: &Request, ctx: &Ctx) -> Response {
    change(request, ctx, |mctx, harness| {
        stash_profile(ctx, mctx, harness, false).map(|stashed| stashed.to_value())
    })
}

pub(crate) fn handle_stash_pop(request: &Request, ctx: &Ctx) -> Response {
    change(request, ctx, |mctx, _| restore(ctx, mctx, true))
}

pub(crate) fn handle_stash_apply(request: &Request, ctx: &Ctx) -> Response {
    change(request, ctx, |mctx, _| restore(ctx, mctx, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Home;

    const ENTRY: &str = r#""id":"i","profile_name":"p","created_at":"c""#;
    const STASH: &str = ".harnesstap/profile-stash.json";
    const SKILL: &str = ".claude/skills/alpha/SKILL.md";
    const SKILL_TEXT: &str = "---\nname: alpha\n---\n\nMine.\n";
    const PUSH: &str = "/v1/profiles/stash";
    const POP: &str = "/v1/profiles/stash/pop";
    const APPLY: &str = "/v1/profiles/stash/apply";

    fn home(name: &str) -> Home {
        let home = Home::new(name);
        home.profile("01JDT000000000000000000001", "work", true);
        home
    }

    fn stash_of(files: &Value) -> String {
        format!(
            r#"{{"entries":[{{{ENTRY},"contents":{{"resources":[]}},"stashed_files":{files}}}]}}"#
        )
    }

    #[test]
    fn a_list_reads_what_it_can() {
        let home = home("stash-list");
        for text in ["null", "[]", r#"{"entries":{}}"#, "{", "\"s\""] {
            home.write(STASH, text);
            assert_eq!(
                home.json("GET", PUSH, ""),
                (200, json!({"entries": []})),
                "{text}"
            );
        }
        // An entry without contents gets those of its profile, or empty ones.
        home.write(
            STASH,
            &format!(r#"{{"entries":[{{"id":1}},{{{ENTRY},"contents":[]}}]}}"#),
        );
        let (_, body) = home.json("GET", PUSH, "");
        assert_eq!(body["entries"].as_array().unwrap().len(), 1);
        assert_eq!(body["entries"][0]["contents"]["stack_resource_count"], 0);
        home.write(
            STASH,
            &format!(r#"{{"entries":[{{{ENTRY},"contents":{{"resources":[1e999]}}}}]}}"#),
        );
        assert_eq!(home.held("GET", PUSH, ""), Some(500));
    }

    #[test]
    fn a_stash_leaves_and_comes_back() {
        let home = home("stash-round");
        home.write(SKILL, SKILL_TEXT);
        let mcp = r#"{"mcpServers":{"one":{"command":"a"}}}"#;
        home.write(".claude.json", mcp);
        let kept = r#"{"id":7,"kept":true}"#;
        home.write(STASH, &format!(r#"{{"entries":[{kept}]}}"#));

        let (status, body) = home.json("POST", PUSH, "{}");
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["cleared"]["removed_files"], json!([SKILL]));
        assert_eq!(body["entry"]["stashed_files"][0]["content"], SKILL_TEXT);
        assert_eq!(
            body["entry"]["contents"]["type_counts"],
            json!({"skill": 1})
        );
        assert!(home.read(SKILL).is_none());
        assert_eq!(home.read(".claude.json").as_deref(), Some(mcp));
        assert_eq!(home.held("POST", PUSH, "{}"), Some(400));

        // A file made meanwhile is kept aside, not lost.
        home.write(SKILL, "other");
        let (status, body) = home.json("POST", APPLY, "{}");
        assert_eq!((status, &body["removed"]), (200, &json!(false)), "{body}");
        assert_eq!(home.read(SKILL).as_deref(), Some(SKILL_TEXT));
        let trash = std::fs::read_dir(home.dot().join("trash")).unwrap();
        let copies: Vec<String> = trash
            .filter_map(|d| std::fs::read_to_string(d.unwrap().path().join(SKILL)).ok())
            .collect();
        assert!(copies.contains(&"other".to_owned()), "{copies:?}");

        let (status, body) = home.json("POST", POP, "{}");
        assert_eq!((status, &body["removed"]), (200, &json!(true)));
        let left: Value = serde_json::from_str(&home.read(STASH).unwrap()).unwrap();
        assert_eq!(left["entries"].to_string(), format!("[{kept}]"));
        assert_eq!(home.held("POST", POP, "{}"), Some(400));
    }

    #[cfg(unix)]
    #[test]
    fn a_stash_leaves_links_and_files_that_are_not_text() {
        let home = home("stash-links");
        home.write("notes/SKILL.md", SKILL_TEXT);
        std::fs::create_dir_all(home.at(".claude/skills")).unwrap();
        std::os::unix::fs::symlink(home.at("notes"), home.at(".claude/skills/alpha")).unwrap();
        assert_eq!(home.call("POST", PUSH, "{}"), Some(400));
        assert_eq!(home.read("notes/SKILL.md").as_deref(), Some(SKILL_TEXT));
        assert!(home.read(STASH).is_none());
    }

    #[test]
    fn a_refused_restore_touches_nothing() {
        let home = home("stash-refused");
        std::fs::create_dir_all(home.at(".claude/dir")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/nowhere/at/all", home.at(".claude/link.md")).unwrap();
        let good = json!({"path": ".claude/ok.md", "content": "x"});
        for path in [
            "../escape",
            "/tmp/agent-rs-outside",
            ".claude/dir",
            ".claude/link.md",
            "",
        ] {
            let files = json!([good, {"path": path, "content": "x"}]);
            home.write(STASH, &stash_of(&files));
            for route in [POP, APPLY] {
                assert_eq!(home.held("POST", route, "{}"), Some(400), "{path}");
            }
        }
        // A stash file that cannot be read whole is never rewritten.
        home.write(SKILL, SKILL_TEXT);
        let lone = stash_of(&json!([good])).replace("\"x\"", "\"\\ud800\"");
        for text in ["{", "[]", lone.as_str()] {
            home.write(STASH, text);
            assert_eq!(home.held("POST", POP, "{}"), Some(400), "{text}");
            assert_eq!(home.held("POST", PUSH, "{}"), Some(500), "{text}");
        }
        std::fs::remove_file(home.at(STASH)).unwrap();
        home.write(
            ".harnesstap/profile-apply.lock",
            &format!("{}\n", std::process::id()),
        );
        assert_eq!(home.held("POST", PUSH, "{}"), Some(500));
        assert_eq!(home.held("POST", PUSH, "{"), Some(400));
        std::fs::remove_file(home.at(".harnesstap/profile-apply.lock")).unwrap();
        std::fs::remove_file(home.at(".harnesstap/active-profile.json")).unwrap();
        assert_eq!(
            home.json("POST", PUSH, "{}").1["message"],
            "No active profile to stash. Set one with profile use <name> first."
        );
    }

    #[test]
    fn a_dry_run_changes_nothing() {
        let home = home("stash-dry");
        home.write(SKILL, SKILL_TEXT);
        let rows = home.rows();
        home.with(&Default::default(), |ctx| {
            let db = open_library(ctx.env).unwrap();
            let stashed = stash_profile(ctx, &model(&db, ctx.env), None, true).unwrap();
            assert_eq!(
                stashed.to_value()["cleared"]["removed_files"],
                json!([SKILL])
            );
        });
        assert_eq!(home.rows(), rows);
        assert_eq!(home.read(SKILL).as_deref(), Some(SKILL_TEXT));
        assert!(home.read(STASH).is_none());
    }
}
