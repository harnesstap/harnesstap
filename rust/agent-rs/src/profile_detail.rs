//! `GET /v1/profiles/:name` (`handleProfileDetail` in `src/agent/profile-edit-handlers.ts`,
//! `getProfileDetail` in `src/services/profile-edit.ts`): a profile's metadata, plugin
//! dependencies, direct attachments and, for a kept-in-sync profile, its upstream link,
//! hidden entries and inherited items.

use host_plugins_rs::resource_path::resolve_existing_resource_filesystem_path;
use plugin_model_rs::{AttachedResource, Plugin};
use serde_json::{Map, Value, json};

use crate::boot::{model, open_library};
use crate::health::resolve_home_root_in;
use crate::profile_discard::decode_name;
use crate::{Ctx, Request, Response};

/// `CLEARED_GLOBAL_PROFILE_NAME`.
const CLEARED_GLOBAL_PROFILE_NAME: &str = "empty";
/// `PROFILE_PLUGIN_TAG`.
const PROFILE_PLUGIN_TAG: &str = "profile";

/// `^/v1/profiles/([^/]+)$`: the still-encoded name. `cloud` is an exact route of its own.
pub(crate) fn detail_segment(pathname: &str) -> Option<&str> {
    pathname
        .strip_prefix("/v1/profiles/")
        .filter(|s| !s.is_empty() && !s.contains('/') && *s != "cloud")
}

pub(crate) fn handle_profile_detail(request: &Request, segment: &str, ctx: &Ctx) -> Response {
    let selector = match decode_name(request, segment, ctx) {
        Ok(selector) => selector,
        Err(refused) => return refused,
    };
    detail(ctx, &selector).unwrap_or_else(unreadable_library)
}

fn detail(ctx: &Ctx, selector: &str) -> Option<Response> {
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    Some(match resolve_profile(&mctx, selector)? {
        Ok(profile) => Response::json(200, &profile_detail(&mctx, ctx, &profile)?),
        Err(response) => response,
    })
}

/// The answer when the library cannot be read.
pub(crate) fn unreadable_library() -> Response {
    Response::json(
        500,
        &json!({"error": "library_unreadable", "message": "The HarnessTap library cannot be read"}),
    )
}

/// The answer when the library or a file cannot be written: whatever was written is rolled back.
pub(crate) fn unsaved_change() -> Response {
    Response::json(
        500,
        &json!({
            "error": "library_unwritable",
            "message": "The change could not be saved, so nothing was changed",
        }),
    )
}

/// `resolveProfilePlugin`: the profile, or the answer for a reserved, unknown or untagged name.
pub(crate) fn resolve_profile(
    mctx: &models_rs::Ctx,
    selector: &str,
) -> Option<Result<Plugin, Response>> {
    let error = |status: u16, error: &str, message: String| {
        Err(Response::json(
            status,
            &json!({"error": error, "message": message}),
        ))
    };
    if emit_rs::js::trim(selector) == CLEARED_GLOBAL_PROFILE_NAME {
        return Some(error(
            400,
            "reserved_name",
            format!(
                "\"{CLEARED_GLOBAL_PROFILE_NAME}\" is a reserved profile name and cannot be created, renamed to, or deleted"
            ),
        ));
    }
    let Some(profile) = plugin_model_rs::resolve_plugin_selector(mctx, selector).ok()? else {
        return Some(error(
            404,
            "not_found",
            format!("Profile not found: {selector}"),
        ));
    };
    if !profile.tags.iter().any(|t| t == PROFILE_PLUGIN_TAG) {
        return Some(error(
            400,
            "not_a_profile",
            format!("Plugin \"{}\" is not tagged as a profile", profile.name),
        ));
    }
    Some(Ok(profile))
}

