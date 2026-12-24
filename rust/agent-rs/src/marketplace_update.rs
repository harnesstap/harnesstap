//! `PATCH /v1/marketplaces/:name` (`src/agent/parity-handlers/marketplace-update.ts`, with
//! `updateMarketplace` of `src/services/marketplace-registry.ts`). Like every settings write of
//! the original, it rewrites the file as plain JSON, comments dropped.
//!
//! A new name, URL or list of tracked branches is followed by a catalog refresh; its failure is part
//! of the answer and undoes nothing.
//!
//! A new name with a `.` or `..` path segment is refused: the name is also a cache folder's.

use emit_rs::js::trim;
use js_json_rs::JsonValue;
use serde_json::{Value, json};
use settings_rs::PluginMarketplaceEntry;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::marketplaces::{VALID_PLATFORMS, bad_request, has_dot_segment, normalize_source};
use crate::{Ctx, Request, Response, marketplace_catalog};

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
pub(crate) fn handle_marketplace_update(request: &Request, segment: &str, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    let decoded = crate::library_resource_files::decode_uri_component(segment);
    let current_name = decoded.as_deref().map(trim).unwrap_or_default();
    if current_name.is_empty() {
        return bad_request("invalid_name", "name is required");
    }
    let input = match parse_body(request) {
        Ok(input) => input,
        Err(refused) => return refused,
    };

    // `updateMarketplace`.
    let failed = |message: &str| bad_request("marketplace_update_failed", message);
    let conflict = |error: &str, message: String| {
        Response::json(409, &json!({ "error": error, "message": message }))
    };
    let dir = db_rs::paths::harnesstap_dir(ctx.env);
    let mut settings = settings_rs::load_settings(&dir);
    let existing = &settings.marketplaces;
    let Some(index) = existing.iter().position(|e| e.name == current_name) else {
        let message = format!("Marketplace not found: {current_name}");
        return Response::json(404, &json!({ "error": "not_found", "message": message }));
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
        Some(url) => normalize_source(url, ctx),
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
            return bad_request(
                "invalid_name",
                "name must not contain a . or .. path segment",
            );
        }
    }
    let url_changed = url != current.url;
    if url_changed {
        for other in existing.iter().filter(|e| e.name != current.name) {
            if normalize_source(&other.url, ctx) == url {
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
    settings.marketplaces[index] = entry.clone();
    if let Err(message) = settings_rs::save_settings(&dir, &settings) {
        return failed(&message);
    }
    if refreshes {
        let catalogs = &ctx.state.catalogs;
        if renamed {
            marketplace_catalog::relocate(catalogs, &dir, &current.name, &entry.name);
        }
        let refresh = marketplace_catalog::refresh(catalogs, ctx.env, &entry.name, true);
        answer.insert("refresh".into(), refresh.to_value());
    }
    Response::json(200, &Value::Object(answer))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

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

    /// The cache follows the new name, and a refresh that fails is told without undoing the change.
    #[test]
    fn changes_are_followed_by_a_refresh() {
        let home = home("marketplace-update-refresh");
        let cache = home.dot().join("cache/marketplaces");
        for name in ["a", "b"] {
            std::fs::create_dir_all(cache.join(name)).unwrap();
            std::fs::write(cache.join(name).join("from"), name).unwrap();
        }
        let state = Default::default();
        let patch = |name: &str, body: serde_json::Value| {
            home.send(&state, "PATCH", &format!("/v1/marketplaces/{name}"), &body)
        };
        let (status, body) = patch("a", json!({"name": "b"}));
        assert_eq!((status, &body["renamedFrom"]), (200, &json!("a")));
        assert_eq!(body["refresh"]["ok"], json!(false));
        assert!(!cache.join("a").exists());
        assert_eq!(std::fs::read_to_string(cache.join("b/from")).unwrap(), "a");

        let manifest = r#"{"name":"m","plugins":[{"name":"p","source":"./p"}]}"#;
        crate::git::tests::repository(
            &home.path().join("m"),
            &[("marketplace.json", manifest), ("p/f", "x")],
        );
        let (status, body) = patch("b", json!({"url": "~/m", "trackedBranches": []}));
        assert_eq!(status, 200);
        assert_eq!(body["refresh"]["ok"], json!(true), "{body}");
        assert!(cache.join("b/p/f").exists());
        let (_, body) = patch("b", json!({"trackedBranches": ["gone"]}));
        assert_eq!(body["trackedBranchesChanged"], json!(true));
        let (_, body) = patch("b", json!({"platforms": ["claude-code"]}));
        assert!(body.get("refresh").is_none());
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
