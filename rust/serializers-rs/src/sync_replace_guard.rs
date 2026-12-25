//! What a harness sync may replace (`src/services/sync-replace-guard.ts`): only what HarnessTap
//! wrote and nobody changed since, and never without a backup.

use std::fs;

use fs_layer_rs::hash::sha256_hex;
use fs_layer_rs::safe_removal::{backup_file_for_removal, remove_file_or_link};
use models_rs::Ctx;

use crate::js::{join, resolve};
use crate::materialize::layer_error;
use crate::support::node_fs_error;

/// Why the sync left a path as it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftAloneReason {
    Unowned,
    Modified,
    /// Written by an older HarnessTap, which kept no record to compare with.
    Unverified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftAlone {
    pub path: String,
    pub reason: LeftAloneReason,
}

/// `leftAloneMessage`.
pub fn left_alone_message(item: &LeftAlone) -> String {
    let path = &item.path;
    match item.reason {
        LeftAloneReason::Modified => {
            format!("{path} changed after HarnessTap wrote it. Left it as it is.")
        }
        LeftAloneReason::Unverified => format!(
            "{path} was written by an older HarnessTap, which kept no record to tell whether you changed it. Left it as it is."
        ),
        LeftAloneReason::Unowned => {
            format!("{path} is already there and HarnessTap did not write it. Left it as it is.")
        }
    }
}

/// `lstatOrNull`.
pub(crate) fn lstat_or_none(full_path: &str) -> Result<Option<fs::Metadata>, String> {
    match fs::symlink_metadata(full_path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(node_fs_error(&e, "lstat", full_path)),
    }
}

/// `readdirSync`.
fn names_in(full_path: &str) -> Result<Vec<String>, String> {
    let failed = |e: std::io::Error| node_fs_error(&e, "scandir", full_path);
    fs::read_dir(full_path)
        .map_err(failed)?
        .map(|entry| {
            entry
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .map_err(failed)
        })
        .collect()
}

fn folder_hash_lines(full_path: &str, prefix: &str, lines: &mut Vec<String>) -> Result<(), String> {
    let mut names = names_in(full_path)?;
    names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    for name in names {
        if prefix.is_empty() && name == ".harnesstap" {
            continue;
        }
        let child = join(&[full_path, &name]);
        let label = format!("{prefix}{name}");
        let meta = fs::symlink_metadata(&child).map_err(|e| node_fs_error(&e, "lstat", &child))?;
        if meta.file_type().is_symlink() {
            let target =
                os_rs::read_link(&child).map_err(|e| node_fs_error(&e, "readlink", &child))?;
            lines.push(format!("l {label} {}", target.to_string_lossy()));
        } else if meta.is_dir() {
            lines.push(format!("d {label}"));
            folder_hash_lines(&child, &format!("{label}/"), lines)?;
        } else {
            let bytes = fs::read(&child).map_err(|e| node_fs_error(&e, "open", &child))?;
            lines.push(format!("f {label} {}", sha256_hex(&bytes)));
        }
    }
    Ok(())
}

/// `hashFolder`: a folder's names and bytes, links by their target. The top-level `.harnesstap`
/// marker, which holds this hash, is left out.
pub fn hash_folder(full_path: &str) -> Result<String, String> {
    let mut lines = Vec::new();
    folder_hash_lines(full_path, "", &mut lines)?;
    Ok(sha256_hex(lines.join("\n").as_bytes()))
}

fn back_up_and_remove(
    ctx: &Ctx,
    root_path: &str,
    relative_path: &str,
    apply_id: &str,
) -> Result<(), String> {
    backup_file_for_removal(ctx, root_path, relative_path, apply_id, None).map_err(layer_error)?;
    remove_file_or_link(&resolve(&[root_path, relative_path]))
        .map(|_| ())
        .map_err(layer_error)
}

fn clear_folder(
    ctx: &Ctx,
    root_path: &str,
    relative_path: &str,
    apply_id: &str,
) -> Result<(), String> {
    let full_path = resolve(&[root_path, relative_path]);
    for name in names_in(&full_path)? {
        let child = join(&[&full_path, &name]);
        let child_relative = format!("{relative_path}/{name}");
        let meta = fs::symlink_metadata(&child).map_err(|e| node_fs_error(&e, "lstat", &child))?;
        if meta.is_dir() {
            clear_folder(ctx, root_path, &child_relative, apply_id)?;
        } else {
            back_up_and_remove(ctx, root_path, &child_relative, apply_id)?;
        }
    }
    // Only an empty folder goes; one that gained a file in the meantime stays.
    let _ = fs::remove_dir(&full_path);
    Ok(())
}

/// `clearForReplace`: each file or link backed up, then removed; a folder goes once empty.
/// `false` when the path is still there.
pub fn clear_for_replace(
    ctx: &Ctx,
    root_path: &str,
    relative_path: &str,
    apply_id: &str,
) -> Result<bool, String> {
    let full_path = resolve(&[root_path, relative_path]);
    let Some(meta) = lstat_or_none(&full_path)? else {
        return Ok(true);
    };
    if meta.is_dir() {
        clear_folder(ctx, root_path, relative_path, apply_id)?;
    } else {
        back_up_and_remove(ctx, root_path, relative_path, apply_id)?;
    }
    Ok(lstat_or_none(&full_path)?.is_none())
}
