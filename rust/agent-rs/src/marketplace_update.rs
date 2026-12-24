//! `PATCH /v1/marketplaces/:name` (`src/agent/parity-handlers/marketplace-update.ts`, with
//! `updateMarketplace` of `src/services/marketplace-registry.ts`). Like every settings write of
//! the original, it rewrites the file as plain JSON, comments dropped.
//!
//! Held (`None`), before anything is written: a new name, URL or list of tracked branches,
//! which the original follows with a catalog refresh (git over the network), except on a
//! Goose-only marketplace, which has no catalog; a rename whose old cache folder has to move; a
//! URL the original resolves against its own working folder; text holding U+FFFD; and a
//! settings file only `JSON.parse` reads (`dispatch` checks it) or that cannot be written.
//!
//! A new name with a `.` or `..` path segment is refused: the name is also a cache folder's.

use std::path::Path;

use emit_rs::js::trim;
use js_json_rs::JsonValue;
use serde_json::{Value, json};
use settings_rs::PluginMarketplaceEntry;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::marketplaces::{VALID_PLATFORMS, bad_request, has_dot_segment, normalize_source};
use crate::{Ctx, Request, Response};

/// The strings of an array, `None` when `value` is no array of strings.
fn strings(value: &JsonValue) -> Option<Vec<String>> {
    let JsonValue::Array(items) = value else {
        return None;
    };
    items
        .iter()
        .map(|item| match item {
            JsonValue::String(s) => Some(s.clone()),
            _ => None,
        })
        .collect()
}

/// `parseTrackedBranches` of strings.
fn tracked(branches: &[String]) -> Vec<String> {
    settings_rs::parse_tracked_branches(Some(&json!(branches)))
}

/// `parseOptionalPlatforms`.
fn optional_platforms(value: Option<&JsonValue>) -> Result<Option<Vec<String>>, Response> {
    let Some(value) = value else {
        return Ok(None);
    };
    if !matches!(value, JsonValue::Array(items) if !items.is_empty()) {
        return Err(bad_request(
            "invalid_platform",
            "At least one platform is required",
        ));
    }
    match strings(value) {
        Some(platforms)
            if platforms
                .iter()
                .all(|p| VALID_PLATFORMS.contains(&p.as_str())) =>
        {
            Ok(Some(platforms))
        }
        _ => Err(bad_request(
            "invalid_platform",
            "Each platform must be claude-code, cursor, goose, or copilot-cli",
        )),
    }
}

