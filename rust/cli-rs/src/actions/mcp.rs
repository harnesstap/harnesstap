//! `mcp` (`src/cli/commands/mcp.ts`): `search`, `list` and `show` when the MCP Registry request
//! is refused before any connection (`cloud_rs::fetch_refused`, the action's `fail`), and
//! `install`'s `apm.yml` check. An empty query or identity, a `--limit` that is not a plain
//! integer and every request that would go out hand back.

use emit_rs::js::trim;
use serde_json::Value;

use super::{ActionCall, Ctx, Printed, fail, opt_str};

/// `mcp search <query>`.
pub(super) fn search(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let query = trim(call.operands.first()?);
    if query.is_empty() {
        return None;
    }
    let url = cloud_rs::mcp_registry_servers_url(
        &base_url(ctx),
        Some(query),
        limit(call)?,
        opt_str(call, "cursor"),
    );
    refused(ctx, &url)
}

/// `mcp list`.
pub(super) fn list(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let url = cloud_rs::mcp_registry_servers_url(
        &base_url(ctx),
        None,
        limit(call)?,
        opt_str(call, "cursor"),
    );
    refused(ctx, &url)
}

/// `mcp show <id>`: `--format` is parsed after the request.
pub(super) fn show(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let identity = trim(call.operands.first()?);
    if identity.is_empty() {
        return None;
    }
    refused(
        ctx,
        &cloud_rs::mcp_registry_server_url(&base_url(ctx), identity),
    )
}

/// `mcp install <id>`: `handleInstallCommand([], { ...opts, mcp: id })`.
pub(super) fn install(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let identity = trim(call.operands.first()?);
    if identity.is_empty() {
        return None;
    }
    let mut opts = call.opts.clone();
    opts.last_mut()?
        .insert("mcp".into(), Value::String(identity.into()));
    let install = ActionCall {
        path: call.path.clone(),
        args: call.args.clone(),
        opts,
        operands: Vec::new(),
    };
    super::apply::install(&install, ctx)
}

fn base_url(ctx: &Ctx) -> String {
    cloud_rs::mcp_registry_base_url(ctx.host.var("HARNESSTAP_MCP_REGISTRY_URL").as_deref())
}

/// `String(opts.limit ? Number(opts.limit) : 20)` for a plain integer, `None` for the rest.
fn limit(call: &ActionCall) -> Option<&str> {
    match opt_str(call, "limit") {
        None | Some("") => Some("20"),
        Some(s)
            if s == "0"
                || (s.len() <= 15
                    && !s.starts_with('0')
                    && s.bytes().all(|b| b.is_ascii_digit())) =>
        {
            Some(s)
        }
        Some(_) => None,
    }
}

/// `printRegistryError` of the request's error, when it is refused before any connection.
fn refused(ctx: &Ctx, url: &str) -> Option<Printed> {
    // fetch_refused waits out the retry delays: only for an output that is printed.
    if !ctx.answers(false) {
        return None;
    }
    Some(fail(&cloud_rs::fetch_refused(url)?, &[]))
}
