//! `POST /v1/profiles/:name/remove-resource` (`handleProfileRemoveResource` in
//! `src/agent/profile-remove-resource-handlers.ts`, `removeResourceFromProfile` in
//! `src/services/profile-remove-resource.ts`): detaches a resource from the profile, marks the
//! profile dirty and answers the resource as `toContentsResource`. Only library rows change.
//!
//! The resource is detached from the first plugin of the profile's stack
//! (`collectProfilePluginIds`) that attaches it, or from `pluginId` when given.
//!
//! Held (`None`, the original answers): a name `decodeURIComponent` rejects, a stack that fails
//! other than on a missing dependency (a `version_constraint` that is not a string), a
//! composition that fails (an extends parent that is gone), a resource whose path lookup holds
//! (an install root the port does not resolve, a real path that is not UTF-8), a library that
//! cannot be read or written. Every hold comes before the first write.

use js_json_rs::JsonValue;
use models_rs::resource::{AttachedResource, ResolveMode, ResourceLookup};
use serde_json::json;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::{Ctx, Request, Response};

/// `PROFILE_PLUGIN_TAG`.
const PROFILE_PLUGIN_TAG: &str = "profile";

/// `^/v1/profiles/([^/]+)/remove-resource$`: the still-encoded name.
pub(crate) fn remove_resource_segment(pathname: &str) -> Option<&str> {
    pathname
        .strip_prefix("/v1/profiles/")?
        .strip_suffix("/remove-resource")
        .filter(|s| !s.is_empty() && !s.contains('/'))
}

fn bad_request(error: &str, message: Option<&str>) -> Response {
    match message {
        Some(message) => Response::json(400, &json!({"error": error, "message": message})),
        None => Response::json(400, &json!({"error": error})),
    }
}

/// `{ error: "remove_resource_failed", message }`: what `removeResourceFromProfile` throws.
fn failed(message: String) -> Response {
    bad_request("remove_resource_failed", Some(&message))
}

/// A non-blank string field, trimmed.
fn required(body: &JsonValue, key: &str) -> Option<String> {
    match body.get(key) {
        Some(JsonValue::String(s)) if !emit_rs::js::trim(s).is_empty() => {
            Some(emit_rs::js::trim(s).to_owned())
        }
        _ => None,
    }
}

pub(crate) fn handle_profile_remove_resource(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Option<Response> {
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
    let Some(resource_type) = required(&body, "resourceType") else {
        return Some(bad_request(
            "invalid_resource_type",
            Some("resourceType is required"),
        ));
    };
    let Some(resource_name) = required(&body, "resourceName") else {
        return Some(bad_request(
            "invalid_resource_name",
            Some("resourceName is required"),
        ));
    };
    let plugin_id = match body.get("pluginId") {
        None => None,
        Some(JsonValue::String(s)) => {
            Some(emit_rs::js::trim(s).to_owned()).filter(|s| !s.is_empty())
        }
        Some(_) => {
            return Some(bad_request(
                "invalid_plugin_id",
                Some("pluginId must be a string"),
            ));
        }
    };

    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let Some(profile) = plugin_model_rs::resolve_plugin_selector(&mctx, &selector).ok()? else {
        return Some(failed(format!("Profile not found: {selector}")));
    };
    if !profile.tags.iter().any(|t| t == PROFILE_PLUGIN_TAG) {
        return Some(failed(format!(
            "Plugin \"{}\" is not tagged as a profile",
            profile.name
        )));
    }
    if resource_type == "plugin" {
        return Some(failed(format!(
            "Cannot remove composition resource type: {resource_type}"
        )));
    }
    let stack = match plugin_model_rs::profile::collect_profile_plugin_ids(&mctx, &profile) {
        Ok(ids) => ids,
        // Only the missing dependency is the original's own message.
        Err(e) if e.starts_with("Missing local plugin dependency ") => return Some(failed(e)),
        Err(_) => return None,
    };
    if let Some(id) = plugin_id
        .as_deref()
        .filter(|id| !stack.iter().any(|s| s == id))
    {
        return Some(failed(format!("Plugin is not part of profile stack: {id}")));
    }

    let resource_selector = format!("{resource_type}:{resource_name}");
    let resource = match models_rs::resource::resolve_resource(
        &mctx,
        &resource_selector,
        ResolveMode::Compose,
    )
    .ok()?
    {
        ResourceLookup::Found { resource } => *resource,
        ResourceLookup::NotFound => {
            return Some(failed(format!(
                "Resource not found in profile: {resource_selector}"
            )));
        }
        ResourceLookup::Ambiguous { .. } => {
            return Some(failed(format!(
                "Ambiguous resource selector: {resource_selector}"
            )));
        }
    };

    let search = match &plugin_id {
        Some(id) => std::slice::from_ref(id),
        None => stack.as_slice(),
    };
    let mut owner = None;
    for id in search {
        let attached = plugin_model_rs::get_plugin_resources(&mctx, id).ok()?;
        if attached.iter().any(|r| r.resource.id == resource.id) {
            owner = Some(plugin_model_rs::get_plugin_by_id(&mctx, id).ok()??);
            break;
        }
    }
    let Some(owner) = owner else {
        return Some(failed(format!(
            "Resource is not attached to profile: {resource_selector}"
        )));
    };
    // `markPluginDirty` refuses a frozen plugin before anything is written.
    if owner.frozen_at.as_deref().is_some_and(|f| !f.is_empty()) {
        return Some(failed(format!(
            "Plugin {}@{} is frozen and cannot be marked dirty",
            owner.name, owner.version
        )));
    }
    let resource_id = resource.id.clone();
    // Built before the writes, so a held lookup leaves the library as it was. It reads the
    // resource row, origins and disk, which the writes do not change.
    let contents =
        crate::profile_detail::to_contents_resource(&mctx, ctx, &AttachedResource::from(resource))?;
    plugin_model_rs::versioning::mark_plugin_dirty(&mctx, &owner.id).ok()?;
    plugin_model_rs::remove_resource_from_plugin(&mctx, &owner.id, &resource_id).ok()?;
    plugin_model_rs::touch_plugin_updated_at(&mctx, &owner.id).ok()?;
    Some(Response::json(200, &json!({ "resource": contents })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_resource_segments() {
        assert_eq!(
            remove_resource_segment("/v1/profiles/work/remove-resource"),
            Some("work")
        );
        assert_eq!(
            remove_resource_segment("/v1/profiles/a%2Fb/remove-resource"),
            Some("a%2Fb")
        );
        assert_eq!(
            remove_resource_segment("/v1/profiles//remove-resource"),
            None
        );
        assert_eq!(
            remove_resource_segment("/v1/profiles/a/b/remove-resource"),
            None
        );
        assert_eq!(remove_resource_segment("/v1/profiles/work"), None);
    }
}
