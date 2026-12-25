//! The port of `src/services/restore-blocker.ts`.

use apm_rs::path_containment::{posix_relative, posix_resolve};
use std::fs;
use std::io::ErrorKind;

fn dirname(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) => "/",
        Some(i) => os_rs::keep_root(path, &path[..i]),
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
    !os_rs::canonicalize(path).is_ok_and(|real| inside(&real.to_string_lossy(), real_root))
}

/// Where a write to an absolute path lands: links are followed, those on disk and those `planned`
/// gives the target of, whether or not they lead to something. `None` for links in a loop, or one
/// that cannot be read exactly.
fn landing(path: &str, planned: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let parts = |p: &str| -> Vec<String> { p.split('/').rev().map(str::to_owned).collect() };
    // What the walk starts from: nothing for `/`, the drive or the share's first slash on
    // Windows. `..` does not go above it.
    let base_of = |p: &str| match os_rs::root(p) {
        "//" => "/".to_owned(),
        root => root.trim_end_matches('/').to_owned(),
    };
    let after_root = |p: &str| parts(&p[os_rs::root(p).len()..]);
    let mut base = base_of(path);
    let mut left = after_root(path);
    let mut at = base.clone();
    let mut links = 0;
    while let Some(part) = left.pop() {
        match part.as_str() {
            "" | "." => continue,
            ".." => {
                at.truncate(at.rfind('/').unwrap_or(0).max(base.len()));
                continue;
            }
            _ => {}
        }
        let next = format!("{at}/{part}");
        let target = match os_rs::read_link(&next) {
            // A target that is not UTF-8 would be followed to another path than the write's.
            Ok(target) => Some(target.into_os_string().into_string().ok()?),
            Err(e) => match e.kind() {
                // Not a link, or nothing there.
                ErrorKind::InvalidInput | ErrorKind::NotFound | ErrorKind::NotADirectory => {
                    planned(&next)
                }
                _ => return None,
            },
        };
        let Some(target) = target else {
            at = next;
            continue;
        };
        links += 1;
        if links > 40 {
            return None;
        }
        if os_rs::is_absolute(&target) {
            base = base_of(&target);
            at.clone_from(&base);
            left.extend(after_root(&target));
        } else {
            left.extend(parts(&target));
        }
    }
    Some(if at.is_empty() { "/".to_owned() } else { at })
}

/// Whether a write to `relative_path` lands outside `root_path`, by `..` or through a link. With
/// `follow`, also through a link at the path itself, as a file is written. `planned` gives the
/// target of a link about to be made, by its path relative to the root.
pub(crate) fn write_leaves_root(
    root_path: &str,
    relative_path: &str,
    follow: bool,
    planned: &dyn Fn(&str) -> Option<String>,
) -> bool {
    let root = posix_resolve(&[root_path]);
    let target = posix_resolve(&[&root, relative_path]);
    if target == root || !inside(&target, &root) {
        return true;
    }
    let Some(real_root) = landing(&root, &|_| None) else {
        return true;
    };
    let planned = |path: &str| {
        inside(path, &real_root)
            .then(|| planned(path[real_root.len()..].trim_start_matches('/')))
            .flatten()
    };
    let path = if follow { &target } else { dirname(&target) };
    !landing(path, &planned).is_some_and(|real| inside(&real, &real_root))
}

/// Whether the folder `relative_path` goes in is outside `root_path`, by `..` or through a link.
/// A revert skips such a path (ADR-024).
pub fn folder_leaves_root(root_path: &str, relative_path: &str) -> bool {
    write_leaves_root(root_path, relative_path, false, &|_| None)
}

/// [`folder_leaves_root`], or a link at the path itself that leads out of the root: writing the
/// file would write what the link points at.
pub fn file_leaves_root(root_path: &str, relative_path: &str) -> bool {
    write_leaves_root(root_path, relative_path, true, &|_| None)
}

/// Whether a folder under `relative_path` is outside `root_path`, through a link anywhere below.
pub fn tree_leaves_root(root_path: &str, relative_path: &str) -> bool {
    let top = posix_resolve(&[root_path, relative_path]);
    if fs::symlink_metadata(&top).is_err() {
        return false;
    }
    let Ok(root) = os_rs::canonicalize(posix_resolve(&[root_path])) else {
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

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::os::unix::{ffi::OsStrExt, fs::symlink};

    #[test]
    fn a_link_through_a_name_that_is_not_utf8_leaves_the_root() {
        let base = std::env::temp_dir().join(format!("ht-blocker-{}", std::process::id()));
        let root = base.join("root");
        fs::create_dir_all(&root).unwrap();
        let hop = root.join(OsStr::from_bytes(b"hop\xff"));
        symlink(base.join("outside.md"), &hop).unwrap();
        symlink(&hop, root.join("a.md")).unwrap();
        symlink("new.md", root.join("b.md")).unwrap();
        let root = root.to_str().unwrap();
        assert!(file_leaves_root(root, "a.md"));
        assert!(!folder_leaves_root(root, "a.md"));
        assert!(!file_leaves_root(root, "b.md"));
        fs::remove_dir_all(&base).unwrap();
    }
}
