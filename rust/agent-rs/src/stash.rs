//! `GET`, `POST /v1/profiles/stash` and `POST /v1/profiles/stash/pop` (`src/agent/profile-stash-handlers.ts`,
//! `src/services/profile-stash.ts`).
//!
//! Held (`None`, the original answers): an entry without `contents` holding a `resources`
//! array (the original rebuilds it with `buildProfileContents`, not ported), and a number
//! that `JSON.parse` reads as infinite (`JSON.stringify` writes it as `null`). Push and pop
//! also hold, before any write, while `profile-apply.lock` exists (the original answers a
//! running switch's 409 or the busy lock's 500). Push answers its refusals up to the profile
//! lookup and holds the capture (`captureUntrackedResourcesForStash`, not ported). Pop holds
//! when a home root is not absolute, a stashed path leaves it, a target or the stash file is
//! not plainly writable, or the text holds U+FFFD (a lone surrogate the original keeps).

use js_json_rs::JsonValue;
use serde_json::{Map, Value, json};

use std::io::Write;
use std::path::Path;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::{Ctx, Request, Response};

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

/// `hydrateStashEntry`. `Ok(None)` drops the entry; `Err(())` holds. `get` finds nothing in
/// a value that is not an object, so the original's object checks come with the field checks.
fn hydrate(raw: &JsonValue) -> Result<Option<Value>, ()> {
    let (id, name, created) = (
        raw.get("id"),
        raw.get("profile_name"),
        raw.get("created_at"),
    );
    if !is_string(id) || !is_string(name) || !is_string(created) {
        return Ok(None);
    }
    // `isProfileContents`: an object whose `resources` is an array.
    let contents = match raw.get("contents") {
        Some(c @ JsonValue::Object(_))
            if matches!(c.get("resources"), Some(JsonValue::Array(_))) =>
        {
            c
        }
        _ => return Err(()),
    };
    let file_changes = filtered(raw, "file_changes", |c| {
        is_string(c.get("path")) && is_string(c.get("type"))
    });
    let stashed_files = filtered(raw, "stashed_files", |f| {
        is_string(f.get("path")) && is_string(f.get("content"))
    });
    let mut out = Map::new();
    for (key, value) in [
        ("id", id.cloned()),
        ("profile_name", name.cloned()),
        ("created_at", created.cloned()),
        ("contents", Some(contents.clone())),
        ("file_changes", Some(JsonValue::Array(file_changes))),
        ("stashed_files", Some(JsonValue::Array(stashed_files))),
    ] {
        let value = value.and_then(|v| v.to_value()).ok_or(())?;
        out.insert(key.to_owned(), value);
    }
    Ok(Some(Value::Object(out)))
}

/// `readProfileStashFile().entries`. A missing, unreadable or unparseable file, or one
/// without an `entries` array, reads as no entries.
fn list_entries(path: &str) -> Result<Vec<Value>, ()> {
    let Ok(bytes) = std::fs::read(path) else {
        return Ok(Vec::new());
    };
    let Ok(parsed) = js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes)).ok_or(())? else {
        return Ok(Vec::new());
    };
    let Some(JsonValue::Array(entries)) = parsed.get("entries") else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for entry in entries {
        if let Some(entry) = hydrate(entry)? {
            out.push(entry);
        }
    }
    Ok(out)
}

fn stash_path(ctx: &Ctx) -> String {
    db_rs::paths::posix_join(&[&db_rs::paths::harnesstap_dir(ctx.env), "profile-stash.json"])
}

fn answer(status: u16, body: &Value) -> Response {
    let mut response = Response::json(status, &Value::Null);
    response.body = emit_rs::json::stringify(body, "").into_bytes();
    response
}

fn stash_failed(message: &str) -> Response {
    answer(400, &json!({ "error": "stash_failed", "message": message }))
}

pub(crate) fn handle_stash_list(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let entries = list_entries(&stash_path(ctx)).ok()?;
    Some(answer(200, &json!({ "entries": entries })))
}

/// `profile-apply.lock` (`acquireProfileApplyLock`), taken the way the original takes it;
/// removed on drop. `None` when it is held already or cannot be made.
struct ApplyLock(String);

impl ApplyLock {
    fn acquire(ctx: &Ctx) -> Option<ApplyLock> {
        let dir = db_rs::paths::harnesstap_dir(ctx.env);
        std::fs::create_dir_all(&dir).ok()?;
        let path = db_rs::paths::posix_join(&[&dir, "profile-apply.lock"]);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .ok()?;
        let lock = ApplyLock(path);
        file.write_all(format!("{}\n", std::process::id()).as_bytes())
            .ok()?;
        Some(lock)
    }
}

