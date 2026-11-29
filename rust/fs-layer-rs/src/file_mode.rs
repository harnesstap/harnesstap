//! The port of `src/services/file-mode.ts`.

use models_rs::Ctx;
use models_rs::apply_removal_backup::removal_backup_trash_file;
use std::os::unix::fs::PermissionsExt;

const S_IFMT: i64 = 0o170000;
const S_IFLNK: i64 = 0o120000;

/// `permissionBits`: the setuid, setgid, sticky and rwx bits of a stat mode.
pub fn permission_bits(mode: u32) -> u32 {
    mode & 0o7777
}

fn stat_bits(path: &str) -> Option<u32> {
    std::fs::metadata(path)
        .ok()
        .map(|m| permission_bits(m.permissions().mode()))
}

/// `backupFileMode`: the row's mode when it has one; a row from before modes
/// were recorded (mode 0) falls back to the mode of its trash file. `None`
/// for a link, or when nothing is known. Takes the row's `mode`, `apply_id`
/// and `relative_path`.
pub fn backup_file_mode(ctx: &Ctx, mode: i64, apply_id: &str, relative_path: &str) -> Option<u32> {
    if (mode & S_IFMT) == S_IFLNK {
        return None;
    }
    // JS `&` works on the low 32 bits.
    let bits = permission_bits(mode as u32);
    if bits != 0 {
        return Some(bits);
    }
    let trash = removal_backup_trash_file(ctx, apply_id, relative_path);
    stat_bits(&trash).filter(|&b| b != 0)
}

/// `restoreFileMode`: gives a regular file the recorded mode; a file system
/// without modes keeps what it has.
pub fn restore_file_mode(full_path: &str, mode: Option<u32>) {
    if let Some(mode) = mode {
        let _ = std::fs::set_permissions(
            full_path,
            std::fs::Permissions::from_mode(permission_bits(mode)),
        );
    }
}
