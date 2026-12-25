//! The file system layer under apply and revert.
//!
//! - `capture`: `src/services/snapshot-capture.ts`, what a snapshot records
//!   of the live files and how revert reads them back.
//! - `file_mode`: `src/services/file-mode.ts`.
//! - `restore_blocker`: `src/services/restore-blocker.ts`.
//! - `js_bytes`: Node's `Buffer` base64 and UTF-8 conversions.
//! - `hash`: `hashGeneratedContent` and `streaming-content-hash.ts`.
//! - `host_plugin_views`: `src/services/package-cache/host-plugin-views.ts`.
//! - `removed_ownership`: `src/services/removed-ownership.ts`.
//! - `claude_enabled_keys`: `src/services/claude-enabled-plugin-keys.ts`.
//! - `claude_marketplaces`: `src/services/claude-settings-marketplaces.ts`.
//! - `merged_host_config`: `src/services/merged-host-config.ts`.
//! - `safe_removal`: `src/services/safe-file-removal.ts`, with
//!   `utils/remove-file-or-link.ts` and `utils/home-path.ts`.
//! - `claude_record_owner`: `src/services/claude-plugin-record-owner.ts`.
//! - `claude_marketplace_registration`: the paths and manifest check of
//!   `src/services/claude-marketplace-registration.ts`.
//! - `marketplace_plugin_trees`: `src/services/claude-marketplace-plugin-trees.ts`.
//! - `revert_plugin_registry`: `src/services/revert-plugin-registry.ts`.
//! - `snapshot_revert`: `src/services/snapshot-revert.ts`.

pub mod capture;
pub mod claude_enabled_keys;
pub mod claude_marketplace_registration;
pub mod claude_marketplaces;
pub mod claude_record_owner;
pub mod file_mode;
pub mod hash;
pub mod host_plugin_views;
pub mod js_bytes;
pub mod marketplace_plugin_trees;
pub mod materialization_ownership;
pub mod merged_host_config;
pub mod profile_apply_lock;
pub mod removed_ownership;
pub mod restore_blocker;
pub mod revert_plugin_registry;
pub mod safe_removal;
pub mod snapshot_revert;

use serde_json::{Map, Value};

/// `path.join(root, relative)` on POSIX.
pub(crate) fn join(root: &str, relative: &str) -> String {
    db_rs::paths::posix_join(&[root, relative])
}

/// `path.resolve(...)` on POSIX.
pub(crate) fn resolve(parts: &[&str]) -> String {
    apm_rs::path_containment::posix_resolve(parts)
}

/// `path.relative(from, to)` on POSIX.
pub fn relative(from: &str, to: &str) -> String {
    apm_rs::path_containment::posix_relative(from, to)
}

/// `path.posix.dirname`, Node's algorithm.
pub(crate) fn dirname(path: &str) -> String {
    let dir = dirname_uncut(path);
    os_rs::keep_root(path, &dir).to_owned()
}

fn dirname_uncut(path: &str) -> String {
    let b = path.as_bytes();
    if b.is_empty() {
        return ".".into();
    }
    let has_root = b[0] == b'/';
    let mut end = None;
    let mut matched_slash = true;
    for i in (1..b.len()).rev() {
        if b[i] == b'/' {
            if !matched_slash {
                end = Some(i);
                break;
            }
        } else {
            matched_slash = false;
        }
    }
    match end {
        None if has_root => "/".into(),
        None => ".".into(),
        Some(1) if has_root => "//".into(),
        Some(i) => path[..i].to_owned(),
    }
}

/// `path.basename`.
pub(crate) fn basename(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    trimmed.rsplit('/').next().unwrap_or("").to_owned()
}

/// The errnos whose number is not the same on Linux and macOS.
#[cfg(target_os = "macos")]
mod errno {
    pub const ELOOP: i32 = 62;
    pub const ENAMETOOLONG: i32 = 63;
    pub const ENOTEMPTY: i32 = 66;
}
#[cfg(all(unix, not(target_os = "macos")))]
mod errno {
    pub const ENAMETOOLONG: i32 = 36;
    pub const ENOTEMPTY: i32 = 39;
    pub const ELOOP: i32 = 40;
}

