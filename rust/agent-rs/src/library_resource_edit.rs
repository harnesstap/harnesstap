//! `PATCH` and `DELETE /v1/library/resources/:selector` (`handlePatch` and `handleDelete` in
//! `src/agent/parity-handlers/resource-mutate.ts`).
//!
//! Held (`None`, the original answers), before any write: a delete that would remove or edit
//! files (`library_and_disk` with something on disk), or that asks for the plan of a `plugin`.

use js_json_rs::JsonValue;
use models_rs::resource::{
    RESOURCE_EXISTS, ResolveMode, ResourceLookup, ResourceUpdate, delete_resource,
    resolve_resource, update_resource,
};
use models_rs::resource_materialization::delete_resource_materializations;
use serde_json::{Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_text;
use crate::boot::{model, open_library};
use crate::health::resolve_home_root_in;
use crate::library_resource_delete_plan::plan_resource_disk_deletion;
use crate::library_resource_files::{
    decode_uri_component, invalid_selector, lookup, match_entry, not_found,
    parse_untracked_selector,
};
use crate::{Ctx, Request, Response};

const PREFIX: &str = "/v1/library/resources/";

/// `^/v1/library/resources/([^/]+)$`.
pub(crate) fn owns(pathname: &str) -> bool {
    pathname
        .strip_prefix(PREFIX)
        .is_some_and(|rest| !rest.is_empty() && !rest.contains('/'))
}

pub(crate) fn handle_library_resource_edit(
    request: &Request,
    pathname: &str,
    ctx: &Ctx,
) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let raw = pathname.strip_prefix(PREFIX)?;
    // decodeSelector: a malformed escape keeps the raw text.
    let selector = decode_uri_component(raw).unwrap_or_else(|| raw.to_owned());
    let trimmed = emit_rs::js::trim(&selector);
    if trimmed.is_empty() {
        return Some(invalid_selector());
    }
    if parse_untracked_selector(trimmed).is_some()
        || crate::codync_skills::parse_selector(trimmed).is_some()
    {
        return Some(missing(trimmed));
    }
    let body = match object_or_empty(request) {
        Ok(body) => body,
        Err(answer) => return Some(answer),
    };
    if request.method == "PATCH" {
        patch(trimmed, &body, ctx)
    } else {
        delete(trimmed, &body, ctx)
    }
}

pub(crate) fn missing(trimmed: &str) -> Response {
    not_found(&format!("Resource not found: {trimmed}"))
}

pub(crate) fn error(status: u16, code: &str, message: &str) -> Response {
    Response::json(status, &json!({"error": code, "message": message}))
}

/// `readJsonObject`: a blank body is an empty object.
pub(crate) fn object_or_empty(request: &Request) -> Result<JsonValue, Response> {
    let text = request_text(request);
    if emit_rs::js::trim(&text).is_empty() {
        return Ok(JsonValue::Null);
    }
    match js_json_rs::parse(&text) {
        Ok(body @ JsonValue::Object(_)) => Ok(body),
        _ => Err(error(
            400,
            "invalid_json",
            "Request body must be a JSON object",
        )),
    }
}

