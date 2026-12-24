//! The Desktop sidecar's routes that share their work with the CLI's commands: the catalogs of
//! HarnessTap Cloud, the updates of plugins and of the app, and the applies. `cli-rs` answers some
//! commands with `agent-rs`'s routes, so these cannot be in `agent-rs` itself.
//!
//! [`handle`] answers every route of the sidecar: these ones, and `agent-rs`'s.

mod app_update;
mod apply;
mod auto_install;
mod catalogs;
mod command;
mod orgs;
mod origins;
mod project_apply;
mod publish;
mod pull;
#[cfg(test)]
mod test_support;
pub mod update_check;

use agent_rs::{Ctx, Request, Response, Target};
use serde_json::json;

/// One request, one answer. `None`: a route cannot answer this request yet.
pub fn handle(request: &Request, ctx: &Ctx) -> Option<Response> {
    agent_rs::handle_with(request, ctx, &route)
}

pub(crate) fn error(status: u16, code: &str, message: &str) -> Response {
    Response::json(status, &json!({ "error": code, "message": message }))
}

/// `:name` in `/v1/profiles/:name<action>`.
fn profile_segment<'a>(path: &'a str, action: &str) -> Option<&'a str> {
    let name = path.strip_prefix("/v1/profiles/")?.strip_suffix(action)?;
    (!name.is_empty() && !name.contains('/')).then_some(name)
}

fn route(method: &str, (request, target): (&Request, &Target), ctx: &Ctx) -> Option<Response> {
    let path = target.pathname.as_str();
    let after = |prefix: &str| path.strip_prefix(prefix).filter(|rest| !rest.is_empty());
    let answer = match (method, path) {
        ("GET", "/v1/cloud/auth/orgs") => orgs::list(ctx),
        ("POST", "/v1/cloud/auth/orgs/switch") => orgs::switch(request, ctx),
        ("GET", "/v1/app-update") => app_update::get(ctx),
        ("POST", "/v1/app-update/apply") => app_update::post(ctx),
        ("POST", "/v1/apply") => apply::post(request, ctx),
        ("GET", "/v1/plugins/check") => origins::check(target, ctx),
        ("POST", "/v1/plugins/update") => origins::update(request, ctx),
        ("GET", "/v1/catalogs/scope") => catalogs::scope(ctx),
        ("GET", "/v1/catalogs/registered") => catalogs::registered(ctx),
        ("POST", "/v1/catalogs/registered") => catalogs::register(request, ctx),
        ("GET", "/v1/catalogs/plugins") => catalogs::search(target, ctx),
        ("GET", "/v1/catalogs/plugins/preview") => pull::preview(target, ctx),
        ("POST", "/v1/catalogs/plugins/pull") => pull::plugin(request, ctx),
        ("GET", "/v1/profiles/cloud") => catalogs::browse(target, ctx),
        ("POST", "/v1/profiles/cloud/pull") => pull::profile(request, ctx),
        _ => {
            if let Some(org) = after("/v1/catalogs/connected-orgs/")
                && matches!(method, "POST" | "DELETE")
            {
                catalogs::connected_org(org, method == "POST", ctx)
            } else if let Some(selector) = after("/v1/catalogs/registered/")
                && method == "DELETE"
            {
                catalogs::unregister(selector, ctx)
            } else if let Some(name) = profile_segment(path, "/catalog-bindings")
                && matches!(method, "GET" | "PUT")
            {
                let change = (method == "PUT").then_some(request);
                catalogs::bindings(change, name, ctx)
            } else if let Some(name) = profile_segment(path, "/publish")
                && method == "POST"
            {
                publish::publish(name, ctx)
            } else if let Some(name) = profile_segment(path, "/publish/plan")
                && method == "POST"
            {
                publish::plan(name, ctx)
            } else {
                return None;
            }
        }
    };
    Some(answer)
}
