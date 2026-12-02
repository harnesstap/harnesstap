//! The port of `src/services/removed-ownership.ts`: the ownership rows and
//! host plugin folder records of files an apply removed, kept per snapshot in
//! `<harnesstap>/cache/removed-ownership/` so a revert can put them back.

use crate::host_plugin_views::{
    HostPluginViewRecord, read_host_plugin_view_records, record_host_plugin_view_files,
};
use crate::{parse_json, read_dir_names, relative, resolve, write_json_file};
use db_rs::paths::harnesstap_dir;
use emit_rs::js::ordered_entries;
use models_rs::Ctx;
use models_rs::resource_materialization::{
    MaterializationRecord, ResourceMaterialization, list_materializations_for_root_path,
    record_resource_materialization,
};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::fs;
use std::time::UNIX_EPOCH;

const KEEP: usize = 50;

fn ownership_dir(ctx: &Ctx) -> String {
    format!("{}/cache/removed-ownership", harnesstap_dir(ctx.env))
}

/// `/^[0-9A-Za-z_-]+$/`.
pub(crate) fn safe_snapshot_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn ownership_file(ctx: &Ctx, snapshot_id: &str, suffix: &str) -> Option<String> {
    safe_snapshot_id(snapshot_id)
        .then(|| format!("{}/{snapshot_id}{suffix}.json", ownership_dir(ctx)))
}

fn read_array(path: &str) -> Vec<Value> {
    fs::read_to_string(path)
        .ok()
        .and_then(|t| parse_json(&t))
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
}

fn mtime_ms(path: &str) -> Option<f64> {
    let m = fs::metadata(path).ok()?.modified().ok()?;
    let d = m.duration_since(UNIX_EPOCH).ok()?;
    Some(d.as_secs_f64() * 1000.0)
}

/// Keeps the newest `KEEP` snapshots' files (by the newest file of each).
fn prune(ctx: &Ctx) {
    let dir = ownership_dir(ctx);
    let Ok(names) = read_dir_names(&dir) else {
        return;
    };
    let mut newest: Vec<(String, Vec<String>, f64)> = Vec::new();
    for name in names {
        let stem = name.split('.').next().unwrap_or(&name).to_owned();
        let Some(mtime) = mtime_ms(&format!("{dir}/{name}")) else {
            return;
        };
        match newest.iter_mut().find(|(s, _, _)| *s == stem) {
            Some(entry) => {
                entry.1.push(name);
                entry.2 = entry.2.max(mtime);
            }
            None => newest.push((stem, vec![name], mtime.max(0.0))),
        }
    }
    newest.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
    for (_, names, _) in newest.into_iter().skip(KEEP) {
        for name in names {
            let _ = fs::remove_file(format!("{dir}/{name}"));
        }
    }
}

fn saved_row(row: &ResourceMaterialization) -> Value {
    json!({
        "resource_id": row.resource_id,
        "scope": row.scope,
        "project_id": row.project_id,
        "root_path": row.root_path,
        "platform_id": row.platform_id,
        "path": row.path,
        "action": row.action,
        "ownership_key": row.ownership_key,
        "generated_hash": row.generated_hash,
        "managed_container": row.managed_container,
    })
}

/// `saveRemovedOwnership`: the ownership rows of `relative_paths`, before an
/// apply removes them.
pub fn save_removed_ownership(
    ctx: &Ctx,
    snapshot_id: Option<&str>,
    root_path: &str,
    relative_paths: &[String],
) {
    let Some(id) = snapshot_id.filter(|s| !s.is_empty()) else {
        return;
    };
    if relative_paths.is_empty() {
        return;
    }
    let Some(file) = ownership_file(ctx, id, "") else {
        return;
    };
    let mut rows = Vec::new();
    for path in relative_paths {
        for row in list_materializations_for_root_path(ctx, root_path, path) {
            rows.push(saved_row(&row));
        }
    }
    if rows.is_empty() {
        return;
    }
    let mut all = read_array(&file);
    all.extend(rows);
    if write_json_file(&file, &Value::Array(all)) {
        prune(ctx);
    }
}

fn s<'a>(row: &'a Value, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or("")
}

