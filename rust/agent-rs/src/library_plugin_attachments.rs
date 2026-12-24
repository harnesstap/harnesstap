//! `PATCH /v1/library/plugins/:sel/attachments` of `src/agent/parity-handlers/library-plugins.ts`,
//! over `applyPluginEditScripting` (`src/services/plugin-edit.ts`).
//!
//! The original keeps what it wrote before a refused entry, so a refusal commits it too.
//!
//! Held (`None`), before the first write: a marketplace plugin (its catalog check and
//! install), a plugin attached with `sync`, and a detail that cannot be built.

use js_json_rs::JsonValue;
use plugin_model_rs::composition::{
    AddAttachment, add_plugin_attachment, attachment_type_required_hints, remove_plugin_attachment,
    validate_plugin_attachment_type,
};
use plugin_model_rs::edit::{Scripting, apply_plugin_edit_scripting};
use plugin_model_rs::origin::{AuthoredCapability, assert_authored};
use serde_json::json;

use crate::boot::{model, open_library};
use crate::library_plugins::{
    error, invalid_body, not_found, object_body, plugin_detail, provenance,
};
use crate::profile_attachments::{HELD, HeldHost, held_plugin_ref};
use crate::{Ctx, Request, Response};

/// An entry of `add` or `remove`.
struct Entry {
    selector: String,
    kind: Option<String>,
    version: Option<String>,
    embed: bool,
    sync: bool,
}

/// `parseAttachmentList`: the message it throws on a list it refuses.
fn entries(value: Option<&JsonValue>, add: bool) -> Result<Vec<Entry>, String> {
    let items = match value {
        None => return Ok(Vec::new()),
        Some(JsonValue::Array(items)) => items,
        Some(_) => return Err("invalid_body".to_owned()),
    };
    let text = |item: &JsonValue, key| match item.get(key) {
        Some(JsonValue::String(s)) => Some(s.clone()),
        _ => None,
    };
    let flag = |item: &JsonValue, key| matches!(item.get(key), Some(JsonValue::Bool(true)));
    items
        .iter()
        .map(|item| {
            let selector = text(item, "selector")
                .map(|s| emit_rs::js::trim(&s).to_owned())
                .filter(|s| !s.is_empty())
                .ok_or("invalid_body")?;
            let mut kind = text(item, "type");
            if add {
                if kind
                    .as_deref()
                    .is_none_or(|k| emit_rs::js::trim(k).is_empty())
                {
                    return Err("invalid_type".to_owned());
                }
                kind = validate_plugin_attachment_type(kind.as_deref())?;
            }
            Ok(Entry {
                selector,
                kind,
                version: text(item, "version").filter(|_| add),
                embed: add && flag(item, "embed"),
                sync: add && flag(item, "sync"),
            })
        })
        .collect()
}

/// `patchErrorResponse` for a plain `Error`.
fn patch_error(message: &str) -> Response {
    if message == "invalid_type" {
        Response::json(400, &json!({ "error": "invalid_type" }))
    } else if message.starts_with("Invalid --type") {
        error(400, "invalid_type", message)
    } else {
        error(400, "invalid_body", message)
    }
}

pub(crate) fn patch(request: &Request, selector: &str, ctx: &Ctx) -> Option<Response> {
    let body = match object_body(request) {
        Ok(body) => body,
        Err(response) => return Some(response),
    };
    let lists = entries(body.get("add"), true)
        .and_then(|adds| Ok((adds, entries(body.get("remove"), false)?)));
    let (adds, removes) = match lists {
        Ok(lists) => lists,
        Err(message) => return Some(patch_error(&message)),
    };
    if adds.is_empty() && removes.is_empty() {
        return Some(invalid_body());
    }
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let Some(plugin) = plugin_model_rs::resolve_plugin_selector(&mctx, selector).ok()? else {
        return Some(not_found(selector));
    };
    if let Err(message) = assert_authored(&mctx, &plugin.id, AuthoredCapability::Edit) {
        return Some(provenance(&plugin, &message));
    }

    let plugin_typed = |entry: &&Entry| {
        entry
            .kind
            .as_deref()
            .is_some_and(|k| k.starts_with("plugin"))
    };
    if adds
        .iter()
        .filter(plugin_typed)
        .any(|entry| entry.sync || held_plugin_ref(&entry.selector))
    {
        return None;
    }
    // A detail that cannot be built holds before the writes.
    plugin_detail(&mctx, ctx, &plugin)?;

    // Dropped without a commit, it rolls back and the original answers.
    let tx = db.conn.unchecked_transaction().ok()?;
    for entry in &removes {
        let refused = match remove_plugin_attachment(
            &mctx,
            &plugin,
            &entry.selector,
            entry.kind.as_deref(),
        ) {
            Ok((_, true)) => continue,
            Ok((message, false)) | Err(message) => message,
        };
        tx.commit().ok()?;
        // `PluginAttachmentHintError`: neither the entry nor its selector names a type.
        if refused.starts_with("Attachment type required for selector ") {
            return Some(Response::json(
                400,
                &json!({
                    "error": "invalid_attachment",
                    "message": refused,
                    "hints": attachment_type_required_hints(&entry.selector, Some(&plugin.name)),
                }),
            ));
        }
        return Some(patch_error(&refused));
    }
    for entry in &adds {
        let input = AddAttachment {
            selector: &entry.selector,
            resource_type: entry.kind.as_deref(),
            version: entry.version.as_deref(),
            embed: entry.embed,
            sync: entry.sync,
        };
        match add_plugin_attachment(&mctx, &HeldHost, &plugin, &input) {
            Ok(_) => {}
            Err(message) if message == HELD => return None,
            Err(message) => {
                tx.commit().ok()?;
                return Some(patch_error(&message));
            }
        }
    }
    // `finalizePluginMembership`, which the scripting ends with.
    apply_plugin_edit_scripting(&mctx, &HeldHost, &plugin, &Scripting::default()).ok()?;
    let refreshed = plugin_model_rs::get_plugin_by_id(&mctx, &plugin.id).ok()??;
    let detail = plugin_detail(&mctx, ctx, &refreshed)?;
    tx.commit().ok()?;
    Some(Response::json(200, &detail))
}

#[cfg(test)]
mod tests {
    use crate::test_support::Home;

    /// Each held entry follows one Rust could write.
    #[test]
    fn holds_write_nothing() {
        let home = Home::new("plugin-attachments");
        home.sql(
            "INSERT INTO plugins (id, name, version, origin, created_at, updated_at) VALUES
               ('p1', 'kit', '1.0.0', 'authored', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
               ('p2', 'dep', '1.0.0', 'authored', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
             INSERT INTO resources (id, type, name, content, created_at, updated_at) VALUES
               ('r1', 'rule', 'r1', 'R', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');",
        );
        let target = "/v1/library/plugins/kit/attachments";
        for held in [
            r#"{"selector":"x@market","type":"plugin"}"#,
            r#"{"selector":"dep","type":"plugin","sync":true}"#,
        ] {
            let body = format!(r#"{{"add":[{{"selector":"r1","type":"rule"}},{held}]}}"#);
            assert_eq!(home.held("PATCH", target, &body), Some(500), "{held}");
        }
        let body = r#"{"add":[{"selector":"r1","type":"rule"}]}"#;
        assert_eq!(home.call("PATCH", target, body), Some(200));
    }
}
