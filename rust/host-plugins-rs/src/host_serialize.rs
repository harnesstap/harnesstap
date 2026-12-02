//! Helpers of `src/services/host-plugin-serialize.ts` around the host plugin copy:
//! `isClaudeReadPluginFile`, `upsertSerializedFile`, `enabledPluginsFromRaw`,
//! `mergeEnabledPlugin`, `shadowedCursorMarketplaceNames` and `onlyHarnessTapWrittenFiles`.
//! Serialized files and surface warnings are the original's objects as JSON values.
//!
//! Data safety: `~/.claude/settings.json` gets only `enabledPlugins` merged in, key by key,
//! through `mergeClaudeSettingsContent`; a plugin the user set to `false` stays disabled, and a
//! live file that does not parse is left alone with an `unreadable-config` warning.
//!
//! Held (`Held:` error): a settings file `serde_json` refuses where `JSON.parse` may read it,
//! and a package file named like an `Object.prototype` key in a folder HarnessTap created: the
//! original's `in` test counts it as a file HarnessTap wrote, so the apply would record a
//! file it does not own.

use crate::runtime_modules::{HELD_PREFIX, HostPluginTreeFile};
use emit_rs::js::ordered_entries;
use fs_layer_rs::host_plugin_views::read_host_plugin_view_record;
use models_rs::Ctx;
use serde_json::{Map, Value, json};

const SETTINGS_PATH: &str = ".claude/settings.json";

/// The keys `key in {}` finds on `Object.prototype`.
pub(crate) const OBJECT_PROTOTYPE_KEYS: [&str; 12] = [
    "constructor",
    "__proto__",
    "toString",
    "toLocaleString",
    "valueOf",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
];

fn held(message: String) -> String {
    format!("{HELD_PREFIX}host plugin serialize {message}")
}

fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// `isClaudeReadPluginFile`: `CLAUDE_READ_PLUGIN_FILE` (case-insensitive) on a text file.
pub fn is_claude_read_plugin_file(relative_path: &str, encoding: Option<&str>) -> bool {
    if encoding == Some("base64") {
        return false;
    }
    // `/i` without `u` folds ASCII letters only, and keeps every byte where it is.
    let path = relative_path.to_ascii_lowercase();
    if let Some(rest) = path.strip_prefix(".claude-plugin/") {
        return !rest.is_empty() && !rest.contains('/');
    }
    if [
        ".mcp.json",
        ".lsp.json",
        "settings.json",
        "hooks/hooks.json",
    ]
    .contains(&path.as_str())
    {
        return true;
    }
    let Some(rest) = ["skills/", "commands/", "agents/", "output-styles/"]
        .iter()
        .find_map(|dir| path.strip_prefix(dir))
    else {
        return false;
    };
    // `.+\.(?:md|mdc|markdown|json|ya?ml|txt)$`: `.` matches no line terminator.
    ["md", "mdc", "markdown", "json", "yaml", "yml", "txt"]
        .iter()
        .any(|ext| {
            rest.strip_suffix(ext)
                .and_then(|r| r.strip_suffix('.'))
                .is_some_and(|stem| !stem.is_empty() && !stem.contains(is_line_terminator))
        })
}

/// `upsertSerializedFile`: replace the first file at `path` (keeping its `managedEntries`),
/// or append one.
pub fn upsert_serialized_file(files: &mut Vec<Value>, path: &str, content: &str) {
    match files.iter().position(|f| f["path"] == path) {
        Some(index) => {
            let mut next = json!({ "path": path, "content": content });
            if let Some(previous) = files[index].get("managedEntries")
                && emit_rs::js::truthy(previous)
            {
                next["managedEntries"] = previous.clone();
            }
            files[index] = next;
        }
        None => files.push(json!({ "path": path, "content": content })),
    }
}

