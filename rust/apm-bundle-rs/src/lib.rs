//! Reading Agent Plugins bundles as `src/services/apm-bundle.ts` does: an `.ap.json`
//! envelope (`agent-plugins/envelope.ts`), a `.zip` bundle or a package folder, each checked
//! against the `pack.bundle_files` hashes of its `apm.lock.yaml`. Read only: nothing here
//! writes, except [`pack`], which packs a project into a new bundle.
//!
//! A file map is a list of `(path, value)` in `Object.keys` order (array-index keys first,
//! ascending, then the rest in insertion order), the order the original iterates in.
//!
//! Held, as [`BundleError::Held`], where the original's behavior comes from JavaScript object
//! semantics this port does not model: a `__proto__` path (assigning it sets the map's
//! prototype instead of adding an entry), and, when a lockfile lists `pack.bundle_files`, a
//! listed or present path that names an `Object.prototype` member (the original's lookups find
//! the inherited member). Also held: YAML the `yaml-rs` port does not support, and a listed
//! hash that `yaml-rs` reads as `null` (it reads `.inf`, `.nan` and an overflowing number as
//! `null` too, where the original's mismatch message prints `infinity` or `nan`). Each refuses the bundle; none accepts one the original refuses.

#![forbid(unsafe_code)]

pub mod ap_build;
pub mod ap_import;
mod ap_mcp;
pub mod ap_package;
pub mod migrate_export;
pub mod pack;
pub mod package_export;
pub mod publish_gate;
mod vendor_extensions;
pub mod workspace;

use apm_rs::path_containment::{PathEscapeError, assert_contained_path, posix_resolve};
use apm_rs::zip_archive::{ZipError, read_zip_archive};
use fs_layer_rs::js_bytes::{from_base64, to_base64, utf8_lossy};
use js_json_rs::JsonValue;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::path::Path;

pub const AP_PACKAGE_SCHEMA: &str = "urn:harnesstap:ap-package:v1";
pub const AP_ENVELOPE_EXTENSION: &str = ".ap.json";
pub const PACK_LOCKFILE_NAME: &str = "apm.lock.yaml";

const OBJECT_PROTOTYPE_KEYS: [&str; 12] = [
    "constructor",
    "__defineGetter__",
    "__defineSetter__",
    "hasOwnProperty",
    "__lookupGetter__",
    "__lookupSetter__",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toString",
    "valueOf",
    "__proto__",
    "toLocaleString",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApEncoding {
    Utf8,
    Base64,
}

impl ApEncoding {
    pub fn as_str(self) -> &'static str {
        match self {
            ApEncoding::Utf8 => "utf8",
            ApEncoding::Base64 => "base64",
        }
    }
}

/// `ApPackageFile`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApPackageFile {
    pub encoding: ApEncoding,
    pub content: String,
}

/// `ApPackageFiles`, in `Object.keys` order.
pub type ApPackageFiles = Vec<(String, ApPackageFile)>;

/// What the original throws, by its error name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BundleError {
    /// A plain `Error` (the envelope checks, the legacy TOML rejection, the path checks, and
    /// file system errors in Node's words).
    Error(String),
    PathEscape(PathEscapeError),
    /// `BundleSymlinkError`.
    Symlink(String),
    /// `BundleIntegrityError`.
    Integrity(String),
    Zip(ZipError),
    /// The `yaml` package's `YAMLParseError`; the message is `yaml-rs`'s, not the original's.
    Yaml(String),
    /// Where this port does not reproduce the original (see the crate docs).
    Held(String),
}

impl BundleError {
    pub fn name(&self) -> &'static str {
        match self {
            BundleError::Error(_) => "Error",
            BundleError::PathEscape(_) => "PathEscapeError",
            BundleError::Symlink(_) => "BundleSymlinkError",
            BundleError::Integrity(_) => "BundleIntegrityError",
            BundleError::Zip(e) => e.name(),
            BundleError::Yaml(_) => "YAMLParseError",
            BundleError::Held(_) => "Held",
        }
    }

    pub fn message(&self) -> String {
        match self {
            BundleError::Error(m)
            | BundleError::Symlink(m)
            | BundleError::Integrity(m)
            | BundleError::Yaml(m)
            | BundleError::Held(m) => m.clone(),
            BundleError::PathEscape(e) => e.message.clone(),
            BundleError::Zip(e) => e.message(),
        }
    }
}

