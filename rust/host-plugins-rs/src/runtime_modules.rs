//! `src/services/host-plugin-runtime-modules.ts`: `filterHostPluginRuntimeFiles`, the step of
//! `emitHostPluginTrees` that keeps Claude Code mods (JavaScript or TypeScript modules under
//! `hooks/`, or named by a `hooks.json` or a plugin manifest) out of hosts that cannot run
//! them, and strips the module references from the `hooks.json` files it keeps.
//!
//! Held (`Err`): a JSON file `serde_json` refuses where `JSON.parse` may read it (a lone
//! surrogate escape, a number out of the double range, deep nesting).

use crate::js::normalize;
use emit_rs::js::{is_space, ordered_entries};
use serde_json::{Map, Value};
use std::collections::HashSet;

const PLUGIN_MANIFEST_PATHS: [&str; 3] = [
    "plugin.json",
    ".claude-plugin/plugin.json",
    ".cursor-plugin/plugin.json",
];
const MODULE_EXTENSIONS: [&str; 8] = ["js", "mjs", "cjs", "jsx", "ts", "mts", "cts", "tsx"];

/// The prefix of a held outcome.
pub const HELD_PREFIX: &str = "Held: ";

/// `HostPluginTreeFile`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostPluginTreeFile {
    pub relative_path: String,
    pub content: String,
    /// `encoding`: `"utf8"`, `"base64"`, or absent.
    pub encoding: Option<String>,
}

/// `FilterHostPluginRuntimeFilesResult`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterHostPluginRuntimeFilesResult {
    pub files: Vec<HostPluginTreeFile>,
    pub skipped_modules: Vec<String>,
}

fn is_base64(file: &HostPluginTreeFile) -> bool {
    file.encoding.as_deref() == Some("base64")
}

/// `MODULE_EXT.test(name)`: `/\.(js|mjs|cjs|jsx|ts|mts|cts|tsx)$/i`.
fn has_module_extension(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        MODULE_EXTENSIONS
            .iter()
            .any(|m| ext.eq_ignore_ascii_case(m))
    })
}