/// `enabledPluginsFromRaw`: a copy of the `enabledPlugins` object, or `{}`.
pub fn enabled_plugins_from_raw(raw: Option<&str>) -> Result<Map<String, Value>, String> {
    let Some(raw) = raw.filter(|r| !r.is_empty()) else {
        return Ok(Map::new());
    };
    let parsed = match serde_json::from_str::<Value>(raw) {
        Ok(v) => v,
        Err(e) => {
            let message = e.to_string();
            if ["surrogate", "hex escape", "out of range", "recursion limit"]
                .iter()
                .any(|m| message.contains(m))
            {
                return Err(held(format!(
                    "would read settings JSON that JSON.parse may read where serde_json fails ({message})"
                )));
            }
            return Ok(Map::new());
        }
    };
    match parsed.get("enabledPlugins") {
        Some(Value::Object(enabled)) => Ok(enabled.clone()),
        _ => Ok(Map::new()),
    }
}

fn warning(harness: &str, path: &str, category: &str, message: String) -> Value {
    json!({
        "harness": harness,
        "path": path,
        "category": category,
        "message": message,
        "alias_harnesses": [],
    })
}

/// `readFileSync(path, "utf-8")` where `existsSync(path)`, as the original throws it.
pub(crate) fn read_live(path: &str) -> Result<Option<String>, String> {
    if std::fs::metadata(path).is_err() {
        return Ok(None);
    }
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        Err(e) if e.raw_os_error() == Some(21) => {
            Err("Error: EISDIR: illegal operation on a directory, read".to_owned())
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            Err(format!("Error: EACCES: permission denied, open '{path}'"))
        }
        Err(e) => Err(format!("Error: {e}, open '{path}'")),
    }
}

