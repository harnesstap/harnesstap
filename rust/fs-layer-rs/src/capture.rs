//! The port of `src/services/snapshot-capture.ts`.
//!
//! A `SnapshotState` stays the JSON object the original stores (plugins and
//! resources are whole rows), so a state read from the database goes through
//! unchanged. Maps are read in `Object.entries` order (array-index keys
//! first), as the original iterates them.

use crate::file_mode::{backup_file_mode, permission_bits};
use crate::join;
use crate::js_bytes::{from_base64, to_base64, utf8_lossy};
use emit_rs::js::ordered_entries;
use models_rs::apply_removal_backup::{ApplyRemovalBackup, list_apply_removal_backups};
use models_rs::{Ctx, Result};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;

/// `emptySnapshotState`.
pub fn empty_snapshot_state() -> Value {
    json!({ "plugins": [], "resources": [], "platform_files": {} })
}

/// How a serialized file's `content` holds its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Base64,
}

/// `SerializedFile`.
#[derive(Debug, Clone, PartialEq)]
pub struct SerializedFile {
    pub path: String,
    pub content: String,
    pub encoding: Option<Encoding>,
    /// `managedKeys`: the keys HarnessTap writes in a shared config (`ManagedKeyShape`).
    pub managed_keys: Option<serde_json::Value>,
    /// `managedEntries`: what HarnessTap added to the lists of a shared config.
    pub managed_entries: Option<serde_json::Map<String, serde_json::Value>>,
}

fn object<'a>(state: &'a Value, key: &str) -> Option<&'a Map<String, Value>> {
    state.get(key).and_then(Value::as_object)
}

fn entries<'a>(state: &'a Value, key: &str) -> Vec<(&'a String, &'a Value)> {
    object(state, key).map(ordered_entries).unwrap_or_default()
}

fn array_len(state: &Value, key: &str) -> usize {
    state.get(key).and_then(Value::as_array).map_or(0, Vec::len)
}

/// `String(value)` for the text a state map holds (always strings in practice).
fn text(value: &Value) -> String {
    emit_rs::js::to_string(value)
}

/// `Object.values(value)`: an object's values (index keys first), an array's
/// items, a string's UTF-16 units; nothing for anything else.
fn js_values(value: &Value) -> Vec<Value> {
    js_entries(value).into_iter().map(|(_, v)| v).collect()
}

/// `Object.entries(value)` for a value that is not `null` or `undefined`.
fn js_entries(value: &Value) -> Vec<(String, Value)> {
    match value {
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
            .map(|(i, u)| (i.to_string(), Value::String(String::from_utf16_lossy(&[u]))))
            .collect(),
        _ => Vec::new(),
    }
}

/// What `Object.keys`, `Object.values` and `Object.entries` throw for `null`
/// and `undefined` (Node's text).
const NOT_AN_OBJECT: &str = "Cannot convert undefined or null to object";

/// `flattenSnapshotFiles`: every file the state holds, first path wins.
pub fn flatten_snapshot_files(state: &Value) -> Vec<SerializedFile> {
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |path: &str, content: &Value, encoding: Option<Encoding>| {
        if seen.insert(path.to_owned()) {
            files.push(SerializedFile {
                path: path.to_owned(),
                content: text(content),
                encoding,
                managed_keys: None,
                managed_entries: None,
            });
        }
    };
    for key in ["platform_files", "harness_files"] {
        let Some(buckets) = state.get(key) else {
            continue;
        };
        for bucket in js_values(buckets) {
            for (path, content) in js_entries(&bucket) {
                push(&path, &content, None);
            }
        }
    }
    for (path, content) in entries(state, "disk_files") {
        push(path, content, None);
    }
    for (path, content) in entries(state, "disk_files_base64") {
        push(path, content, Some(Encoding::Base64));
    }
    files
}

/// `serializedFileToBytes`: base64 when the encoding says so, otherwise UTF-8.
pub fn serialized_file_to_bytes(content: &str, encoding: Option<Encoding>) -> Vec<u8> {
    match encoding {
        Some(Encoding::Base64) => from_base64(content),
        _ => content.as_bytes().to_vec(),
    }
}

#[derive(Debug, Clone)]
enum Source {
    Text(String),
    Base64(String),
    Backup(Box<ApplyRemovalBackup>),
}

