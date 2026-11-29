//! The file system layer under apply and revert.
//!
//! - `capture`: `src/services/snapshot-capture.ts`, what a snapshot records
//!   of the live files and how revert reads them back.
//! - `file_mode`: `src/services/file-mode.ts`.
//! - `restore_blocker`: `src/services/restore-blocker.ts`.
//! - `js_bytes`: Node's `Buffer` base64 and UTF-8 conversions.

pub mod capture;
pub mod file_mode;
pub mod js_bytes;
pub mod restore_blocker;

/// `path.join(root, relative)` on POSIX.
pub(crate) fn join(root: &str, relative: &str) -> String {
    db_rs::paths::posix_join(&[root, relative])
}
