//! `src/services/project-identity.ts`, and the remote URL helpers of `src/services/git.ts`. A
//! folder with a git `origin` is keyed by its origin, any other by its path. A project
//! recorded by its path moves to its origin once the folder has one ([`move_to_origin`]).

use std::path::Path;
use std::process::{Command, Stdio};

use db_rs::paths::posix_resolve;
use models_rs::project::{
    Project, get_project_by_local_id, get_project_by_origin, upsert_project,
    upsert_project_by_local_id,
};
use models_rs::{Ctx, Result, js_trim};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};

/// `PATH_PROJECT_ID_PREFIX`.
pub const PATH_PROJECT_ID_PREFIX: &str = "path:";

/// `realOrResolved`: `resolve`, then `realpath` when the folder exists.
fn real_or_resolved(cwd: &str, path: &str) -> String {
    let absolute = posix_resolve(cwd, path);
    std::fs::canonicalize(&absolute)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or(absolute)
}

/// `stripTrailingSeparators`: keeps a filesystem root (`/`, `c:/`).
fn strip_trailing_separators(path: &str) -> &str {
    let mut out = path;
    while out.len() > 1 && out.ends_with('/') {
        let b = out.as_bytes();
        if out.len() == 3 && b[0].is_ascii_alphabetic() && b[1] == b':' {
            break;
        }
        out = &out[..out.len() - 1];
    }
    out
}

/// `normalizeProjectPath` for this platform: real path, `\` to `/` on Windows,
/// lowercased on Windows and macOS, no trailing separator.
pub fn normalize_project_path(cwd: &str, path: &str) -> String {
    let mut out = real_or_resolved(cwd, path);
    if cfg!(windows) {
        out = out.replace('\\', "/");
    }
    if cfg!(any(windows, target_os = "macos")) {
        out = out.to_lowercase();
    }
    strip_trailing_separators(&out).to_owned()
}

/// `pathProjectId`.
pub fn path_project_id(cwd: &str, path: &str) -> String {
    format!(
        "{PATH_PROJECT_ID_PREFIX}{}",
        normalize_project_path(cwd, path)
    )
}

/// `getGitOrigin`: the stored `remote.origin.url`, trimmed; `None` when git fails,
/// the folder does not exist or the value is empty.
pub fn get_git_origin(project_root: &str) -> Option<String> {
    let output = Command::new("git")
        .args(["config", "--get", "remote.origin.url"])
        .current_dir(project_root)
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let url = js_trim(&String::from_utf8_lossy(&output.stdout)).to_owned();
    (!url.is_empty()).then_some(url)
}

/// `normalizeGitUrl`.
pub fn normalize_git_url(url: &str) -> &str {
    let url = js_trim(url);
    if url.starts_with("git@") {
        return url;
    }
    url.strip_suffix(".git").unwrap_or(url)
}

/// Node's POSIX `basename`.
fn basename(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or("")
}

/// `projectNameFromUrl`.
pub fn project_name_from_url(url: &str) -> String {
    // `/:([^/]+\/[^/]+?)(?:\.git)?$/`, from the first `:` it matches at.
    for (i, _) in url.match_indices(':') {
        let rest = &url[i + 1..];
        if let Some((owner, repo)) = rest.split_once('/')
            && !owner.is_empty()
            && !repo.is_empty()
            && !repo.contains('/')
        {
            let repo = repo
                .strip_suffix(".git")
                .filter(|r| !r.is_empty())
                .unwrap_or(repo);
            return format!("{owner}/{repo}");
        }
    }
    let Ok(parsed) = url::Url::parse(url) else {
        let name = basename(url);
        return name.strip_suffix(".git").unwrap_or(name).to_owned();
    };
    let path = parsed.path();
    let path = path.strip_prefix('/').unwrap_or(path);
    let path = path.strip_suffix(".git").unwrap_or(path);
    if path.is_empty() {
        basename(url).to_owned()
    } else {
        path.to_owned()
    }
}

