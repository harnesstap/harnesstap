//! `resolveOpenableFilesystemPath` (`src/services/open-path.ts`): the real path of a file or
//! folder that may be opened, under one of `collectAllowedOpenRoots`.

use std::fs;

use host_plugins_rs::resource_path::expand;
use models_rs::Ctx;

use crate::resource_tracked_directories::list_resource_tracked_directories;

/// `realExistingPath`. `Some(None)`: it does not exist; `None`: a real path that is not UTF-8.
fn real_existing_path(path: &str) -> Option<Option<String>> {
    match os_rs::canonicalize(path) {
        Ok(real) => real.into_os_string().into_string().ok().map(Some),
        Err(_) => Some(None),
    }
}

/// `Ok` the real path, `Err` the message the original throws; `None` hands back (a real path
/// that is not UTF-8, a library that cannot be read, a listing the original throws on).
pub fn resolve_openable_filesystem_path(
    mctx: &Ctx,
    candidate: &str,
    home: &str,
    cwd: &str,
    harnesstap_dir: &str,
) -> Option<Result<String, String>> {
    let not_openable = || {
        Some(Err(format!(
            "Path is not an openable file or directory: {candidate}"
        )))
    };
    let Some(real) = real_existing_path(&expand(candidate, home, cwd))? else {
        return not_openable();
    };
    if !fs::metadata(&real).is_ok_and(|m| m.is_file() || m.is_dir()) {
        return not_openable();
    }
    // `collectAllowedOpenRoots`: the harnesstap folder, HOME, the projects and the tracked
    // directories (HOME, then the custom ones).
    let projects = models_rs::project::list_projects(mctx).ok()?;
    // `None` where the original's listing throws (home detection, resource count).
    let tracked = list_resource_tracked_directories(mctx, cwd, home, harnesstap_dir)?;
    let mut candidates = vec![harnesstap_dir.to_owned(), home.to_owned()];
    candidates.extend(projects.into_iter().map(|p| p.local_path));
    candidates.extend(tracked.into_iter().map(|t| t.path));
    // `existsSync("")` is false: an empty path is no root.
    for candidate in candidates.into_iter().filter(|c| !c.is_empty()) {
        // `isNestedOrEqual` on two real paths. `posix_resolve` before `canonicalize` is
        // deliberate: like Bun, it folds `..` lexically before any symlink is followed.
        if let Some(root) = real_existing_path(&db_rs::paths::posix_resolve(cwd, &candidate))?
            && (root == "/"
                || real == root
                || real.strip_prefix(&root).is_some_and(|r| r.starts_with('/')))
        {
            return Some(Ok(real));
        }
    }
    Some(Err(format!("Path is outside allowed roots: {real}")))
}
