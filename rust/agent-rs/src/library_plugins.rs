//! The library plugin routes of `src/agent/parity-handlers/library-plugins.ts`: the working
//! heads, creating a plugin, and one plugin's detail, versions, rollback, cut, edit, hidden
//! items and deletion.
//!
//! `/fork`, `/duplicate` and `/detach` are in [`library_plugin_copy`], `/attachments` in
//! [`library_plugin_attachments`].
//!
//! Held (`None`, the original answers), always before the first write: the imports and
//! `/doctor`; a selector
//! `decodeURIComponent` rejects; a library that cannot be read; a detail that would send
//! telemetry; and a detail that would scan an installed package's tree
//! (`ensureUpstreamPluginResources`).

use apm_bundle_rs::ap_import::plugin_install_root_path;
use js_json_rs::JsonValue;
use models_rs::resource::{ResolveMode, ResourceLookup, resolve_resource};
use plugin_model_rs::origin::{
    AuthoredCapability, assert_authored, get_plugin_origin, provenance_hints,
};
use plugin_model_rs::{AttachedResource, CreatePluginInput, Plugin};
use serde_json::{Map, Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::library_inventory::plugin_format_label_for_name;
use crate::library_resource_files::decode_uri_component;
use crate::profile_detail::{dependency_views, direct_resource_views, extends_detail};
use crate::{Ctx, Request, Response, library_plugin_attachments, library_plugin_copy};

const COLLECTION: &str = "/v1/library/plugins";

pub(crate) fn owns(pathname: &str) -> bool {
    pathname
        .strip_prefix(COLLECTION)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

pub(crate) fn handle_library_plugins(
    request: &Request,
    pathname: &str,
    ctx: &Ctx,
) -> Option<Response> {
    let method = request.method.as_str();
    let remainder = pathname.strip_prefix(COLLECTION)?;
    let (selector, action) = match (method, remainder) {
        ("GET", "/heads") => return authorized(request, ctx, || heads(ctx)),
        ("POST", "") => return authorized(request, ctx, || create(request, ctx)),
        ("POST", "/import-marketplace" | "/import-git") | (_, "" | "/" | "/heads") => return None,
        _ => {
            let remainder = remainder.strip_prefix('/')?;
            match remainder.find('/') {
                Some(slash) => remainder.split_at(slash),
                None => (remainder, ""),
            }
        }
    };
    // `matchSelectorPath` decodes the selector before the token is checked.
    let selector = decode_uri_component(selector)?;
    let selector = selector.as_str();
    match (method, action) {
        ("GET", "/versions") => authorized(request, ctx, || versions(selector, ctx)),
        ("POST", "/rollback") => authorized(request, ctx, || rollback(request, selector, ctx)),
        ("GET", "") => authorized(request, ctx, || show(selector, ctx)),
        ("PATCH", "") => authorized(request, ctx, || patch(request, selector, ctx)),
        ("DELETE", "") => authorized(request, ctx, || delete(selector, ctx)),
        ("POST", "/cut") => authorized(request, ctx, || cut(request, selector, ctx)),
        ("POST", "/fork") => authorized(request, ctx, || {
            library_plugin_copy::fork(request, selector, ctx)
        }),
        ("POST", "/duplicate") => authorized(request, ctx, || {
            library_plugin_copy::duplicate(request, selector, ctx)
        }),
        ("POST", "/detach") => {
            authorized(request, ctx, || library_plugin_copy::detach(selector, ctx))
        }
        ("POST", "/detach/undo") => authorized(request, ctx, || {
            library_plugin_copy::detach_undo(request, selector, ctx)
        }),
        ("PATCH", "/attachments") => authorized(request, ctx, || {
            library_plugin_attachments::patch(request, selector, ctx)
        }),
        ("PUT", "/excludes") => authorized(request, ctx, || excludes(request, selector, ctx)),
        _ => None,
    }
}

fn authorized(
    request: &Request,
    ctx: &Ctx,
    answer: impl FnOnce() -> Option<Response>,
) -> Option<Response> {
    require_agent_bearer_auth(request, ctx.token).or_else(answer)
}

pub(crate) fn error(status: u16, code: &str, message: &str) -> Response {
    Response::json(status, &json!({"error": code, "message": message}))
}

pub(crate) fn invalid_body() -> Response {
    Response::json(400, &json!({"error": "invalid_body"}))
}

pub(crate) fn not_found(selector: &str) -> Response {
    error(404, "not_found", &format!("Plugin not found: {selector}"))
}

/// `provenanceResponse` for a plugin that is not authored here.
pub(crate) fn provenance(plugin: &Plugin, message: &str) -> Response {
    Response::json(
        400,
        &json!({
            "error": "not_authored",
            "message": message,
            "hints": provenance_hints(&plugin.name, false),
        }),
    )
}

/// The body as an object, or the answer for one that is not.
pub(crate) fn object_body(request: &Request) -> Result<JsonValue, Response> {
    match request_json(request) {
        None => Err(Response::json(400, &json!({"error": "invalid_json"}))),
        Some(body @ JsonValue::Object(_)) => Ok(body),
        Some(_) => Err(invalid_body()),
    }
}

/// `readOptionalJson`: a blank body reads as `{}`.
pub(crate) fn optional_json(request: &Request) -> Result<JsonValue, Response> {
    if emit_rs::js::trim(&crate::body::request_text(request)).is_empty() {
        return Ok(JsonValue::Object(Vec::new()));
    }
    request_json(request).ok_or_else(|| Response::json(400, &json!({"error": "invalid_json"})))
}

/// The body's `version`, trimmed.
fn body_version(request: &Request) -> Result<String, Response> {
    match object_body(request)?.get("version") {
        Some(JsonValue::String(s)) if !emit_rs::js::trim(s).is_empty() => {
            Ok(emit_rs::js::trim(s).to_owned())
        }
        _ => Err(error(400, "invalid_body", "version is required")),
    }
}

/// The strings of an array that holds nothing else.
fn strings(value: Option<&JsonValue>) -> Option<Vec<String>> {
    match value? {
        JsonValue::Array(items) => items
            .iter()
            .map(|item| match item {
                JsonValue::String(s) => Some(s.clone()),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

/// `toPluginHead`.
fn plugin_head(mctx: &models_rs::Ctx, plugin: &Plugin) -> Option<Value> {
    let origin = get_plugin_origin(mctx, &plugin.id).ok()?;
    Some(json!({
        "id": plugin.id,
        "name": plugin.name,
        "version": plugin.version,
        "tags": plugin.tags,
        "description": Some(&plugin.description).filter(|d| !d.is_empty()),
        "origin": origin,
        "origin_locator": plugin.origin_locator.as_deref().unwrap_or(""),
        "dirty": plugin.dirty,
        "org_slug": plugin.org_slug,
        "catalog_slug": plugin.catalog_slug,
        "format_label": plugin_format_label_for_name(mctx, &plugin.name, &origin)?,
    }))
}

fn heads(ctx: &Ctx) -> Option<Response> {
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let plugins = plugin_model_rs::list_plugins(&mctx)
        .ok()?
        .iter()
        .filter(|p| !plugin_model_rs::is_frozen_plugin(p))
        .map(|p| plugin_head(&mctx, p))
        .collect::<Option<Vec<Value>>>()?;
    Some(Response::json(200, &json!({"plugins": plugins})))
}

/// `parseInitialResources`: the `(type, selector)` pairs to attach.
fn initial_resources(value: Option<&JsonValue>) -> Result<Vec<(String, String)>, Response> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let JsonValue::Array(items) = value else {
        return Err(error(400, "invalid_body", "resources must be an array"));
    };
    items
        .iter()
        .map(|item| match (item.get("type"), item.get("selector")) {
            (Some(JsonValue::String(kind)), Some(JsonValue::String(selector)))
                if matches!(item, JsonValue::Object(_))
                    && !emit_rs::js::trim(selector).is_empty() =>
            {
                Ok((kind.clone(), emit_rs::js::trim(selector).to_owned()))
            }
            _ => Err(error(
                400,
                "invalid_body",
                "each resource needs a type and selector",
            )),
        })
        .collect()
}

/// `resolveInitialResource`: the id of the resource `selector` names.
fn resolve_initial_resource(
    mctx: &models_rs::Ctx,
    selector: &str,
    kind: &str,
) -> Result<String, String> {
    match resolve_resource(mctx, selector, ResolveMode::Compose)? {
        ResourceLookup::NotFound => Err(format!("Resource not found: {selector}")),
        ResourceLookup::Ambiguous { .. } => Err(format!("Ambiguous resource selector: {selector}")),
        ResourceLookup::Found { resource } if resource.resource_type != kind => Err(format!(
            "Type mismatch: selector \"{selector}\" resolved to {}, expected {kind}",
            resource.resource_type
        )),
        ResourceLookup::Found { resource } => Ok(resource.id),
    }
}

fn create(request: &Request, ctx: &Ctx) -> Option<Response> {
    let Some(body) = request_json(request) else {
        return Some(Response::json(400, &json!({"error": "invalid_json"})));
    };
    let name = match &body {
        JsonValue::Object(_) => match body.get("name") {
            Some(JsonValue::String(s)) => emit_rs::js::trim(s),
            _ => "",
        },
        _ => "",
    };
    if name.is_empty() {
        return Some(error(400, "invalid_body", "name is required"));
    }
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    if plugin_model_rs::get_plugin_by_name(&mctx, name, None)
        .ok()?
        .is_some()
    {
        return Some(plugin_exists(name));
    }
    let resources = match initial_resources(body.get("resources")) {
        Ok(resources) => resources,
        Err(response) => return Some(response),
    };
    let input = CreatePluginInput {
        name: name.to_owned(),
        description: match body.get("description") {
            Some(JsonValue::String(s)) => Some(s.clone()),
            _ => None,
        },
        origin: Some("authored".to_owned()),
        ..CreatePluginInput::default()
    };
    let created = plugin_model_rs::transaction(&mctx, || {
        let plugin = plugin_model_rs::create_plugin(&mctx, &input)?;
        for (kind, selector) in &resources {
            let id = resolve_initial_resource(&mctx, selector, kind)?;
            plugin_model_rs::add_resource_to_plugin(&mctx, &plugin.id, &id, None)?;
        }
        Ok(plugin_model_rs::get_plugin_by_id(&mctx, &plugin.id)?.unwrap_or(plugin))
    });
    match created {
        Ok(plugin) => Some(Response::json(
            200,
            &json!({"plugin": plugin_head(&mctx, &plugin)?}),
        )),
        Err(message) => Some(error(400, "invalid_body", &message)),
    }
}

pub(crate) fn plugin_exists(name: &str) -> Response {
    error(
        409,
        "plugin_exists",
        &format!("Plugin {name} already exists."),
    )
}

/// `diagnosticsFromMetadata` when `importNoteLines` has a line for it.
fn import_diagnostics(metadata: &Value) -> Option<Value> {
    let records = |value: Option<&Value>, keys: &[&str]| -> Vec<Value> {
        let entries = value.and_then(Value::as_array).into_iter().flatten();
        entries
            .filter_map(|entry| {
                keys.iter()
                    .map(|key| Some(((*key).to_owned(), json!(entry.get(*key)?.as_str()?))))
                    .collect::<Option<Map<_, _>>>()
                    .map(Value::Object)
            })
            .collect()
    };
    let legacy: Vec<&str> = metadata
        .get("legacy_warnings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let spec = metadata
        .get("spec_load")
        .filter(|spec| spec.is_object() || spec.is_array());
    let skipped = records(
        spec.and_then(|s| s.get("skipped")),
        &["component", "name", "reason"],
    );
    let reported = records(spec.and_then(|s| s.get("reported")), &["field", "message"]);
    let mcp_disabled = spec
        .and_then(|s| s.get("mcpDisabled"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    if legacy.is_empty() && skipped.is_empty() && reported.is_empty() && mcp_disabled.is_none() {
        return None;
    }
    let mut out = json!({
        "ok": spec.and_then(|s| s.get("ok")) != Some(&Value::Bool(false)),
        "skipped": skipped,
        "reported": reported,
        "legacy_warnings": legacy,
    });
    if let Some(reason) = mcp_disabled {
        out["mcp_disabled"] = json!(reason);
    }
    Some(out)
}

/// `ensureUpstreamPluginResources` where it only reads: `None` when it would look for the
/// package's tree and attach what it finds.
fn attached_resources(mctx: &models_rs::Ctx, plugin: &Plugin) -> Option<Vec<AttachedResource>> {
    let attached = plugin_model_rs::get_plugin_resources(mctx, &plugin.id).ok()?;
    let has_material = attached
        .iter()
        .any(|r| r.resource.resource_type != "plugin");
    if has_material || plugin.origin == "authored" {
        return Some(attached);
    }
    let recorded: bool = mctx
        .db
        .conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM plugin_install_files WHERE plugin_name = ? AND plugin_version = ?)",
            [&plugin.name, &plugin.version],
            |row| row.get(0),
        )
        .ok()?;
    let root = plugin_install_root_path(mctx, &plugin.name, &plugin.version);
    (recorded && std::path::Path::new(&root).exists()).then_some(attached)
}

/// `buildPluginDetail`.
pub(crate) fn plugin_detail(mctx: &models_rs::Ctx, ctx: &Ctx, plugin: &Plugin) -> Option<Value> {
    let attached = attached_resources(mctx, plugin)?;
    let origin = get_plugin_origin(mctx, &plugin.id).ok()?;
    let diagnostics =
        models_rs::imported_snapshot::get_latest_imported_snapshot(mctx, &plugin.name)
            .ok()?
            .and_then(|snapshot| import_diagnostics(&json!(snapshot.metadata)));
    let mut out = Map::new();
    out.insert(
        "plugin".into(),
        json!({
            "id": plugin.id,
            "name": plugin.name,
            "version": plugin.version,
            "description": plugin.description,
            "tags": plugin.tags,
            "origin": origin,
            "origin_locator": plugin.origin_locator.as_deref().unwrap_or(""),
            "upstream": plugin.upstream,
            "dirty": plugin.dirty,
            "frozen_at": plugin.frozen_at,
            "default_environment_id": plugin.default_environment_id,
            "format_label": plugin_format_label_for_name(mctx, &plugin.name, &origin)?,
        }),
    );
    extends_detail(mctx, plugin, &mut out)?;
    if let Some(diagnostics) = diagnostics {
        out.insert("diagnostics".into(), diagnostics);
    }
    out.insert(
        "dependencies".into(),
        json!(dependency_views(mctx, &plugin.id, &attached)?),
    );
    out.insert(
        "resources".into(),
        json!(direct_resource_views(mctx, ctx, &attached)?),
    );
    Some(Value::Object(out))
}

fn show(selector: &str, ctx: &Ctx) -> Option<Response> {
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let Some(plugin) = plugin_model_rs::resolve_plugin_selector(&mctx, selector).ok()? else {
        return Some(not_found(selector));
    };
    // `trackPluginUsed`: the event is not ported.
    let env = |name: &str| ctx.env.var(name);
    if telemetry_rs::is_telemetry_enabled(&env, &db_rs::paths::harnesstap_dir(ctx.env))
        && telemetry_rs::resolve_posthog_project_api_key(&env).is_some()
    {
        return None;
    }
    Some(Response::json(200, &plugin_detail(&mctx, ctx, &plugin)?))
}

fn versions(selector: &str, ctx: &Ctx) -> Option<Response> {
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let Some(plugin) = plugin_model_rs::resolve_plugin_selector(&mctx, selector).ok()? else {
        return Some(not_found(selector));
    };
    let history =
        plugin_model_rs::versioning::list_plugin_version_history(&mctx, &plugin.name).ok()?;
    Some(Response::json(200, &json!({"versions": history})))
}

fn rollback(request: &Request, selector: &str, ctx: &Ctx) -> Option<Response> {
    let version = match body_version(request) {
        Ok(version) => version,
        Err(response) => return Some(response),
    };
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let Some(plugin) = plugin_model_rs::resolve_plugin_selector(&mctx, selector).ok()? else {
        return Some(not_found(selector));
    };
    if !plugin_model_rs::is_frozen_plugin(&plugin) {
        if let Err(message) = assert_authored(&mctx, &plugin.id, AuthoredCapability::Edit) {
            return Some(provenance(&plugin, &message));
        }
        // The answer is the head's detail with the target's resources: hold now if either fails.
        plugin_detail(&mctx, ctx, &plugin)?;
        let target = format!("{}@{version}", plugin.name);
        if let Some(target) = plugin_model_rs::resolve_plugin_selector(&mctx, &target).ok()? {
            plugin_detail(&mctx, ctx, &target)?;
        }
    }
    match plugin_model_rs::versioning::rollback_plugin_version(&mctx, selector, &version) {
        Ok(head) => Some(Response::json(200, &plugin_detail(&mctx, ctx, &head)?)),
        // `rollback_plugin_version` keeps only the message of a `PluginVersionError`.
        Err(message) if message.starts_with("Plugin not found: ") => {
            Some(error(404, "not_found", &message))
        }
        Err(message) if message.ends_with(" is frozen and cannot be rolled back onto") => {
            Some(error(400, "frozen_plugin", &message))
        }
        Err(message) if message.contains(" is not a frozen version of ") => {
            Some(error(400, "version_not_frozen", &message))
        }
        // Rolled back: nothing was written.
        Err(_) => None,
    }
}

fn cut(request: &Request, selector: &str, ctx: &Ctx) -> Option<Response> {
    let version = match body_version(request) {
        Ok(version) => version,
        Err(response) => return Some(response),
    };
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let Some(plugin) = plugin_model_rs::resolve_plugin_selector(&mctx, selector).ok()? else {
        return Some(not_found(selector));
    };
    if let Err(message) = assert_authored(&mctx, &plugin.id, AuthoredCapability::Cut) {
        return Some(provenance(&plugin, &message));
    }
    match plugin_model_rs::versioning::cut_plugin_version(&mctx, &plugin.id, &version) {
        Ok(head) => Some(Response::json(
            200,
            &json!({"plugin": {
                "id": head.id,
                "name": head.name,
                "version": head.version,
                "dirty": false,
            }}),
        )),
        Err(message) => {
            let code = crate::profile_cut::version_error_code(&message, &plugin, &version)?;
            Some(error(400, code, &message))
        }
    }
}

fn patch(request: &Request, selector: &str, ctx: &Ctx) -> Option<Response> {
    let body = match object_body(request) {
        Ok(body) => body,
        Err(response) => return Some(response),
    };
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let Some(plugin) = plugin_model_rs::resolve_plugin_selector(&mctx, selector).ok()? else {
        return Some(not_found(selector));
    };
    if let Err(message) = assert_authored(&mctx, &plugin.id, AuthoredCapability::Edit) {
        return Some(provenance(&plugin, &message));
    }
    let name = match body.get("name") {
        Some(JsonValue::String(s)) => Some(emit_rs::js::trim(s)).filter(|s| !s.is_empty()),
        _ => None,
    };
    if let Some(name) = name
        && name != plugin.name
        && plugin_model_rs::get_plugin_by_name(&mctx, name, None)
            .ok()?
            .is_some()
    {
        return Some(plugin_exists(name));
    }
    // Hold before the first write if the answer cannot be built.
    plugin_detail(&mctx, ctx, &plugin)?;
    // Each field is written on its own, so an earlier one stays when a later one is refused,
    // as in the original.
    let write = || -> Result<(), String> {
        if let Some(name) = name {
            plugin_model_rs::update_plugin_name(&mctx, &plugin.id, name)?;
        }
        if let Some(JsonValue::String(description)) = body.get("description") {
            plugin_model_rs::update_plugin_description(&mctx, &plugin.id, description)?;
        }
        if let Some(tags) = strings(body.get("tags")) {
            plugin_model_rs::set_plugin_tags(&mctx, &plugin.id, &tags)?;
        }
        match body.get("default_environment_id") {
            Some(JsonValue::Null) => {
                plugin_model_rs::set_plugin_default_environment(&mctx, &plugin.id, None)?;
            }
            Some(JsonValue::String(id)) => {
                plugin_model_rs::set_plugin_default_environment(&mctx, &plugin.id, Some(id))?;
            }
            _ => {}
        }
        Ok(())
    };
    if let Err(message) = write() {
        return Some(error(400, "invalid_body", &message));
    }
    let Some(refreshed) = plugin_model_rs::get_plugin_by_id(&mctx, &plugin.id).ok()? else {
        return Some(not_found(selector));
    };
    Some(Response::json(200, &plugin_detail(&mctx, ctx, &refreshed)?))
}

fn delete(selector: &str, ctx: &Ctx) -> Option<Response> {
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let Some(plugin) = plugin_model_rs::resolve_plugin_selector(&mctx, selector).ok()? else {
        return Some(not_found(selector));
    };
    plugin_model_rs::delete_plugin(&mctx, &plugin.id).ok()?;
    Some(Response::json(
        200,
        &json!({"deleted": true, "name": plugin.name, "version": plugin.version}),
    ))
}

fn excludes(request: &Request, selector: &str, ctx: &Ctx) -> Option<Response> {
    // `readOptionalJson`: a blank body reads as `{}`, which has no `entries`.
    let text = String::from_utf8_lossy(&request.body);
    if emit_rs::js::trim(&text).is_empty() {
        return Some(invalid_body());
    }
    let body = match object_body(request) {
        Ok(body) => body,
        Err(response) => return Some(response),
    };
    let Some(entries) = strings(body.get("entries")) else {
        return Some(invalid_body());
    };
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let Some(plugin) = plugin_model_rs::resolve_plugin_selector(&mctx, selector).ok()? else {
        return Some(not_found(selector));
    };
    match plugin_model_rs::extends::set_plugin_excludes(&mctx, &plugin.id, &entries) {
        Ok(excludes) => Some(Response::json(200, &json!({"excludes": excludes}))),
        Err(message) => {
            // `ExtendsError` codes, in the order the original checks them.
            let code = if plugin.upstream.as_ref().is_none_or(|u| u.kind != "extends") {
                "not_extends"
            } else if plugin_model_rs::extends::normalize_exclude_entries(&entries).is_err() {
                "invalid_exclude"
            } else {
                "invalid_body"
            };
            Some(error(400, code, &message))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_plugin_paths_are_owned() {
        assert!(owns("/v1/library/plugins"));
        assert!(owns("/v1/library/plugins/kit/cut"));
        assert!(!owns("/v1/library/plugins-other"));
        assert!(!owns("/v1/library/resources"));
    }

    #[test]
    fn diagnostics_need_a_note_to_show() {
        assert_eq!(import_diagnostics(&json!({})), None);
        assert_eq!(
            import_diagnostics(&json!({"spec_load": {"ok": false, "skipped": [{"name": "x"}]}})),
            None
        );
        assert_eq!(
            import_diagnostics(&json!({
                "legacy_warnings": ["old", 1],
                "spec_load": {
                    "ok": false,
                    "reported": [{"field": "f", "message": "m", "extra": 1}],
                    "mcpDisabled": "why",
                },
            })),
            Some(json!({
                "ok": false,
                "skipped": [],
                "reported": [{"field": "f", "message": "m"}],
                "legacy_warnings": ["old"],
                "mcp_disabled": "why",
            }))
        );
    }
}
