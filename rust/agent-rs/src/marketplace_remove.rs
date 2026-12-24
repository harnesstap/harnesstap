//! `DELETE /v1/marketplaces/:name` (`src/agent/parity-handlers/marketplace-remove.ts`, with
//! `removeMarketplace` of `src/services/marketplace-registry.ts`). Like every settings write of
//! the original, it rewrites the file as plain JSON, comments dropped.
//!
//! Held (`None`): a settings file only `JSON.parse` reads (`dispatch` checks it) or that cannot
//! be written.

use emit_rs::js::trim;
use serde_json::json;

use crate::auth::require_agent_bearer_auth;
use crate::{Ctx, Request, Response};

/// `^/v1/marketplaces/([^/]+)$`: the still-encoded name.
pub(crate) fn name_segment(pathname: &str) -> Option<&str> {
    pathname
        .strip_prefix("/v1/marketplaces/")
        .filter(|name| !name.is_empty() && !name.contains('/'))
}

/// `tryHandle`.
pub(crate) fn handle_marketplace_remove(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let decoded = crate::library_resource_files::decode_uri_component(segment);
    let name = decoded.as_deref().map(trim).unwrap_or_default();
    if name.is_empty() {
        return Some(Response::json(
            400,
            &json!({ "error": "invalid_name", "message": "name is required" }),
        ));
    }
    let dir = db_rs::paths::harnesstap_dir(ctx.env);
    let mut settings = settings_rs::load_settings(&dir);
    let Some(entry) = settings.marketplaces.iter().find(|e| e.name == name) else {
        let message = format!("Marketplace not found: {name}");
        return Some(Response::json(
            404,
            &json!({ "error": "not_found", "message": message }),
        ));
    };
    let answer = json!({ "status": "removed", "entry": entry.to_value() });
    settings.marketplaces.retain(|e| e.name != name);
    settings_rs::save_settings(&dir, &settings).ok()?;
    Some(Response::json(200, &answer))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Home;

    #[test]
    fn segments() {
        assert_eq!(name_segment("/v1/marketplaces/a%2Fb"), Some("a%2Fb"));
        assert_eq!(name_segment("/v1/marketplaces/"), None);
        assert_eq!(name_segment("/v1/marketplaces"), None);
        assert_eq!(name_segment("/v1/marketplaces/a/plugins"), None);
    }

    #[test]
    fn holds_touch_nothing() {
        let home = Home::new("marketplace-remove");
        let config = home.dot().join("config.jsonc");
        let path = "/v1/marketplaces/a";
        std::fs::write(
            &config,
            r#"{"x":"\ud800","plugins":{"marketplaces":[{"name":"a","url":"/a"}]}}"#,
        )
        .unwrap();
        assert_eq!(home.held("DELETE", path, ""), Some(500));
        assert_eq!(home.held("delete", path, ""), Some(500));
        assert_eq!(home.held("PATCH", path, "{}"), Some(500));
        assert!(!home.library().exists());
    }
}
