//! `writeInstalledPluginRecord` from `src/plugins/claude-installed.ts`, with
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

/// `writeInstalledPluginRecord(homeRoot, ref, record, options)`.
pub fn write_installed_plugin_record(
    ctx: &Ctx,
    home_root: &str,
    reference: &str,
    record: &Map<String, Value>,
    options: WriteOptions,
) -> Result<()> {
    let path = js::join(&[&claude_plugins_dir(home_root), "installed_plugins.json"]);
    let mut existing = Map::new();
    if js::exists(&path) {
        match js::read_json(&path) {
            Some(Value::Object(map)) if map.get("plugins").is_none_or(Value::is_object) => {
                existing = map;
            }
            _ => {
                return Err(format!(
                    "{path} is not a Claude installed plugins file; not rewriting it"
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
                "{path}: the entry for {reference} is not a list; not rewriting it"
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
    let content = format!(
        "{}\n",
        emit_rs::json::stringify(&Value::Object(existing), "  ")
    );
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