impl std::fmt::Display for BundleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for BundleError {}

type R<T> = Result<T, BundleError>;

/// JavaScript's default `sort()` order for strings: UTF-16 code units.
pub fn utf16_cmp(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

fn array_index(key: &str) -> Option<u32> {
    if key.is_empty()
        || (key.len() > 1 && key.starts_with('0'))
        || !key.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    key.parse::<u32>().ok().filter(|&n| n != u32::MAX)
}

/// Entries in `Object.keys` order: array-index keys ascending, then the rest as inserted.
fn js_key_order<T>(entries: Vec<(String, T)>) -> Vec<(String, T)> {
    let (mut indexed, rest): (Vec<_>, Vec<_>) = entries
        .into_iter()
        .partition(|(k, _)| array_index(k).is_some());
    indexed.sort_by_key(|(k, _)| array_index(k));
    indexed.extend(rest);
    indexed
}

fn proto_held(key: &str) -> BundleError {
    BundleError::Held(format!(
        "a bundle path named __proto__ sets the file map's prototype in the original: {key}"
    ))
}

/// `object[key] = value` on a plain object, a `__proto__` key held.
fn js_set<T>(entries: &mut Vec<(String, T)>, key: &str, value: T) -> R<()> {
    if key == "__proto__" {
        return Err(proto_held(key));
    }
    match entries.iter_mut().find(|(k, _)| k == key) {
        Some(slot) => slot.1 = value,
        None => entries.push((key.to_owned(), value)),
    }
    Ok(())
}

fn is_record(value: &JsonValue) -> bool {
    matches!(value, JsonValue::Object(_))
}

/// `String(value)` for a `JSON.parse` value, held where it throws: an object with its own
/// `toString` key (JSON cannot make it callable, so `ToPrimitive` fails with `Cannot convert
/// object to primitive value`), alone or inside an array.
fn js_string_or_held(value: &JsonValue) -> R<String> {
    fn throws(value: &JsonValue) -> bool {
        match value {
            JsonValue::Object(_) => value.get("toString").is_some(),
            JsonValue::Array(items) => items.iter().any(throws),
            _ => false,
        }
    }
    if throws(value) {
        return Err(BundleError::Held(
            "String() of an object with its own toString key throws in the original".into(),
        ));
    }
    Ok(js_string(value))
}

/// `String(value)` for a `JSON.parse` value.
fn js_string(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "null".into(),
        JsonValue::Bool(b) => b.to_string(),
        // ryu-js prints as `Number#toString` does: `0` for -0, `Infinity`, `-Infinity`.
        JsonValue::Number(n) => ryu_js::Buffer::new().format(*n).to_owned(),
        JsonValue::String(s) => s.clone(),
        JsonValue::Array(items) => items
            .iter()
            .map(|item| match item {
                JsonValue::Null => String::new(),
                other => js_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        JsonValue::Object(_) => "[object Object]".into(),
    }
}

/// `isApEnvelopePath`.
pub fn is_ap_envelope_path(file_path: &str) -> bool {
    file_path.to_lowercase().ends_with(AP_ENVELOPE_EXTENSION)
}

/// `isZipBundlePath`.
pub fn is_zip_bundle_path(source: &str) -> bool {
    source.to_lowercase().ends_with(".zip")
}

/// `looksLikeFilesystemPath`.
pub fn looks_like_filesystem_path(source: &str) -> bool {
    source.contains('/') || source.contains('\\') || source.starts_with('.')
}

/// `isLegacyTomlTransportPath` (`legacy-toml-transport.ts`).
pub fn is_legacy_toml_transport_path(file_path: &str) -> bool {
    let lower = file_path.to_lowercase();
    lower.ends_with(".harnesstap.toml") || lower.ends_with(".environment.toml")
}

/// `legacyTomlTransportRejection`.
pub fn legacy_toml_transport_rejection(file_path: &str) -> String {
    format!(
        "{file_path} is a HarnessTap TOML transport file, which is no longer supported. \
         Portable artifacts are Agent Plugins packages: a directory with a plugin.json, \
         or a single .ap.json envelope."
    )
}

/// `parseApEnvelope(raw, label)`.
pub fn parse_ap_envelope(raw: &str, label: &str) -> R<ApPackageFiles> {
    let document = js_json_rs::parse_bounded(raw)
        .ok_or_else(|| BundleError::Held(format!("{label} is nested too deep to read")))?
        .map_err(|e| BundleError::Error(format!("{label} is not valid JSON: {}", e.message)))?;
    if !is_record(&document) {
        return Err(BundleError::Error(format!("{label} must be a JSON object")));
    }
    match document.get("schema") {
        Some(JsonValue::String(s)) if s == AP_PACKAGE_SCHEMA => {}
        other => {
            let shown = match other {
                None => "undefined".to_owned(),
                Some(v) => js_string_or_held(v)?,
            };
            return Err(BundleError::Error(format!(
                "{label} declares schema {shown}; expected {AP_PACKAGE_SCHEMA}"
            )));
        }
    }
    let Some(JsonValue::Object(members)) = document.get("files") else {
        return Err(BundleError::Error(format!(
            "{label} must have a files object"
        )));
    };
    let mut files: ApPackageFiles = Vec::new();
    for (path, value) in js_key_order(members.iter().map(|(k, v)| (k.clone(), v)).collect()) {
        if path.split('/').any(|s| s == "..") {
            return Err(BundleError::PathEscape(PathEscapeError {
                entry: path.clone(),
                message: format!("Path escapes the package root: {path} (root: .)"),
            }));
        }
        assert_contained_path(".", &path).map_err(BundleError::PathEscape)?;
        if !is_record(value) {
            return Err(BundleError::Error(format!(
                "{label}: entry {path} must be an object"
            )));
        }
        let encoding = match value.get("encoding") {
            Some(JsonValue::String(s)) if s == "utf8" => ApEncoding::Utf8,
            Some(JsonValue::String(s)) if s == "base64" => ApEncoding::Base64,
            other => {
                let shown = match other {
                    None => "undefined".to_owned(),
                    Some(v) => js_string_or_held(v)?,
                };
                return Err(BundleError::Error(format!(
                    "{label}: entry {path} has unsupported encoding {shown}"
                )));
            }
        };
        let Some(JsonValue::String(content)) = value.get("content") else {
            return Err(BundleError::Error(format!(
                "{label}: entry {path} must have string content"
            )));
        };
        // Keys of one parsed object are already distinct (as UTF-16, so two lone surrogates
        // that both print as U+FFFD stay two entries): append, holding only `__proto__`.
        if path == "__proto__" {
            return Err(proto_held(&path));
        }
        files.push((
            path,
            ApPackageFile {
                encoding,
                content: content.clone(),
            },
        ));
    }
    Ok(files)
}

/// `packageFileFromBytes`: text when there is no NUL byte and decoding makes no U+FFFD.
pub fn package_file_from_bytes(bytes: &[u8]) -> ApPackageFile {
    if !bytes.contains(&0) {
        let text = utf8_lossy(bytes);
        if !text.contains('\u{FFFD}') {
            return ApPackageFile {
                encoding: ApEncoding::Utf8,
                content: text,
            };
        }
    }
    ApPackageFile {
        encoding: ApEncoding::Base64,
        content: to_base64(bytes),
    }
}

/// `bytesFromPackageFiles`.
pub fn bytes_from_package_files(files: &ApPackageFiles) -> R<Vec<(String, Vec<u8>)>> {
    let mut out = Vec::new();
    for (path, entry) in files {
        let bytes = match entry.encoding {
            ApEncoding::Base64 => from_base64(&entry.content),
            ApEncoding::Utf8 => entry.content.as_bytes().to_vec(),
        };
        js_set(&mut out, path, bytes)?;
    }
    Ok(js_key_order(out))
}

/// `toPackageFiles`.
pub fn to_package_files(files: &[(String, Vec<u8>)]) -> R<ApPackageFiles> {
    let mut sorted: Vec<&(String, Vec<u8>)> = files.iter().collect();
    sorted.sort_by(|a, b| utf16_cmp(&a.0, &b.0));
    let mut out = Vec::new();
    for (path, bytes) in sorted {
        js_set(&mut out, path, package_file_from_bytes(bytes))?;
    }
    Ok(js_key_order(out))
}

/// `sha256Hex`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `normalizeSha256`: drops a leading `sha256:` (ASCII case-insensitive), then lowercases.
pub fn normalize_sha256(value: &str) -> String {
    let rest = match value.get(..7) {
        Some(prefix) if prefix.eq_ignore_ascii_case("sha256:") => &value[7..],
        _ => value,
    };
    rest.to_lowercase()
}

fn integrity(message: String) -> BundleError {
    BundleError::Integrity(message)
}

/// The listed `pack.bundle_files` as `(path, String(hash))`, or `None` when the lockfile is
/// missing, not a mapping, or lists no `bundle_files` mapping.
fn bundle_file_map(files: &[(String, Vec<u8>)]) -> R<Option<Vec<(String, String)>>> {
    let Some((_, lock_bytes)) = files.iter().find(|(k, _)| k == PACK_LOCKFILE_NAME) else {
        return Ok(None);
    };
    let text = utf8_lossy(lock_bytes);
    let parsed = yaml_rs::parse(&text).map_err(|e| match e {
        yaml_rs::YamlError::Parse { message, .. } => BundleError::Yaml(message),
        yaml_rs::YamlError::Unsupported(m) => {
            BundleError::Held(format!("unsupported YAML in {PACK_LOCKFILE_NAME}: {m}"))
        }
    })?;
    let Some(bundle_files) = parsed
        .as_object()
        .and_then(|lock| lock.get("pack"))
        .and_then(Value::as_object)
        .and_then(|pack| pack.get("bundle_files"))
        .and_then(Value::as_object)
    else {
        return Ok(None);
    };
    let mut listed = Vec::new();
    for (path, hash) in emit_rs::js::ordered_entries(bundle_files) {
        if hash.is_null() {
            // yaml-rs reads `.inf`, `.nan` and an overflowing number as null too, and the
            // original prints those as `infinity`/`nan` in its mismatch message.
            return Err(BundleError::Held(format!(
                "pack.bundle_files hash for {path} reads as null, which may be a YAML non-finite number"
            )));
        }
        listed.push((path.clone(), emit_rs::js::to_string(hash)));
    }
    Ok(Some(listed))
}

/// `verifyPackedBundleBytes(files)`.
pub fn verify_packed_bundle_bytes(files: &[(String, Vec<u8>)]) -> R<()> {
    let Some(listed) = bundle_file_map(files)? else {
        return Ok(());
    };
    let held = |path: &str| {
        BundleError::Held(format!(
            "bundle path {path} names an Object.prototype member, which the original's lookups inherit"
        ))
    };
    for path in listed
        .iter()
        .map(|(p, _)| p)
        .chain(files.iter().map(|(p, _)| p))
    {
        if OBJECT_PROTOTYPE_KEYS.contains(&path.as_str()) {
            return Err(held(path));
        }
    }
    let mut listed_paths: Vec<&(String, String)> = listed.iter().collect();
    listed_paths.sort_by(|a, b| utf16_cmp(&a.0, &b.0));
    let mut present_paths: Vec<&String> = files
        .iter()
        .map(|(p, _)| p)
        .filter(|p| p.as_str() != PACK_LOCKFILE_NAME)
        .collect();
    present_paths.sort_by(|a, b| utf16_cmp(a, b));

    for (path, expected) in listed_paths {
        if path.split('/').any(|s| s == "..") || path.starts_with('/') {
            return Err(integrity(format!(
                "Unsafe pack.bundle_files path {path}: pack aborted closed"
            )));
        }
        let Some((_, bytes)) = files.iter().find(|(p, _)| p == path) else {
            return Err(integrity(format!(
                "Bundle is missing {path} listed in pack.bundle_files"
            )));
        };
        if expected.is_empty() {
            continue;
        }
        let actual = sha256_hex(bytes);
        let want = normalize_sha256(expected);
        if want != actual {
            return Err(integrity(format!(
                "Bundle hash mismatch for {path}: lockfile records {want}, file is {actual}"
            )));
        }
    }
    for path in present_paths {
        if !listed.iter().any(|(p, _)| p == path) {
            return Err(integrity(format!(
                "Bundle contains extra file {path} that is not listed in pack.bundle_files"
            )));
        }
    }
    Ok(())
}

fn fs_error(e: &std::io::Error, syscall: &str, path: &str) -> BundleError {
    BundleError::Error(fs_layer_rs::node_error(e, syscall, path))
}

fn exists(path: &str) -> bool {
    std::fs::metadata(path).is_ok()
}

fn is_directory(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_dir())
}

/// `isPluginPackageDirectory(source)`.
pub fn is_plugin_package_directory(source: &str) -> bool {
    let resolved = posix_resolve(&[source]);
    is_directory(&resolved) && exists(&format!("{resolved}/plugin.json"))
}

fn read_file(path: &str) -> R<Vec<u8>> {
    std::fs::read(path).map_err(|e| {
        let syscall = if e.raw_os_error() == Some(21) {
            "read"
        } else {
            "open"
        };
        fs_error(&e, syscall, path)
    })
}

fn files_from_directory(package_dir: &str) -> R<Vec<(String, Vec<u8>)>> {
    let meta =
        std::fs::symlink_metadata(package_dir).map_err(|e| fs_error(&e, "lstat", package_dir))?;
    if meta.file_type().is_symlink() {
        return Err(BundleError::Symlink(
            "Symlinks are not allowed in a bundle: .".into(),
        ));
    }
    let mut paths =
        apm_rs::overlay::list_contained_regular_files(Path::new(package_dir)).map_err(|e| {
            if e.name == "BundleSymlinkError" {
                BundleError::Symlink(e.message)
            } else {
                // Rust I/O text, not Node's: the original answers these, so hold.
                BundleError::Held(e.message)
            }
        })?;
    paths.sort_by(|a, b| utf16_cmp(a, b));
    let mut files = Vec::new();
    for path in paths {
        let bytes = read_file(&format!("{package_dir}/{path}"))?;
        js_set(&mut files, &path, bytes)?;
    }
    Ok(files)
}

fn files_from_zip(archive_path: &str) -> R<Vec<(String, Vec<u8>)>> {
    let members = read_zip_archive(&read_file(archive_path)?).map_err(BundleError::Zip)?;
    let mut files = Vec::new();
    for member in members {
        js_set(&mut files, &member.path, member.data)?;
    }
    Ok(js_key_order(files))
}

/// `readContainedPackageFiles(root)` of a folder without symlinks: any link is an error.
pub fn read_contained_package_files(root: &str) -> R<ApPackageFiles> {
    to_package_files(&files_from_directory(root)?)
}

/// `readContainedPackageFiles(root)` as the original has it: a file link that stays in the folder
/// is read, one that leaves it or leads nowhere is left out. A folder link needs no walk: what it
/// leads to in the folder is read under its own path. For a check of the folder; an import takes
/// [`read_contained_package_files`].
pub(crate) fn read_linked_package_files(root: &str) -> R<ApPackageFiles> {
    fn walk(root: &Path, dir: &Path, files: &mut Vec<(String, Vec<u8>)>) -> R<()> {
        let scan = |e: std::io::Error| fs_error(&e, "scandir", &dir.to_string_lossy());
        let mut entries = std::fs::read_dir(dir)
            .and_then(Iterator::collect::<Result<Vec<_>, _>>)
            .map_err(scan)?;
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let path = entry.path();
            // Node decodes a name that is not UTF-8 to one that is not there, and goes on.
            let Some(relative) = path.strip_prefix(root).ok().and_then(Path::to_str) else {
                continue;
            };
            let Ok(real) = std::fs::canonicalize(&path) else {
                continue;
            };
            let Ok(meta) = std::fs::metadata(&real) else {
                continue;
            };
            if !real.starts_with(root) {
                continue;
            }
            if meta.is_dir() {
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    walk(root, &path, files)?;
                }
            } else if meta.is_file() {
                js_set(files, relative, read_file(&path.to_string_lossy())?)?;
            } else {
                // The original waits on a pipe.
                return Err(BundleError::Held(format!(
                    "{relative} is not a regular file"
                )));
            }
        }
        Ok(())
    }
    let real = std::fs::canonicalize(root).map_err(|e| fs_error(&e, "realpath", root))?;
    let mut files = Vec::new();
    walk(&real, &real, &mut files)?;
    to_package_files(&files)
}

