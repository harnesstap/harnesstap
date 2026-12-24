//! `POST`, `DELETE` and `PATCH /v1/profiles/:name/attachments` (`handleProfileAttach`,
//! `handleProfileDetach` and `handleProfileAttachmentPatch` in
//! `src/agent/profile-edit-handlers.ts`; `attachProfilePlugin`, `attachProfileResource`,
//! `detachProfileAttachment` and `setProfileResourceHarnessScope` in
//! `src/services/profile-edit.ts`): attach a library plugin or resource to a profile, detach one,
//! or set an attachment's harness scope, then answer the profile's detail. Only library rows
//! change.
//!
//! Held (`None`, the original answers): a name `decodeURIComponent` rejects, attaching a
//! marketplace plugin ref (the marketplace catalog check is not ported), a `harnessScope` holding
//! a number JSON cannot hold, a detail or resource path lookup that holds, a library that cannot
//! be read or written. Every hold comes before the first write.

use js_json_rs::JsonValue;
use plugin_model_rs::Plugin;
use plugin_model_rs::composition::{
    AddAttachment, CompositionHost, add_plugin_attachment, format_plugin_ref,
    remove_plugin_attachment, resolve_attachment_type,
};
use plugin_model_rs::dependency::parse_dependency_ref;
use serde_json::json;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::health::resolve_home_root_in;
use crate::profile_detail::{profile_detail, resolve_profile};
use crate::{Ctx, Request, Response};

/// `^/v1/profiles/([^/]+)/attachments$`: the still-encoded name.
pub(crate) fn attachments_segment(pathname: &str) -> Option<&str> {
    pathname
        .strip_prefix("/v1/profiles/")?
        .strip_suffix("/attachments")
        .filter(|s| !s.is_empty() && !s.contains('/'))
}

fn bad_request(error: &str, message: Option<&str>) -> Response {
    match message {
        Some(message) => Response::json(400, &json!({"error": error, "message": message})),
        None => Response::json(400, &json!({"error": error})),
    }
}

/// `profileEditErrorResponse` for a plain thrown `Error`.
fn edit_failed(message: &str) -> Response {
    bad_request("edit_failed", Some(message))
}

/// The JS-trimmed string when the field is a string that is not blank.
fn non_blank(body: &JsonValue, key: &str) -> Option<String> {
    match body.get(key) {
        Some(JsonValue::String(s)) if !emit_rs::js::trim(s).is_empty() => {
            Some(emit_rs::js::trim(s).to_owned())
        }
        _ => None,
    }
}

/// The route's name decode, the token check and `request.json()` with the object check.
fn prologue(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Option<Result<(String, JsonValue), Response>> {
    // The route decodes the name before the handler checks the token.
    let selector = crate::library_resource_files::decode_uri_component(segment)?;
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(Err(denied));
    }
    let Some(body) = request_json(request) else {
        return Some(Err(bad_request("invalid_json", None)));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return Some(Err(bad_request("invalid_body", None)));
    }
    Some(Ok((selector, body)))
}

/// `getProfileDetail(profile.name)`: the latest plugin with that name.
fn detail_by_name(mctx: &models_rs::Ctx, ctx: &Ctx, profile: &Plugin) -> Option<Response> {
    Some(match resolve_profile(mctx, &profile.name)? {
        Ok(latest) => Response::json(200, &profile_detail(mctx, ctx, &latest)?),
        Err(response) => response,
    })
}

/// Fails a lookup the detail answered after the writes would hold on, so it holds first.
fn probe_detail(mctx: &models_rs::Ctx, ctx: &Ctx, profile: &Plugin) -> Option<()> {
    detail_by_name(mctx, ctx, profile).map(|_| ())
}

/// Holds when the detail could not show `resource` once attached (an install root the port does
/// not resolve, a real path that is not UTF-8).
fn probe_resource_path(
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    resource: &models_rs::resource::Resource,
) -> Option<()> {
    let cwd = std::env::current_dir()
        .ok()?
        .into_os_string()
        .into_string()
        .ok()?;
    let home = resolve_home_root_in(ctx.env);
    host_plugins_rs::resource_path::resolve_existing_resource_filesystem_path(
        mctx, resource, None, &home, &cwd,
    )?;
    Some(())
}