/// Node's code and text (libuv's `uv_strerror`) for an error of the file system; `None` for one
/// not listed here.
#[cfg(windows)]
fn node_code(e: &std::io::Error) -> Option<(&'static str, &'static str)> {
    // The Windows error codes libuv translates to each of these.
    Some(match e.raw_os_error()? {
        1314 => ("EPERM", "operation not permitted"),
        2 | 3 | 123 => ("ENOENT", "no such file or directory"),
        1117 => ("EIO", "i/o error"),
        5 => ("EPERM", "operation not permitted"),
        32 | 33 => ("EBUSY", "resource busy or locked"),
        80 | 183 => ("EEXIST", "file already exists"),
        17 => ("EXDEV", "cross-device link not permitted"),
        267 => ("ENOTDIR", "not a directory"),
        87 => ("EINVAL", "invalid argument"),
        4 => ("EMFILE", "too many open files"),
        39 | 112 => ("ENOSPC", "no space left on device"),
        19 => ("EROFS", "read-only file system"),
        206 => ("ENAMETOOLONG", "name too long"),
        145 => ("ENOTEMPTY", "directory not empty"),
        1921 => ("ELOOP", "too many symbolic links encountered"),
        _ => return None,
    })
}

#[cfg(unix)]
fn node_code(e: &std::io::Error) -> Option<(&'static str, &'static str)> {
    Some(match e.raw_os_error()? {
        1 => ("EPERM", "operation not permitted"),
        2 => ("ENOENT", "no such file or directory"),
        5 => ("EIO", "i/o error"),
        13 => ("EACCES", "permission denied"),
        16 => ("EBUSY", "resource busy or locked"),
        17 => ("EEXIST", "file already exists"),
        18 => ("EXDEV", "cross-device link not permitted"),
        20 => ("ENOTDIR", "not a directory"),
        21 => ("EISDIR", "illegal operation on a directory"),
        22 => ("EINVAL", "invalid argument"),
        24 => ("EMFILE", "too many open files"),
        28 => ("ENOSPC", "no space left on device"),
        30 => ("EROFS", "read-only file system"),
        errno::ENAMETOOLONG => ("ENAMETOOLONG", "name too long"),
        errno::ENOTEMPTY => ("ENOTEMPTY", "directory not empty"),
        errno::ELOOP => ("ELOOP", "too many symbolic links encountered"),
        _ => return None,
    })
}

/// Whether [`node_error`] words this error as Node does.
pub fn is_node_error(e: &std::io::Error) -> bool {
    node_code(e).is_some()
}

/// Node's message for a failed file system call: `CODE: description, syscall 'path'`.
pub fn node_error(e: &std::io::Error, syscall: &str, path: &str) -> String {
    let (code, text) = node_code(e).unwrap_or(("EIO", "i/o error"));
    if syscall == "read" {
        // Node's read errors (readFileSync on a folder) carry no path.
        return format!("{code}: {text}, {syscall}");
    }
    format!("{code}: {text}, {syscall} '{path}'")
}

