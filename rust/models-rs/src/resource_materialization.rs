//! The port of `src/models/resource-materialization.ts`.
//!
//! Inside a status computation the original answers per-path lookups from one
//! query per root (`computationSlot`). That cache comes with the status port;
//! until then [`list_materializations_for_root_path`] always queries.

use crate::{Ctx, Result, all, get};
use rusqlite::{Row, params};
use serde::Serialize;

/// `ResourceMaterialization`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResourceMaterialization {
    pub id: String,
    pub resource_id: String,
    pub scope: String,
    pub project_id: Option<String>,
    pub root_path: String,
    pub platform_id: String,
    pub path: String,
    pub action: String,
    pub ownership_key: String,
    pub generated_hash: String,
    pub managed_container: bool,
    pub created_at: String,
    pub updated_at: String,
}

fn row_to_materialization(row: &Row<'_>) -> rusqlite::Result<ResourceMaterialization> {
    Ok(ResourceMaterialization {
        id: row.get("id")?,
        resource_id: row.get("resource_id")?,
        scope: row.get("scope")?,
        project_id: row.get("project_id")?,
        root_path: row.get("root_path")?,
        platform_id: row.get("platform_id")?,
        path: row.get("path")?,
        action: row.get("action")?,
        ownership_key: row.get("ownership_key")?,
        generated_hash: row.get("generated_hash")?,
        managed_container: row.get::<_, i64>("managed_container")? == 1,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

/// `queryMaterializations`: empty on any database error.
fn query<P: rusqlite::Params>(ctx: &Ctx, sql: &str, params: P) -> Vec<ResourceMaterialization> {
    all(ctx.db, sql, params, row_to_materialization).unwrap_or_default()
}

/// The input of `recordResourceMaterialization`.
#[derive(Debug, Clone, Default)]
pub struct MaterializationRecord<'a> {
    pub resource_id: &'a str,
    pub scope: &'a str,
    pub project_id: Option<&'a str>,
    pub root_path: &'a str,
    pub platform_id: &'a str,
    pub path: &'a str,
    pub action: &'a str,
    pub ownership_key: &'a str,
    pub generated_hash: &'a str,
    pub managed_container: bool,
}

/// `recordResourceMaterialization`.
pub fn record_resource_materialization(
    ctx: &Ctx,
    input: &MaterializationRecord,
) -> Result<ResourceMaterialization> {
    let now = ctx.clock.now_iso();
    let managed = i64::from(input.managed_container);
    let existing = get(
        ctx.db,
        "SELECT id FROM resource_materializations\n       WHERE resource_id = ?\n         AND scope = ?\n         AND project_id IS ?\n         AND root_path = ?\n         AND platform_id = ?\n         AND path = ?\n         AND ownership_key = ?",
        params![
            input.resource_id,
            input.scope,
            input.project_id,
            input.root_path,
            input.platform_id,
            input.path,
            input.ownership_key
        ],
        |row| row.get::<_, String>(0),
    )?;
    if let Some(id) = existing {
        ctx.db.run(
            "UPDATE resource_materializations\n       SET action = ?,\n           generated_hash = ?,\n           managed_container = ?,\n           updated_at = ?\n       WHERE id = ?",
            params![input.action, input.generated_hash, managed, now, id],
        )?;
        return get(
            ctx.db,
            "SELECT * FROM resource_materializations WHERE id = ?",
            [&id],
            row_to_materialization,
        )?
        .ok_or_else(|| format!("resource materialization {id} vanished"));
    }
    let id = ctx.ids.ulid();
    ctx.db.run(
        "INSERT INTO resource_materializations (\n      id, resource_id, scope, project_id, root_path, platform_id, path,\n      action, ownership_key, generated_hash, managed_container, created_at, updated_at\n    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            id,
            input.resource_id,
            input.scope,
            input.project_id,
            input.root_path,
            input.platform_id,
            input.path,
            input.action,
            input.ownership_key,
            input.generated_hash,
            managed,
            now,
            now
        ],
    )?;
    Ok(ResourceMaterialization {
        id,
        resource_id: input.resource_id.to_owned(),
        scope: input.scope.to_owned(),
        project_id: input.project_id.map(str::to_owned),
        root_path: input.root_path.to_owned(),
        platform_id: input.platform_id.to_owned(),
        path: input.path.to_owned(),
        action: input.action.to_owned(),
        ownership_key: input.ownership_key.to_owned(),
        generated_hash: input.generated_hash.to_owned(),
        managed_container: input.managed_container,
        created_at: now.clone(),
        updated_at: now,
    })
}

/// `ManagedEntryRecord`: per list in a shared config, the hashes of the entries
/// HarnessTap added there and still manages.
pub type ManagedEntryRecord = serde_json::Map<String, serde_json::Value>;

/// Hash lists by key, in first-seen key order.
type KeyedHashes = Vec<(String, Vec<String>)>;

/// JavaScript's default sort order (UTF-16 code units).
fn js_order(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// `parseRecord`: the record in a `managed_entries` cell, or none when it is
/// empty, not JSON, or not an object. A value that is not a list is left out,
/// and a list keeps only its strings. `Err` where `JSON.parse` may read what
/// `serde_json` refuses (a lone surrogate escape, a number past `f64`, nesting past
/// its recursion limit).
fn parse_record(raw: Option<&str>) -> Result<Option<KeyedHashes>> {
    let Some(raw) = raw.filter(|r| !r.is_empty()) else {
        return Ok(None);
    };
    let parsed: serde_json::Value = match serde_json::from_str(raw) {
        Ok(parsed) => parsed,
        Err(e)
            if ["surrogate", "hex escape", "out of range", "recursion limit"]
                .iter()
                .any(|m| e.to_string().contains(m)) =>
        {
            return Err(format!(
                "managed_entries hold JSON HarnessTap cannot read ({e})"
            ));
        }
        Err(_) => return Ok(None),
    };
    let Some(object) = parsed.as_object() else {
        return Ok(None);
    };
    Ok(Some(
        object
            .iter()
            .filter_map(|(key, hashes)| {
                let list = hashes.as_array()?;
                Some((
                    key.clone(),
                    list.iter()
                        .filter_map(|h| h.as_str().map(str::to_owned))
                        .collect(),
                ))
            })
            .collect(),
    ))
}

/// `managedEntryRecordsAt`: per path under `root_path`, the entries HarnessTap
/// recorded for `platform_id` the last time it wrote there (the union over the
/// path's ownership rows). A path whose rows hold no record is left out, so
/// its live entries are all kept. `Err` when the rows cannot be read: the
/// original reads none after a query error, but rusqlite also fails on a cell
/// better-sqlite3 reads (a blob), so the caller holds rather than drop records.
pub fn managed_entry_records_at(
    ctx: &Ctx,
    root_path: &str,
    platform_id: &str,
) -> Result<serde_json::Map<String, serde_json::Value>> {
    let rows: Vec<(String, Option<String>)> = all(
        ctx.db,
        "SELECT path, managed_entries FROM resource_materializations\n     WHERE root_path = ? AND platform_id = ? AND managed_entries IS NOT NULL\n     ORDER BY path, id",
        [root_path, platform_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let mut paths: Vec<(String, KeyedHashes)> = Vec::new();
    for (path, raw) in rows {
        let Some(record) = parse_record(raw.as_deref())? else {
            continue;
        };
        if paths.last().is_none_or(|(p, _)| *p != path) {
            paths.push((path.clone(), Vec::new()));
        }
        let Some((_, by_key)) = paths.last_mut() else {
            continue;
        };
        for (key, hashes) in record {
            let index = match by_key.iter().position(|(k, _)| *k == key) {
                Some(index) => index,
                None => {
                    by_key.push((key, Vec::new()));
                    by_key.len() - 1
                }
            };
            let set = &mut by_key[index].1;
            for hash in hashes {
                if !set.contains(&hash) {
                    set.push(hash);
                }
            }
        }
    }
    let mut records = serde_json::Map::new();
    for (path, by_key) in paths {
        let mut record = serde_json::Map::new();
        for (key, mut hashes) in by_key {
            hashes.sort_by(|a, b| js_order(a, b));
            record.insert(
                key,
                hashes.into_iter().map(serde_json::Value::String).collect(),
            );
        }
        records.insert(path, serde_json::Value::Object(record));
    }
    Ok(records)
}

/// `setManagedEntriesAt`: save `record` on every ownership row of `path` (what
/// HarnessTap just wrote there). Keys are sorted, empty lists left out, and
/// each list sorted without repeats.
pub fn set_managed_entries_at(
    ctx: &Ctx,
    root_path: &str,
    platform_id: &str,
    path: &str,
    record: &ManagedEntryRecord,
) -> Result<()> {
    let mut keys: Vec<&String> = record.keys().collect();
    keys.sort_by(|a, b| js_order(a, b));
    let mut sorted = serde_json::Map::new();
    for key in keys {
        let mut hashes: Vec<String> = record[key.as_str()]
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|h| h.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        if hashes.is_empty() {
            continue;
        }
        hashes.sort_by(|a, b| js_order(a, b));
        hashes.dedup();
        sorted.insert(
            key.clone(),
            hashes.into_iter().map(serde_json::Value::String).collect(),
        );
    }
    let text = emit_rs::json::stringify(&serde_json::Value::Object(sorted), "");
    ctx.db.run(
        "UPDATE resource_materializations SET managed_entries = ?\n       WHERE root_path = ? AND platform_id = ? AND path = ?",
        params![text, root_path, platform_id, path],
    )?;
    Ok(())
}

/// `clearManagedEntriesAt`: forget what HarnessTap recorded in these files (a
/// revert restored them).
pub fn clear_managed_entries_at(ctx: &Ctx, root_path: &str, paths: &[String]) -> Result<()> {
    let mut seen: Vec<&String> = Vec::new();
    for path in paths {
        if seen.contains(&path) {
            continue;
        }
        seen.push(path);
        ctx.db.run(
            "UPDATE resource_materializations SET managed_entries = NULL\n     WHERE root_path = ? AND path = ?",
            [root_path, path.as_str()],
        )?;
    }
    Ok(())
}

/// `listMaterializationsForRoot`: by path.
pub fn list_materializations_for_root(ctx: &Ctx, root_path: &str) -> Vec<ResourceMaterialization> {
    query(
        ctx,
        "SELECT * FROM resource_materializations\n     WHERE root_path = ?\n     ORDER BY path ASC",
        [root_path],
    )
}

/// `listMaterializationsForRootPath` (outside a status computation).
pub fn list_materializations_for_root_path(
    ctx: &Ctx,
    root_path: &str,
    relative_path: &str,
) -> Vec<ResourceMaterialization> {
    query(
        ctx,
        "SELECT * FROM resource_materializations\n     WHERE root_path = ?\n       AND path = ?",
        [root_path, relative_path],
    )
}

/// `deleteMaterializationsForRootPaths`.
pub fn delete_materializations_for_root_paths(
    ctx: &Ctx,
    root_path: &str,
    relative_paths: &[String],
) -> Result<()> {
    for relative in relative_paths {
        ctx.db.run(
            "DELETE FROM resource_materializations\n     WHERE root_path = ?\n       AND path = ?",
            [root_path, relative],
        )?;
    }
    Ok(())
}

/// `listResourceMaterializations`: oldest first.
pub fn list_resource_materializations(
    ctx: &Ctx,
    resource_id: &str,
) -> Result<Vec<ResourceMaterialization>> {
    all(
        ctx.db,
        "SELECT * FROM resource_materializations\n       WHERE resource_id = ?\n       ORDER BY created_at ASC",
        [resource_id],
        row_to_materialization,
    )
}

/// `deleteResourceMaterializations`: the number of rows deleted.
pub fn delete_resource_materializations(ctx: &Ctx, resource_id: &str) -> Result<usize> {
    ctx.db.run(
        "DELETE FROM resource_materializations WHERE resource_id = ?",
        [resource_id],
    )
}

/// One entry of `replaceMaterializationsForPlatform`.
#[derive(Debug, Clone, Default)]
pub struct PlatformEntry {
    pub resource_id: String,
    pub path: String,
    pub action: String,
    pub ownership_key: String,
    pub generated_hash: String,
    pub managed_container: bool,
}

/// `replaceMaterializationsForPlatform`: entries whose resource is gone are
/// dropped, and when all are gone nothing changes.
pub fn replace_materializations_for_platform(
    ctx: &Ctx,
    scope: &str,
    project_id: Option<&str>,
    root_path: &str,
    platform_id: &str,
    entries: &[PlatformEntry],
) -> Result<()> {
    let mut kept = Vec::new();
    for entry in entries {
        if get(
            ctx.db,
            "SELECT 1 as ok FROM resources WHERE id = ? LIMIT 1",
            [&entry.resource_id],
            |_| Ok(()),
        )?
        .is_some()
        {
            kept.push(entry);
        }
    }
    if kept.is_empty() && !entries.is_empty() {
        return Ok(());
    }
    ctx.db.run(
        "DELETE FROM resource_materializations\n     WHERE scope = ?\n       AND project_id IS ?\n       AND root_path = ?\n       AND platform_id = ?",
        params![scope, project_id, root_path, platform_id],
    )?;
    for entry in kept {
        record_resource_materialization(
            ctx,
            &MaterializationRecord {
                resource_id: &entry.resource_id,
                scope,
                project_id,
                root_path,
                platform_id,
                path: &entry.path,
                action: &entry.action,
                ownership_key: &entry.ownership_key,
                generated_hash: &entry.generated_hash,
                managed_container: entry.managed_container,
            },
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_entry_records_fail_where_rows_cannot_be_read() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let db = db_rs::connection::Db::from_connection(conn, ":memory:");
        let env = |_: &str| None;
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &crate::SystemClock,
            ids: &crate::UlidIds,
        };
        // No table: the original reads no rows; the caller holds.
        assert!(managed_entry_records_at(&ctx, "/r", "claude-code").is_err());
        db.exec(
            "CREATE TABLE resource_materializations (id TEXT, root_path TEXT, platform_id TEXT, path TEXT, managed_entries TEXT);
             INSERT INTO resource_materializations VALUES ('1', '/r', 'claude-code', 'a.json', '{\"k\":[\"h\"]}')",
        )
        .unwrap();
        let ok = managed_entry_records_at(&ctx, "/r", "claude-code").unwrap();
        assert_eq!(ok["a.json"], serde_json::json!({ "k": ["h"] }));
        // A lone surrogate escape only JSON.parse reads.
        db.exec(r#"INSERT INTO resource_materializations VALUES ('2', '/r', 'claude-code', 'b.json', '{"k":["\ud800"]}')"#)
            .unwrap();
        assert!(managed_entry_records_at(&ctx, "/r", "claude-code").is_err());
        // A blob better-sqlite3 hands over as a Buffer, which rusqlite will not read as text.
        db.exec("DELETE FROM resource_materializations WHERE id = '2'; INSERT INTO resource_materializations VALUES ('3', '/r', 'claude-code', 'c.json', X'7B7D')")
            .unwrap();
        assert!(managed_entry_records_at(&ctx, "/r", "claude-code").is_err());
    }
}