/// `ProjectIdentity`.
#[derive(Debug, Clone, PartialEq)]
pub enum Identity {
    Path {
        root: String,
        local_id: String,
        name: String,
    },
    Origin {
        root: String,
        /// The normalized remote URL, the project's key.
        git_origin: String,
        git_origin_raw: String,
        local_id: String,
        name: String,
    },
}

/// `resolveProjectIdentity`, with `resolve` against `cwd`.
pub fn resolve_project_identity(cwd: &str, project_root: &str) -> Identity {
    let root = posix_resolve(cwd, project_root);
    let local_id = path_project_id(cwd, &root);
    if let Some(url) = get_git_origin(&root) {
        return Identity::Origin {
            root,
            git_origin: normalize_git_url(&url).to_owned(),
            local_id,
            name: project_name_from_url(&url),
            git_origin_raw: url,
        };
    }
    let real = real_or_resolved(cwd, &root);
    let base = real.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    let name = if base.is_empty() {
        root.clone()
    } else {
        base.to_owned()
    };
    Identity::Path {
        root,
        local_id,
        name,
    }
}

/// `pendingPathProjectId`.
fn pending_path_project(ctx: &Ctx, local_id: &str) -> Result<Option<String>> {
    ctx.db
        .conn
        .query_row(
            "SELECT id FROM projects WHERE local_id = ? AND git_origin = ''",
            [local_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(plain)
}

fn plain(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// `backupDatabase`: a consistent copy of the library in `backups/`, for its owner only.
fn backup_database(ctx: &Ctx, reason: &str) -> Result<()> {
    let dir = Path::new(&db_rs::paths::harnesstap_dir(ctx.env)).join("backups");
    std::fs::create_dir_all(&dir).map_err(plain)?;
    let stamp: String = ctx.clock.now_iso().replace(['-', ':'], "");
    let stamp = stamp.split('.').next().unwrap_or_default();
    let file = dir.join(format!(
        "harnesstap-{stamp}Z-{}-{reason}.db",
        ctx.ids.ulid()
    ));
    // SQLite takes an empty file as the target, and keeps its mode.
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(&file).map_err(plain)?;
    let copied = ctx
        .db
        .conn
        .execute("VACUUM INTO ?", [file.to_string_lossy()])
        .map_err(plain);
    if copied.is_err() {
        let _ = std::fs::remove_file(&file);
    }
    copied.map(|_| ())
}

/// `RECENCY_COLUMN`: the tables where the most recent of two rows with the same key is kept.
fn recency_column(table: &str) -> Option<&'static str> {
    match table {
        "project_plugins" | "project_layers" => Some("applied_at"),
        "project_harnesses" => Some("updated_at"),
        _ => None,
    }
}

/// `mergeProjectRows`: every row of the project `from` moved to `to`.
fn merge_project_rows(conn: &Connection, from: &str, to: &str) -> rusqlite::Result<()> {
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name != 'projects'")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for table in tables {
        let columns: Vec<(String, i64)> = conn
            .prepare("SELECT name, pk FROM pragma_table_info(?)")?
            .query_map([&table], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let Some((_, project_key)) = columns.iter().find(|(name, _)| name == "project_id") else {
            continue;
        };
        if let Some(recency) = recency_column(&table)
            && *project_key > 0
        {
            let same_key: String = columns
                .iter()
                .filter(|(name, pk)| *pk > 0 && name != "project_id")
                .map(|(name, _)| format!(" AND o.\"{name}\" = p.\"{name}\""))
                .collect();
            conn.execute(
                &format!(
                    "DELETE FROM \"{table}\" AS o WHERE o.project_id = ? AND EXISTS (
                       SELECT 1 FROM \"{table}\" AS p
                       WHERE p.project_id = ?{same_key} AND p.\"{recency}\" > o.\"{recency}\")"
                ),
                [to, from],
            )?;
        }
        conn.execute(
            &format!("UPDATE OR IGNORE \"{table}\" SET project_id = ? WHERE project_id = ?"),
            [to, from],
        )?;
    }
    Ok(())
}

/// `migratePathProjectToOrigin`: a folder's project recorded by its path is recorded by its git
/// origin once it has one, after a copy of the library. Nothing to move is one indexed read. An
/// `Err` changed nothing. Inside a transaction no copy can be made, so nothing moves: a caller
/// that opens one calls this first.
pub fn move_to_origin(ctx: &Ctx, identity: &Identity) -> Result<()> {
    let Identity::Origin {
        root,
        git_origin,
        local_id,
        name,
        ..
    } = identity
    else {
        return Ok(());
    };
    if pending_path_project(ctx, local_id)?.is_none() {
        return Ok(());
    }
    backup_database(ctx, "before-project-origin")?;
    let conn = &ctx.db.conn;
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate).map_err(plain)?;
    // Another process may have moved it since.
    let Some(from) = pending_path_project(ctx, local_id)? else {
        return Ok(());
    };
    match get_project_by_origin(ctx, git_origin)? {
        None => {
            conn.execute(
                "UPDATE projects SET git_origin = ?, local_id = '', name = ?, local_path = ? WHERE id = ?",
                [git_origin, name, root, &from],
            )
            .map_err(plain)?;
        }
        Some(target) => {
            merge_project_rows(conn, &from, &target.id).map_err(plain)?;
            let left: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM snapshots WHERE project_id = ?",
                    [&from],
                    |row| row.get(0),
                )
                .map_err(plain)?;
            if left > 0 {
                return Err(
                    "Snapshots were left on the folder project; nothing was changed.".into(),
                );
            }
            conn.execute("DELETE FROM projects WHERE id = ?", [&from])
                .map_err(plain)?;
            conn.execute(
                "UPDATE projects SET local_path = ? WHERE id = ?",
                [root, &target.id],
            )
            .map_err(plain)?;
        }
    }
    tx.commit().map_err(plain)
}

