//! `writeInstalledPluginRecord` and `mergeInstalledPluginRecordContent` from
//! `src/plugins/claude-installed.ts` (the latter also backs the Claude host plugin
//! serializer's registry entry), with
//! the safety fix: unknown top-level keys, other refs and other scopes' rows
//! are kept, the row is merged key by key, the file is backed up (a removal
//! backup row and its trash copy) before it is rewritten, and a file that is
//! not a JSON object with a `plugins` object of lists is never overwritten.

use crate::claude_installed::claude_plugins_dir;
use crate::js;
use fs_layer_rs::safe_removal::backup_and_rewrite_file;
use models_rs::{Ctx, Result};
use serde_json::{Map, Value};

/// `join(".claude", "plugins", "installed_plugins.json")`, under the home root.
pub const INSTALLED_PLUGINS_RELATIVE_PATH: &str = ".claude/plugins/installed_plugins.json";

/// `InstalledPluginRecordWriteOptions`.
#[derive(Clone, Copy, Debug, Default)]
pub struct WriteOptions<'a> {
    /// Backup rows go under this apply id; a fresh id when `None`.
    pub apply_id: Option<&'a str>,
    pub snapshot_id: Option<&'a str>,
}

/// `row.scope === record.scope` for two JSON values (missing is `undefined`).
fn same_scope(row: Option<&Value>, record: Option<&Value>) -> bool {
    match (row, record) {
        (None, None) | (Some(Value::Null), Some(Value::Null)) => true,
        (Some(a), Some(b)) => js::strict_equal_primitives(a, b),
        _ => false,
    }
}

/// `mergeInstalledPluginRecordContent(existingRaw, ref, record, label)`: the text of
/// an `installed_plugins.json` with the record for `reference` and `record.scope` set,
/// merged key by key over the row it replaces; everything else in the file stays.
/// Text that is not a JSON object with a `plugins` object of lists is never replaced:
/// the error names the file by `label`. Shared by `write_installed_plugin_record` and
/// the Claude host plugin serializer.
pub fn merge_installed_plugin_record_content(
    existing_raw: Option<&str>,
    reference: &str,
    record: &Map<String, Value>,
    label: &str,
) -> std::result::Result<String, String> {
    let mut existing = Map::new();
    if let Some(raw) = existing_raw {
        match serde_json::from_str::<Value>(raw) {
            Ok(Value::Object(map)) if map.get("plugins").is_none_or(Value::is_object) => {
                existing = map;
            }
            _ => {
                return Err(format!(
                    "{label} is not a Claude installed plugins file; not rewriting it"
                ));
            }
        }
    }
    let mut plugins = match existing.get("plugins") {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    };
    let current = match plugins.get(reference) {
        None => Vec::new(),
        Some(Value::Array(rows)) => rows.clone(),
        Some(_) => {
            return Err(format!(
                "{label}: the entry for {reference} is not a list; not rewriting it"
            ));
        }
    };
    let record_scope = record.get("scope");
    let matches = |row: &Value| {
        row.as_object()
            .is_some_and(|r| same_scope(r.get("scope"), record_scope))
    };
    let mut merged = current
        .iter()
        .find(|row| matches(row))
        .map(js::spread)
        .unwrap_or_default();
    for (key, value) in record {
        merged.insert(key.clone(), value.clone());
    }
    let mut rows = vec![Value::Object(merged)];
    rows.extend(current.into_iter().filter(|row| !matches(row)));
    plugins.insert(reference.to_owned(), Value::Array(rows));
    let version = match existing.get("version") {
        None | Some(Value::Null) => Value::from(2),
        Some(v) => v.clone(),
    };
    existing.insert("version".to_owned(), version);
    existing.insert("plugins".to_owned(), Value::Object(plugins));
    Ok(format!(
        "{}\n",
        emit_rs::json::stringify(&Value::Object(existing), "  ")
    ))
}

/// `writeInstalledPluginRecord(homeRoot, ref, record, options)`: the merge above,
/// written through `backupAndRewriteFile`. A file that cannot be read is refused too.
pub fn write_installed_plugin_record(
    ctx: &Ctx,
    home_root: &str,
    reference: &str,
    record: &Map<String, Value>,
    options: WriteOptions,
) -> Result<()> {
    let path = js::join(&[&claude_plugins_dir(home_root), "installed_plugins.json"]);
    let raw = if js::exists(&path) {
        match std::fs::read(&path) {
            Ok(bytes) => Some(String::from_utf8_lossy(&bytes).into_owned()),
            Err(_) => {
                return Err(format!(
                    "{path} is not a Claude installed plugins file; not rewriting it"
                ));
            }
        }
    } else {
        None
    };
    let content = merge_installed_plugin_record_content(raw.as_deref(), reference, record, &path)?;
    let fresh;
    let apply_id = match options.apply_id {
        Some(id) => id,
        None => {
            fresh = ctx.ids.ulid();
            &fresh
        }
    };
    backup_and_rewrite_file(
        ctx,
        home_root,
        INSTALLED_PLUGINS_RELATIVE_PATH,
        Some(content.as_bytes()),
        apply_id,
        options.snapshot_id,
        None,
    )
}