/// `restoreRemovedOwnership`: after a revert restored `restored_paths`, put
/// back the saved rows of each file whose bytes are again what HarnessTap
/// wrote. A shared merged config (`is_merged_config`) owns keys, not bytes.
pub fn restore_removed_ownership(
    ctx: &Ctx,
    snapshot_id: &str,
    root_path: &str,
    restored_paths: &[String],
    hash_of: &dyn Fn(&str) -> Option<String>,
    is_merged_config: Option<&dyn Fn(&str) -> bool>,
) -> usize {
    let Some(file) = ownership_file(ctx, snapshot_id, "") else {
        return 0;
    };
    if fs::metadata(&file).is_err() {
        return 0;
    }
    let restored: HashSet<&str> = restored_paths.iter().map(String::as_str).collect();
    let mut count = 0;
    for row in read_array(&file) {
        let path = s(&row, "path");
        if !restored.contains(path) || resolve(&[s(&row, "root_path")]) != resolve(&[root_path]) {
            continue;
        }
        let merged = is_merged_config.is_some_and(|f| f(path));
        if !merged
            && hash_of(&resolve(&[root_path, path])).as_deref()
                != row.get("generated_hash").and_then(Value::as_str)
        {
            continue;
        }
        let record = MaterializationRecord {
            resource_id: s(&row, "resource_id"),
            scope: s(&row, "scope"),
            project_id: row.get("project_id").and_then(Value::as_str),
            root_path: s(&row, "root_path"),
            platform_id: s(&row, "platform_id"),
            path,
            action: s(&row, "action"),
            ownership_key: s(&row, "ownership_key"),
            generated_hash: s(&row, "generated_hash"),
            managed_container: row.get("managed_container") == Some(&Value::Bool(true)),
        };
        // The resource may be gone from the library: the file stays unowned.
        if record_resource_materialization(ctx, &record).is_ok() {
            count += 1;
        }
    }
    count
}

/// `saveRemovedHostPluginViews`: the records of the folders holding
/// `relative_paths`, before an apply removes those files. The first save of a
/// folder wins.
pub fn save_removed_host_plugin_views(
    ctx: &Ctx,
    snapshot_id: Option<&str>,
    root_path: &str,
    relative_paths: &[String],
) {
    let Some(id) = snapshot_id.filter(|s| !s.is_empty()) else {
        return;
    };
    if relative_paths.is_empty() {
        return;
    }
    let Some(file) = ownership_file(ctx, id, ".views") else {
        return;
    };
    let records = read_host_plugin_view_records(ctx);
    if records.is_empty() {
        return;
    }
    let mut saved = read_array(&file);
    let mut known: HashSet<String> = saved
        .iter()
        .filter_map(|e| e.get("view").and_then(Value::as_str).map(str::to_owned))
        .collect();
    let mut added = false;
    for path in relative_paths {
        let target = resolve(&[root_path, path]);
        let Some((view, record)) = records
            .iter()
            .find(|(v, _)| target.starts_with(&format!("{v}/")))
        else {
            continue;
        };
        if record.legacy || known.contains(view) {
            continue;
        }
        known.insert(view.clone());
        saved.push(json!({ "view": view, "record": record.to_value() }));
        added = true;
    }
    if added && write_json_file(&file, &Value::Array(saved)) {
        prune(ctx);
    }
}

fn folder_holds_only(dir: &str, known: &HashSet<String>, base: &str) -> bool {
    let Ok(names) = read_dir_names(dir) else {
        return false;
    };
    for name in names {
        let full = format!("{dir}/{name}");
        let Ok(meta) = fs::symlink_metadata(&full) else {
            return false;
        };
        if meta.is_dir() {
            if !folder_holds_only(&full, known, base) {
                return false;
            }
        } else if !known.contains(&relative(base, &full)) {
            return false;
        }
    }
    true
}

/// `restoreRemovedHostPluginViews`: after a revert restored `restored_paths`,
/// put back each saved folder record for the restored files whose bytes match;
/// the folder is HarnessTap's again only when nothing else is in it.
pub fn restore_removed_host_plugin_views(
    ctx: &Ctx,
    snapshot_id: &str,
    root_path: &str,
    restored_paths: &[String],
    hash_of: &dyn Fn(&str) -> Option<String>,
) -> usize {
    let Some(file) = ownership_file(ctx, snapshot_id, ".views") else {
        return 0;
    };
    if fs::metadata(&file).is_err() {
        return 0;
    }
    let restored: HashSet<String> = restored_paths
        .iter()
        .map(|p| resolve(&[root_path, p]))
        .collect();
    let mut count = 0;
    for entry in read_array(&file) {
        let view = entry.get("view").and_then(Value::as_str).unwrap_or("");
        let record = HostPluginViewRecord::from_value(entry.get("record").unwrap_or(&Value::Null));
        let mut files = Map::new();
        for (path, hash) in ordered_entries(&record.files) {
            let full = resolve(&[view, path]);
            if restored.contains(&full)
                && hash
                    .as_str()
                    .is_some_and(|h| hash_of(&full).as_deref() == Some(h))
            {
                crate::js_assign(&mut files, path, hash.clone());
            }
        }
        if files.is_empty() {
            continue;
        }
        let keys: HashSet<String> = files.keys().cloned().collect();
        let created = record.created && folder_holds_only(view, &keys, view);
        record_host_plugin_view_files(ctx, view, created, &files, &[]);
        count += 1;
    }
    count
}