/// What `addPluginAttachment` hands past the library. It is only reached for a marketplace ref,
/// which [`held_plugin_ref`] holds first, so every method holds.
pub(crate) struct HeldHost;

pub(crate) const HELD: &str = "This attachment is not available here.";

/// A plugin attachment selector the port holds: one typed as a material resource (a name with a
/// colon, through `normalizeAttachmentSelector`, `resolveAttachmentType` and `stripTypePrefix`)
/// or a marketplace ref (the catalog check is not ported).
pub(crate) fn held_plugin_ref(selector: &str) -> bool {
    let normalized = if selector.contains(':') {
        selector.to_owned()
    } else {
        format!("plugin:{selector}")
    };
    if resolve_attachment_type(&normalized, Some("plugin")).is_ok_and(|t| t != "plugin") {
        return true;
    }
    let reference = match normalized.split_once(':') {
        Some(("plugin" | "plugin_pin", rest)) => rest,
        _ => &normalized,
    };
    parse_dependency_ref(reference).source_kind == "marketplace"
}

impl CompositionHost for HeldHost {
    fn marketplace_catalog_warnings(&self, _: &str, _: &str) -> Result<Vec<String>, String> {
        Err(HELD.into())
    }
    fn catalog_plugin_names(&self, _: &str, _: &str) -> Result<Vec<String>, String> {
        Err(HELD.into())
    }
    fn install_marketplace_pin_into_cache(&self, _: &str, _: &str, _: &str) -> Result<(), String> {
        Err(HELD.into())
    }
    fn sync_plugin_resource(
        &self,
        _: &models_rs::Ctx,
        _: &models_rs::resource::Resource,
    ) -> Result<(), String> {
        Err(HELD.into())
    }
}

/// `addPluginAttachment({ plugin: profile, selector, type: "plugin", version })`, then the
/// detail. `None` for a marketplace ref (held) or a hold.
fn attach_ref(
    mctx: &models_rs::Ctx,
    ctx: &Ctx,
    profile: &Plugin,
    selector: &str,
    version: Option<&str>,
) -> Option<Response> {
    if held_plugin_ref(selector) {
        return None;
    }
    let normalized = if selector.contains(':') {
        selector.to_owned()
    } else {
        format!("plugin:{selector}")
    };
    let reference = match normalized.split_once(':') {
        Some(("plugin" | "plugin_pin", rest)) => rest,
        _ => &normalized,
    };
    probe_detail(mctx, ctx, profile)?;
    // The row `ensureDependencyResource` attaches (the one it finds, else the one it creates):
    // the detail looks its path up after the writes, so a lookup that holds holds first.
    let identity = plugin_model_rs::composition::parse_plugin_ref(reference);
    let namespace = plugin_model_rs::composition::plugin_resource_namespace(&identity, version);
    let row =
        match models_rs::resource::find_resource_by_key(mctx, "plugin", &identity.name, &namespace)
            .ok()?
        {
            Some(row) => row,
            None => serde_json::from_value(json!({
                "id": "", "type": "plugin", "name": identity.name, "description": "",
                "content": "{}", "metadata": {}, "source": "composition:plugin",
                "namespace": namespace, "origin_kind": "", "origin_ref": identity.origin_ref,
                "content_hash": "", "content_blob_ref": "", "created_at": "", "updated_at": "",
            }))
            .ok()?,
        };
    probe_resource_path(ctx, mctx, &row)?;
    let input = AddAttachment {
        selector,
        resource_type: Some("plugin"),
        version,
        ..AddAttachment::default()
    };
    match add_plugin_attachment(mctx, &HeldHost, profile, &input) {
        Ok(_) => detail_by_name(mctx, ctx, profile),
        Err(e) if e == HELD => None,
        Err(e) => Some(edit_failed(&e)),
    }
}

/// `validConstraint`: a constraint `parseVersionConstraint` takes, other than `*`.
fn valid_constraint(raw: Option<&str>) -> Option<&str> {
    raw.filter(|r| !r.is_empty() && *r != "*")
        .filter(|r| resolve_rs::plugin_constraints::parse_version_constraint(r).is_ok())
}

