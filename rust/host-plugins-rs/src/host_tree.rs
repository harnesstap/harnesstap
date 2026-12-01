//! The pure parts of `src/services/host-plugin-serialize.ts` that `emitHostPluginTrees` builds
//! on: `assignCursorLocalPluginFolders`, `hostPluginRelativeRoot` (with `pluginRef`,
//! `marketplaceName` and `versionDirName`), `collectPluginFiles` and `emittedHostPluginTree`.
//! They read the package folder and name where its host copy goes; nothing is written here.
//!
//! Errors as `${name}: ${message}`: the `TypeError` the original throws where it calls `trim`
//! on a `marketplace_name` or `resolved_version` that is not a string. Held (`Held:` error):
//! the JSON the runtime filter or the spec translation holds.

use crate::cursor_local::{
    CURSOR_LOCAL_PLUGIN_SIDECAR, CURSOR_LOCAL_PLUGINS_RELATIVE_ROOT,
    cursor_local_plugin_folder_name, sanitize_cursor_local_folder_segment,
};
use crate::manifest::parse_plugin_ref;
use crate::runtime_modules::{HostPluginTreeFile, filter_host_plugin_runtime_files};
use crate::spec_emit::{HostPluginLayout, PluginDataDirs, translate_emitted_spec_tree};
use emit_rs::js::{to_string, trim, truthy};
use models_rs::resource::Resource;
use serde_json::Value;

const SKIP_DIR_NAMES: [&str; 3] = [".git", "node_modules", ".refresh-staging"];

/// `resource.metadata ?? {}` read at `key`; `None` for `undefined`.
fn meta<'a>(resource: &'a Resource, key: &str) -> Option<&'a Value> {
    match &resource.metadata {
        Value::Object(map) => map.get(key),
        _ => None,
    }
}

/// `isHostPluginPinResource`.
pub fn is_host_plugin_pin_resource(resource: &Resource) -> bool {
    if resource.resource_type != "plugin" {
        return false;
    }
    let kind = meta(resource, "source_kind");
    if kind.is_some_and(|k| k == "catalog") {
        return false;
    }
    kind.is_some_and(|k| k == "marketplace" || k == "local") || resource.origin_ref.contains('@')
}

/// `pluginRef`.
pub fn plugin_ref(resource: &Resource) -> String {
    if resource.origin_ref.contains('@') {
        return resource.origin_ref.clone();
    }
    match meta(resource, "marketplace_name") {
        Some(m) if truthy(m) => format!("{}@{}", resource.name, to_string(m)),
        _ => resource.name.clone(),
    }
}

/// `marketplaceName`: the metadata's value when truthy (of any type), else the ref's
/// marketplace, else `"local"`.
fn marketplace_name(resource: &Resource) -> Value {
    if let Some(m) = meta(resource, "marketplace_name")
        && truthy(m)
    {
        return m.clone();
    }
    let reference = plugin_ref(resource);
    let (_, marketplace) = parse_plugin_ref(&reference);
    Value::String(if marketplace.is_empty() {
        "local".to_owned()
    } else {
        marketplace.to_owned()
    })
}

/// `<expression>.trim()` on a value that must be a string.
fn trimmed(value: &Value, expression: &str) -> Result<String, String> {
    match value {
        Value::String(s) => Ok(trim(s).to_owned()),
        _ => Err(format!("TypeError: {expression}.trim is not a function")),
    }
}

/// `versionDirName`.
fn version_dir_name(resource: &Resource) -> Result<String, String> {
    let version = match meta(resource, "resolved_version") {
        None | Some(Value::Null) => String::new(),
        Some(v) => trimmed(v, "metadata.resolved_version?")?,
    };
    let version = if version.is_empty() {
        "unknown".to_owned()
    } else {
        version
    };
    Ok(version.replace(['\\', '/'], "-"))
}

/// `hostPluginRelativeRoot(layout, resource, cursorFolder)`.
pub fn host_plugin_relative_root(
    layout: HostPluginLayout,
    resource: &Resource,
    cursor_folder: Option<&str>,
) -> Result<String, String> {
    let marketplace = marketplace_name(resource);
    let version = version_dir_name(resource)?;
    if layout == HostPluginLayout::Cursor {
        let folder = match cursor_folder {
            Some(f) => f.to_owned(),
            None => sanitize_cursor_local_folder_segment(&resource.name),
        };
        return Ok(format!("{CURSOR_LOCAL_PLUGINS_RELATIVE_ROOT}/{folder}"));
    }
    let local = marketplace == "" || marketplace == "local";
    let mp = if local {
        "local".to_owned()
    } else {
        to_string(&marketplace)
    };
    Ok(format!(
        ".claude/plugins/cache/{mp}/{}/{version}",
        resource.name
    ))
}

