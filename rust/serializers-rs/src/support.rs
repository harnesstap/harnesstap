//! JavaScript semantics the platform serializers share: Node's `TypeError` texts,
//! property reads that throw on `null`, object spread, and the `SerializedFile` shape.

use crate::js::JsResult;
use config_edit_rs::managed_entries::{
    ConfigFormat, drop_stale_server_fields, live_json_section, merge_managed_lists,
};
use emit_rs::js::ordered_entries;
use serde_json::{Map, Value, json};

/// `unreadableConfigWarning(harness, path)`.
pub fn unreadable_config_warning(harness: &str, path: &str) -> Value {
    json!({
        "harness": harness,
        "path": path,
        "category": "unreadable-config",
        "message": format!(
            "{path} could not be read, so HarnessTap left it unchanged and did not update it. Fix the file, then apply again."
        ),
        "alias_harnesses": [],
    })
}

/// `uneditableConfigWarning(harness, path)`.
pub fn uneditable_config_warning(harness: &str, path: &str) -> Value {
    json!({
        "harness": harness,
        "path": path,
        "category": "uneditable-config",
        "message": format!(
            "{path} is laid out in a way HarnessTap cannot update without changing other entries, so HarnessTap left it unchanged and did not update it."
        ),
        "alias_harnesses": [],
    })
}

/// `pushSharedConfigFile(files, path, build, options, managedKeys, managedEntries)`: the built
/// file with its managed keys and the record of what HarnessTap added to its lists, or, when the live file does not parse, no file and an
/// `unreadable-config` warning (`uneditable-config` when it parses but cannot be updated in
/// place). Other errors propagate.
pub(crate) fn push_shared_config_file(
    files: &mut Vec<Value>,
    platform_id: &str,
    path: &str,
    built: Result<String, String>,
    options: &crate::base::SerializeOptions,
    managed_keys: Option<Value>,
    managed_entries: Option<Map<String, Value>>,
) -> JsResult<()> {
    match built {
        Ok(content) => {
            let mut f = file(path, content);
            if let Some(keys) = managed_keys {
                f["managedKeys"] = keys;
            }
            if let Some(entries) = managed_entries {
                f["managedEntries"] = Value::Object(entries);
            }
            files.push(f);
            Ok(())
        }
        Err(e) if config_edit_rs::is_unparseable(&e) => {
            if let Some(warnings) = options.surface_warnings {
                warnings
                    .borrow_mut()
                    .push(if config_edit_rs::is_uneditable(&e) {
                        uneditable_config_warning(platform_id, path)
                    } else {
                        unreadable_config_warning(platform_id, path)
                    });
            }
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// `withoutStaleServerFields(path, existing, format, serversKey, servers, options, fields)`:
/// `existing` without the live command and args of servers HarnessTap now writes without a
/// command, when they are still what HarnessTap last wrote there, and the record of what
/// HarnessTap writes now.
pub(crate) fn without_stale_server_fields(
    path: &str,
    existing: Option<&str>,
    format: ConfigFormat,
    servers_key: &str,
    servers: &Map<String, Value>,
    options: &crate::base::SerializeOptions,
    fields: &[&str],
) -> JsResult<(Option<String>, Map<String, Value>)> {
    drop_stale_server_fields(
        existing,
        format,
        servers_key,
        servers,
        options.managed_entry_record(path),
        fields,
        "command",
    )
}

/// `pushHooksConfigFile(files, path, existing, generated, options)`: a hooks JSON file merged
/// into the live one event by event, and each event's list entry by entry: the user's entries
/// are kept, and an entry is removed only when the record says HarnessTap added it and
/// HarnessTap no longer writes it.
pub(crate) fn push_hooks_config_file(
    files: &mut Vec<Value>,
    platform_id: &str,
    path: &str,
    existing: Option<&str>,
    generated: &Map<String, Value>,
    options: &crate::base::SerializeOptions,
) -> JsResult<()> {
    let empty = Map::new();
    let managed = generated
        .get("hooks")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let (section, recorded) = merge_managed_lists(
        live_json_section(existing, "hooks")?.as_ref(),
        managed,
        options.managed_entry_record(path),
        "hooks",
        None,
    );
    let mut overlay = generated.clone();
    overlay.insert("hooks".into(), Value::Object(section));
    let hooks_key = ["hooks".to_owned()];
    push_shared_config_file(
        files,
        platform_id,
        path,
        config_edit_rs::overlay_json_preserving_format(existing, &overlay, &hooks_key),
        options,
        Some(config_edit_rs::managed_key_shape(generated, &hooks_key)),
        Some(recorded),
    )
}

/// The default `fields` of `withoutStaleServerFields`.
pub(crate) const COMMAND_AND_ARGS: &[&str] = &["command", "args"];

pub(crate) fn type_error(message: impl AsRef<str>) -> String {
    format!("TypeError: {}", message.as_ref())
}

/// The `Received ...` tail of Node's `ERR_INVALID_ARG_TYPE`.
pub(crate) fn received(value: &Value) -> String {
    match value {
        Value::Null => "Received null".to_owned(),
        Value::Object(_) => "Received an instance of Object".to_owned(),
        Value::Array(_) => "Received an instance of Array".to_owned(),
        Value::Bool(b) => format!("Received type boolean ({b})"),
        Value::Number(n) => {
            let shown = if emit_rs::js::is_negative_zero(n) {
                "-0".to_owned()
            } else {
                emit_rs::js::number_to_string(n)
            };
            format!("Received type number ({shown})")
        }
        Value::String(s) => format!("Received type string ('{s}')"),
    }
}

/// A `path.join` argument: anything but a string throws as Node does.
pub(crate) fn path_arg(value: &Value) -> JsResult<&str> {
    value.as_str().ok_or_else(|| {
        type_error(format!(
            "The \"path\" argument must be of type string. {}",
            received(value)
        ))
    })
}

/// `value.key` where reading a property of `null` or `undefined` throws.
pub(crate) fn read<'a>(value: Option<&'a Value>, key: &str) -> JsResult<Option<&'a Value>> {
    match value {
        None => Err(type_error(format!(
            "Cannot read properties of undefined (reading '{key}')"
        ))),
        Some(Value::Null) => Err(type_error(format!(
            "Cannot read properties of null (reading '{key}')"
        ))),
        Some(Value::Object(map)) => Ok(map.get(key)),
        Some(_) => Ok(None),
    }
}

/// `{ ...value }`.
pub(crate) fn spread(value: &Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => ordered_entries(map)
            .into_iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v.clone()))
            .collect(),
        Value::String(s) => s
            .chars()
            .enumerate()
            .map(|(i, c)| (i.to_string(), Value::String(c.to_string())))
            .collect(),
        _ => Map::new(),
    }
}

