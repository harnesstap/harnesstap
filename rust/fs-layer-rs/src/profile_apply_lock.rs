//! `src/services/profile-apply-lock.ts`: the file one profile apply, switch or stash at a time
//! holds.

use db_rs::paths::{Env, harnesstap_dir, posix_join};
use std::io::{ErrorKind, Write};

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
        Self::take(env, lock_path(env), |path| {
            format!(
                "Another profile apply or switch is in progress ({path}). Wait for it to finish, or remove the lock file if no other HarnessTap process is running."
            )
        })
    }

    /// `withUpstreamUpdateLock` (`src/services/upstream-update-lock.ts`), without its wait: the
    /// file one update of plugins at a time holds.
    pub fn acquire_plugin_update(env: &dyn Env) -> Result<Self, LockRefused> {
        let path = posix_join(&[&harnesstap_dir(env), "upstream-update.lock"]);
        Self::take(env, path, |path| {
            format!("Another plugin update is in progress ({path}). Try again when it finishes.")
        })
    }

    fn take(
        env: &dyn Env,
        path: String,
        busy: impl Fn(&str) -> String,
    ) -> Result<Self, LockRefused> {
        std::fs::create_dir_all(harnesstap_dir(env)).map_err(LockRefused::Io)?;
        let mut file = match create(&path) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists && remove_abandoned(&path) => {
                create(&path)
            }
            other => other,
        }
        .map_err(|e| match e.kind() {
            ErrorKind::AlreadyExists => LockRefused::Busy(busy(&path)),
            _ => LockRefused::Io(e),
        })?;
        let lock = ProfileApplyLock(path);
        file.write_all(format!("{}\n", std::process::id()).as_bytes())
            .map_err(LockRefused::Io)?;
        Ok(lock)
    }
}

/// Whether an apply, a switch or a stash holds the lock. One whose process is gone does not.
pub fn is_held(env: &dyn Env) -> bool {
    let path = lock_path(env);
    std::fs::symlink_metadata(&path).is_ok() && !is_abandoned(&path)
}

fn lock_path(env: &dyn Env) -> String {
    posix_join(&[&harnesstap_dir(env), "profile-apply.lock"])
}

fn create(path: &str) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

/// Removes a lock its process left behind. It is moved aside first and read again there, so a
/// lock another process took in between is put back.
fn remove_abandoned(path: &str) -> bool {
    if !is_abandoned(path) {
        return false;
    }
    let aside = format!("{path}.{}", std::process::id());
    if std::fs::rename(path, &aside).is_err() {
        return false;
    }
    let abandoned = is_abandoned(&aside);
    if !abandoned {
        let _ = std::fs::hard_link(&aside, path);
    }
    let _ = std::fs::remove_file(&aside);
    abandoned
}

/// Whether the file names a process that no longer runs. Anything else it may hold, such as
/// nothing yet, counts as in use.
fn is_abandoned(path: &str) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| text.trim().parse::<i32>().ok())
        .is_some_and(|pid| pid > 0 && !process_exists(pid))
}

#[cfg(unix)]
fn process_exists(pid: i32) -> bool {
    // SAFETY: signal 0 only asks whether the process exists.
    let found = unsafe { libc::kill(pid, 0) } == 0;
    found || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

#[cfg(not(unix))]
fn process_exists(_pid: i32) -> bool {
    true
}

impl Drop for ProfileApplyLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_lock_whose_process_is_gone_is_taken_over() {
        let home = std::env::temp_dir().join(format!("ht-apply-lock-{}", std::process::id()));
        std::fs::create_dir_all(home.join(".harnesstap")).unwrap();
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        let path = home.join(".harnesstap/profile-apply.lock");
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let gone = child.id();
        child.wait().unwrap();
        for text in [
            "",
            "x\n",
            "0\n",
            "1\n",
            &format!("{}\n", std::process::id()),
        ] {
            std::fs::write(&path, text).unwrap();
            assert!(is_held(&env), "{text:?}");
            assert!(
                matches!(ProfileApplyLock::acquire(&env), Err(LockRefused::Busy(_))),
                "{text:?}"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
        std::fs::write(&path, format!("{gone}\n")).unwrap();
        assert!(!is_held(&env));
        let lock = ProfileApplyLock::acquire(&env).unwrap();
        assert!(is_held(&env));
        drop(lock);
        assert_eq!(
            std::fs::read_dir(home.join(".harnesstap")).unwrap().count(),
            0
        );
        std::fs::remove_dir_all(&home).unwrap();
    }
}