/// `readFileSync(path, "utf8")`: invalid UTF-8 becomes U+FFFD.
pub(crate) fn read_text(path: &str) -> Option<String> {
    std::fs::read(path)
        .ok()
        .map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// `JSON.parse(text)` of a whole file; `None` when it does not parse.
pub(crate) fn parse_json(text: &str) -> Option<Value> {
    serde_json::from_str(text).ok()
}

/// `typeof value === "object" && value !== null && !Array.isArray(value)`.
pub(crate) fn as_record(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

/// `object[key] = value`: a `__proto__` key sets the prototype instead, so
/// no own key appears.
pub(crate) fn js_assign(map: &mut Map<String, Value>, key: &str, value: Value) {
    if key != "__proto__" {
        map.insert(key.to_owned(), value);
    }
}

/// Keys every plain object inherits: `key in object` is true for them.
pub(crate) fn inherited_key(key: &str) -> bool {
    matches!(
        key,
        "constructor"
            | "hasOwnProperty"
            | "isPrototypeOf"
            | "propertyIsEnumerable"
            | "toLocaleString"
            | "toString"
            | "valueOf"
            | "__proto__"
            | "__defineGetter__"
            | "__defineSetter__"
            | "__lookupGetter__"
            | "__lookupSetter__"
    )
}

/// `key in object` for a plain object.
pub(crate) fn js_in(map: &Map<String, Value>, key: &str) -> bool {
    inherited_key(key) || map.contains_key(key)
}

/// `Array.prototype.sort()` on strings: UTF-16 code unit order.
pub(crate) fn js_sort(items: &mut [String]) {
    items.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
}

/// `JSON.stringify(value, null, 2) + "\n"` written to `path`, best effort.
pub(crate) fn write_json_file(path: &str, value: &Value) -> bool {
    let _ = std::fs::create_dir_all(dirname(path));
    std::fs::write(path, emit_rs::json::to_file_string(value)).is_ok()
}

/// `Object.keys(value)` for a value `typeof` calls an object: an object's
/// keys (index keys first), an array's indices, nothing for anything else.
pub(crate) fn js_keys(value: &Value) -> Vec<String> {
    js_spread(value).into_iter().map(|(k, _)| k).collect()
}

/// `{ ...value }` (and `Object.entries`) of an object or an array.
pub(crate) fn js_spread(value: &Value) -> Vec<(String, Value)> {
    match value {
        Value::Object(m) => emit_rs::js::ordered_entries(m)
            .into_iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        Value::Array(a) => a
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v.clone()))
            .collect(),
        _ => Vec::new(),
    }
}

/// `readdirSync(dir)`, in the current [`emit_rs::listing`] order.
pub(crate) fn read_dir_names(dir: &str) -> std::io::Result<Vec<String>> {
    let mut names: Vec<String> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    emit_rs::listing::arrange(&mut names, |n| n.as_bytes());
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::errno;
    use super::{dirname, node_error};

    #[test]
    fn dirname_matches_node() {
        // node -e 'path.posix.dirname(x)' for each input.
        for (input, want) in [
            ("/a/b/", "/a"),
            ("/", "/"),
            ("a", "."),
            ("", "."),
            ("/a", "/"),
            ("a/b", "a"),
            ("//a", "//"),
            ("/a//", "/"),
            ("a/", "."),
            ("//", "/"),
            ("a//b", "a/"),
            ("/a/b", "/a"),
        ] {
            assert_eq!(dirname(input), want, "dirname({input:?})");
        }
    }

    #[cfg(unix)]
    #[test]
    fn node_error_uses_node_texts() {
        // libuv's uv_strerror texts, as Node prints them.
        for (errno, want) in [
            (2, "ENOENT: no such file or directory, lstat '/x'"),
            (13, "EACCES: permission denied, lstat '/x'"),
            (1, "EPERM: operation not permitted, lstat '/x'"),
            (17, "EEXIST: file already exists, lstat '/x'"),
            (20, "ENOTDIR: not a directory, lstat '/x'"),
            (21, "EISDIR: illegal operation on a directory, lstat '/x'"),
            (
                errno::ENOTEMPTY,
                "ENOTEMPTY: directory not empty, lstat '/x'",
            ),
            (18, "EXDEV: cross-device link not permitted, lstat '/x'"),
            (
                errno::ELOOP,
                "ELOOP: too many symbolic links encountered, lstat '/x'",
            ),
            (
                errno::ENAMETOOLONG,
                "ENAMETOOLONG: name too long, lstat '/x'",
            ),
            (30, "EROFS: read-only file system, lstat '/x'"),
        ] {
            let e = std::io::Error::from_raw_os_error(errno);
            assert_eq!(node_error(&e, "lstat", "/x"), want);
        }
        let e = std::io::Error::from_raw_os_error(21);
        assert_eq!(
            node_error(&e, "read", "/x"),
            "EISDIR: illegal operation on a directory, read"
        );
    }
}