/// `loadVerifiedPackageFiles(filePath)`.
pub fn load_verified_package_files(file_path: &str) -> R<ApPackageFiles> {
    let resolved = posix_resolve(&[file_path]);
    if is_legacy_toml_transport_path(&resolved) {
        return Err(BundleError::Error(legacy_toml_transport_rejection(
            &resolved,
        )));
    }
    if is_ap_envelope_path(&resolved) {
        let raw = utf8_lossy(&read_file(&resolved)?);
        let files = parse_ap_envelope(&raw, &resolved)?;
        verify_packed_bundle_bytes(&bytes_from_package_files(&files)?)?;
        return Ok(files);
    }
    if is_zip_bundle_path(&resolved) {
        let files = files_from_zip(&resolved)?;
        verify_packed_bundle_bytes(&files)?;
        return to_package_files(&files);
    }
    if is_directory(&resolved) {
        if !exists(&format!("{resolved}/plugin.json")) {
            return Err(BundleError::Error(format!(
                "{resolved} is a directory but has no plugin.json: expected an Agent Plugins package."
            )));
        }
        let files = files_from_directory(&resolved)?;
        verify_packed_bundle_bytes(&files)?;
        return to_package_files(&files);
    }
    Err(BundleError::Error(format!(
        "Cannot tell what {resolved} is. Pass an Agent Plugins package directory, a .zip bundle, or an .ap.json envelope."
    )))
}

