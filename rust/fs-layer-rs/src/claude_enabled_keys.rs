//! The port of `src/services/claude-enabled-plugin-keys.ts`: the
//! `enabledPlugins` keys of `~/.claude/settings.json` HarnessTap added, kept
//! in `<harnesstap>/cache/claude-enabled-plugins.json`.

use crate::removed_ownership::safe_snapshot_id;
use crate::{
    as_record, js_assign, js_in, js_sort, parse_json, read_text, resolve, write_json_file,
};
use db_rs::paths::harnesstap_dir;
use models_rs::Ctx;
use serde_json::{Map, Value, json};

const SETTINGS_RELATIVE_PATH: &str = ".claude/settings.json";

fn records_path(ctx: &Ctx) -> String {
    format!(
        "{}/cache/claude-enabled-plugins.json",
        harnesstap_dir(ctx.env)
    )
}

fn snapshot_file(ctx: &Ctx, snapshot_id: &str) -> Option<String> {
    safe_snapshot_id(snapshot_id).then(|| {
        format!(
            "{}/cache/removed-ownership/{snapshot_id}.enabled.json",
            harnesstap_dir(ctx.env)
        )
    })
}

/// The records' `files`. An array there (`typeof [] === "object"`) takes no
/// path keys: assignments to it vanish when it is written back.
struct Records {
    files: Map<String, Value>,
    array: Option<Value>,
}

fn read_records(ctx: &Ctx) -> Records {
    let parsed = read_text(&records_path(ctx)).and_then(|t| parse_json(&t));
    if let Some(p) = parsed.as_ref().and_then(as_record)
        && p.get("version") == Some(&json!(1))
    {
        match p.get("files") {
            Some(Value::Object(files)) => {
                return Records {
                    files: files.clone(),
                    array: None,
                };
            }
            Some(a @ Value::Array(_)) => {
                return Records {
                    files: Map::new(),
                    array: Some(a.clone()),
                };
            }
            _ => {}
        }
    }
    Records {
        files: Map::new(),
        array: None,
    }
}

fn write_records(ctx: &Ctx, records: &Records) {
    let files = match &records.array {
        Some(a) => a.clone(),
        None => Value::Object(records.files.clone()),
    };
    write_json_file(&records_path(ctx), &json!({ "version": 1, "files": files }));
}

/// `enabledPluginsIn`: `None` when the text is missing or not JSON; an empty
/// map when `enabledPlugins` is not an object.
fn enabled_plugins_in(raw: Option<&str>) -> Option<Map<String, Value>> {
    let parsed = parse_json(raw?)?;
    if parsed.is_null() {
        // `null.enabledPlugins` throws.
        return None;
    }
    Some(
        parsed
            .get("enabledPlugins")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
    )
}

fn read_if_exists(path: &str) -> Option<String> {
    read_text(path)
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|a| a.iter().map(emit_rs::js::to_string).collect())
        .unwrap_or_default()
}

/// `[...new Set(list)].sort()`.
fn unique_sorted(list: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in list {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    js_sort(&mut out);
    out
}

/// `isClaudeSettingsPath`: the Claude Code user settings file, home-relative.
pub fn is_claude_settings_path(relative_path: &str) -> bool {
    relative_path.replace('\\', "/") == SETTINGS_RELATIVE_PATH
}

/// `isHarnessTapEnabledKey`.
pub fn is_harness_tap_enabled_key(ctx: &Ctx, settings_path: &str, plugin_ref: &str) -> bool {
    strings(read_records(ctx).files.get(&resolve(&[settings_path])))
        .iter()
        .any(|r| r == plugin_ref)
}

/// `recordAddedEnabledKeys`: record the keys `after` has that `before` did not.
pub fn record_added_enabled_keys(
    ctx: &Ctx,
    settings_path: &str,
    before: Option<&str>,
    after: &str,
) {
    let now = enabled_plugins_in(Some(after)).unwrap_or_default();
    let was = enabled_plugins_in(before).unwrap_or_default();
    let added: Vec<String> = emit_rs::js::ordered_entries(&now)
        .into_iter()
        .map(|(k, _)| k.clone())
        .filter(|k| !js_in(&was, k))
        .collect();
    if added.is_empty() {
        return;
    }
    let mut records = read_records(ctx);
    let key = resolve(&[settings_path]);
    let mut list = strings(records.files.get(&key));
    list.extend(added);
    assign(&mut records, &key, json!(unique_sorted(list)));
    write_records(ctx, &records);
}

/// `forgetMissingEnabledKeys`: forget the recorded keys the file no longer
/// has; with a snapshot id the forgotten keys are saved for a revert.
pub fn forget_missing_enabled_keys(ctx: &Ctx, settings_path: &str, snapshot_id: Option<&str>) {
    let key = resolve(&[settings_path]);
    let mut records = read_records(ctx);
    let recorded = strings(records.files.get(&key));
    if recorded.is_empty() {
        return;
    }
    let enabled = enabled_plugins_in(read_if_exists(&key).as_deref()).unwrap_or_default();
    let gone: Vec<String> = recorded
        .iter()
        .filter(|r| !js_in(&enabled, r))
        .cloned()
        .collect();
    if gone.is_empty() {
        return;
    }
    let rest: Vec<String> = recorded
        .iter()
        .filter(|r| js_in(&enabled, r))
        .cloned()
        .collect();
    if rest.is_empty() {
        records.files.shift_remove(&key);
    } else {
        assign(&mut records, &key, json!(rest));
    }
    write_records(ctx, &records);
    let Some(file) = snapshot_id
        .filter(|s| !s.is_empty())
        .and_then(|id| snapshot_file(ctx, id))
    else {
        return;
    };
    let mut saved = read_snapshot(&file);
    let mut list = strings(saved.get(&key));
    list.extend(gone);
    js_assign(&mut saved, &key, json!(unique_sorted(list)));
    write_json_file(&file, &Value::Object(saved));
}

fn assign(records: &mut Records, key: &str, value: Value) {
    if records.array.is_none() {
        js_assign(&mut records.files, key, value);
    }
}

fn read_snapshot(file: &str) -> Map<String, Value> {
    read_text(file)
        .and_then(|t| parse_json(&t))
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

/// `restoreForgottenEnabledKeys`: after a revert restored the file, give
/// back the keys the snapshot's switch removed that the file has again.
pub fn restore_forgotten_enabled_keys(ctx: &Ctx, settings_path: &str, snapshot_id: &str) {
    forget_missing_enabled_keys(ctx, settings_path, None);
    let key = resolve(&[settings_path]);
    let refs = snapshot_file(ctx, snapshot_id)
        .map(|f| strings(read_snapshot(&f).get(&key)))
        .unwrap_or_default();
    if refs.is_empty() {
        return;
    }
    let enabled = enabled_plugins_in(read_if_exists(&key).as_deref()).unwrap_or_default();
    let back: Vec<String> = refs.into_iter().filter(|r| js_in(&enabled, r)).collect();
    if back.is_empty() {
        return;
    }
    let mut records = read_records(ctx);
    let mut list = strings(records.files.get(&key));
    list.extend(back);
    assign(&mut records, &key, json!(unique_sorted(list)));
    write_records(ctx, &records);
}
