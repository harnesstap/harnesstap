//! The read side of `src/plugins/cursor-local-plugin.ts`: folder naming and
//! the sidecar reader. `pruneManagedCursorLocalPlugins` is in `serializers-rs`, with the writes
//! that remove what it lists.

use crate::js;
use serde_json::{Value, json};

pub const CURSOR_LOCAL_PLUGIN_SCHEMA: &str = "urn:harnesstap:cursor-local-plugin:v1";
pub const CURSOR_LOCAL_PLUGIN_SIDECAR: &str = ".harnesstap-plugin.json";
pub const CURSOR_LOCAL_PLUGINS_RELATIVE_ROOT: &str = ".cursor/plugins/local";

/// `sanitizeCursorLocalFolderSegment`: trimmed, slashes to `-`, no leading dots.
pub fn sanitize_cursor_local_folder_segment(value: &str) -> String {
    let cleaned = emit_rs::js::trim(value).replace(['\\', '/'], "-");
    let cleaned = cleaned.trim_start_matches('.');
    if cleaned.is_empty() {
        "plugin".to_owned()
    } else {
        cleaned.to_owned()
    }
}

/// `cursorLocalPluginFolderName`: `<plugin>`, or `<plugin>--<marketplace>` for a duplicate name.
pub fn cursor_local_plugin_folder_name(
    name: &str,
    marketplace: &str,
    duplicate_name: bool,
) -> String {
    let plugin = sanitize_cursor_local_folder_segment(name);
    if !duplicate_name {
        return plugin;
    }
    let market = sanitize_cursor_local_folder_segment(if marketplace.is_empty() {
        "local"
    } else {
        marketplace
    });
    format!("{plugin}--{market}")
}

/// `cursorLocalPluginSidecarDocument`.
pub fn cursor_local_plugin_sidecar_document(origin_ref: &str) -> Value {
    json!({ "schema": CURSOR_LOCAL_PLUGIN_SCHEMA, "origin_ref": origin_ref })
}

/// `cursorLocalPluginSidecarContent`.
pub fn cursor_local_plugin_sidecar_content(origin_ref: &str) -> String {
    format!(
        "{}\n",
        emit_rs::json::stringify(&cursor_local_plugin_sidecar_document(origin_ref), "  ")
    )
}

/// `readCursorLocalPluginSidecar`: the sidecar's `origin_ref` when the file is
/// a sidecar of this schema whose ref holds an `@`.
pub fn read_cursor_local_plugin_sidecar(install_path: &str) -> Option<String> {
    let record = js::read_json_object(&js::join(&[install_path, CURSOR_LOCAL_PLUGIN_SIDECAR]))?;
    if record.get("schema").and_then(Value::as_str) != Some(CURSOR_LOCAL_PLUGIN_SCHEMA) {
        return None;
    }
    record
        .get("origin_ref")
        .and_then(Value::as_str)
        .filter(|r| r.contains('@'))
        .map(str::to_owned)
}
