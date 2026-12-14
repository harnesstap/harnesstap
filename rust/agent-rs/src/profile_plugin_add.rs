//! `POST /v1/profiles/:name/plugins` (`handleProfilePluginAdd` in
//! `src/agent/profile-plugin-handlers.ts`, `addPluginFromMarketplace` in
//! `src/services/plugin-marketplace-add.ts`): attaches a marketplace plugin pin to a plugin,
//! records it in the plugin's Claude config and copies the marketplace entry there. Only library
//! rows change.
//!
//! Held (`None`, the original answers): a name `decodeURIComponent` rejects, a plugin that is the
//! active profile (the original then bootstraps the marketplaces and installs the pin, which needs
//! the network), a library that cannot be read or written. Every hold comes before the first
//! write.

use js_json_rs::JsonValue;
use serde_json::{Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::{Ctx, Request, Response};

/// `CURSOR_PUBLIC_MARKETPLACE`, `CURSOR_PUBLIC_GIT_URL` and `CURSOR_PUBLIC_PLATFORMS`.
const CURSOR_PUBLIC: (&str, &str, [&str; 2]) = (
    "cursor-public",
    "https://github.com/cursor/plugins.git",
    ["cursor", "claude-code"],
);

/// `^/v1/profiles/([^/]+)/plugins$`: the still-encoded name.
pub(crate) fn plugins_segment(pathname: &str) -> Option<&str> {
    pathname
        .strip_prefix("/v1/profiles/")?
        .strip_suffix("/plugins")
        .filter(|s| !s.is_empty() && !s.contains('/'))
}

fn bad_request(error: &str, message: &str) -> Response {
    Response::json(400, &json!({"error": error, "message": message}))
}

/// `{ error: "plugin_pin_failed", message }`: what `addPluginFromMarketplace` throws.
fn failed(message: String) -> Response {
    bad_request("plugin_pin_failed", &message)
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &s[prefix.len()..])
}

/// `owner/repo` of `/^(?:https?:\/\/)?(?:www\.)?github\.com\/([^/]+\/[^/]+?)(?:\.git)?(?:\/.*)?$/i`.
fn github_repo(url: &str) -> Option<String> {
    let rest = strip_prefix_ci(url, "https://")
        .or_else(|| strip_prefix_ci(url, "http://"))
        .unwrap_or(url);
    let rest = strip_prefix_ci(rest, "www.").unwrap_or(rest);
    let (owner, rest) = strip_prefix_ci(rest, "github.com/")?.split_once('/')?;
    let (segment, tail) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    // `.` stops at a line terminator, and `$` is the end of the text.
    if owner.is_empty() || segment.is_empty() || tail.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
    {
        return None;
    }
    let repo = segment
        .len()
        .checked_sub(4)
        .filter(|&at| {
            at > 0
                && segment
                    .get(at..)
                    .is_some_and(|s| s.eq_ignore_ascii_case(".git"))
        })
        .map_or(segment, |at| &segment[..at]);
    Some(format!("{owner}/{repo}"))
}

/// `claudeSourceFromMarketplaceUrl`.
fn claude_source_from_marketplace_url(url: &str) -> Value {
    let trimmed = emit_rs::js::trim(url);
    match github_repo(trimmed) {
        Some(repo) => json!({"source": "github", "repo": repo}),
        None => json!({"source": "url", "url": trimmed}),
    }
}