/// `getProfileDetail` for a resolved profile.
pub(crate) fn profile_detail(mctx: &models_rs::Ctx, ctx: &Ctx, profile: &Plugin) -> Option<Value> {
    let active = crate::library_resource_detail::active_profile_name(ctx.env)?
        .is_some_and(|name| name == profile.name);
    let attached = plugin_model_rs::get_plugin_resources(mctx, &profile.id).ok()?;
    let dependencies = dependency_views(mctx, &profile.id, &attached)?;
    let resources = direct_resource_views(mctx, ctx, &attached)?;
    let mut out = Map::new();
    out.insert(
        "profile".into(),
        json!({
            "id": profile.id,
            "name": profile.name,
            "version": profile.version,
            "description": profile.description,
            "tags": profile.tags,
            "dirty": profile.dirty,
            "updated_at": profile.updated_at,
        }),
    );
    out.insert("active".into(), json!(active));
    out.insert("dependencies".into(), json!(dependencies));
    out.insert("resources".into(), json!(resources));
    if let Some(upstream) = &profile.upstream {
        out.insert("upstream".into(), serde_json::to_value(upstream).ok()?);
    }
    extends_detail(mctx, profile, &mut out)?;
    Some(Value::Object(out))
}

/// A plugin's `dependencies`, each with the attached local plugin row it names.
pub(crate) fn dependency_views(
    mctx: &models_rs::Ctx,
    plugin_id: &str,
    attached: &[AttachedResource],
) -> Option<Vec<Value>> {
    let dependencies = plugin_model_rs::list_plugin_dependencies(mctx, plugin_id).ok()?;
    Some(
        dependencies
            .into_iter()
            .map(|dep| {
                json!({
                    "dependency_name": dep.dependency_name,
                    "version_constraint": dep.version_constraint,
                    "order": dep.order,
                    "resource_id": plugin_ref_resource_id(attached, &dep.dependency_name),
                })
            })
            .collect(),
    )
}

/// `editableDirectResources(attached).map(toContentsResource)`.
pub(crate) fn direct_resource_views(
    mctx: &models_rs::Ctx,
    ctx: &Ctx,
    attached: &[AttachedResource],
) -> Option<Vec<Value>> {
    let registered = registered_harness_ids(mctx)?;
    Some(
        attached
            .iter()
            .filter(|r| is_editable_direct(r))
            .map(|resource| contents_resource_now(mctx, ctx, resource, &registered))
            .collect(),
    )
}

/// `toContentsResource(resource, registered)`. A path that cannot be told is left out.
pub(crate) fn contents_resource_now(
    mctx: &models_rs::Ctx,
    ctx: &Ctx,
    resource: &AttachedResource,
    registered: &[String],
) -> Value {
    let home = resolve_home_root_in(ctx.env);
    // The original resolves relative sources against its own working folder.
    let cwd = crate::switch::cwd();
    let path =
        resolve_existing_resource_filesystem_path(mctx, &resource.resource, None, &home, &cwd)
            .flatten();
    contents_resource(resource, path, registered)
}

/// `metadata.source_kind`, when a string.
fn source_kind(resource: &AttachedResource) -> Option<&str> {
    resource.resource.metadata.get("source_kind")?.as_str()
}

/// `editableDirectResources`: material resources and plugin pins, not nested local plugins.
fn is_editable_direct(resource: &AttachedResource) -> bool {
    resource.resource.resource_type != "plugin" || source_kind(resource) != Some("local")
}

/// `pluginRefResourceId`: the attached local plugin row named `dependency_name`.
fn plugin_ref_resource_id(attached: &[AttachedResource], dependency_name: &str) -> Option<String> {
    attached
        .iter()
        .find(|r| {
            r.resource.resource_type == "plugin"
                && r.resource.name == dependency_name
                && source_kind(r) == Some("local")
        })
        .map(|r| r.resource.id.clone())
}

/// `toContentsResource(resource)` with no harness set given: it reads `registeredHarnessIds`.
pub(crate) fn to_contents_resource(
    mctx: &models_rs::Ctx,
    ctx: &Ctx,
    resource: &AttachedResource,
) -> Option<Value> {
    let registered = registered_harness_ids(mctx)?;
    Some(contents_resource_now(mctx, ctx, resource, &registered))
}