/// `mergeEnabledPlugin(files, homeRoot, ref, surfaceWarnings)`: enable the plugin in
/// `settings.json` unless the user disabled it there.
pub fn merge_enabled_plugin(
    files: &mut Vec<Value>,
    home_root: &str,
    reference: &str,
    surface_warnings: &mut Vec<Value>,
) -> Result<(), String> {
    let existing_on_disk = read_live(&crate::js::join(&[home_root, SETTINGS_PATH]))?;
    let generated =
        files
            .iter()
            .find(|f| f["path"] == SETTINGS_PATH)
            .map(|f| match &f["content"] {
                Value::String(s) => s.clone(),
                other => emit_rs::js::to_string(other),
            });
    let live = enabled_plugins_from_raw(existing_on_disk.as_deref())?;
    let disabled_by_user = live.get(reference) == Some(&Value::Bool(false));
    if disabled_by_user {
        surface_warnings.push(warning(
            "claude-code",
            SETTINGS_PATH,
            "claude-plugin-disabled",
            format!(
                "{reference} is disabled in your Claude Code settings.json (enabledPlugins), so HarnessTap left it disabled. Set it to true there, or run `claude plugin enable {reference}`, to use it."
            ),
        ));
    }
    let mut enabled = Map::new();
    for source in [live, enabled_plugins_from_raw(generated.as_deref())?] {
        for (k, v) in ordered_entries(&source) {
            enabled.insert(k.clone(), v.clone());
        }
    }
    if !disabled_by_user {
        enabled.insert(reference.to_owned(), Value::Bool(true));
    }
    let enabled: Map<String, Value> = ordered_entries(&enabled)
        .into_iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let overlay = emit_rs::json::stringify(&json!({ "enabledPlugins": enabled }), "  ");
    let base = generated.as_deref().or(existing_on_disk.as_deref());
    match fs_layer_rs::merged_host_config::merge_claude_settings_content(base, &overlay, None, None)
    {
        Ok(merged) => {
            upsert_serialized_file(files, SETTINGS_PATH, &merged);
            Ok(())
        }
        Err(e) if config_edit_rs::is_unparseable(&e) => {
            surface_warnings.push(warning(
                "claude-code",
                SETTINGS_PATH,
                "unreadable-config",
                format!(
                    "{SETTINGS_PATH} could not be read, so HarnessTap left it unchanged and did not update it. Fix the file, then apply again."
                ),
            ));
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// `shadowedCursorMarketplaceNames`: the names of enabled Cursor installs outside
/// `~/.cursor/plugins/local`, in the Set's order.
pub fn shadowed_cursor_marketplace_names(home_root: &str) -> Result<Vec<Value>, String> {
    let installs = crate::cursor_inventory::list_cursor_plugin_installs(home_root)
        .map_err(|e| format!("{}: {}", e.name, e.message))?;
    let mut names: Vec<Value> = Vec::new();
    for install in installs {
        if install.scope.as_ref().is_some_and(|s| s == "local") || !install.enabled {
            continue;
        }
        if !names
            .iter()
            .any(|n| crate::js::strict_equal_primitives(n, &install.name))
        {
            names.push(install.name);
        }
    }
    Ok(names)
}

/// `onlyHarnessTapWrittenFiles(sourceRoot, collected)`: in a folder HarnessTap created, only
/// the files its record lists.
pub fn only_harnesstap_written_files(
    ctx: &Ctx,
    source_root: &str,
    collected: Vec<HostPluginTreeFile>,
) -> Result<Vec<HostPluginTreeFile>, String> {
    let Some(record) = read_host_plugin_view_record(ctx, source_root) else {
        return Ok(collected);
    };
    if !record.created || record.legacy {
        return Ok(collected);
    }
    let mut kept = Vec::new();
    for file in collected {
        if record.files.contains_key(&file.relative_path) {
            kept.push(file);
        } else if OBJECT_PROTOTYPE_KEYS.contains(&file.relative_path.as_str()) {
            return Err(held(format!(
                "would count {source_root}/{} as a file HarnessTap wrote (an Object.prototype key)",
                file.relative_path
            )));
        }
    }
    Ok(kept)
}

/// `isMirroredHostPluginView`: a folder HarnessTap created and recorded file by file.
pub fn is_mirrored_host_plugin_view(ctx: &Ctx, folder: &str) -> bool {
    read_host_plugin_view_record(ctx, folder)
        .is_some_and(|r| r.created && !r.legacy && !r.files.is_empty())
}

fn js_error(e: crate::js::JsError) -> String {
    format!("{}: {}", e.name, e.message)
}

/// `userClaudeRecordPath`: where Claude Code has `originRef` installed by the user (a record
/// with more than HarnessTap writes), if it does.
pub fn user_claude_record_path(
    home_root: &str,
    origin_ref: &str,
) -> Result<Option<String>, String> {
    let Some(record) = crate::claude_installed::get_installed_plugin_record(home_root, origin_ref)
        .map_err(js_error)?
    else {
        return Ok(None);
    };
    let row = Value::Object(record);
    if !fs_layer_rs::claude_record_owner::has_claude_written_record_shape(&row) {
        return Ok(None);
    }
    crate::claude_installed::resolve_installed_record_path(home_root, row.get("installPath"))
        .map(Some)
        .map_err(js_error)
}

/// `foreignClaudeInstall`: where Claude Code has `originRef` installed outside HarnessTap (a
/// record HarnessTap did not write, or a folder it did not create), if it does.
pub fn foreign_claude_install(
    ctx: &Ctx,
    home_root: &str,
    origin_ref: &str,
    relative_root: &str,
) -> Result<Option<String>, String> {
    let mut candidates = Vec::new();
    if let Some(record) =
        crate::claude_installed::get_installed_plugin_record(home_root, origin_ref)
            .map_err(js_error)?
    {
        let row = Value::Object(record);
        let record_path = crate::claude_installed::resolve_installed_record_path(
            home_root,
            row.get("installPath"),
        )
        .map_err(js_error)?;
        if !fs_layer_rs::claude_record_owner::is_harness_tap_claude_record(ctx, home_root, &row) {
            return Ok(Some(record_path));
        }
        candidates.push(record_path);
    }
    let destination = crate::js::join(&[home_root, relative_root]);
    if std::fs::metadata(&destination).is_ok() {
        candidates.push(destination);
    }
    for path in candidates {
        if !read_host_plugin_view_record(ctx, &path).is_some_and(|v| v.created) {
            return Ok(Some(path));
        }
    }
    Ok(None)
}