impl Drop for ApplyLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The shared prologue: the token, `invalid_json` (a body is read unless `content-length` is
/// `0`), the library. `Some(Some(_))` answers; push ignores `harness` until the capture.
fn prologue(request: &Request, ctx: &Ctx) -> Option<Option<Response>> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(Some(denied));
    }
    if request.header("content-length") != Some("0") && request_json(request).is_none() {
        return Some(Some(answer(400, &json!({ "error": "invalid_json" }))));
    }
    open_library(ctx.env).ok()?;
    Some(None)
}

/// `POST /v1/profiles/stash` (`handleProfileStashPush`, `stashProfileCommand`).
pub(crate) fn handle_stash_push(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(response) = prologue(request, ctx)? {
        return Some(response);
    }
    // Read before the lock, so a file nested too deep holds before the lock file exists; the
    // push holds or fails below either way.
    let active = crate::library_resource_detail::active_profile_name(ctx.env)?;
    let _lock = ApplyLock::acquire(ctx)?;
    // `resolveStashableActiveProfile`; its `empty` branch is unreachable, as
    // `getActiveProfileName` already reads `empty` as no profile.
    let Some(name) = active else {
        return Some(stash_failed(
            "No active profile to stash. Set one with profile use <name> first.",
        ));
    };
    let db = open_library(ctx.env).ok()?;
    let plugin = plugin_model_rs::resolve_plugin_selector(&model(&db, ctx.env), &name).ok()?;
    if !plugin.is_some_and(|p| p.tags.iter().any(|t| t == "profile")) {
        return Some(stash_failed(&format!("Profile not found: {name}")));
    }
    // Held: the capture (scan, library writes, file removal).
    None
}

/// Whether `std::fs::write` to `path` (with `mkdirSync(dirname, { recursive: true })` first)
/// plainly succeeds: an existing target is a writable file, else the nearest existing folder
/// above it is a writable folder.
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

