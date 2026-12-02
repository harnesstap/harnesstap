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
