//! `GET` and `PATCH /v1/profiles/:name/default-environment`
//! (`src/agent/parity-handlers/profile-default-env.ts`, with `setPluginEnvironmentCommand` and
//! `unsetPluginEnvironmentCommand` of `src/services/environment-commands.ts`).
//!
//! As in the original, `PATCH` writes to whichever plugin the name resolves, profile or not,
//! and only then reads the answer: a plugin that is not a profile is changed and answered
//! `not_a_profile`, and `name@version` is changed but the answer reads the latest version.
//!
//! Held (`None`, nothing written): a name `decodeURIComponent` rejects (the original throws), an
//! environment selector holding U+FFFD (it may be a lone surrogate), what `profile_detail`
//! holds, and a library that cannot be read or written.

use js_json_rs::JsonValue;
use models_rs::environment::{EnvironmentLookup, get_environment, resolve_environment_selector};
use serde_json::json;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::profile_detail::{profile_detail, resolve_profile};
use crate::{Ctx, Request, Response};

/// `^/v1/profiles/([^/]+)/default-environment$`: the still-encoded name.
pub(crate) fn default_environment_segment(pathname: &str) -> Option<&str> {
    pathname
        .strip_prefix("/v1/profiles/")?
        .strip_suffix("/default-environment")
        .filter(|name| !name.is_empty() && !name.contains('/'))
}

fn error(status: u16, error: &str, message: &str) -> Option<Response> {
    Some(Response::json(
        status,
        &json!({ "error": error, "message": message }),
    ))
}

/// `readDefaultEnvironmentName`'s answer. `None` holds.
fn read_default_environment(mctx: &models_rs::Ctx, ctx: &Ctx, name: &str) -> Option<Response> {
    let profile = match resolve_profile(mctx, name)? {
        Ok(profile) => profile,
        Err(response) => return Some(response),
    };
    // The original builds the whole detail and only reads its name.
    profile_detail(mctx, ctx, &profile)?;
    let plugin = plugin_model_rs::resolve_plugin_selector(mctx, &profile.name).ok()?;
    let environment = match plugin.and_then(|p| p.default_environment_id) {
        Some(id) => get_environment(mctx, &id).ok()?.map(|e| e.name),
        None => None,
    };
    Some(Response::json(
        200,
        &json!({ "defaultEnvironment": environment }),
    ))
}

/// `tryHandle`, for `GET` and `PATCH`.
pub(crate) fn handle_default_environment(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Option<Response> {
    let name = crate::library_resource_files::decode_uri_component(segment)?;
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    if request.method.eq_ignore_ascii_case("GET") {
        let db = open_library(ctx.env).ok()?;
        return read_default_environment(&model(&db, ctx.env), ctx, &name);
    }

    let Some(body) = request_json(request) else {
        return Some(Response::json(400, &json!({ "error": "invalid_json" })));
    };
    let selector = match body.get("defaultEnvironment") {
        None => {
            return error(400, "invalid_body", "Provide defaultEnvironment to update");
        }
        Some(JsonValue::Null) => None,
        Some(JsonValue::String(s)) if !s.is_empty() => Some(s),
        Some(_) => {
            return error(
                400,
                "invalid_body",
                "defaultEnvironment must be a non-empty string or null",
            );
        }
    };
    if selector.is_some_and(|s| s.contains('\u{fffd}')) {
        return None;
    }

    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let Some(plugin) = plugin_model_rs::resolve_plugin_selector(&mctx, &name).ok()? else {
        let message = format!("Configured plugin not found: {name}");
        return error(400, "edit_failed", &message);
    };
    let environment_id = match selector {
        None => None,
        Some(selector) => match resolve_environment_selector(&mctx, selector).ok()? {
            EnvironmentLookup::Found { environment } => Some(environment.id),
            EnvironmentLookup::NotFound => {
                let message = format!("Environment not found: {selector}");
                return error(404, "environment_not_found", &message);
            }
            EnvironmentLookup::Ambiguous { matches } => {
                let ids: Vec<String> = matches.into_iter().map(|e| e.id).collect();
                let message = format!(
                    "Environment selector is ambiguous: {selector} ({})",
                    ids.join(", ")
                );
                return error(400, "ambiguous_environment", &message);
            }
        },
    };
    if plugin.frozen_at.as_deref().is_some_and(|f| !f.is_empty()) {
        let message = format!(
            "Plugin {}@{} is frozen and cannot be marked dirty",
            plugin.name, plugin.version
        );
        return error(400, "edit_failed", &message);
    }
    // Probe the answer before the first write, so a hold happens before anything is written.
    read_default_environment(&mctx, ctx, &name)?;
    plugin_model_rs::versioning::mark_plugin_dirty(&mctx, &plugin.id).ok()?;
    plugin_model_rs::set_plugin_default_environment(&mctx, &plugin.id, environment_id.as_deref())
        .ok()?;
    read_default_environment(&mctx, ctx, &name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Home;

    #[test]
    fn segments() {
        let segment = default_environment_segment;
        assert_eq!(
            segment("/v1/profiles/a%2Fb/default-environment"),
            Some("a%2Fb")
        );
        assert_eq!(segment("/v1/profiles//default-environment"), None);
        assert_eq!(segment("/v1/profiles/a/b/default-environment"), None);
        assert_eq!(segment("/v1/profiles/default-environment"), None);
    }

    #[test]
    fn holds_touch_nothing() {
        let home = Home::new("default-env");
        let set = r#"{"defaultEnvironment":"prod"}"#;
        for name in ["%zz", "%ff"] {
            let path = format!("/v1/profiles/{name}/default-environment");
            assert_eq!(home.call("GET", &path, ""), None, "{name}");
            assert_eq!(home.call("PATCH", &path, set), None, "{name}");
        }
        let path = "/v1/profiles/work/default-environment";
        assert_eq!(
            home.call("PATCH", path, r#"{"defaultEnvironment":"\ud800"}"#),
            None
        );
        assert!(!home.library().exists());

        home.sql(
            r#"INSERT INTO environments (id, name, description, created_at, updated_at)
               VALUES ('env-prod', 'prod', '', '2026-01-01', '2026-01-01');
               INSERT INTO plugins (id, name, version, tags, created_at, updated_at)
               VALUES ('p1', 'work', '1.0.0', '["profile"]', '2026-01-01', '2026-01-01');"#,
        );
        // The probe holds where the detail does: an active profile file nested too deep.
        let active = home.dot().join("active-profile.json");
        let deep = format!("{}1{}", "[".repeat(200), "]".repeat(200));
        std::fs::write(&active, deep).unwrap();
        assert_eq!(home.held("GET", path, ""), None);
        assert_eq!(home.held("PATCH", path, set), None);
        assert_eq!(
            home.held("PATCH", path, r#"{"defaultEnvironment":null}"#),
            None
        );
        // The other methods belong to the original's 404.
        assert_eq!(home.held("POST", path, set), None);
        std::fs::remove_file(&active).unwrap();
        assert_eq!(home.call("PATCH", path, set), Some(200));
    }
}