/// `POST /v1/profiles/stash/pop` (`handleProfileStashPop`, `popProfileStashCommand`).
pub(crate) fn handle_stash_pop(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(response) = prologue(request, ctx)? {
        return Some(response);
    }
    let stash = stash_path(ctx);
    // A stash nested too deep holds before the lock file exists; read again under the lock.
    list_entries(&stash).ok()?;
    let _lock = ApplyLock::acquire(ctx)?;
    let mut entries = list_entries(&stash).ok()?;
    if entries.is_empty() {
        return Some(stash_failed("No stashed profile to restore."));
    }
    let entry = entries.remove(0);
    let home = crate::health::resolve_home_root_in(ctx.env);
    if !home.starts_with('/') {
        return None;
    }
    let mut targets = Vec::new();
    for file in entry["stashed_files"].as_array()? {
        let (path, content) = (file["path"].as_str()?, file["content"].as_str()?);
        let full = apm_rs::path_containment::posix_resolve(&[&home, path]);
        let inside = full
            .strip_prefix(home.trim_end_matches('/'))
            .is_some_and(|rest| rest.starts_with('/') && rest.len() > 1);
        if !inside || !plainly_writable(Path::new(&full)) {
            return None;
        }
        targets.push((path.to_owned(), full, content.to_owned()));
    }
    if !plainly_writable(Path::new(&stash)) {
        return None;
    }
    let file_text = emit_rs::json::to_file_string(&json!({ "entries": entries }));
    let restored: Vec<&str> = targets.iter().map(|(p, _, _)| p.as_str()).collect();
    let body = json!({
        "entry": entry,
        "restored": {
            "dry_run": false,
            "profile_name": entry["profile_name"],
            "restored_files": restored,
            "cancelled": false,
        },
        "removed": true,
    });
    let body_text = emit_rs::json::stringify(&body, "");
    if file_text.contains('\u{FFFD}') || body_text.contains('\u{FFFD}') {
        return None;
    }
    // The original's order: the stash file, then each file. A write that fails once they
    // have started is its 500.
    let written = std::fs::write(&stash, file_text).and_then(|()| {
        targets.iter().try_for_each(|(_, full, content)| {
            if let Some(parent) = Path::new(full).parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(full, content)
        })
    });
    if let Err(e) = written {
        return Some(answer(
            500,
            &json!({ "error": "stash_failed", "message": e.to_string() }),
        ));
    }
    let mut response = Response::json(200, &Value::Null);
    response.body = body_text.into_bytes();
    Some(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries_of(name: &str, text: &str) -> Result<Vec<Value>, ()> {
        let path =
            std::env::temp_dir().join(format!("agent-rs-stash-{name}-{}", std::process::id()));
        std::fs::write(&path, text).unwrap();
        let out = list_entries(&path.to_string_lossy());
        std::fs::remove_file(&path).unwrap();
        out
    }

    const ENTRY: &str = r#""id":"i","profile_name":"p","created_at":"c""#;

    #[test]
    fn an_entry_whose_contents_the_original_rebuilds_is_held() {
        for contents in [
            "",
            r#","contents":{}"#,
            r#","contents":{"resources":{}}"#,
            r#","contents":[]"#,
        ] {
            let text = format!(r#"{{"entries":[{{{ENTRY}{contents}}}]}}"#);
            assert_eq!(entries_of("held", &text), Err(()), "{contents}");
        }
    }

    #[test]
    fn an_infinite_number_is_held() {
        let text = format!(r#"{{"entries":[{{{ENTRY},"contents":{{"resources":[1e999]}}}}]}}"#);
        assert_eq!(entries_of("inf", &text), Err(()));
    }

    #[test]
    fn a_file_without_an_entries_array_or_unreadable_reads_as_empty() {
        for text in [
            "null",
            "[]",
            r#"{"entries":{}}"#,
            r#"{"entries":"x"}"#,
            "\"s\"",
        ] {
            assert_eq!(entries_of("empty", text), Ok(Vec::new()), "{text}");
        }
        assert_eq!(
            list_entries(&std::env::temp_dir().to_string_lossy()),
            Ok(Vec::new())
        );
        let kept = entries_of(
            "kept",
            &format!(r#"{{"entries":[{{{ENTRY},"contents":{{"resources":[]}}}}]}}"#),
        );
        assert_eq!(kept.unwrap().len(), 1);
    }

    fn post(path: &str) -> Request {
        Request {
            method: "POST".into(),
            target: path.into(),
            headers: vec![("Authorization".into(), "Bearer t".into())],
            body: b"{}".to_vec(),
        }
    }

    /// Branches no recorded group reaches: every hold leaves the stash, the lock and the
    /// home as they were.
    #[test]
    fn holds_touch_nothing() {
        let root = std::env::temp_dir().join(format!("agent-rs-stash-w-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        std::fs::create_dir_all(home.join(".claude/dir")).unwrap();
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        crate::boot::boot(&env).unwrap();
        let ctx = Ctx {
            token: "t",
            port: 0,
            version: "0",
            first_run: false,
            env: &env,
        };
        let dot = home.join(".harnesstap");
        let lock = dot.join("profile-apply.lock");
        let stash = dot.join("profile-stash.json");
        let handle = |path: &str| crate::handle(&post(path), &ctx);

        // Push: the active profile exists, so the capture holds.
        assert!(handle("/v1/profiles/stash").is_none());
        // A busy lock holds both.
        std::fs::write(&lock, "1\n").unwrap();
        assert!(handle("/v1/profiles/stash").is_none());
        assert!(handle("/v1/profiles/stash/pop").is_none());
        assert_eq!(std::fs::read_to_string(&lock).unwrap(), "1\n");
        std::fs::remove_file(&lock).unwrap();

        let outside = root.join("outside").to_string_lossy().into_owned();
        for (path, content) in [
            ("../escape", "x"),
            (outside.as_str(), "x"),
            (".claude/dir", "x"),
            (".claude/ok.md", "\u{FFFD}"),
        ] {
            let text = format!(
                r#"{{"entries":[{{{ENTRY},"contents":{{"resources":[]}},"stashed_files":[{{"path":{},"content":{}}}]}}]}}"#,
                serde_json::Value::from(path),
                serde_json::Value::from(content),
            );
            std::fs::write(&stash, &text).unwrap();
            assert!(handle("/v1/profiles/stash/pop").is_none(), "{path}");
            assert_eq!(std::fs::read_to_string(&stash).unwrap(), text);
            assert!(!lock.exists());
        }
        assert!(!root.join("escape").exists() && !root.join("outside").exists());
        assert!(!home.join(".claude/ok.md").exists());

        // Nested too deep: push and pop hold, with no lock and the stash as it was.
        let deep = format!("{}1{}", "[".repeat(200_000), "]".repeat(200_000));
        let active_file = dot.join("active-profile.json");
        let active = std::fs::read(&active_file).unwrap();
        std::fs::write(&active_file, format!(r#"{{"name":"x","j":{deep}}}"#)).unwrap();
        assert!(handle("/v1/profiles/stash").is_none());
        assert!(!lock.exists());
        std::fs::write(&active_file, &active).unwrap();
        std::fs::write(&stash, &deep).unwrap();
        assert!(handle("/v1/profiles/stash/pop").is_none());
        assert_eq!(std::fs::read_to_string(&stash).unwrap(), deep);
        assert!(!lock.exists());

        // No active profile: the original's refusal.
        std::fs::remove_file(dot.join("active-profile.json")).unwrap();
        let refused = handle("/v1/profiles/stash").unwrap();
        assert_eq!(refused.status, 400);
        assert!(!lock.exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
