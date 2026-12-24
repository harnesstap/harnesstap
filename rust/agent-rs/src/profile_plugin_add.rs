//! `POST /v1/profiles/:name/plugins` (`handleProfilePluginAdd` in
//! `src/agent/profile-plugin-handlers.ts`, `addPluginFromMarketplace` in
//! `src/services/plugin-marketplace-add.ts`): attaches a marketplace plugin pin to a plugin,
//! records it in the plugin's Claude config and copies the marketplace entry there. Only library
//! rows change.
//!
//! A plugin that is the active profile gets the pin attached, not installed: `install` says so.
//! The rows are written in one transaction.

use js_json_rs::JsonValue;
use serde_json::{Value, json};

use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::profile_detail::unsaved_change;
use crate::profile_discard::{decode_name, plain};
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

pub(crate) fn handle_profile_plugin_add(request: &Request, segment: &str, ctx: &Ctx) -> Response {
    answer(request, segment, ctx).unwrap_or_else(unsaved_change)
}

/// `None` where the library or a file cannot be read or written, with nothing changed.
fn answer(request: &Request, segment: &str, ctx: &Ctx) -> Option<Response> {
    let plugin_name = match decode_name(request, segment, ctx) {
        Ok(name) => name,
        Err(response) => return Some(response),
    };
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
    let active = crate::library_resource_detail::active_profile_name(ctx.env)?.as_deref()
        == Some(plugin.name.as_str());

    let tx = db.conn.unchecked_transaction().ok()?;
    if !existing_pin {
        let pinned = plugin_model_rs::composition::attach_plugin_pin_to_plugin(
            &mctx,
            &plugin.id,
            &reference,
            &version_constraint,
            false,
            None,
        );
        if let Err(message) = pinned {
            return Some(failed(plain(message)));
        }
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
    tx.commit().ok()?;
    let mut answer = json!({
        "status": if existing_pin { "already_attached" } else { "attached" },
        "ref": reference,
        "pluginName": plugin.name,
        "marketplaceCopied": marketplace_copied,
    });
    if active {
        let listed = |id: &str| platforms.iter().any(|p| p == id);
        let project = matches!(body.get("projectPath"), Some(JsonValue::String(_)));
        answer["install"] = json!({
            "ref": reference,
            "platformId": if listed("cursor") && !listed("claude-code") { "cursor" } else { "claude-code" },
            "scope": if project { "project" } else { "user" },
            "status": "unsupported",
            "message": "Attached, not installed yet. Apply the profile to install it.",
        });
    }
    Some(Response::json(200, &answer))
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

    #[test]
    fn the_active_profile_gets_the_pin_attached() {
        let home = crate::test_support::Home::new("profile-plugin-add");
        home.sql(
            r#"INSERT INTO plugins (id, name, version, tags, created_at, updated_at)
               VALUES ('p1', 'work', '1.0.0', '["profile"]', '2026-01-01', '2026-01-01');"#,
        );
        let active = home.dot().join("active-profile.json");
        std::fs::write(active, r#"{"name":"work"}"#).unwrap();
        let path = "/v1/profiles/work/plugins";
        let body = r#"{"ref":"tool@cursor-public"}"#;
        assert_eq!(
            home.held("POST", "/v1/profiles/%zz/plugins", body),
            Some(400)
        );
        home.sql(
            "CREATE TRIGGER refuse BEFORE UPDATE OF claude_config ON plugins
             BEGIN SELECT RAISE(ABORT, 'refused'); END;",
        );
        assert_eq!(home.call("POST", path, body), Some(500));
        home.sql("DROP TRIGGER refuse;");
        let (status, answer) = home.json("POST", path, body);
        assert_eq!(
            (status, &answer["status"]),
            (200, &json!("attached")),
            "{answer}"
        );
        assert_eq!(answer["install"]["status"], "unsupported");
        let (_, answer) = home.json("POST", path, body);
        assert_eq!(answer["status"], "already_attached");
    }
}