pub(crate) fn str_field<'a>(resource: &'a Value, key: &str) -> &'a str {
    resource
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

pub(crate) fn file(path: &str, content: String) -> Value {
    json!({ "path": path, "content": content })
}

/// A hook resource from `scanHooksFile` / `parseHooksJsonContent`, keys in the original's order.
pub(crate) fn hook_resource_json(hook: apm_rs::hook_serialization::HookResource) -> Value {
    json!({
        "type": "hook",
        "name": hook.name,
        "description": hook.description,
        "content": hook.content,
        "source": hook.source,
        "metadata": hook.metadata.to_json(),
    })
}

/// The prefix of the error a serializer returns for a held branch (a path that would
/// drop or replace user data the original does not back up; same question as #703).
pub const HELD_PREFIX: &str = "Held: ";

/// `JSON.parse(text)` of a user's file where the original takes a throw as no file: `None`
/// where it throws, held where only `JSON.parse` reads it (`serde_json` would read the file as
/// absent and the scan would answer without its entries).
pub(crate) fn parse_user_json(text: &str, path: &str) -> JsResult<Option<Value>> {
    match serde_json::from_str(text) {
        Ok(value) => Ok(Some(value)),
        Err(_) if js_json_rs::only_json_parse_reads(text) => Err(format!(
            "{HELD_PREFIX}scan would read {path}, which only JSON.parse reads"
        )),
        Err(_) => Ok(None),
    }
}

