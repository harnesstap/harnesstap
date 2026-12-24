//! `POST /v1/library/resources` (`handleLibraryResourceCreate` in
//! `src/agent/profile-library-handlers.ts`, with `validateResourceMetadata` and
//! `METADATA_KEYS_BY_TYPE`): a manual material resource added to the library.
//!
//! Answered: every body check in the original's order, the 409 for a key already taken, and
//! the create (`createResource`, `models_rs::resource::create_resource`). Held (`None`, the
//! original answers), before any write: metadata holding a number that is not finite
//! (`JSON.stringify` writes `null`), a string holding U+FFFD (it may come from a lone surrogate
//! the original keeps), and a library that cannot be read or written.

use emit_rs::js::{ordered_entries, trim};
use js_json_rs::JsonValue;
use models_rs::resource::{UpsertResourceInput, create_resource, find_resource_by_key};
use serde_json::{Map, Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::{Ctx, Request, Response};

/// `MATERIAL_RESOURCE_TYPES` with `METADATA_KEYS_BY_TYPE`.
const METADATA_KEYS_BY_TYPE: [(&str, &[&str]); 10] = [
    ("instruction", &[]),
    ("skill", &["scripts", "references", "companions"]),
    ("rule", &["globs", "always_apply"]),
    (
        "mcp_server",
        &[
            "transport",
            "command",
            "url",
            "args",
            "env",
            "headers",
            "connection_type",
            "env_file",
            "auth",
        ],
    ),
    ("permission", &["action", "pattern"]),
    (
        "hook",
        &[
            "event",
            "script",
            "commandWindows",
            "timeout",
            "matcher",
            "hook_entry",
        ],
    ),
    (
        "agent",
        &[
            "model",
            "reasoning_effort",
            "sandbox_mode",
            "readonly",
            "is_background",
            "extra",
            "wire_format",
        ],
    ),
    ("command", &[]),
    ("env_var", &["key", "value"]),
    ("model_config", &["model", "provider"]),
];

fn bad_request(error: &str, message: &str) -> Response {
    Response::json(400, &json!({ "error": error, "message": message }))
}

/// `requireMetadataString`.
fn require_string(metadata: &Map<String, Value>, key: &str) -> Option<String> {
    match metadata.get(key) {
        Some(Value::String(s)) if !trim(s).is_empty() => None,
        _ => Some(format!("{key} is required")),
    }
}

/// `validateResourceMetadata`.
fn validate_metadata(kind: &str, content: &str, metadata: &Map<String, Value>) -> Option<String> {
    match kind {
        "instruction" | "skill" | "rule" | "agent" | "command" => trim(content)
            .is_empty()
            .then(|| "content is required".to_owned()),
        "permission" => {
            if !matches!(
                metadata.get("action").and_then(Value::as_str),
                Some("allow" | "deny" | "ask")
            ) {
                return Some("action must be one of: allow, deny, ask".to_owned());
            }
            require_string(metadata, "pattern")
        }
        "env_var" => require_string(metadata, "key").or_else(|| require_string(metadata, "value")),
        "hook" => require_string(metadata, "event").or_else(|| require_string(metadata, "script")),
        "mcp_server" => match metadata.get("transport").and_then(Value::as_str) {
            Some("stdio") => require_string(metadata, "command"),
            Some("http") => require_string(metadata, "url"),
            _ => Some("transport must be stdio or http".to_owned()),
        },
        "model_config" => require_string(metadata, "model"),
        other => unreachable!("not a material resource type: {other}"),
    }
}

fn holds_fffd(value: &Value) -> bool {
    match value {
        Value::String(s) => s.contains('\u{FFFD}'),
        Value::Array(items) => items.iter().any(holds_fffd),
        Value::Object(map) => map
            .iter()
            .any(|(k, v)| k.contains('\u{FFFD}') || holds_fffd(v)),
        _ => false,
    }
}

pub(crate) fn handle_library_resource_create(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let Some(body) = request_json(request) else {
        return Some(bad_request("invalid_json", "Request body must be JSON"));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return Some(bad_request(
            "invalid_body",
            "Request body must be an object",
        ));
    }
    let Some((kind, allowed)) = (match body.get("type") {
        Some(JsonValue::String(t)) => METADATA_KEYS_BY_TYPE.iter().find(|(k, _)| k == t),
        _ => None,
    }) else {
        let types: Vec<&str> = METADATA_KEYS_BY_TYPE.iter().map(|(k, _)| *k).collect();
        return Some(bad_request(
            "invalid_type",
            &format!("type must be one of: {}", types.join(", ")),
        ));
    };
    let name = match body.get("name") {
        Some(JsonValue::String(n)) if !trim(n).is_empty() => trim(n).to_owned(),
        _ => return Some(bad_request("invalid_body", "name is required")),
    };
    let text = |key: &str| match body.get(key) {
        Some(JsonValue::String(s)) => s.clone(),
        _ => String::new(),
    };
    let (description, content) = (text("description"), text("content"));
    let metadata = match body.get("metadata") {
        Some(m @ JsonValue::Object(_)) => m.to_value()?,
        _ => Value::Object(Map::new()),
    };
    if [&name, &description, &content]
        .iter()
        .any(|s| s.contains('\u{FFFD}'))
        || holds_fffd(&metadata)
    {
        return None;
    }

    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    if find_resource_by_key(&mctx, kind, &name, "").ok()?.is_some() {
        return Some(Response::json(
            409,
            &json!({ "error": "resource_conflict", "message": format!("Resource {kind}:{name} already exists.") }),
        ));
    }
    let Value::Object(fields) = &metadata else {
        unreachable!("metadata is an object");
    };
    if let Some(message) = validate_metadata(kind, &content, fields) {
        return Some(bad_request("invalid_body", &message));
    }
    if let Some((key, _)) = ordered_entries(fields)
        .into_iter()
        .find(|(key, _)| !allowed.contains(&key.as_str()))
    {
        return Some(bad_request(
            "invalid_body",
            &format!("unknown metadata field: {key}"),
        ));
    }

    let resource = create_resource(
        &mctx,
        &UpsertResourceInput {
            resource_type: (*kind).to_owned(),
            name,
            namespace: String::new(),
            description,
            content,
            metadata,
            source: "manual".to_owned(),
            origin_kind: "manual".to_owned(),
            origin_ref: String::new(),
        },
    )
    .ok()?;
    let body = json!({ "resource": serde_json::to_value(&resource).ok()? });
    let mut response = Response::json(200, &Value::Null);
    response.body = emit_rs::json::stringify(&body, "").into_bytes();
    Some(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Metadata with an infinite number or U+FFFD holds before any write.
    #[test]
    fn unrepresentable_bodies_hold_without_writing() {
        let home = std::env::temp_dir().join(format!("agent-rs-res-create-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        let ctx = Ctx {
            token: "t",
            port: 0,
            version: "0",
            first_run: false,
            state: &Default::default(),
            env: &env,
        };
        for body in [
            r#"{"type":"hook","name":"h","metadata":{"event":"e","script":"s","timeout":1e999}}"#,
            "{\"type\":\"skill\",\"name\":\"s\u{FFFD}\",\"content\":\"c\"}",
            r#"{"type":"skill","name":"s","content":"\ud800"}"#,
            "{\"type\":\"rule\",\"name\":\"r\",\"content\":\"c\",\"metadata\":{\"globs\":[\"\u{FFFD}\"]}}",
        ] {
            let request = Request {
                method: "POST".into(),
                target: "/v1/library/resources".into(),
                headers: vec![("Authorization".into(), "Bearer t".into())],
                body: body.as_bytes().to_vec(),
            };
            assert_eq!(crate::handle(&request, &ctx), None, "{body}");
        }
        assert!(!home.join(".harnesstap").exists());
        std::fs::remove_dir_all(&home).unwrap();
    }
}