pub(crate) fn handle_profile_plugin_add(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Option<Response> {
    // The route decodes the name before the handler checks the token.
    let plugin_name = crate::library_resource_files::decode_uri_component(segment)?;
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let Some(body) = request_json(request) else {
        return Some(bad_request("invalid_json", "Request body must be JSON"));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return Some(bad_request(
            "invalid_body",
            "Request body must be an object",
        ));
    }
    let reference = match body.get("ref") {
        Some(JsonValue::String(s)) if !emit_rs::js::trim(s).is_empty() => {
            emit_rs::js::trim(s).to_owned()
        }
        _ => return Some(bad_request("invalid_ref", "ref is required")),
    };
    let version_constraint = match body.get("versionConstraint") {
        Some(JsonValue::String(s)) => s.clone(),
        _ => "latest".to_owned(),
    };

    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let Some(plugin) = plugin_model_rs::resolve_plugin_selector(&mctx, &plugin_name).ok()? else {
        return Some(failed(format!("Plugin not found: {plugin_name}")));
    };
    let marketplace_name = plugin_model_rs::composition::parse_plugin_ref(&reference).namespace;
    if marketplace_name.is_empty() {
        return Some(failed(format!(
            "Plugin ref must include a marketplace namespace: {reference}"
        )));
    }
    // `findKnownMarketplace`: a registered marketplace, else the built-in cursor-public one.
    let harnesstap_dir = db_rs::paths::harnesstap_dir(ctx.env);
    let (url, platforms) = match settings_rs::load_settings(&harnesstap_dir)
        .marketplaces
        .into_iter()
        .find(|e| e.name == marketplace_name)
    {
        Some(entry) => (entry.url, entry.platforms),
        None if marketplace_name == CURSOR_PUBLIC.0 => (
            CURSOR_PUBLIC.1.to_owned(),
            CURSOR_PUBLIC.2.map(str::to_owned).to_vec(),
        ),
        None => {
            return Some(failed(format!(
                "Marketplace not found in registry: {marketplace_name}"
            )));
        }
    };

    let existing_pin = plugin_model_rs::composition::list_attached_plugin_pins(&mctx, &plugin.id)
        .ok()?
        .iter()
        .any(|pin| pin.reference == reference);
    // `markPluginDirty` refuses a frozen plugin before anything is written.
    if !existing_pin && plugin.frozen_at.as_deref().is_some_and(|f| !f.is_empty()) {
        return Some(failed(format!(
            "Plugin {}@{} is frozen and cannot be marked dirty",
            plugin.name, plugin.version
        )));
    }
    // The active profile also gets its marketplaces bootstrapped and the pin installed.
    if crate::library_resource_detail::active_profile_name(ctx.env)?.as_deref()
        == Some(plugin.name.as_str())
    {
        return None;
    }

    if !existing_pin {
        plugin_model_rs::composition::attach_plugin_pin_to_plugin(
            &mctx,
            &plugin.id,
            &reference,
            &version_constraint,
            false,
            None,
        )
        .ok()?;
        let attached = plugin_model_rs::get_plugin_by_id(&mctx, &plugin.id).ok()??;
        plugin_model_rs::sync_claude_marketplace_plugins_after_add(
            &mctx,
            &attached,
            &reference,
            &version_constraint,
        )
        .ok()?;
    }
    let marketplace_copied = platforms.iter().any(|p| p == "claude-code") && {
        let refreshed = plugin_model_rs::get_plugin_by_id(&mctx, &plugin.id).ok()??;
        plugin_model_rs::ensure_plugin_claude_marketplace(
            &mctx,
            &refreshed,
            &marketplace_name,
            &json!({"source": claude_source_from_marketplace_url(&url)}),
        )
        .ok()?
    };
    Some(Response::json(
        200,
        &json!({
            "status": if existing_pin { "already_attached" } else { "attached" },
            "ref": reference,
            "pluginName": plugin.name,
            "marketplaceCopied": marketplace_copied,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugins_segments() {
        assert_eq!(plugins_segment("/v1/profiles/work/plugins"), Some("work"));
        assert_eq!(plugins_segment("/v1/profiles/a%2Fb/plugins"), Some("a%2Fb"));
        assert_eq!(plugins_segment("/v1/profiles//plugins"), None);
        assert_eq!(plugins_segment("/v1/profiles/a/b/plugins"), None);
        assert_eq!(plugins_segment("/v1/profiles/work"), None);
    }

    #[test]
    fn github_sources() {
        let repo = |url| github_repo(url);
        assert_eq!(repo("https://github.com/o/r.git").as_deref(), Some("o/r"));
        assert_eq!(repo("github.com/o/r").as_deref(), Some("o/r"));
        assert_eq!(
            repo("HTTP://www.GitHub.com/O/R.GIT/tree/main").as_deref(),
            Some("O/R")
        );
        assert_eq!(
            repo("https://github.com/o/r.git.git").as_deref(),
            Some("o/r.git")
        );
        assert_eq!(repo("https://github.com/o/.git").as_deref(), Some("o/.git"));
        assert_eq!(repo("https://github.com/o/r/\nx"), None);
        assert_eq!(repo("https://github.com/o"), None);
        assert_eq!(repo("https://github.com//r"), None);
        assert_eq!(repo("https://gitlab.com/o/r"), None);
        assert_eq!(repo("ssh://github.com/o/r"), None);
    }
}
