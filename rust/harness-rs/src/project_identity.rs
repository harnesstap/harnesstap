//! `src/services/project-identity.ts`, and the remote URL helpers of `src/services/git.ts`. A
//! folder with a git `origin` is keyed by its origin, any other by its path. Moving a path-keyed
//! project to its origin (`migratePathProjectToOrigin`, with a database backup) is not ported:
//! where one is pending, the lookups answer `None` and leave the work to the original.

use std::process::{Command, Stdio};

use db_rs::paths::posix_resolve;
use models_rs::project::{
    Project, get_project_by_local_id, get_project_by_origin, upsert_project,
    upsert_project_by_local_id,
};
use models_rs::{Ctx, Result, js_trim};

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

/// Whether `migratePathProjectToOrigin` would move a path-keyed project: the lookups below then
/// answer `None`. For callers that write something else first.
pub fn move_pending(ctx: &Ctx, identity: &Identity) -> Result<bool> {
    match identity {
        Identity::Path { .. } => Ok(false),
        Identity::Origin { local_id, .. } => Ok(get_project_by_local_id(ctx, local_id)?.is_some()),
    }
}

/// `migratePathProjectToOrigin` of a folder, before the lookups below. Not in a transaction.
pub fn adopt_origin(ctx: &Ctx, identity: &Identity) -> Result<()> {
    match identity {
        Identity::Path { .. } => Ok(()),
        Identity::Origin {
            root,
            git_origin,
            local_id,
            name,
            ..
        } => models_rs::project::move_project_to_origin(ctx, local_id, git_origin, name, root),
    }
}

/// `findProjectForRoot`. `None` where a path-keyed project is to be moved to its origin.
pub fn find_project_for_root(ctx: &Ctx, identity: &Identity) -> Option<Result<Option<Project>>> {
    match identity {
        Identity::Path { local_id, .. } => Some(get_project_by_local_id(ctx, local_id)),
        Identity::Origin { git_origin, .. } => match move_pending(ctx, identity) {
            Ok(true) => None,
            Ok(false) => Some(get_project_by_origin(ctx, git_origin)),
            Err(e) => Some(Err(e)),
        },
    }
}

/// `ensureProjectForRoot`. `None` (nothing written) as in [`find_project_for_root`].
pub fn ensure_project_for_root(ctx: &Ctx, identity: &Identity) -> Option<Result<Project>> {
    match identity {
        Identity::Path {
            root,
            local_id,
            name,
        } => Some(upsert_project_by_local_id(ctx, local_id, name, root)),
        Identity::Origin {
            root,
            git_origin,
            name,
            ..
        } => match move_pending(ctx, identity) {
            Ok(true) => None,
            Ok(false) => Some(upsert_project(ctx, git_origin, name, root)),
            Err(e) => Some(Err(e)),
        },
    }
}
