//! `src/services/profile-apply-lock.ts`: the file one profile apply, switch or stash at a time
//! holds.

use db_rs::paths::{Env, harnesstap_dir, posix_join};
use std::io::Write;

/// `acquireProfileApplyLock`; the file is removed on drop.
#[derive(Debug)]
pub struct ProfileApplyLock(String);

/// Why the lock was not taken.
#[derive(Debug)]
pub enum LockRefused {
    /// `ProfileApplyLockBusyError`, with its message.
    Busy(String),
    Io(std::io::Error),
}

impl ProfileApplyLock {
    pub fn acquire(env: &dyn Env) -> Result<Self, LockRefused> {
        let dir = harnesstap_dir(env);
        std::fs::create_dir_all(&dir).map_err(LockRefused::Io)?;
        let path = posix_join(&[&dir, "profile-apply.lock"]);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::AlreadyExists => LockRefused::Busy(format!(
                    "Another profile apply or switch is in progress ({path}). Wait for it to finish, or remove the lock file if no other HarnessTap process is running."
                )),
                _ => LockRefused::Io(e),
            })?;
        let lock = ProfileApplyLock(path);
        file.write_all(format!("{}\n", std::process::id()).as_bytes())
            .map_err(LockRefused::Io)?;
        Ok(lock)
    }
}

impl Drop for ProfileApplyLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