pub(crate) fn handle_profile_attach(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Option<Response> {
    let (selector, body) = match prologue(request, segment, ctx)? {
        Ok(parsed) => parsed,
        Err(response) => return Some(response),
    };
    let plugin_id = non_blank(&body, "pluginId");
    let resource_id = non_blank(&body, "resourceId");
    if plugin_id.is_some() && body.get("resourceId").is_some() {
        return Some(bad_request(
            "invalid_body",
            Some("Provide either pluginId or resourceId, not both"),
        ));
    }
    if plugin_id.is_none() && resource_id.is_none() {
        return Some(bad_request(
            "invalid_body",
            Some("pluginId or resourceId is required"),
        ));
    }
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let profile = match resolve_profile(&mctx, &selector)? {
        Ok(profile) => profile,
        Err(response) => return Some(response),
    };

    if let Some(plugin_id) = plugin_id {
        // `attachProfilePlugin`.
        let Some(plugin) = plugin_model_rs::get_plugin_by_id(&mctx, &plugin_id).ok()? else {
            return Some(edit_failed(&format!("Plugin not found: {plugin_id}")));
        };
        if plugin.id == profile.id {
            return Some(edit_failed("A profile cannot depend on itself"));
        }
        return attach_ref(&mctx, ctx, &profile, &plugin.name, None);
    }

    // `attachProfileResource`.
    let resource_id = resource_id?;
    let Some(resource) = models_rs::resource::get_resource(
        &mctx,
        &resource_id,
        models_rs::resource::ResolveMode::Display,
    )
    .ok()?
    else {
        return Some(edit_failed(&format!("Resource not found: {resource_id}")));
    };
    let attached = plugin_model_rs::get_plugin_resources(&mctx, &profile.id).ok()?;
    let already = attached.iter().any(|r| r.resource.id == resource.id);
    if resource.resource_type == "plugin" {
        let reference = format_plugin_ref(&resource);
        let pinned = plugin_model_rs::list_plugin_dependencies(&mctx, &profile.id)
            .ok()?
            .iter()
            .any(|d| d.dependency_name == resource.name || d.dependency_name == reference);
        if already || pinned {
            // Same dependency under another constraint row: keep one, never add a second.
            return detail_by_name(&mctx, ctx, &profile);
        }
        // Re-attaching a dependency row (Undo in Edit profile) keeps its constraint.
        let constraint = valid_constraint(
            resource
                .metadata
                .get("version_constraint")
                .and_then(|v| v.as_str()),
        );
        return attach_ref(&mctx, ctx, &profile, &reference, constraint);
    }
    if !already {
        probe_detail(&mctx, ctx, &profile)?;
        probe_resource_path(ctx, &mctx, &resource)?;
        plugin_model_rs::add_resource_to_plugin(&mctx, &profile.id, &resource.id, None).ok()?;
        // `markPluginDirty` refuses a frozen profile after the write, as in the original.
        if let Err(e) = plugin_model_rs::versioning::mark_plugin_dirty(&mctx, &profile.id) {
            return Some(edit_failed(&e));
        }
    }
    detail_by_name(&mctx, ctx, &profile)
}

pub(crate) fn handle_profile_detach(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Option<Response> {
    let (selector, body) = match prologue(request, segment, ctx)? {
        Ok(parsed) => parsed,
        Err(response) => return Some(response),
    };
    let is_string = |key| matches!(body.get(key), Some(JsonValue::String(_)));
    if !is_string("resourceId") && !is_string("dependencyName") {
        return Some(bad_request(
            "invalid_body",
            Some("resourceId or dependencyName is required"),
        ));
    }
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let profile = match resolve_profile(&mctx, &selector)? {
        Ok(profile) => profile,
        Err(response) => return Some(response),
    };

    if let Some(dependency_name) = non_blank(&body, "dependencyName") {
        probe_detail(&mctx, ctx, &profile)?;
        return match remove_plugin_attachment(&mctx, &profile, &dependency_name, Some("plugin")) {
            Ok((_, true)) => detail_by_name(&mctx, ctx, &profile),
            Ok((message, false)) | Err(message) => Some(edit_failed(&message)),
        };
    }
    let Some(resource_id) = non_blank(&body, "resourceId") else {
        return Some(edit_failed("resourceId or dependencyName is required"));
    };
    let attached = plugin_model_rs::get_plugin_resources(&mctx, &profile.id).ok()?;
    let Some(attached) = attached.into_iter().find(|r| r.resource.id == resource_id) else {
        return Some(edit_failed(&format!(
            "Attachment not found on profile: {resource_id}"
        )));
    };
    probe_detail(&mctx, ctx, &profile)?;
    if attached.resource.resource_type == "plugin" {
        // Whether a pin was found is not checked here, as in the original.
        let reference = format_plugin_ref(&attached.resource);
        if let Err(e) = remove_plugin_attachment(&mctx, &profile, &reference, Some("plugin")) {
            return Some(edit_failed(&e));
        }
    } else {
        plugin_model_rs::remove_resource_from_plugin(&mctx, &profile.id, &resource_id).ok()?;
        // `markPluginDirty` refuses a frozen profile after the write, as in the original.
        if let Err(e) = plugin_model_rs::versioning::mark_plugin_dirty(&mctx, &profile.id) {
            return Some(edit_failed(&e));
        }
    }
    detail_by_name(&mctx, ctx, &profile)
}

pub(crate) fn handle_profile_attachment_patch(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Option<Response> {
    let (selector, body) = match prologue(request, segment, ctx)? {
        Ok(parsed) => parsed,
        Err(response) => return Some(response),
    };
    let Some(resource_id) = non_blank(&body, "resourceId") else {
        return Some(bad_request("invalid_body", Some("resourceId is required")));
    };
    let Some(raw_scope) = body.get("harnessScope") else {
        return Some(bad_request(
            "invalid_body",
            Some("harnessScope is required"),
        ));
    };
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let profile = match resolve_profile(&mctx, &selector)? {
        Ok(profile) => profile,
        Err(response) => return Some(response),
    };
    let attached = plugin_model_rs::get_plugin_resources(&mctx, &profile.id).ok()?;
    if !attached.iter().any(|r| r.resource.id == resource_id) {
        return Some(edit_failed(&format!(
            "Attachment not found on profile: {resource_id}"
        )));
    }
    // `registeredHarnessesOf(getHarnessPreference())`.
    let registered = models_rs::harness::get_harness_preference(&mctx)
        .ok()?
        .map(|pref| apm_rs::targets::unique_harness_targets(&pref.registered_harnesses))
        .unwrap_or_default();
    let scope = harness_scope_rs::port::parse_harness_scope(raw_scope.to_value()?).ok()?;
    let scope = harness_scope_rs::port::normalize_scope_to_registered(scope, registered).ok()?;
    probe_detail(&mctx, ctx, &profile)?;
    plugin_model_rs::set_plugin_resource_harness_scope(&mctx, &profile.id, &resource_id, &scope)
        .ok()?;
    // `markPluginDirty` refuses a frozen profile after the write, as in the original.
    if let Err(e) = plugin_model_rs::versioning::mark_plugin_dirty(&mctx, &profile.id) {
        return Some(edit_failed(&e));
    }
    detail_by_name(&mctx, ctx, &profile)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachments_segments() {
        assert_eq!(
            attachments_segment("/v1/profiles/work/attachments"),
            Some("work")
        );
        assert_eq!(
            attachments_segment("/v1/profiles/a%2Fb/attachments"),
            Some("a%2Fb")
        );
        assert_eq!(attachments_segment("/v1/profiles//attachments"), None);
        assert_eq!(attachments_segment("/v1/profiles/a/b/attachments"), None);
        assert_eq!(attachments_segment("/v1/profiles/work"), None);
    }

    #[test]
    fn valid_constraints() {
        assert_eq!(valid_constraint(Some("^1.0.0")), Some("^1.0.0"));
        assert_eq!(valid_constraint(Some("*")), None);
        assert_eq!(valid_constraint(Some("")), None);
        assert_eq!(valid_constraint(None), None);
    }
}
