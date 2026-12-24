//! The cloud routes with no usable account stored: `GET /v1/cloud/auth/orgs` and
//! `POST /v1/cloud/auth/orgs/switch` (`cloud-orgs.ts`), `POST /v1/profiles/:name/publish` and
//! `publish/plan` (`publish.ts`), `GET /v1/catalogs/plugins`, `GET /v1/catalogs/plugins/preview`
//! and `POST /v1/catalogs/plugins/pull` (`catalog-scope.ts`), all under
//! `src/agent/parity-handlers/`.
//!
//! Answered: the token, the preview and pull input checks, the 401 where
//! `ensureCloudAccountAccess` finds no account without the network, and a catalog search that
//! names no source.
//!
//! Held (`None`, nothing written): an account with either token, what `cloud_auth` holds of
//! `cloud-accounts.json`, a search that names a source, and a profile name that
//! `decodeURIComponent` refuses.

use emit_rs::js::trim;
use js_json_rs::JsonValue;
use serde_json::json;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::library_resource_files::decode_uri_component;
use crate::{Ctx, Request, Response, Target};

/// `:name` in `/v1/profiles/:name/publish` and `/v1/profiles/:name/publish/plan`.
fn publish_segment(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("/v1/profiles/")?;
    let name = rest
        .strip_suffix("/publish")
        .or_else(|| rest.strip_suffix("/publish/plan"))?;
    (!name.is_empty() && !name.contains('/')).then_some(name)
}

/// Whether [`handle_signed_out`] ports this route. The original compares `request.method` as it is.
pub(crate) fn owns(method: &str, path: &str) -> bool {
    match method {
        "GET" => matches!(
            path,
            "/v1/cloud/auth/orgs" | "/v1/catalogs/plugins" | "/v1/catalogs/plugins/preview"
        ),
        "POST" => {
            matches!(
                path,
                "/v1/cloud/auth/orgs/switch" | "/v1/catalogs/plugins/pull"
            ) || publish_segment(path).is_some()
        }
        _ => false,
    }
}

/// `isInvalidPreviewPath`.
fn is_invalid_preview_path(path: &str) -> bool {
    path.contains('\0') || path.starts_with('/') || path.split(['/', '\\']).any(|p| p == "..")
}

fn invalid_selector() -> Response {
    Response::json(
        400,
        &json!({
            "error": "invalid_selector",
            "message": "selector must be a non-empty string",
        }),
    )
}

/// `handlePluginPreview`'s refusal, if any.
fn invalid_preview(target: &Target) -> Option<Response> {
    let param = |name| trim(&target.param(name).unwrap_or_default()).to_owned();
    if param("selector").is_empty() {
        return Some(invalid_selector());
    }
    is_invalid_preview_path(&param("path"))
        .then(|| Response::json(400, &json!({ "error": "invalid_path" })))
}

/// `parsePullInput`'s refusal, if any.
fn invalid_pull(request: &Request) -> Option<Response> {
    let Some(body) = request_json(request) else {
        return Some(Response::json(400, &json!({ "error": "invalid_json" })));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return Some(Response::json(400, &json!({ "error": "invalid_body" })));
    }
    let filled = |v: &JsonValue| matches!(v, JsonValue::String(s) if !trim(s).is_empty());
    if !body.get("selector").is_some_and(filled) {
        return Some(invalid_selector());
    }
    (!body.get("as").is_none_or(filled)).then(|| {
        Response::json(
            400,
            &json!({ "error": "invalid_as", "message": "as must be a non-empty string" }),
        )
    })
}

/// The routes [`owns`] names.
pub(crate) fn handle_signed_out(request: &Request, target: &Target, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let path = target.pathname.as_str();
    let refused = match path {
        "/v1/catalogs/plugins" => {
            let named = |name| target.params(name).iter().any(|v| !trim(v).is_empty());
            return (!named("org") && !named("registered"))
                .then(|| Response::json(200, &json!({ "plugins": [], "errors": [] })));
        }
        "/v1/catalogs/plugins/preview" => invalid_preview(target),
        "/v1/catalogs/plugins/pull" => invalid_pull(request),
        _ => None,
    };
    if refused.is_some() {
        return refused;
    }
    if let Some(name) = publish_segment(path) {
        decode_uri_component(name)?;
    }
    if !crate::cloud_auth::signed_out(ctx) {
        return None;
    }
    let body = if path.starts_with("/v1/cloud/auth/orgs") {
        json!({ "error": "not_authenticated", "message": "Not authenticated to cloud." })
    } else if path.starts_with("/v1/catalogs/") {
        json!({ "error": "auth_required" })
    } else {
        json!({
            "error": "auth_required",
            "message": "Sign in to a HarnessTap cloud account to publish",
        })
    };
    Some(Response::json(401, &body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Home;

    #[test]
    fn routes() {
        for (method, path, owned) in [
            ("GET", "/v1/cloud/auth/orgs", true),
            ("POST", "/v1/cloud/auth/orgs", false),
            ("POST", "/v1/profiles/a/publish", true),
            ("POST", "/v1/profiles/a/publish/plan", true),
            ("POST", "/v1/profiles/publish/plan", false),
            ("POST", "/v1/profiles/a/b/publish", false),
            ("POST", "/v1/profiles//publish", false),
            ("get", "/v1/catalogs/plugins", false),
        ] {
            assert_eq!(owns(method, path), owned, "{method} {path}");
        }
    }

    #[test]
    fn holds_touch_nothing() {
        let home = Home::new("cloud-signed-out");
        let accounts = home.dot().join("cloud-accounts.json");
        let routes = [
            ("GET", "/v1/cloud/auth/orgs", ""),
            ("POST", "/v1/cloud/auth/orgs/switch", r#"{"slug":"a"}"#),
            ("POST", "/v1/profiles/work/publish", ""),
            ("POST", "/v1/profiles/work/publish/plan", ""),
            ("GET", "/v1/catalogs/plugins/preview?selector=o/c/p", ""),
            (
                "POST",
                "/v1/catalogs/plugins/pull",
                r#"{"selector":"o/c/p"}"#,
            ),
        ];
        for (text, status) in [
            (
                r#"{"default_account":"a","accounts":{"a":{"accessToken":"x"}}}"#,
                None,
            ),
            (
                r#"{"default_account":"a","accounts":{"a":{"refreshToken":"x"}}}"#,
                None,
            ),
            (r#"{"default_account":5,"accounts":{}}"#, None),
            (
                r#"{"default_account":"a","accounts":{"a":{"orgSlug":"o"}}}"#,
                Some(401),
            ),
            (r#"{"accounts":{"a":{"accessToken":"x"}}}"#, Some(401)),
        ] {
            std::fs::write(&accounts, text).unwrap();
            for (method, target, body) in routes {
                assert_eq!(
                    home.held(method, target, body),
                    status,
                    "{method} {target} {text}"
                );
            }
        }
        for target in ["org=o", "registered=o/c", "org=&org=o"] {
            let target = format!("/v1/catalogs/plugins?{target}");
            assert_eq!(home.held("GET", &target, ""), None, "{target}");
        }
        assert_eq!(home.held("POST", "/v1/profiles/%ff/publish", ""), None);
    }
}
