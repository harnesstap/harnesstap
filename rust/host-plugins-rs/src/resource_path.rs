//! `resolveExistingResourceFilesystemPath` (`src/services/resource-editor-path.ts`): the file
//! a resource was read from, looked up in its plugin install trees, its origin folder and
//! `~/.agents`. Shared by `ht resource show` and the sidecar's `GET /v1/library/resources`.

use std::fs;

use emit_rs::js::trim;
use models_rs::resource::Resource;

use crate::install_root::list_existing_install_roots;
use crate::js::join;

/// `looksLikeFilesystemSource`.
pub fn looks_like_fs(candidate: &str) -> bool {
    let t = trim(candidate);
    !t.is_empty() && t != "manual" && !t.starts_with("composition:")
}

/// `isPluginRefHint`.
fn is_plugin_ref_hint(candidate: &str) -> bool {
    candidate.contains('@') && !candidate.contains('/') && !candidate.contains('\\')
}

/// `expandUserPath`: `~/` joined to `home` like `path.join`, anything else resolved against `cwd`.
pub fn expand(candidate: &str, home: &str, cwd: &str) -> String {
    let t = trim(candidate);
    if let Some(rest) = t.strip_prefix("~/") {
        return join(&[home, rest]);
    }
    if t == "~" {
        return home.to_owned();
    }
    db_rs::paths::posix_resolve(cwd, t)
}

fn is_file(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file())
}

/// `openableFileOrSkill`: the file's real path, else its folder's `SKILL.md`. `None` (hand
/// back) for a real path that is not UTF-8.
fn openable(path: &str) -> Option<Option<String>> {
    let real = |p: &str| match os_rs::canonicalize(p) {
        Ok(real) => real.into_os_string().into_string().ok(),
        Err(_) => Some(p.to_owned()),
    };
    if is_file(path) {
        return real(path).map(Some);
    }
    let skill = join(&[path, "SKILL.md"]);
    if is_file(&skill) {
        return real(&skill).map(Some);
    }
    Some(None)
}

/// `resolveExistingEditorPath(candidate)` with no lookup roots: the trimmed candidate expanded
/// (`~/`, relative to `cwd`), then its file or its folder's `SKILL.md`. `None` hands back a real
/// path that is not UTF-8.
pub fn resolve_existing_editor_path(
    candidate: &str,
    home: &str,
    cwd: &str,
) -> Option<Option<String>> {
    let trimmed = trim(candidate);
    if trimmed.is_empty() {
        return Some(None);
    }
    openable(&expand(trimmed, home, cwd))
}

/// `resolveExistingResourceFilesystemPath(resource, pathHint)`, relative paths resolved against `cwd`.
/// `None` hands back (an install root the port holds, a real path that is not UTF-8).
pub fn resolve_existing_resource_filesystem_path(
    mctx: &models_rs::Ctx,
    resource: &Resource,
    path_hint: Option<&str>,
    home: &str,
    cwd: &str,
) -> Option<Option<String>> {
    let source = trim(&resource.source);
    let origin = trim(&resource.origin_ref);
    let mut candidates = Vec::new();
    if let Some(hint) = path_hint.map(trim).filter(|h| !h.is_empty()) {
        candidates.push(hint);
    }
    if !source.is_empty() && resource.source != "manual" {
        candidates.push(source);
    }
    if !origin.is_empty() {
        candidates.push(origin);
    }
    // lookupRootsForResource: plugin install trees, the origin folder, then `~/.agents`.
    let mut roots: Vec<String> = Vec::new();
    if !origin.is_empty() {
        roots.extend(list_existing_install_roots(mctx, origin, home, cwd).ok()?);
        if looks_like_fs(origin) && !is_plugin_ref_hint(origin) {
            let dir = expand(origin, home, cwd);
            if fs::metadata(&dir).is_ok_and(|m| m.is_dir()) {
                roots.push(dir.clone());
                roots.push(join(&[&dir, ".agents"]));
            }
        }
    }
    // uniquePaths is left out: no root is empty, and a root seen twice finds the same file.
    roots.push(join(&[home, ".agents"]));

    for candidate in candidates {
        // resolveExistingEditorPath. An absolute candidate resolves to itself under any root,
        // so the original's isAbsolute test changes nothing.
        let bare = looks_like_fs(candidate)
            && !candidate.starts_with('~')
            && !is_plugin_ref_hint(candidate);
        if bare {
            for root in &roots {
                let root = db_rs::paths::posix_resolve(cwd, root);
                if let Some(found) = openable(&db_rs::paths::posix_resolve(&root, candidate))? {
                    return Some(Some(found));
                }
            }
        }
        if let Some(found) = openable(&expand(candidate, home, cwd))? {
            return Some(Some(found));
        }
    }
    Some(None)
}
