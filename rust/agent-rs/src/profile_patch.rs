//! `PATCH /v1/profiles/:name` (`handleProfilePatch` in `src/agent/profile-edit-handlers.ts`,
//! `updateProfileMetadata` in `src/services/profile-edit.ts`): sets a profile's description
//! and tags (trimmed, deduplicated, `profile` kept), marks it dirty, and answers its detail.
//!
//! Held (`None`, the original answers): a name `decodeURIComponent` rejects, and a library that
//! cannot be read or written.

use js_json_rs::JsonValue;
use serde_json::json;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::profile_detail::{profile_detail, resolve_profile};
use crate::{Ctx, Request, Response};

/// `PROFILE_PLUGIN_TAG`.
const PROFILE_PLUGIN_TAG: &str = "profile";

fn bad_request(error: &str, message: Option<&str>) -> Response {
    match message {
        Some(message) => Response::json(400, &json!({"error": error, "message": message})),
        None => Response::json(400, &json!({"error": error})),
    }
}

/// The body's `description` and `tags`, or the answer for a body the original rejects.
fn parse_body(body: Option<JsonValue>) -> Result<(Option<String>, Option<Vec<String>>), Response> {
    let Some(body) = body else {
        return Err(bad_request("invalid_json", None));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return Err(bad_request("invalid_body", None));
    }
    let description = match body.get("description") {
        None => None,
        Some(JsonValue::String(s)) => Some(s.clone()),
        Some(_) => {
            return Err(bad_request(
                "invalid_description",
                Some("description must be a string"),
            ));
        }
    };
    let tags = match body.get("tags") {
        None => None,
        Some(JsonValue::Array(items)) => Some(
            items
                .iter()
                .map(|item| match item {
                    JsonValue::String(s) => Ok(s.clone()),
                    _ => Err(()),
                })
                .collect::<Result<Vec<_>, ()>>()
                .map_err(|()| invalid_tags())?,
        ),
        Some(_) => return Err(invalid_tags()),
    };
    if description.is_none() && tags.is_none() {
        return Err(bad_request(
            "invalid_body",
            Some("Provide description and/or tags to update"),
        ));
    }
    Ok((description, tags))
}

fn invalid_tags() -> Response {
    bad_request("invalid_tags", Some("tags must be an array of strings"))
}

/// The tags `updateProfileMetadata` writes: trimmed, blank ones dropped, first occurrence kept,
/// `profile` added last when missing.
fn next_tags(tags: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tag in tags.iter().map(|t| emit_rs::js::trim(t)) {
        if !tag.is_empty() && !out.iter().any(|t| t == tag) {
            out.push(tag.to_owned());
        }
    }
    if !out.iter().any(|t| t == PROFILE_PLUGIN_TAG) {
        out.push(PROFILE_PLUGIN_TAG.to_owned());
    }
    out
}

pub(crate) fn handle_profile_patch(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Option<Response> {
    // The route decodes the name before the handler checks the token.
    let selector = crate::library_resource_files::decode_uri_component(segment)?;
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let (description, tags) = match parse_body(request_json(request)) {
        Ok(fields) => fields,
        Err(response) => return Some(response),
    };
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let profile = match resolve_profile(&mctx, &selector)? {
        Ok(profile) => profile,
        Err(response) => return Some(response),
    };
    // Probe the detail before the first write, so a hold (e.g. an active-profile file
    // nested too deep) happens before anything is written.
    profile_detail(&mctx, ctx, &profile)?;
    if let Some(description) = &description {
        plugin_model_rs::update_plugin_description(&mctx, &profile.id, description).ok()?;
    }
    if let Some(tags) = &tags {
        plugin_model_rs::set_plugin_tags(&mctx, &profile.id, &next_tags(tags)).ok()?;
    }
    // `markPluginDirty` refuses a frozen plugin after the writes above, as in the original.
    if profile.frozen_at.as_deref().is_some_and(|f| !f.is_empty()) {
        return Some(bad_request(
            "edit_failed",
            Some(&format!(
                "Plugin {}@{} is frozen and cannot be marked dirty",
                profile.name, profile.version
            )),
        ));
    }
    plugin_model_rs::versioning::mark_plugin_dirty(&mctx, &profile.id).ok()?;
    // `getProfileDetail(refreshed.name)`: the detail of the latest plugin with that name.
    let refreshed = plugin_model_rs::get_plugin_by_id(&mctx, &profile.id)
        .ok()?
        .unwrap_or(profile);
    let profile = match resolve_profile(&mctx, &refreshed.name)? {
        Ok(profile) => profile,
        Err(response) => return Some(response),
    };
    Some(Response::json(200, &profile_detail(&mctx, ctx, &profile)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn next_tags_trim_dedupe_and_keep_profile() {
        assert_eq!(
            next_tags(&strings(&[" a ", "b", "a", "  ", ""])),
            strings(&["a", "b", "profile"])
        );
        assert_eq!(
            next_tags(&strings(&["profile", "x"])),
            strings(&["profile", "x"])
        );
        assert_eq!(next_tags(&[]), strings(&["profile"]));
    }
}