/// `findProjectForRoot`, which moves a project recorded by its path first. A move that fails
/// leaves it on its path, where it is found.
pub fn find_project_for_root(ctx: &Ctx, identity: &Identity) -> Result<Option<Project>> {
    let _ = move_to_origin(ctx, identity);
    look_up_project(ctx, identity)
}

/// The project of a folder, by its origin or its path; nothing is moved.
pub fn look_up_project(ctx: &Ctx, identity: &Identity) -> Result<Option<Project>> {
    match identity {
        Identity::Path { local_id, .. } => get_project_by_local_id(ctx, local_id),
        Identity::Origin {
            git_origin,
            local_id,
            ..
        } => match get_project_by_origin(ctx, git_origin)? {
            Some(project) => Ok(Some(project)),
            None => get_project_by_local_id(ctx, local_id),
        },
    }
}

/// `ensureProjectForRoot`.
pub fn ensure_project_for_root(ctx: &Ctx, identity: &Identity) -> Result<Project> {
    match identity {
        Identity::Path {
            root,
            local_id,
            name,
        } => upsert_project_by_local_id(ctx, local_id, name, root),
        Identity::Origin {
            root,
            git_origin,
            local_id,
            name,
            ..
        } => {
            // A move that failed leaves the project, with its history, on its path.
            if move_to_origin(ctx, identity).is_err()
                && let Some(project) = get_project_by_local_id(ctx, local_id)?
            {
                return Ok(project);
            }
            upsert_project(ctx, git_origin, name, root)
        }
    }
}

#[cfg(test)]
mod tests {
    use db_rs::connection::Db;
    use models_rs::{SystemClock, UlidIds};

    use super::*;

