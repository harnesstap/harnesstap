//! What the sidecar's own process holds besides the request's environment.

use db_rs::paths::Env;

/// The sidecar's working folder.
pub(crate) fn cwd() -> String {
    std::env::current_dir().map_or_else(|_| "/".into(), |dir| dir.to_string_lossy().into_owned())
}

/// The GitHub token git may use for github.com. The unit tests never look for one.
pub(crate) fn github_token(env: &dyn Env) -> Option<String> {
    if cfg!(test) {
        return None;
    }
    crate::clone::github_token(env).flatten()
}
