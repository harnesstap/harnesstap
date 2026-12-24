//! What the CLI's commands need to run inside the sidecar: nobody at a terminal, and the
//! sidecar's environment.

use std::path::Path;

use agent_rs::Ctx;
use cli_rs::actions::remote::{settings, with_run};
use cli_rs::catalog_config::CatalogConfig;
use cli_rs::{Host, ProfileNames};
use cloud_rs::account::Run;
use db_rs::paths::Env;

struct Agent<'a>(&'a dyn Env);

impl Host for Agent<'_> {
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
    fn profile_names(&mut self) -> ProfileNames {
        ProfileNames::Unknown
    }
    fn telemetry_prologue(&mut self, _args: &[String]) {}
}

/// `go` with the context of a command.
pub(crate) fn with_command<T>(ctx: &Ctx, go: impl FnOnce(&cli_rs::actions::Ctx) -> T) -> T {
    cli_rs::set_package_version(ctx.version);
    go(&cli_rs::actions::Ctx {
        host: &Agent(ctx.env),
        args: &[],
        shown: &|_, _| true,
    })
}

/// The user's catalogs, the address of the server, the accounts file and the run: `go` with them.
/// `Err`: the settings cannot be used.
pub(crate) fn with_cloud<T>(
    ctx: &Ctx,
    go: impl FnOnce(&CatalogConfig, &str, &Path, Run) -> Result<T, String>,
) -> Result<T, String> {
    with_command(ctx, |command| {
        let config = settings(command)?;
        with_run(command, &config, None, |root, accounts, run| {
            go(&config, root, accounts, run)
        })
    })
}

pub(crate) fn again<'a>(run: &Run<'a>) -> Run<'a> {
    Run {
        cli_version: run.cli_version,
        env: run.env,
        now: run.now,
    }
}