    /// The library in `home`, with a folder recorded by its path that has a git origin now.
    fn with_library(tag: &str, work: impl Fn(&Ctx, &Identity, &Path)) {
        let home = std::env::temp_dir().join(format!("ht-origin-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let dir = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HARNESSTAP_HOME").then(|| dir.clone());
        let db: Db = db_rs::connection::open(&env).unwrap();
        db_rs::schema::initialize_schema(&db.conn, Default::default()).unwrap();
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &SystemClock,
            ids: &UlidIds,
        };
        db.conn
            .execute_batch(
                "INSERT INTO projects (id, git_origin, local_id, name, local_path, created_at)
                   VALUES ('old', '', 'path:/w', 'w', '/w', '1');
                 INSERT INTO snapshots (id, project_id, label, state, created_at)
                   VALUES ('s1', 'old', 'one', '{}', '1');
                 INSERT INTO project_harnesses
                   (project_id, registered_harnesses, materialization_strategy, updated_at)
                   VALUES ('old', '[\"cursor\"]', 'copy', '3');",
            )
            .unwrap();
        let identity = Identity::Origin {
            root: "/w".into(),
            git_origin: "git@host:a/b".into(),
            git_origin_raw: "git@host:a/b".into(),
            local_id: "path:/w".into(),
            name: "a/b".into(),
        };
        work(&ctx, &identity, &home);
        drop(db);
        let _ = std::fs::remove_dir_all(&home);
    }

    fn text(ctx: &Ctx, sql: &str) -> String {
        ctx.db.conn.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    #[test]
    fn a_project_moves_to_its_origin_after_a_backup() {
        with_library("move", |ctx, identity, home| {
            let found = look_up_project(ctx, identity).unwrap().unwrap();
            assert_eq!((found.id.as_str(), found.git_origin.as_str()), ("old", ""));
            assert!(!home.join("backups").exists());

            let project = ensure_project_for_root(ctx, identity).unwrap();
            assert_eq!(
                (project.id.as_str(), project.git_origin.as_str()),
                ("old", "git@host:a/b")
            );
            ensure_project_for_root(ctx, identity).unwrap();
            let backups: Vec<_> = std::fs::read_dir(home.join("backups"))
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect();
            assert_eq!(backups.len(), 1);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&backups[0]).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o600);
            }
            let copy = Connection::open(&backups[0]).unwrap();
            let local: String = copy
                .query_row("SELECT local_id FROM projects", [], |row| row.get(0))
                .unwrap();
            assert_eq!(local, "path:/w");
        });
    }

    #[test]
    fn two_projects_merge_and_the_most_recent_settings_stay() {
        for (updated, kept) in [("2", "copy"), ("4", "symlink-preferred")] {
            with_library(&format!("merge{updated}"), |ctx, identity, _| {
                ctx.db
                    .conn
                    .execute_batch(&format!(
                        "INSERT INTO projects (id, git_origin, local_id, name, local_path, created_at)
                           VALUES ('new', 'git@host:a/b', '', 'a/b', '/elsewhere', '2');
                         INSERT INTO project_harnesses
                           (project_id, registered_harnesses, materialization_strategy, updated_at)
                           VALUES ('new', '[]', 'symlink-preferred', '{updated}');"
                    ))
                    .unwrap();
                move_to_origin(ctx, identity).unwrap();
                assert_eq!(text(ctx, "SELECT group_concat(id) FROM projects"), "new");
                assert_eq!(text(ctx, "SELECT local_path FROM projects"), "/w");
                assert_eq!(text(ctx, "SELECT project_id FROM snapshots"), "new");
                assert_eq!(
                    text(
                        ctx,
                        "SELECT group_concat(materialization_strategy) FROM project_harnesses"
                    ),
                    kept
                );
            });
        }
    }

    #[test]
    fn without_a_backup_nothing_moves_and_the_project_is_still_found() {
        with_library("no-backup", |ctx, identity, home| {
            std::fs::write(home.join("backups"), "a file").unwrap();
            assert_eq!(ensure_project_for_root(ctx, identity).unwrap().id, "old");
            assert_eq!(text(ctx, "SELECT local_id FROM projects"), "path:/w");
        });
    }
}
