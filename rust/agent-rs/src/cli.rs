//! The CLI's ported services as the sidecar runs them: no terminal, the request's environment.

use cli_rs::ProfileNames;
use cli_rs::actions::Ctx;
use db_rs::paths::Env;

struct Host<'a>(&'a dyn Env);

impl cli_rs::Host for Host<'_> {
    fn var(&self, name: &str) -> Option<String> {
        self.0.var(name)
    }

    fn stdout_is_tty(&self) -> bool {
        false
    }

    fn stderr_is_tty(&self) -> bool {
        false
    }

    fn stdin_is_tty(&self) -> bool {
        false
    }

    fn cwd(&self) -> Option<String> {
        Some(cwd())
    }

    fn profile_names(&mut self) -> ProfileNames {
        ProfileNames::Unknown
    }

    fn telemetry_prologue(&mut self, _args: &[String]) {}
}

/// The sidecar's working folder.
pub(crate) fn cwd() -> String {
    std::env::current_dir().map_or_else(|_| "/".into(), |dir| dir.to_string_lossy().into_owned())
}

/// Runs `f` with what a CLI service needs to know about the run.
pub(crate) fn with<T>(env: &dyn Env, f: impl FnOnce(&Ctx) -> T) -> T {
    f(&Ctx {
        host: &Host(env),
        args: &[],
        shown: &|_, _| true,
    })
}

/// The GitHub token git may use for github.com. The unit tests never look for one.
pub(crate) fn github_token(env: &dyn Env) -> Option<String> {
    if cfg!(test) {
        return None;
    }
    with(env, cli_rs::actions::clone::github_token).flatten()
}