/// `registeredHarnessIds`.
pub(crate) fn registered_harness_ids(mctx: &models_rs::Ctx) -> Option<Vec<String>> {
    Some(
        models_rs::harness::get_harness_preference(mctx)
            .ok()?
            .map(|pref| apm_rs::targets::unique_harness_targets(&pref.registered_harnesses))
            .unwrap_or_default(),
    )
}

/// `toContentsResource(resource)` with the registered harness set.
fn contents_resource(
    attached: &AttachedResource,
    filesystem_path: Option<String>,
    registered: &[String],
) -> Value {
    let resource = &attached.resource;
    let mut map = Map::new();
    map.insert("id".into(), json!(resource.id));
    map.insert("type".into(), json!(resource.resource_type));
    map.insert("name".into(), json!(resource.name));
    map.insert("source".into(), json!(resource.source));
    if !resource.origin_kind.is_empty() {
        map.insert("origin_kind".into(), json!(resource.origin_kind));
    }
    if !resource.origin_ref.is_empty() {
        map.insert("origin_ref".into(), json!(resource.origin_ref));
    }
    if let Some(path) = filesystem_path.filter(|p| !p.is_empty()) {
        map.insert("filesystem_path".into(), json!(path));
    }
    if let Some(hook) = crate::library_resources::hook_inventory_wire(resource) {
        map.insert("hook".into(), hook);
    }
    let subset = subset_harnesses(attached.harness_scope.as_ref());
    if let Some(harnesses) = &subset {
        map.insert("harness_scope".into(), json!(harnesses));
    }
    // `whereResourceApplies`.
    let ordered = apm_rs::targets::unique_harness_targets(registered);
    let apply: Vec<&String> = match &subset {
        Some(allowed) => ordered.iter().filter(|id| allowed.contains(id)).collect(),
        None => ordered.iter().collect(),
    };
    map.insert("apply_harnesses".into(), json!(apply));
    map.insert("apply_not_set_up".into(), json!(ordered.is_empty()));
    Value::Object(map)
}

/// `resourceHarnessScope`: the harnesses of a `subset` scope, `None` for `all` or no scope.
pub(crate) fn subset_harnesses(scope: Option<&Value>) -> Option<Vec<String>> {
    let scope = scope?;
    if scope.get("kind")?.as_str()? == "all" {
        return None;
    }
    Some(
        scope
            .get("harnesses")?
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
    )
}

/// `extendsDetail(plugin, { withUpstream: false })`: for `extends`, the hidden list and
/// inherited items.
pub(crate) fn extends_detail(
    mctx: &models_rs::Ctx,
    plugin: &Plugin,
    out: &mut Map<String, Value>,
) -> Option<()> {
    if plugin.upstream.as_ref().is_none_or(|u| u.kind != "extends") {
        return Some(());
    }
    let excludes = plugin_model_rs::extends::list_plugin_excludes(mctx, &plugin.id).ok()?;
    out.insert("excludes".into(), json!(excludes));
    match plugin_model_rs::extends::list_inherited_items(mctx, &plugin.id) {
        Ok(items) => {
            out.insert("inherited".into(), serde_json::to_value(items).ok()?);
        }
        // Any failure, a missing parent above all, reads as `parent_missing`, as in the original.
        Err(message) => {
            out.insert("inherited".into(), json!([]));
            out.insert("parent_missing".into(), json!(message));
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detail_segments() {
        assert_eq!(detail_segment("/v1/profiles/work"), Some("work"));
        assert_eq!(detail_segment("/v1/profiles/a%2Fb"), Some("a%2Fb"));
        assert_eq!(detail_segment("/v1/profiles/"), None);
        assert_eq!(detail_segment("/v1/profiles/cloud"), None);
        assert_eq!(detail_segment("/v1/profiles/a/b"), None);
        assert_eq!(detail_segment("/v1/profiles"), None);
    }

    #[test]
    fn subset_scopes() {
        assert_eq!(subset_harnesses(None), None);
        assert_eq!(subset_harnesses(Some(&json!({"kind": "all"}))), None);
        assert_eq!(
            subset_harnesses(Some(&json!({"kind": "subset", "harnesses": ["a", "b"]}))),
            Some(vec!["a".to_owned(), "b".to_owned()])
        );
    }
}
