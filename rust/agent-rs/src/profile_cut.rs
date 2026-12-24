//! `POST /v1/profiles/:name/cut` (`handleProfileCut` in `src/agent/profile-cut-handlers.ts`,
//! `cutPluginVersion` in `src/services/plugin-versioning.ts`): freezes the profile's working
//! state as its current version and moves the head to the body's `version`.
//!
//! Held (`None`, the original answers): a name `decodeURIComponent` rejects, a library that
//! cannot be read or written, and a cut that fails other than by a `PluginVersionError`.

use js_json_rs::JsonValue;
use serde_json::json;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::profile_detail::{profile_detail, resolve_profile};
use crate::{Ctx, Request, Response};

/// The `:name` segment of `/v1/profiles/:name/cut`.
pub(crate) fn cut_segment(pathname: &str) -> Option<&str> {
    pathname
        .strip_prefix("/v1/profiles/")?
        .strip_suffix("/cut")
        .filter(|s| !s.is_empty() && !s.contains('/'))
}

fn bad_request(error: &str, message: Option<&str>) -> Response {
    match message {
        Some(message) => Response::json(400, &json!({"error": error, "message": message})),
        None => Response::json(400, &json!({"error": error})),
    }
}

/// The `PluginVersionError` code of a refused cut: `cut_plugin_version` keeps only the message.
pub(crate) fn version_error_code(
    message: &str,
    plugin: &plugin_model_rs::Plugin,
    version: &str,
) -> Option<&'static str> {
    let (name, current) = (&plugin.name, &plugin.version);
    [
        (
            "frozen_plugin",
            format!("Plugin {name}@{current} is frozen and cannot be cut"),
        ),
        (
            "invalid_version",
            format!("Invalid semver version: {version}"),
        ),
        (
            "same_version",
            format!("New version must differ from current version {current}"),
        ),
        (
            "version_exists",
            format!("Plugin {name}@{version} already exists"),
        ),
    ]
    .into_iter()
    .find(|(_, expected)| expected == message)
    .map(|(code, _)| code)
}

pub(crate) fn handle_profile_cut(request: &Request, segment: &str, ctx: &Ctx) -> Option<Response> {
    // The route decodes the name before the handler checks the token.
    let selector = crate::library_resource_files::decode_uri_component(segment)?;
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let Some(body) = request_json(request) else {
        return Some(bad_request("invalid_json", None));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return Some(bad_request("invalid_body", None));
    }
    let version = match body.get("version") {
        Some(JsonValue::String(s)) if !emit_rs::js::trim(s).is_empty() => {
            emit_rs::js::trim(s).to_owned()
        }
        _ => return Some(bad_request("invalid_body", Some("version is required"))),
    };
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let profile = match resolve_profile(&mctx, &selector)? {
        Ok(profile) => profile,
        Err(response) => return Some(response),
    };
    // `getProfileDetail` builds the whole detail before the cut; hold if it would fail.
    profile_detail(&mctx, ctx, &profile)?;
    match plugin_model_rs::versioning::cut_plugin_version(&mctx, &profile.id, &version) {
        Ok(cut) => Some(Response::json(
            200,
            &json!({"profile": {"name": cut.name, "version": cut.version, "dirty": cut.dirty}}),
        )),
        Err(message) => {
            let code = version_error_code(&message, &profile, &version)?;
            Some(bad_request(code, Some(&message)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_segments() {
        assert_eq!(cut_segment("/v1/profiles/work/cut"), Some("work"));
        assert_eq!(cut_segment("/v1/profiles/a%2Fb/cut"), Some("a%2Fb"));
        assert_eq!(cut_segment("/v1/profiles//cut"), None);
        assert_eq!(cut_segment("/v1/profiles/a/b/cut"), None);
        assert_eq!(cut_segment("/v1/profiles/work"), None);
    }
}
