//! The port of `src/models/project.ts`.

use crate::{Ctx, Result, all, get};
use rusqlite::{Row, params};
use serde::Serialize;
use serde_json::Value;

/// `Project`. Rows read back also carry `tracked_at`; a freshly created
/// project does not, as in the original.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Project {
    pub id: String,
    pub git_origin: String,
    pub local_id: String,
    pub name: String,
    pub local_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tracked_at: Option<String>,
    pub created_at: String,
}

fn row_to_project(row: &Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: row.get("id")?,
        git_origin: row.get("git_origin")?,
        local_id: row.get("local_id")?,
        name: row.get("name")?,
        local_path: row.get("local_path")?,
        tracked_at: Some(row.get("tracked_at")?),
        created_at: row.get("created_at")?,
    })
}

/// `createProject`.
pub fn create_project(
    ctx: &Ctx,
    git_origin: &str,
    local_id: Option<&str>,
    name: &str,
    local_path: &str,
) -> Result<Project> {
    let now = ctx.clock.now_iso();
    let id = ctx.ids.ulid();
    let local_id = local_id.unwrap_or("");
    ctx.db.run(
        "INSERT INTO projects (id, git_origin, local_id, name, local_path, created_at)\n     VALUES (?, ?, ?, ?, ?, ?)",
        params![id, git_origin, local_id, name, local_path, now],
    )?;
    Ok(Project {
        id,
        git_origin: git_origin.to_owned(),
        local_id: local_id.to_owned(),
        name: name.to_owned(),
        local_path: local_path.to_owned(),
        tracked_at: None,
        created_at: now,
    })
}

/// `getProjectByLocalId`: a project identified by its folder (no git origin).
pub fn get_project_by_local_id(ctx: &Ctx, local_id: &str) -> Result<Option<Project>> {
    if local_id.is_empty() {
        return Ok(None);
    }
    get(
        ctx.db,
        "SELECT * FROM projects WHERE local_id = ? AND git_origin = ''",
        [local_id],
        row_to_project,
    )
}

fn rename(ctx: &Ctx, existing: Project, name: &str, local_path: &str) -> Result<Project> {
    ctx.db.run(
        "UPDATE projects SET local_path = ?, name = ? WHERE id = ?",
        params![local_path, name, existing.id],
    )?;
    Ok(Project {
        local_path: local_path.to_owned(),
        name: name.to_owned(),
        ..existing
    })
}

/// `upsertProjectByLocalId`.
pub fn upsert_project_by_local_id(
    ctx: &Ctx,
    local_id: &str,
    name: &str,
    local_path: &str,
) -> Result<Project> {
    match get_project_by_local_id(ctx, local_id)? {
        Some(existing) => rename(ctx, existing, name, local_path),
        None => create_project(ctx, "", Some(local_id), name, local_path),
    }
}

/// `getProjectByOrigin`.
pub fn get_project_by_origin(ctx: &Ctx, git_origin: &str) -> Result<Option<Project>> {
    if git_origin.is_empty() {
        return Ok(None);
    }
    get(
        ctx.db,
        "SELECT * FROM projects WHERE git_origin = ?",
        [git_origin],
        row_to_project,
    )
}

/// `getProject`.
pub fn get_project(ctx: &Ctx, id: &str) -> Result<Option<Project>> {
    get(
        ctx.db,
        "SELECT * FROM projects WHERE id = ?",
        [id],
        row_to_project,
    )
}

/// `upsertProject`.
pub fn upsert_project(
    ctx: &Ctx,
    git_origin: &str,
    name: &str,
    local_path: &str,
) -> Result<Project> {
    match get_project_by_origin(ctx, git_origin)? {
        Some(existing) => rename(ctx, existing, name, local_path),
        None => create_project(ctx, git_origin, None, name, local_path),
    }
}

/// The tables that point at a project (a `project_id` column), with their primary key.
fn project_child_tables(ctx: &Ctx) -> rusqlite::Result<Vec<(String, Vec<String>)>> {
    let conn = &ctx.db.conn;
    let names: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name != 'projects'")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut tables = Vec::new();
    for name in names {
        let mut columns: Vec<(i64, String)> = conn
            .prepare(&format!("PRAGMA table_info(\"{name}\")"))?
            .query_map([], |row| Ok((row.get("pk")?, row.get("name")?)))?
            .collect::<rusqlite::Result<_>>()?;
        if columns.iter().any(|(_, column)| column == "project_id") {
            columns.retain(|(pk, _)| *pk > 0);
            columns.sort();
            tables.push((name, columns.into_iter().map(|(_, c)| c).collect()));
        }
    }
    Ok(tables)
}

/// Copies the database to `backups/` and answers the copy's path. Not inside a transaction
/// (`VACUUM`).
pub fn back_up_library(ctx: &Ctx, reason: &str) -> Result<String> {
    let dir = db_rs::paths::posix_join(&[&db_rs::paths::harnesstap_dir(ctx.env), "backups"]);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't create {dir}: {e}"))?;
    let stamp = ctx.clock.now_iso().replace(['-', ':'], "");
    let stamp = stamp.split('.').next().unwrap_or("");
    let file = format!("{dir}/harnesstap-{stamp}Z-{}-{reason}.db", ctx.ids.ulid());
    ctx.db
        .conn
        .execute("VACUUM INTO ?", [&file])
        .map_err(|e| e.to_string())?;
    Ok(file)
}