/// `optionalPatchString`: `Err` for a value that is there and not a string.
fn optional_string(body: &JsonValue, key: &str) -> Result<Option<String>, ()> {
    match body.get(key) {
        None => Ok(None),
        Some(JsonValue::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(()),
    }
}

fn patch(trimmed: &str, body: &JsonValue, ctx: &Ctx) -> Option<Response> {
    if ["type", "origin_kind", "origin_ref", "source"]
        .iter()
        .any(|key| body.get(key).is_some())
    {
        return Some(error(
            400,
            "invalid_body",
            "type, origin, and path cannot be changed",
        ));
    }
    let (Ok(name), Ok(description), Ok(content)) = (
        optional_string(body, "name"),
        optional_string(body, "description"),
        optional_string(body, "content"),
    ) else {
        return Some(error(
            400,
            "invalid_body",
            "name, description, and content must be strings",
        ));
    };
    if name.is_none() && description.is_none() && content.is_none() {
        return Some(error(
            400,
            "invalid_body",
            "No updatable fields were provided",
        ));
    }
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let resource = match lookup(&mctx, trimmed)? {
        Ok(resource) => resource,
        Err(answer) => return Some(answer),
    };
    let update = ResourceUpdate {
        name,
        description,
        content,
        metadata: None,
    };
    // Dropped without a commit, it rolls back.
    let transaction = db.conn.unchecked_transaction().ok()?;
    match update_resource(&mctx, &resource.id, &update) {
        Ok(Some(updated)) => {
            transaction.commit().ok()?;
            let mut summary = match_entry(&updated);
            summary["description"] = json!(updated.description);
            summary["content"] = json!(updated.content);
            Some(Response::json(200, &json!({"resource": summary})))
        }
        // Only an id that is a ULID is found again by id.
        Ok(None) => Some(missing(trimmed)),
        Err(message) if message == RESOURCE_EXISTS => {
            Some(error(409, "resource_exists", RESOURCE_EXISTS))
        }
        Err(_) => None,
    }
}

/// `parseBool(value, false)`.
pub(crate) fn is_forced(value: Option<&JsonValue>) -> bool {
    match value {
        Some(JsonValue::Bool(on)) => *on,
        Some(JsonValue::String(text)) => text == "true" || text == "1",
        _ => false,
    }
}

fn delete(trimmed: &str, body: &JsonValue, ctx: &Ctx) -> Option<Response> {
    let mode = match body.get("mode") {
        None | Some(JsonValue::Null) => "library",
        Some(JsonValue::String(mode)) if mode == "library" => "library",
        Some(JsonValue::String(mode)) if mode == "library_and_disk" => "library_and_disk",
        Some(_) => {
            return Some(error(
                400,
                "invalid_mode",
                "mode must be \"library\" or \"library_and_disk\"",
            ));
        }
    };
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let resource = match lookup(&mctx, trimmed)? {
        Ok(resource) => resource,
        Err(answer) => return Some(answer),
    };
    if mode == "library_and_disk" {
        // The plan looks the resource up again by id and fails where that finds nothing.
        if resource.resource_type == "plugin"
            || !matches!(
                resolve_resource(&mctx, &resource.id, ResolveMode::Display).ok()?,
                ResourceLookup::Found { .. }
            )
        {
            return None;
        }
        let home = resolve_home_root_in(ctx.env);
        let mut plan = plan_resource_disk_deletion(&mctx, &resource, &home)?;
        crate::library_resource_delete_plan::protect_codync_locations(&mut plan, ctx);
        let is_empty = |key: &str| plan[key].as_array().is_some_and(Vec::is_empty);
        if !is_empty("blockers") {
            return Some(refused(
                "delete_blocked",
                "Disk deletion is blocked by protected or ambiguous locations",
                "blockers",
                &plan,
            ));
        }
        if !is_empty("confirmations") && !is_forced(body.get("force")) {
            return Some(refused(
                "delete_needs_confirmation",
                "On-disk copy differs from the library. Pass force to delete the disk copy anyway.",
                "confirmations",
                &plan,
            ));
        }
        if !is_empty("locations") {
            return None;
        }
    }
    // Dropped without a commit, it rolls back.
    let transaction = db.conn.unchecked_transaction().ok()?;
    if !delete_resource(&mctx, &resource.id).ok()? {
        return Some(missing(trimmed));
    }
    delete_resource_materializations(&mctx, &resource.id).ok()?;
    transaction.commit().ok()?;
    Some(Response::json(
        200,
        &json!({
            "deleted": true,
            "mode": mode,
            "resource": match_entry(&resource),
            "deleted_files": [],
            "edited_files": [],
            "skipped_locations": [],
        }),
    ))
}

/// A 409 that names what stands in the way, with the whole plan.
fn refused(code: &str, message: &str, reasons: &str, plan: &Value) -> Response {
    let mut out = json!({"error": code, "message": message});
    out[reasons] = plan[reasons].clone();
    out["plan"] = plan.clone();
    Response::json(409, &out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Home;

    #[test]
    fn only_a_single_segment_is_owned() {
        assert!(owns("/v1/library/resources/a%2Fb"));
        assert!(!owns("/v1/library/resources/"));
        assert!(!owns("/v1/library/resources/a/files"));
    }

    #[test]
    fn a_delete_that_would_touch_the_disk_is_held() {
        let home = Home::new("resource-delete-disk");
        let root = home.dot().join("root");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("r.md"), "text").unwrap();
        let root = root.to_string_lossy().into_owned();
        home.sql(&format!(
            "INSERT INTO resources (id, type, name, created_at, updated_at)
               VALUES ('01JDP000000000000000000001', 'rule', 'r', '', '');
             INSERT INTO resource_materializations (id, resource_id, scope, root_path, platform_id,
               path, action, ownership_key, generated_hash, managed_container, created_at, updated_at)
               VALUES ('m1', '01JDP000000000000000000001', 'global', '{root}', 'claude-code',
               'r.md', 'delete-file', 'rule:r', 'sha256:other', 0, '', '');"
        ));
        let target = "/v1/library/resources/01JDP000000000000000000001";
        // A copy that changed since needs a confirmation, which is an answer.
        let body = r#"{"mode":"library_and_disk"}"#;
        assert_eq!(home.held("DELETE", target, body), Some(409));
        let body = r#"{"mode":"library_and_disk","force":true}"#;
        assert_eq!(home.held("DELETE", target, body), None);
        assert_eq!(home.call("DELETE", target, ""), Some(200));
    }
}