#[cfg(test)]
mod string_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn unreadable_package_folder_is_held() {
        use std::os::unix::fs::PermissionsExt;
        let dir =
            std::env::temp_dir().join(format!("apm-bundle-unreadable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("plugin.json"), "{}").unwrap();
        std::fs::set_permissions(dir.join("sub"), std::fs::Permissions::from_mode(0o000)).unwrap();
        let readable = std::fs::read_dir(dir.join("sub")).is_ok(); // root reads anyway
        let result = files_from_directory(&dir.to_string_lossy());
        std::fs::set_permissions(dir.join("sub"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        if !readable {
            assert!(matches!(result, Err(BundleError::Held(_))));
        }
    }

    #[test]
    fn string_of_an_own_to_string_is_held() {
        let parse = |t: &str| js_json_rs::parse(t).expect("json");
        assert_eq!(
            js_string_or_held(&parse(r#"{"a":1}"#)).ok().as_deref(),
            Some("[object Object]")
        );
        assert_eq!(
            js_string_or_held(&parse(r#"[1,null,"x"]"#)).ok().as_deref(),
            Some("1,,x")
        );
        for held in [
            r#"{"toString":0}"#,
            r#"[1,{"toString":"x"}]"#,
            r#"[[{"toString":null}]]"#,
        ] {
            assert!(
                matches!(js_string_or_held(&parse(held)), Err(BundleError::Held(_))),
                "{held}"
            );
        }
    }
}
