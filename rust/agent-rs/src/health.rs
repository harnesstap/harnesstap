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