/// `assignCursorLocalPluginFolders`: `(pluginRef, folder)` in the Map's order.
pub fn assign_cursor_local_plugin_folders(
    resources: &[Resource],
) -> Result<Vec<(String, String)>, String> {
    let pins: Vec<&Resource> = resources
        .iter()
        .filter(|r| is_host_plugin_pin_resource(r))
        .collect();
    let mut name_counts: Vec<(&str, usize)> = Vec::new();
    for r in &pins {
        match name_counts.iter_mut().find(|(n, _)| *n == r.name) {
            Some((_, c)) => *c += 1,
            None => name_counts.push((&r.name, 1)),
        }
    }
    let mut assigned: Vec<(String, String)> = Vec::new();
    let mut used: Vec<String> = Vec::new();
    for r in pins {
        let duplicate = name_counts.iter().any(|(n, c)| *n == r.name && *c > 1);
        let marketplace = marketplace_name(r);
        // `sanitizeCursorLocalFolderSegment(marketplace)` runs only for a duplicate name.
        let marketplace = match (&marketplace, duplicate) {
            (Value::String(m), _) => m.clone(),
            (_, false) => String::new(),
            (other, true) => return Err(trimmed(other, "value").unwrap_err()),
        };
        let mut folder = cursor_local_plugin_folder_name(&r.name, &marketplace, duplicate);
        let reference = plugin_ref(r);
        if used.contains(&folder) {
            folder = format!(
                "{folder}--{}",
                sanitize_cursor_local_folder_segment(&reference)
            );
        }
        used.push(folder.clone());
        match assigned.iter_mut().find(|(k, _)| *k == reference) {
            Some((_, v)) => *v = folder,
            None => assigned.push((reference, folder)),
        }
    }
    Ok(assigned)
}

/// `collectPluginFiles(root)`: a depth-first walk (last folder listed first), names in
/// libuv's byte order; links, `.git`, `node_modules`, `.refresh*` and the Cursor sidecar
/// skipped; a file with a NUL byte as base64.
pub fn collect_plugin_files(root: &str) -> Vec<HostPluginTreeFile> {
    let mut files = Vec::new();
    // `relative(root, absolute)`, built up as the walk goes down.
    let mut stack = vec![(root.to_owned(), String::new())];
    while let Some((dir, rel_dir)) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<(String, std::fs::FileType)> = read
            .filter_map(Result::ok)
            .filter_map(|e| {
                Some((
                    e.file_name().to_string_lossy().into_owned(),
                    e.file_type().ok()?,
                ))
            })
            .collect();
        entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
        for (name, kind) in entries {
            if SKIP_DIR_NAMES.contains(&name.as_str()) || name.starts_with(".refresh") {
                continue;
            }
            if name == CURSOR_LOCAL_PLUGIN_SIDECAR {
                continue;
            }
            let absolute = crate::js::join(&[&dir, &name]);
            let relative_path = if rel_dir.is_empty() {
                name.clone()
            } else {
                format!("{rel_dir}/{name}")
            };
            if kind.is_dir() {
                stack.push((absolute, relative_path));
                continue;
            }
            if !kind.is_file() {
                continue;
            }
            let Ok(bytes) = std::fs::read(&absolute) else {
                continue;
            };
            if bytes.contains(&0) {
                files.push(HostPluginTreeFile {
                    relative_path,
                    content: fs_layer_rs::js_bytes::to_base64(&bytes),
                    encoding: Some("base64".to_owned()),
                });
                continue;
            }
            files.push(HostPluginTreeFile {
                relative_path,
                content: String::from_utf8_lossy(&bytes).into_owned(),
                encoding: None,
            });
        }
    }
    files
}

/// `emittedHostPluginTree(packageDir, layout, pluginName)`: `(relativePath, file)` in the
/// Map's order. Runtime modules stay only for Claude Code, the one host that runs them.
pub fn emitted_host_plugin_tree(
    package_dir: &str,
    layout: HostPluginLayout,
    plugin_name: &str,
    data_dirs: &dyn PluginDataDirs,
) -> Result<Vec<HostPluginTreeFile>, String> {
    let filtered = filter_host_plugin_runtime_files(
        &collect_plugin_files(package_dir),
        layout == HostPluginLayout::ClaudeCode,
    )?;
    let (translated, _) =
        translate_emitted_spec_tree(&filtered.files, layout, plugin_name, data_dirs)?;
    let mut out: Vec<HostPluginTreeFile> = Vec::new();
    for file in translated {
        match out
            .iter_mut()
            .find(|f| f.relative_path == file.relative_path)
        {
            Some(slot) => *slot = file,
            None => out.push(file),
        }
    }
    Ok(out)
}