/// `migratePathProjectToOrigin`: the history of a folder that has a git origin by now goes to
/// the origin's project. The database is copied to `backups/` first; without a copy, or with an
/// error, nothing changes. Not for a call inside a transaction (`VACUUM`).
pub fn move_project_to_origin(
    ctx: &Ctx,
    local_id: &str,
    git_origin: &str,
    name: &str,
    root: &str,
) -> Result<()> {
    if git_origin.is_empty() || get_project_by_local_id(ctx, local_id)?.is_none() {
        return Ok(());
    }
    back_up_library(ctx, "before-project-origin")?;
    let tx = ctx
        .db
        .conn
        .unchecked_transaction()
        .map_err(|e| e.to_string())?;
    // A write first, so another process that moves it waits; then a second look.
    ctx.db.run(
        "UPDATE projects SET local_id = local_id WHERE local_id = ?",
        [local_id],
    )?;
    let Some(from) = get_project_by_local_id(ctx, local_id)? else {
        return Ok(());
    };
    let Some(to) = get_project_by_origin(ctx, git_origin)? else {
        ctx.db.run(
            "UPDATE projects SET git_origin = ?, local_id = '', name = ?, local_path = ? WHERE id = ?",
            params![git_origin, name, root, from.id],
        )?;
        return tx.commit().map_err(|e| e.to_string());
    };
    for (table, key) in project_child_tables(ctx).map_err(|e| e.to_string())? {
        // The same row on both sides: the most recent stays.
        let recency = match table.as_str() {
            "project_plugins" | "project_layers" => Some("applied_at"),
            "project_harnesses" => Some("updated_at"),
            _ => None,
        };
        if let Some(recency) = recency
            && key.iter().any(|column| column == "project_id")
        {
            let same: String = key
                .iter()
                .filter(|column| *column != "project_id")
                .map(|column| format!(" AND o.\"{column}\" = p.\"{column}\""))
                .collect();
            ctx.db.run(
                &format!(
                    "DELETE FROM \"{table}\" AS o WHERE o.project_id = ? AND EXISTS (SELECT 1 FROM \"{table}\" AS p WHERE p.project_id = ?{same} AND p.{recency} > o.{recency})"
                ),
                [&to.id, &from.id],
            )?;
        }
        ctx.db.run(
            &format!("UPDATE OR IGNORE \"{table}\" SET project_id = ? WHERE project_id = ?"),
            [&to.id, &from.id],
        )?;
    }
    let left: i64 = ctx
        .db
        .conn
        .query_row(
            "SELECT COUNT(*) FROM snapshots WHERE project_id = ?",
            [&from.id],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    if left > 0 {
        return Err("Snapshots were left on the folder project; nothing was changed.".into());
    }
    ctx.db
        .run("DELETE FROM projects WHERE id = ?", [&from.id])?;
    ctx.db.run(
        "UPDATE projects SET local_path = ? WHERE id = ?",
        [root, to.id.as_str()],
    )?;
    tx.commit().map_err(|e| e.to_string())
}

/// `listProjects`: by name.
pub fn list_projects(ctx: &Ctx) -> Result<Vec<Project>> {
    all(
        ctx.db,
        "SELECT * FROM projects ORDER BY name",
        [],
        row_to_project,
    )
}

/// `getProjectByLocalPath`: compares `path.resolve` of both sides against `cwd`.
pub fn get_project_by_local_path(
    ctx: &Ctx,
    cwd: &str,
    local_path: &str,
) -> Result<Option<Project>> {
    let normalized = db_rs::paths::posix_resolve(cwd, local_path);
    Ok(list_projects(ctx)?
        .into_iter()
        .find(|p| db_rs::paths::posix_resolve(cwd, &p.local_path) == normalized))
}

/// `ProjectPlugin`. `platforms` is the parsed JSON column.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProjectPlugin {
    pub project_id: String,
    pub plugin_id: String,
    pub platforms: Value,
    pub applied_at: String,
}

/// `applyPluginToProject` (also `applyConfiguredPluginToProject`, `applyLayerToProject`).
pub fn apply_plugin_to_project(
    ctx: &Ctx,
    project_id: &str,
    plugin_id: &str,
    platforms: &[String],
) -> Result<()> {
    let now = ctx.clock.now_iso();
    let platforms = Value::Array(platforms.iter().cloned().map(Value::String).collect());
    ctx.db.run(
        "INSERT OR REPLACE INTO project_plugins (project_id, plugin_id, platforms, applied_at)\n     VALUES (?, ?, ?, ?)",
        params![project_id, plugin_id, emit_rs::json::stringify(&platforms, ""), now],
    )?;
    Ok(())
}

/// `getProjectPlugins` (also `getProjectConfiguredPlugins`, `getProjectLayers`).
pub fn get_project_plugins(ctx: &Ctx, project_id: &str) -> Result<Vec<ProjectPlugin>> {
    let rows = all(
        ctx.db,
        "SELECT * FROM project_plugins WHERE project_id = ? ORDER BY applied_at DESC",
        [project_id],
        |row| {
            Ok((
                row.get::<_, String>("project_id")?,
                row.get::<_, String>("plugin_id")?,
                row.get::<_, String>("platforms")?,
                row.get::<_, String>("applied_at")?,
            ))
        },
    )?;
    rows.into_iter()
        .map(|(project_id, plugin_id, platforms, applied_at)| {
            Ok(ProjectPlugin {
                project_id,
                plugin_id,
                platforms: serde_json::from_str(&platforms)
                    .map_err(|e| format!("SyntaxError: {e}"))?,
                applied_at,
            })
        })
        .collect()
}
