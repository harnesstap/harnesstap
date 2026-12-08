//! `GET /v1/library/resources` (`handleLibraryResources` in
//! `src/agent/profile-library-handlers.ts`).

use host_plugins_rs::resource_path::resolve_existing_resource_filesystem_path;
use models_rs::resource::{ListFilters, Resource};
use serde_json::{Map, Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::boot::{model, open_library};
use crate::health::resolve_home_root_in;
use crate::{Ctx, Request, Response};

/// `None`: the library cannot be read or a path lookup is not ported, the original answers.
pub(crate) fn handle_library_resources(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    // The original resolves relative sources against its own working folder.
    let cwd = std::env::current_dir()
        .ok()?
        .into_os_string()
        .into_string()
        .ok()?;
    let home = resolve_home_root_in(ctx.env);
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let resources = models_rs::resource::list_resources(&mctx, &ListFilters::default()).ok()?;
    let mut out = Vec::with_capacity(resources.len());
    for resource in &resources {
        let path = resolve_existing_resource_filesystem_path(&mctx, resource, None, &home, &cwd)?;
        let mut entry = json!({
            "id": resource.id,
            "name": resource.name,
            "type": resource.resource_type,
            // `?? null`: the columns are NOT NULL, so always a string.
            "namespace": resource.namespace,
            "description": resource.description,
            "source": resource.source,
            "filesystem_path": path,
            "updated_at": resource.updated_at,
            "origin_kind": resource.origin_kind,
            "origin_ref": if resource.origin_ref.is_empty() {
                Value::Null
            } else {
                Value::String(resource.origin_ref.clone())
            },
        });
        if let (Some(hook), Value::Object(map)) = (hook_inventory_wire(resource), &mut entry) {
            map.insert("hook".into(), hook);
        }
        out.push(entry);
    }
    Some(Response::json(200, &json!({ "resources": out })))
}

/// `stringField`: a string's JS trim, anything else empty.
fn string_field(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => emit_rs::js::trim(s).to_owned(),
        _ => String::new(),
    }
}

/// `hookInventoryWireFromResource` (`src/ui/hook-display.ts`).
pub(crate) fn hook_inventory_wire(resource: &Resource) -> Option<Value> {
    if resource.resource_type != "hook" {
        return None;
    }
    let metadata = resource.metadata.as_object();
    let field = |key: &str| string_field(metadata.and_then(|m| m.get(key)));
    let event = field("event");
    let mut script = field("script");
    if script.is_empty() {
        script = emit_rs::js::trim(&resource.content).to_owned();
    }
    if event.is_empty() && script.is_empty() {
        return None;
    }
    let mut wire = Map::new();
    wire.insert("event".into(), event.into());
    wire.insert("script".into(), script.into());
    let matcher = field("matcher");
    if !matcher.is_empty() {
        wire.insert("matcher".into(), matcher.into());
    }
    // hookEntryType: the `type` of a `hook_entry` object.
    let entry_type = string_field(
        metadata
            .and_then(|m| m.get("hook_entry"))
            .and_then(Value::as_object)
            .and_then(|e| e.get("type")),
    );
    if !entry_type.is_empty() {
        wire.insert("type".into(), entry_type.into());
    }
    Some(Value::Object(wire))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hook(metadata: Value, content: &str) -> Resource {
        serde_json::from_value(json!({
            "id": "r", "type": "hook", "name": "n", "description": "", "content": content,
            "metadata": metadata, "source": "", "namespace": "", "origin_kind": "manual",
            "origin_ref": "", "content_hash": "", "content_blob_ref": "",
            "created_at": "", "updated_at": "",
        }))
        .unwrap()
    }

    #[test]
    fn hook_wire_reads_metadata_then_content() {
        let wire = hook_inventory_wire(&hook(
            json!({"event": " PreToolUse ", "matcher": "Bash", "hook_entry": {"type": "command"}}),
            "  echo hi\n",
        ));
        assert_eq!(
            wire,
            Some(
                json!({"event": "PreToolUse", "script": "echo hi", "matcher": "Bash", "type": "command"})
            )
        );
        assert_eq!(hook_inventory_wire(&hook(json!(["x"]), "  ")), None);
        assert_eq!(
            hook_inventory_wire(&hook(json!({"script": 3, "hook_entry": ["command"]}), "s")),
            Some(json!({"event": "", "script": "s"}))
        );
        let mut skill = hook(Value::Null, "s");
        skill.resource_type = "skill".into();
        assert_eq!(hook_inventory_wire(&skill), None);
    }
}