/// An optional string of the body.
fn optional_string(
    body: &JsonValue,
    key: &str,
    error: &str,
    message: &str,
) -> Result<Option<String>, Response> {
    match body.get(key) {
        None => Ok(None),
        Some(JsonValue::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(bad_request(error, message)),
    }
}

struct Update {
    name: Option<String>,
    url: Option<String>,
    platforms: Option<Vec<String>>,
    tracked_branches: Option<Vec<String>>,
}

/// The checks of `tryHandle` on the body, in its order.
fn parse_body(request: &Request) -> Result<Update, Response> {
    let Some(body) = request_json(request) else {
        return Err(bad_request("invalid_json", "Request body must be JSON"));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return Err(bad_request(
            "invalid_body",
            "Request body must be an object",
        ));
    }
    let name = optional_string(&body, "name", "invalid_name", "name must be a string")?;
    let url = optional_string(&body, "url", "invalid_url", "url must be a string")?;
    let platforms = optional_platforms(body.get("platforms"))?;
    let tracked_branches = match body.get("trackedBranches") {
        None => None,
        Some(value) => Some(strings(value).ok_or_else(|| {
            bad_request(
                "invalid_tracked_branches",
                "trackedBranches must be an array of branch names",
            )
        })?),
    };
    Ok(Update {
        name,
        url,
        platforms,
        tracked_branches,
    })
}

/// `tryHandle`.
pub(crate) fn handle_marketplace_update(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let decoded = crate::library_resource_files::decode_uri_component(segment);
    let current_name = decoded.as_deref().map(trim).unwrap_or_default();
    if current_name.is_empty() {
        return Some(bad_request("invalid_name", "name is required"));
    }
    let input = match parse_body(request) {
        Ok(input) => input,
        Err(refused) => return Some(refused),
    };
    if input
        .name
        .iter()
        .chain(&input.url)
        .chain(input.tracked_branches.iter().flatten())
        .any(|s| s.contains('\u{fffd}'))
    {
        return None;
    }

    // `updateMarketplace`.
    let failed = |message: &str| Some(bad_request("marketplace_update_failed", message));
    let conflict = |error: &str, message: String| {
        Some(Response::json(
            409,
            &json!({ "error": error, "message": message }),
        ))
    };
    let dir = db_rs::paths::harnesstap_dir(ctx.env);
    let mut settings = settings_rs::load_settings(&dir);
    let existing = &settings.marketplaces;
    let Some(index) = existing.iter().position(|e| e.name == current_name) else {
        let message = format!("Marketplace not found: {current_name}");
        return Some(Response::json(
            404,
            &json!({ "error": "not_found", "message": message }),
        ));
    };
    let current = existing[index].clone();
    let name = match &input.name {
        Some(name) => trim(name).to_owned(),
        None => current.name.clone(),
    };
    if name.is_empty() {
        return failed("Marketplace name is required");
    }
    let url = match &input.url {
        Some(url) => normalize_source(url, ctx)?,
        None => current.url.clone(),
    };
    if url.is_empty() {
        return failed("Marketplace URL is required");
    }
    let platforms = input.platforms.unwrap_or_else(|| current.platforms.clone());
    if platforms.is_empty() {
        return failed("At least one --platform is required");
    }
    let before = tracked(current.tracked_branches.as_deref().unwrap_or_default());
    let branches = input
        .tracked_branches
        .as_deref()
        .map_or_else(|| before.clone(), tracked);

    let renamed = name != current.name;
    if renamed {
        if let Some(other) = existing.iter().find(|e| e.name == name) {
            return conflict(
                "name_conflict",
                format!(
                    "Marketplace name conflict: \"{name}\" already points at {}. Pass a different --name or remove it first.",
                    other.url
                ),
            );
        }
        if has_dot_segment(&name) {
            return Some(bad_request(
                "invalid_name",
                "name must not contain a . or .. path segment",
            ));
        }
    }
    let url_changed = url != current.url;
    if url_changed {
        for other in existing.iter().filter(|e| e.name != current.name) {
            if normalize_source(&other.url, ctx)? == url {
                let message = format!(
                    "Marketplace URL conflict: \"{}\" already points at {}. Pass a different --url or remove it first.",
                    other.name, other.url
                );
                // The route looks for "name conflict" in the message first, whatever wrote it.
                let error = if message.to_lowercase().contains("name conflict") {
                    "name_conflict"
                } else {
                    "url_conflict"
                };
                return conflict(error, message);
            }
        }
    }
    let branches_changed = before != branches;

    let refreshes = renamed || url_changed || branches_changed;
    if refreshes && platforms != ["goose"] {
        return None;
    }
    // `relocateMarketplaceCache`.
    let cache = db_rs::paths::posix_join(&[&dir, "cache", "marketplaces", &current.name]);
    if renamed && Path::new(&cache).exists() {
        return None;
    }

    let entry = PluginMarketplaceEntry {
        name,
        url,
        platforms,
        tracked_branches: (!branches.is_empty()).then_some(branches),
    };
    let mut answer = serde_json::Map::new();
    answer.insert("status".into(), json!("updated"));
    answer.insert("entry".into(), entry.to_value());
    if renamed {
        answer.insert("renamedFrom".into(), json!(current.name));
    }
    answer.insert("urlChanged".into(), json!(url_changed));
    answer.insert("trackedBranchesChanged".into(), json!(branches_changed));
    if refreshes {
        answer.insert(
            "refresh".into(),
            json!({
                "ok": false,
                "message": "Marketplace catalog refresh is not supported for Goose-only marketplaces.",
            }),
        );
    }
    settings.marketplaces[index] = entry;
    settings_rs::save_settings(&dir, &settings).ok()?;
    Some(Response::json(200, &Value::Object(answer)))
}

#[cfg(test)]
mod tests {
    use crate::test_support::Home;

    fn home(name: &str) -> Home {
        let home = Home::new(name);
        std::fs::write(
            home.dot().join("config.jsonc"),
            r#"{"plugins":{"marketplaces":[
                {"name":"a","url":"https://github.com/o/a","platforms":["cursor"],"trackedBranches":["dev"]},
                {"name":"rel","url":"./rel","platforms":["cursor"]},
                {"name":"g","url":"https://github.com/o/g","platforms":["goose"]}]}}"#,
        )
        .unwrap();
        home
    }

    #[test]
    fn changes_that_refresh_the_catalog_hold_before_the_write() {
        let home = home("marketplace-update-holds");
        for body in [
            r#"{"name":"b"}"#,
            r#"{"trackedBranches":[]}"#,
            r#"{"trackedBranches":["dev","main"]}"#,
            r#"{"url":"file:///m"}"#,
            r#"{"url":"./m"}"#,
            // Compared with `rel`'s URL, which depends on the working folder.
            r#"{"url":"https://github.com/o/new"}"#,
            r#"{"name":"\ud800"}"#,
        ] {
            assert_eq!(
                home.held("PATCH", "/v1/marketplaces/a", body),
                None,
                "{body}"
            );
        }
        // The old cache folder has to move.
        std::fs::create_dir_all(home.dot().join("cache/marketplaces/g")).unwrap();
        assert_eq!(
            home.held("PATCH", "/v1/marketplaces/g", r#"{"name":"g2"}"#),
            None
        );
    }

    #[test]
    fn names_with_dot_segments_are_refused() {
        let home = home("marketplace-update-names");
        for name in ["..", ".", "../x", "a/../../x", "x/."] {
            let body = format!(r#"{{"name":"{name}"}}"#);
            for of in ["a", "g"] {
                assert_eq!(
                    home.held("PATCH", &format!("/v1/marketplaces/{of}"), &body),
                    Some(400),
                    "{name}"
                );
            }
        }
        assert_eq!(
            home.call("PATCH", "/v1/marketplaces/g", r#"{"name":"g.2..x"}"#),
            Some(200)
        );
    }
}
