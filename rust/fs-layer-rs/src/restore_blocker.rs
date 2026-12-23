//! The port of `src/services/restore-blocker.ts`.

use apm_rs::path_containment::{posix_relative, posix_resolve};
use std::fs;

fn dirname(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) => "/",
        Some(i) => &path[..i],
        None => ".",
    }
}

/// `restoreBlocker`: what stops `relative_path` (under `root_path`) from
/// being written back as a file or link. A file, or a link that leads
/// nowhere, where a folder has to be, or a folder where the file goes.
/// Returns the blocking path relative to `root_path`, or `None` when free.
pub fn restore_blocker(root_path: &str, relative_path: &str) -> Option<String> {
    let root = posix_resolve(&[root_path]);
    let target = posix_resolve(&[&root, relative_path]);
    let between = posix_relative(&root, dirname(&target));
    let mut current = root.clone();
    for part in between.split('/').filter(|p| !p.is_empty()) {
        current = db_rs::paths::posix_join(&[&current, part]);
        if fs::symlink_metadata(&current).is_err() {
            // Nothing here, so nothing deeper is in the way either.
            return None;
        }
        match fs::metadata(&current) {
            Ok(m) if m.is_dir() => {}
            _ => return Some(posix_relative(&root, &current)),
        }
    }
    match fs::symlink_metadata(&target) {
        Ok(m) if m.is_dir() => Some(posix_relative(&root, &target)),
        _ => None,
    }
}

fn inside(path: &str, root: &str) -> bool {
    path == root || path.starts_with(&format!("{}/", root.trim_end_matches('/')))
}

/// Where a path is once its links are followed, relative to a root.
fn real_path_leaves(path: &str, real_root: &str) -> bool {
    !fs::canonicalize(path).is_ok_and(|real| inside(&real.to_string_lossy(), real_root))
}

/// Whether the folder `relative_path` goes in is outside `root_path`, by `..` or through a link.
/// A revert skips such a path (ADR-024).
pub fn folder_leaves_root(root_path: &str, relative_path: &str) -> bool {
    let root = posix_resolve(&[root_path]);
    let target = posix_resolve(&[&root, relative_path]);
    if target == root || !inside(&target, &root) {
        return true;
    }
    let Ok(real_root) = fs::canonicalize(&root) else {
        // No root, so no link in it either.
        return fs::symlink_metadata(&root).is_ok();
    };
    let mut folder = dirname(&target);
    while folder != root && fs::symlink_metadata(folder).is_err() {
        folder = dirname(folder);
    }
    real_path_leaves(folder, &real_root.to_string_lossy())
}

/// [`folder_leaves_root`], or a link at the path itself that leads out of the root or nowhere:
/// writing the file would write what the link points at.
pub fn file_leaves_root(root_path: &str, relative_path: &str) -> bool {
    if folder_leaves_root(root_path, relative_path) {
        return true;
    }
    let target = posix_resolve(&[root_path, relative_path]);
    fs::symlink_metadata(&target).is_ok_and(|m| m.file_type().is_symlink())
        && fs::canonicalize(posix_resolve(&[root_path]))
            .is_ok_and(|root| real_path_leaves(&target, &root.to_string_lossy()))
}

/// Whether a folder under `relative_path` is outside `root_path`, through a link anywhere below.
pub fn tree_leaves_root(root_path: &str, relative_path: &str) -> bool {
    let top = posix_resolve(&[root_path, relative_path]);
    if fs::symlink_metadata(&top).is_err() {
        return false;
    }
    let Ok(root) = fs::canonicalize(posix_resolve(&[root_path])) else {
        return true;
    };
    fn walk(path: &str, root: &str) -> bool {
        let Ok(meta) = fs::symlink_metadata(path) else {
            return false;
        };
        if meta.file_type().is_symlink() {
            return fs::metadata(path).is_ok_and(|m| m.is_dir()) && real_path_leaves(path, root);
        }
        meta.is_dir()
            && crate::read_dir_names(path)
                .unwrap_or_default()
                .iter()
                .any(|name| walk(&format!("{path}/{name}"), root))
    }
    folder_leaves_root(root_path, relative_path) || walk(&top, &root.to_string_lossy())
}

/// The warning for a path [`folder_leaves_root`] or [`file_leaves_root`] finds.
pub fn leaves_root_message(verb: &str, path: &str) -> String {
    format!("Skipped {verb} {path} (a link there leads out of this folder).")
}

/// Whether the skipped path is restored as a file or as a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreKind {
    File,
    Link,
}

/// `restoreBlockedMessage`.
pub fn restore_blocked_message(path: &str, blocker: &str, kind: RestoreKind) -> String {
    let what = match kind {
        RestoreKind::Link => format!("the link {path}"),
        RestoreKind::File => path.to_owned(),
    };
    let place = if blocker == path {
        "a folder is at that path".to_owned()
    } else {
        format!("{blocker} is in the way")
    };
    format!(
        "Skipped restoring {what} ({place}). HarnessTap never removes it. Move it away, then run the command again."
    )
}

/// `restoreBlockedGroupMessage`: one message for several paths held up by the same file.
pub fn restore_blocked_group_message(blocker: &str, paths: &[String]) -> String {
    format!(
        "Skipped restoring {} files ({blocker} is in the way): {}. HarnessTap never removes it. Move it away, then run the command again.",
        paths.len(),
        paths.join(", ")
    )
}