/// The last `/` segment of a path (`split("/").pop()`).
fn last_segment(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `hasRuntimeModuleExtension`.
fn has_runtime_module_extension(path: &str) -> bool {
    has_module_extension(last_segment(&posix_path(path)))
}

/// `posixPath`.
fn posix_path(path: &str) -> String {
    path.replace('\\', "/")
}

/// `isLoaderJsonPath`.
fn is_loader_json_path(path: &str) -> bool {
    path == "hooks.json" || path.ends_with("/hooks.json")
}

/// `isUnderHooksDir`.
fn is_under_hooks_dir(path: &str) -> bool {
    path == "hooks" || path.starts_with("hooks/")
}

/// `isModuleRefString`.
fn is_module_ref_string(value: &str) -> bool {
    let normalized = posix_path(value);
    if normalized
        .chars()
        .any(|c| is_space(c) || c == '*' || c == '?')
    {
        return false;
    }
    // `/^(?:\.\.\/|\.\/)*(?:[^/]+\/)*[^/]+$/`: segments joined by single slashes, none empty.
    if normalized.split('/').any(str::is_empty) {
        return false;
    }
    has_module_extension(last_segment(&normalized))
}

/// Node's `path.posix.dirname`.
fn dirname(path: &str) -> String {
    let dir = dirname_uncut(path);
    os_rs::keep_root(path, &dir).to_owned()
}

fn dirname_uncut(path: &str) -> String {
    if path.is_empty() {
        return ".".into();
    }
    let bytes = path.as_bytes();
    let has_root = bytes[0] == b'/';
    let mut end: Option<usize> = None;
    let mut matched_slash = true;
    for i in (1..bytes.len()).rev() {
        if bytes[i] == b'/' {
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
        Some(end) => path[..end].into(),
    }
}

/// `posixPath(ref).replace(/^\.\//, "")`.
fn strip_dot_slash(reference: &str) -> String {
    let posix = posix_path(reference);
    match posix.strip_prefix("./") {
        Some(rest) => rest.to_owned(),
        None => posix,
    }
}

/// `resolveModuleRef(jsonPath, ref)`.
fn resolve_module_ref(json_path: &str, reference: &str) -> String {
    let stripped = strip_dot_slash(reference);
    let dir = dirname(json_path);
    if dir == "." || dir.is_empty() {
        return normalize(&stripped);
    }
    crate::js::join(&[&dir, &stripped])
}

/// `JSON.parse(content)`: `Ok(None)` where it throws, held where `serde_json` may refuse a
/// text it reads.
fn parse_json(path: &str, content: &str) -> Result<Option<Value>, String> {
    match serde_json::from_str::<Value>(content) {
        Ok(value) => Ok(Some(value)),
        Err(e) => {
            let message = e.to_string();
            if ["surrogate", "hex escape", "out of range", "recursion limit"]
                .iter()
                .any(|m| message.contains(m))
            {
                Err(format!(
                    "{HELD_PREFIX}{path} holds JSON HarnessTap cannot read ({message})"
                ))
            } else {
                Ok(None)
            }
        }
    }
}

/// `collectModulePathsFromJsonFile`.
fn collect_module_paths_from_json_file(
    content: &str,
    json_path: &str,
    module_paths: &mut HashSet<String>,
) -> Result<(), String> {
    let is_loader = is_loader_json_path(json_path);
    let is_manifest = PLUGIN_MANIFEST_PATHS.contains(&json_path);
    if !is_loader && !is_manifest {
        return Ok(());
    }
    let Some(doc) = parse_json(json_path, content)? else {
        return Ok(());
    };
    if is_loader {
        walk_module_refs(&doc, json_path, module_paths);
    }
    if is_manifest
        && let Some(Value::String(hooks)) = doc.as_object().and_then(|d| d.get("hooks"))
        && is_module_ref_string(hooks)
    {
        module_paths.insert(normalize(&strip_dot_slash(hooks)));
    }
    Ok(())
}

/// `isDeclarativeHookObject`.
fn is_declarative_hook_object(value: &Map<String, Value>) -> bool {
    ["command", "url", "prompt"]
        .iter()
        .any(|k| matches!(value.get(*k), Some(Value::String(_))))
}

/// `walkModuleRefs`.
fn walk_module_refs(value: &Value, json_path: &str, module_paths: &mut HashSet<String>) {
    match value {
        Value::String(s) => {
            if is_module_ref_string(s) {
                module_paths.insert(resolve_module_ref(json_path, s));
            }
        }
        Value::Array(items) => {
            for item in items {
                walk_module_refs(item, json_path, module_paths);
            }
        }
        Value::Object(map) => {
            if is_declarative_hook_object(map) {
                return;
            }
            for (_, child) in ordered_entries(map) {
                walk_module_refs(child, json_path, module_paths);
            }
        }
        _ => {}
    }
}

/// `rewriteValue`: `None` is `DROP`.
fn rewrite_value(value: &Value, stripped: &mut bool) -> Option<Value> {
    match value {
        Value::String(s) => {
            if is_module_ref_string(s) {
                *stripped = true;
                return None;
            }
            Some(value.clone())
        }
        Value::Array(items) => {
            let next: Vec<Value> = items
                .iter()
                .filter_map(|item| rewrite_value(item, stripped))
                .collect();
            (!next.is_empty()).then_some(Value::Array(next))
        }
        Value::Object(record) => {
            if is_declarative_hook_object(record) {
                return Some(value.clone());
            }
            let had_hooks = record.contains_key("hooks");
            let mut next = Map::new();
            for (key, child) in ordered_entries(record) {
                let Some(rewritten) = rewrite_value(child, stripped) else {
                    continue;
                };
                // `next["__proto__"] = value` sets the prototype (or does nothing): never an
                // own key, so `JSON.stringify` and `Object.keys` do not see it.
                if key == "__proto__" {
                    continue;
                }
                next.insert(key.clone(), rewritten);
            }
            if had_hooks && !next.contains_key("hooks") {
                return None;
            }
            (!next.is_empty()).then_some(Value::Object(next))
        }
        _ => Some(value.clone()),
    }
}

/// `hasRemainingHookEntries`.
fn has_remaining_hook_entries(value: &Value) -> bool {
    match value.as_object().and_then(|v| v.get("hooks")) {
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
        _ => false,
    }
}

/// `rewriteLoaderJson`: `None` drops the file.
fn rewrite_loader_json(
    path: &str,
    content: &str,
    hooks_dir_has_module: bool,
) -> Result<Option<String>, String> {
    let Some(doc) = parse_json(path, content)? else {
        return Ok((!hooks_dir_has_module).then(|| content.to_owned()));
    };
    let mut stripped = false;
    let rewritten = rewrite_value(&doc, &mut stripped);
    if !stripped {
        return Ok(Some(content.to_owned()));
    }
    match rewritten {
        Some(v) if has_remaining_hook_entries(&v) => {
            Ok(Some(format!("{}\n", emit_rs::json::stringify(&v, "  "))))
        }
        _ => Ok(None),
    }
}

/// `filterHostPluginRuntimeFiles(files, allowRuntimeModules)`.
pub fn filter_host_plugin_runtime_files(
    files: &[HostPluginTreeFile],
    allow_runtime_modules: bool,
) -> Result<FilterHostPluginRuntimeFilesResult, String> {
    if allow_runtime_modules {
        return Ok(FilterHostPluginRuntimeFilesResult {
            files: files.to_vec(),
            skipped_modules: Vec::new(),
        });
    }
    let mut module_paths = HashSet::new();
    let mut hooks_dir_has_module = false;
    for file in files {
        let path = posix_path(&file.relative_path);
        if is_under_hooks_dir(&path) && has_runtime_module_extension(&path) {
            module_paths.insert(path);
            hooks_dir_has_module = true;
        }
    }
    for file in files {
        if is_base64(file) {
            continue;
        }
        let path = posix_path(&file.relative_path);
        collect_module_paths_from_json_file(&file.content, &path, &mut module_paths)?;
    }
    let mut skipped: Vec<String> = Vec::new();
    let mut next_files = Vec::new();
    for file in files {
        let path = posix_path(&file.relative_path);
        if module_paths.contains(&path)
            || (is_under_hooks_dir(&path) && has_runtime_module_extension(&path))
        {
            if !skipped.contains(&path) {
                skipped.push(path);
            }
            continue;
        }
        if is_base64(file) || !is_loader_json_path(&path) {
            next_files.push(file.clone());
            continue;
        }
        if let Some(content) = rewrite_loader_json(&path, &file.content, hooks_dir_has_module)? {
            next_files.push(HostPluginTreeFile {
                relative_path: file.relative_path.clone(),
                content,
                encoding: None,
            });
        }
    }
    // `[...set].sort()`: UTF-16 code unit order.
    skipped.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    Ok(FilterHostPluginRuntimeFilesResult {
        files: next_files,
        skipped_modules: skipped,
    })
}
