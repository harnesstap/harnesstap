//! `PATCH /v1/library/plugins/:sel/attachments` of `src/agent/parity-handlers/library-plugins.ts`,
//! over `applyPluginEditScripting` (`src/services/plugin-edit.ts`).
//!
//! The original keeps what it wrote before a refused entry, so a refusal commits it too.
//!
//! A plugin attached with `sync` is fetched before the first write.

use js_json_rs::JsonValue;
use plugin_model_rs::composition::{
    AddAttachment, add_plugin_attachment, attachment_type_required_hints, remove_plugin_attachment,
    validate_plugin_attachment_type,
};
use plugin_model_rs::edit::{Scripting, apply_plugin_edit_scripting};
use plugin_model_rs::origin::{AuthoredCapability, assert_authored};
use serde_json::json;

use crate::boot::{model, open_library};
use crate::host_plugin_source::Host;
use crate::library_plugins::{
    error, invalid_body, not_found, object_body, plugin_detail, provenance,
};
use crate::resource_sync::SidecarHost;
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

    // A detail that cannot be built stops here, before the writes.
    plugin_detail(&mctx, ctx, &plugin)?;
    let sources = Host::of(ctx);
    let host = SidecarHost {
        host: &sources,
        mctx: &mctx,
        fetched: Default::default(),
    };
    let is_plugin = |kind: Option<&str>| kind.is_some_and(|k| k.starts_with("plugin"));
    for entry in adds
        .iter()
        .filter(|e| e.sync && is_plugin(e.kind.as_deref()))
    {
        let _ = host.prepare(&entry.selector, entry.version.as_deref());
    }

    // Dropped without a commit, it rolls back.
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
        match add_plugin_attachment(&mctx, &host, &plugin, &input) {
            Ok(_) => {}
            Err(message) => {
                tx.commit().ok()?;
                return Some(patch_error(&message));
            }
        }
    }
    // `finalizePluginMembership`, which the scripting ends with.
    apply_plugin_edit_scripting(&mctx, &host, &plugin, &Scripting::default()).ok()?;
    let refreshed = plugin_model_rs::get_plugin_by_id(&mctx, &plugin.id).ok()??;
    let detail = plugin_detail(&mctx, ctx, &refreshed)?;
    tx.commit().ok()?;
    Some(Response::json(200, &detail))
}

#[cfg(test)]
mod tests {
    use crate::test_support::Home;

    fn library(name: &str) -> Home {
        let home = Home::new(name);
        home.sql(
            "INSERT INTO plugins (id, name, version, origin, created_at, updated_at) VALUES
               ('p1', 'kit', '1.0.0', 'authored', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
               ('p2', 'dep', '1.0.0', 'authored', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');",
        );
        home
    }

    const TARGET: &str = "/v1/library/plugins/kit/attachments";

    #[test]
    fn a_marketplace_plugin_is_attached_and_synced() {
        let home = library("plugin-attachments");
        crate::library_resource_sync::tests::marketplace(&home);
        let body = r#"{"add":[{"selector":"tool@market","type":"plugin","sync":true}]}"#;
        let (status, answer) = home.json("PATCH", TARGET, body);
        assert_eq!(status, 200, "{answer}");
        let count =
            "SELECT COUNT(*) FROM resources WHERE origin_ref = 'tool@market' AND type = 'skill'";
        assert_eq!(home.count(count), 1);
        assert!(
            home.at(".harnesstap/cache/packages/host-plugin/market/tool/1.0.0")
                .is_dir()
        );
    }

    #[test]
    fn an_authored_plugin_has_nothing_to_sync() {
        let home = library("plugin-attachments-authored");
        let body = r#"{"add":[{"selector":"dep","type":"plugin","sync":true}]}"#;
        let (status, answer) = home.json("PATCH", TARGET, body);
        assert_eq!(status, 400, "{answer}");
    }
}
