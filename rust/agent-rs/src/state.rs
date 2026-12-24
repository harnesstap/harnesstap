//! What the sidecar keeps in memory from one request to the next. The original keeps the same
//! things in module variables; here one [`AgentState`] is made at boot and lent to every request
//! through [`crate::Ctx`].

use std::sync::{Mutex, MutexGuard, PoisonError};

/// The state one running sidecar shares between its requests.
#[derive(Default)]
pub struct AgentState {
    /// The profile switches: the running one, and the last finished ones.
    pub(crate) switches: crate::switch::Registry,
    /// The marketplace refreshes that run.
    pub(crate) catalogs: crate::marketplace_catalog::Refreshing,
    /// The detached plugins whose link can still be put back.
    pub(crate) detaches: crate::library_plugin_copy::DetachUndos,
    pub(crate) opener: crate::open_path::Opener,
    /// The checks for plugin updates.
    pub update_jobs: crate::update_jobs::Jobs,
    pub(crate) cloud_login: crate::device_login::Login,
    pub(crate) github_login: crate::device_login::Login,
    /// GitHub's servers.
    pub(crate) github: cloud_rs::device_login::Github,
}

/// The lock of a state field. A request that panicked while holding it left a whole value (every
/// change under these locks is one assignment or one push), so the next one goes on with it.
pub(crate) fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