/// `scanHooksFile(path, displayPath)` as hook resources, held as [`parse_user_json`] holds.
pub(crate) fn scan_user_hooks_file(path: &str, display_path: &str) -> JsResult<Vec<Value>> {
    if let Ok(bytes) = std::fs::read(path) {
        parse_user_json(&String::from_utf8_lossy(&bytes), path)?;
    }
    let hooks =
        apm_rs::hook_serialization::scan_hooks_file(std::path::Path::new(path), display_path);
    Ok(hooks.into_iter().map(hook_resource_json).collect())
}

/// What Node throws for a failed file system call (`Error: CODE: text, syscall 'path'`), for the
/// codes whose number and text are the same on Linux and macOS; any other is held.
pub(crate) fn node_fs_error(e: &std::io::Error, syscall: &str, path: &str) -> String {
    match e.raw_os_error() {
        Some(2 | 13 | 20 | 21) => format!("Error: {}", fs_layer_rs::node_error(e, syscall, path)),
        _ => format!(
            "{HELD_PREFIX}{syscall} '{path}' failed where this port may not word it as Node does ({e})"
        ),
    }
}

/// `{ ...metadata, name }` for each resource (the hook objects `buildHooksJson` and
/// `emitKiroHookFiles` take).
pub(crate) fn hook_entries(hooks: &[&Value]) -> Vec<Map<String, Value>> {
    hooks
        .iter()
        .map(|r| {
            let mut entry = spread(r.get("metadata").unwrap_or(&Value::Null));
            entry.insert("name".into(), r.get("name").cloned().unwrap_or(Value::Null));
            entry
        })
        .collect()
}

/// `Object.keys(value).length`.
pub(crate) fn key_count(value: &Value) -> usize {
    match value {
        Value::Object(m) => m.len(),
        Value::Array(a) => a.len(),
        Value::String(s) => s.encode_utf16().count(),
        _ => 0,
    }
}

/// The skills of `found` whose name is not in `seen` yet (`appendSkillsFrom`).
pub(crate) fn push_unseen_skills(
    resources: &mut Vec<Value>,
    seen: &mut Vec<Value>,
    found: Vec<Value>,
) {
    for resource in found {
        if resource.get("type").and_then(Value::as_str) != Some("skill") {
            continue;
        }
        let name = resource.get("name").cloned().unwrap_or(Value::Null);
        if seen.contains(&name) {
            continue;
        }
        seen.push(name);
        resources.push(resource);
    }
}

#[cfg(test)]
mod shared_config_tests {
    use super::*;
    use crate::base::SerializeOptions;
    use std::cell::RefCell;

    #[test]
    fn push_shared_config_file_warns_only_on_an_unparseable_file() {
        let warnings = RefCell::new(Vec::new());
        let options = SerializeOptions {
            surface_warnings: Some(&warnings),
            ..SerializeOptions::default()
        };
        let mut files = Vec::new();

        let refused = Err(config_edit_rs::UNPARSEABLE_JSON.to_owned());
        push_shared_config_file(&mut files, "h", "a.json", refused, &options, None, None).unwrap();
        assert!(files.is_empty());
        assert_eq!(
            warnings.borrow().as_slice(),
            [unreadable_config_warning("h", "a.json")]
        );

        let other = Err("TypeError: boom".to_owned());
        let result =
            push_shared_config_file(&mut files, "h", "a.json", other, &options, None, None);
        assert_eq!(result, Err("TypeError: boom".to_owned()));
        assert!(files.is_empty());
        assert_eq!(warnings.borrow().len(), 1);

        let keys = Some(json!({ "mcpServers": { "a": [] } }));
        push_shared_config_file(
            &mut files,
            "h",
            "a.json",
            Ok("{}".into()),
            &options,
            keys,
            None,
        )
        .unwrap();
        assert_eq!(
            files,
            [
                json!({ "path": "a.json", "content": "{}", "managedKeys": { "mcpServers": { "a": [] } } })
            ]
        );
    }
}