/// `RestoreFile`: a file to put back on revert. The bytes are read when asked
/// for ([`RestoreFile::bytes`]); a removal backup in the trash may be gone by then.
#[derive(Debug, Clone)]
pub struct RestoreFile {
    pub path: String,
    /// Permission bits to give the restored file; `None` when never recorded.
    pub mode: Option<u32>,
    source: Source,
}

impl RestoreFile {
    /// Exactly what to write.
    pub fn bytes(&self, ctx: &Ctx) -> Result<Vec<u8>> {
        match &self.source {
            Source::Text(s) => Ok(s.as_bytes().to_vec()),
            Source::Base64(s) => Ok(from_base64(s)),
            Source::Backup(b) => b.content(ctx),
        }
    }

    /// The text view (lossy for bytes that are not UTF-8), never what gets written.
    pub fn content(&self, ctx: &Ctx) -> Result<String> {
        self.bytes(ctx).map(|b| utf8_lossy(&b))
    }
}

/// `textRestoreFile` (`snapshot-revert.ts`): a file to write with exactly `text`.
pub fn text_restore_file(path: &str, text: String, mode: Option<u32>) -> RestoreFile {
    RestoreFile {
        path: path.to_owned(),
        mode,
        source: Source::Text(text),
    }
}

/// `asRestoreFile` for a plain serialized file: its bytes decoded.
pub fn as_restore_file(file: &SerializedFile) -> RestoreFile {
    RestoreFile {
        path: file.path.clone(),
        mode: None,
        source: match file.encoding {
            Some(Encoding::Base64) => Source::Base64(file.content.clone()),
            _ => Source::Text(file.content.clone()),
        },
    }
}

fn string_list(state: &Value, key: &str) -> Vec<String> {
    state
        .get(key)
        .and_then(Value::as_array)
        .map(|a| a.iter().map(text).collect())
        .unwrap_or_default()
}

/// Files the snapshot left to the removal backups, the first backup of a path winning.
fn trashed_restore_files(ctx: &Ctx, state: &Value, snapshot_id: &str) -> Result<Vec<RestoreFile>> {
    let wanted: HashSet<String> = string_list(state, "trashed_files").into_iter().collect();
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let mut earliest: Vec<ApplyRemovalBackup> = Vec::new();
    for backup in list_apply_removal_backups(ctx, None, Some(snapshot_id))? {
        if !wanted.contains(&backup.relative_path) {
            continue;
        }
        match earliest
            .iter_mut()
            .find(|b| b.relative_path == backup.relative_path)
        {
            Some(current) if backup.id < current.id => *current = backup,
            Some(_) => {}
            None => earliest.push(backup),
        }
    }
    Ok(earliest
        .into_iter()
        .map(|backup| RestoreFile {
            path: backup.relative_path.clone(),
            mode: backup_file_mode(ctx, backup.mode, &backup.apply_id, &backup.relative_path),
            source: Source::Backup(Box::new(backup)),
        })
        .collect())
}

fn mode_of(state: &Value, path: &str) -> Option<u32> {
    state
        .get("disk_modes")
        .and_then(|m| m.get(path))
        .and_then(Value::as_f64)
        .map(|n| n as u32)
}

/// `flattenLiveRestoreFiles`: the live bytes to restore on revert, plus the
/// files left to the removal backups when the snapshot id is known. A state
/// from before live captures gives its generated files instead.
pub fn flatten_live_restore_files(
    ctx: &Ctx,
    state: &Value,
    snapshot_id: Option<&str>,
) -> Result<Vec<RestoreFile>> {
    // `Object.keys(state.disk_files)` once it is not `undefined`.
    if state.get("disk_files").is_some_and(Value::is_null) {
        return Err(NOT_AN_OBJECT.into());
    }
    let has_live_capture = !entries(state, "disk_files").is_empty()
        || !entries(state, "disk_files_base64").is_empty()
        || array_len(state, "absent_paths") > 0
        || !entries(state, "disk_links").is_empty()
        || array_len(state, "trashed_files") > 0;
    if !has_live_capture {
        // `Object.values(state.platform_files)`.
        if state.get("platform_files").is_none_or(Value::is_null) {
            return Err(NOT_AN_OBJECT.into());
        }
        return Ok(flatten_snapshot_files(state)
            .iter()
            .map(as_restore_file)
            .collect());
    }
    let mut files = Vec::new();
    for (path, content) in entries(state, "disk_files") {
        files.push(RestoreFile {
            path: path.clone(),
            mode: mode_of(state, path),
            source: Source::Text(text(content)),
        });
    }
    for (path, content) in entries(state, "disk_files_base64") {
        files.push(RestoreFile {
            path: path.clone(),
            mode: mode_of(state, path),
            source: Source::Base64(text(content)),
        });
    }
    if let Some(id) = snapshot_id.filter(|s| !s.is_empty()) {
        let have: HashSet<String> = files.iter().map(|f| f.path.clone()).collect();
        for file in trashed_restore_files(ctx, state, id)? {
            if !have.contains(&file.path) {
                files.push(file);
            }
        }
    }
    Ok(files)
}

