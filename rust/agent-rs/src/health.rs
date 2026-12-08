//! `handleHealth` (`GET /v1/health`).

use serde_json::json;

use crate::{Ctx, Response};

/// `resolveHomeRoot`: `HOME`, else `USERPROFILE`, else `os.homedir()`.
pub(crate) fn resolve_home_root(ctx: &Ctx) -> String {
    ctx.env
        .var("HOME")
        .or_else(|| ctx.env.var("USERPROFILE"))
        .unwrap_or_else(os_homedir)
}

/// `os.homedir()` once `HOME` and `USERPROFILE` are unset: the password database.
fn os_homedir() -> String {
    std::env::home_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub(crate) fn handle_health(ctx: &Ctx) -> Response {
    Response::json(
        200,
        &json!({
            "status": "healthy",
            "version": ctx.version,
            "port": ctx.port,
            "first_run": ctx.first_run,
            "home": resolve_home_root(ctx),
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home_root(vars: &[(&str, &str)]) -> String {
        let env = |name: &str| {
            vars.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_owned())
        };
        let ctx = Ctx {
            token: "",
            port: 0,
            version: "",
            first_run: false,
            env: &env,
        };
        resolve_home_root(&ctx)
    }

    #[test]
    fn home_then_userprofile_then_the_password_database() {
        assert_eq!(home_root(&[("HOME", "/h"), ("USERPROFILE", "/u")]), "/h");
        assert_eq!(home_root(&[("HOME", ""), ("USERPROFILE", "/u")]), "");
        assert_eq!(home_root(&[("USERPROFILE", "/u")]), "/u");
        assert_eq!(home_root(&[]), os_homedir());
        // std's lookup reads the process HOME first, as Node's homedir() does.
        if let Ok(home) = std::env::var("HOME") {
            assert_eq!(os_homedir(), home);
        }
    }
}