/// `snapshotAbsentPaths`: deduplicated, in first-seen order.
pub fn snapshot_absent_paths(state: &Value) -> Vec<String> {
    let mut seen = HashSet::new();
    string_list(state, "absent_paths")
        .into_iter()
        .filter(|p| seen.insert(p.clone()))
        .collect()
}

/// A link to put back as a link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotLink {
    pub path: String,
    pub target: String,
}

/// `snapshotLinks`.
pub fn snapshot_links(state: &Value) -> Vec<SnapshotLink> {
    entries(state, "disk_links")
        .into_iter()
        .map(|(path, target)| SnapshotLink {
            path: path.clone(),
            target: text(target),
        })
        .collect()
}

fn read_live_link(root_path: &str, relative_path: &str) -> Option<String> {
    let full = join(root_path, relative_path);
    let meta = fs::symlink_metadata(&full).ok()?;
    if !meta.file_type().is_symlink() {
        return None;
    }
    fs::read_link(&full)
        .ok()
        .map(|t| t.to_string_lossy().into_owned())
}

fn is_live_regular_file(root_path: &str, relative_path: &str) -> bool {
    fs::metadata(join(root_path, relative_path)).is_ok_and(|m| m.is_file())
}

enum LiveFile {
    Text(String, u32),
    Base64(String, u32),
}

fn read_live_file(root_path: &str, relative_path: &str) -> Option<LiveFile> {
    let full = join(root_path, relative_path);
    if !fs::metadata(&full).ok()?.is_file() {
        return None;
    }
    let bytes = fs::read(&full).ok()?;
    let mode = permission_bits(fs::metadata(&full).ok()?.permissions().mode());
    Some(match String::from_utf8(bytes) {
        Ok(text) => LiveFile::Text(text, mode),
        Err(e) => LiveFile::Base64(to_base64(e.as_bytes()), mode),
    })
}

/// A file an apply generates for a platform.
#[derive(Debug, Clone, PartialEq)]
pub struct GeneratedFile {
    pub path: String,
    pub content: Option<String>,
    pub encoding: Option<Encoding>,
}

/// One platform's generated files.
#[derive(Debug, Clone, PartialEq)]
pub struct GeneratedPlatform {
    pub platform_id: String,
    pub files: Vec<GeneratedFile>,
}

/// The input of [`capture_managed_snapshot_state`].
#[derive(Debug, Clone, Default)]
pub struct CaptureInput<'a> {
    pub root_path: &'a str,
    pub plugins: Option<Vec<Value>>,
    pub resources: Option<Vec<Value>>,
    pub generated: &'a [GeneratedPlatform],
    pub extra_paths: Option<&'a [String]>,
    /// Paths the apply may remove: a regular file there is noted, not read.
    pub removal_backed_paths: Option<&'a [String]>,
    /// Paths on disk only because HarnessTap wrote them for this apply,
    /// recorded as absent. Iterated in insertion order, as a JS `Set`.
    pub created_for_apply: Option<&'a [String]>,
}

/// `object[key] = value` on a plain object: a `__proto__` key sets the
/// prototype instead, which a string or number cannot be, so nothing changes.
fn js_set(map: &mut Map<String, Value>, key: &str, value: Value) {
    if key != "__proto__" {
        map.insert(key.to_owned(), value);
    }
}

/// The generated file as reading it back as UTF-8 would give it.
fn generated_text(file: &GeneratedFile) -> String {
    let content = file.content.as_deref().unwrap_or("");
    match file.encoding {
        Some(Encoding::Base64) => utf8_lossy(&from_base64(content)),
        _ => content.to_owned(),
    }
}

/// `captureManagedSnapshotState`.
pub fn capture_managed_snapshot_state(input: &CaptureInput<'_>) -> Value {
    let root = input.root_path;
    let created: Vec<&String> = {
        let mut seen = HashSet::new();
        input
            .created_for_apply
            .unwrap_or_default()
            .iter()
            .filter(|p| seen.insert(p.as_str()))
            .collect()
    };
    let is_created = |p: &str| created.iter().any(|c| *c == p);
    let mut platform_files = Map::new();
    let mut disk_files = Map::new();
    let mut disk_files_base64 = Map::new();
    let mut disk_modes = Map::new();
    let mut disk_links = Map::new();
    let mut absent: Vec<Value> = Vec::new();
    let mut trashed: Vec<Value> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut keep_live = |path: &str, live: LiveFile| match live {
        LiveFile::Text(t, mode) => {
            js_set(&mut disk_modes, path, json!(mode));
            js_set(&mut disk_files, path, json!(t));
        }
        LiveFile::Base64(b, mode) => {
            js_set(&mut disk_modes, path, json!(mode));
            js_set(&mut disk_files_base64, path, json!(b));
        }
    };

    for result in input.generated {
        let mut bucket = platform_files
            .get(&result.platform_id)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for file in &result.files {
            if !seen.insert(file.path.clone()) {
                continue;
            }
            if is_created(&file.path) {
                absent.push(json!(file.path));
                if let Some(content) = &file.content {
                    js_set(&mut bucket, &file.path, json!(content));
                }
                continue;
            }
            if let Some(link) = read_live_link(root, &file.path) {
                // A link is captured as a link: reading through it would
                // restore a copy of what it points to, or drop a link to a folder.
                js_set(&mut disk_links, &file.path, json!(link));
                if file.content.is_some() {
                    js_set(&mut bucket, &file.path, json!(generated_text(file)));
                }
                continue;
            }
            let live = read_live_file(root, &file.path);
            let live_text = match &live {
                Some(LiveFile::Text(t, _)) => Some(t.clone()),
                _ => None,
            };
            match live {
                None => absent.push(json!(file.path)),
                Some(live) => keep_live(&file.path, live),
            }
            let expected = match file.content {
                None => live_text,
                Some(_) => Some(generated_text(file)),
            };
            if let Some(expected) = expected {
                js_set(&mut bucket, &file.path, json!(expected));
            }
        }
        if !bucket.is_empty() {
            platform_files.insert(result.platform_id.clone(), Value::Object(bucket));
        }
    }

    for path in &created {
        if seen.insert((*path).clone()) {
            absent.push(json!(path));
        }
    }

    for extra in input.extra_paths.unwrap_or_default() {
        if extra.is_empty() || !seen.insert(extra.clone()) {
            continue;
        }
        if let Some(link) = read_live_link(root, extra) {
            js_set(&mut disk_links, extra, json!(link));
            continue;
        }
        match read_live_file(root, extra) {
            None => absent.push(json!(extra)),
            Some(live) => keep_live(extra, live),
        }
    }

    for path in input.removal_backed_paths.unwrap_or_default() {
        if path.is_empty() || !seen.insert(path.clone()) {
            continue;
        }
        if let Some(link) = read_live_link(root, path) {
            js_set(&mut disk_links, path, json!(link));
            continue;
        }
        if is_live_regular_file(root, path) {
            trashed.push(json!(path));
        } else {
            absent.push(json!(path));
        }
    }

    let mut state = Map::new();
    state.insert(
        "plugins".into(),
        Value::Array(input.plugins.clone().unwrap_or_default()),
    );
    state.insert(
        "resources".into(),
        Value::Array(input.resources.clone().unwrap_or_default()),
    );
    state.insert("platform_files".into(), Value::Object(platform_files));
    for (key, map) in [
        ("disk_files", disk_files),
        ("disk_files_base64", disk_files_base64),
        ("disk_modes", disk_modes),
    ] {
        if !map.is_empty() {
            state.insert(key.into(), Value::Object(map));
        }
    }
    if !absent.is_empty() {
        state.insert("absent_paths".into(), Value::Array(absent));
    }
    if !disk_links.is_empty() {
        state.insert("disk_links".into(), Value::Object(disk_links));
    }
    if !trashed.is_empty() {
        state.insert("trashed_files".into(), Value::Array(trashed));
    }
    Value::Object(state)
}
