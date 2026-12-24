//! `POST /v1/library/plugins/:sel/fork`, `/duplicate`, `/detach` and `/detach/undo` of
//! `src/agent/parity-handlers/library-plugins.ts`, over `plugin-fork.ts` and
//! `plugin-duplicate.ts`.
//!
//! Held (`None`, nothing written): a detach that would go through and the undo of one (the
//! original keeps what an undo needs in its own memory), and what the library cannot answer.

use js_json_rs::JsonValue;
use plugin_model_rs::extends::{
    assert_no_extends_cycle, catalog_upstream_base, list_composed_items,
};
use plugin_model_rs::fork::{ForkError, ForkOptions, fork_plugin};
use plugin_model_rs::upstream::{
    PluginUpstream, build_upstream, format_upstream_label, set_plugin_upstream,
};
use plugin_model_rs::{CreatePluginInput, Plugin};
use serde_json::json;

use crate::boot::{model, open_library};
use crate::library_plugins::{error, invalid_body, not_found, optional_json, plugin_exists};
use crate::{Ctx, Request, Response};

/// `forkErrorResponse`; `None` holds what the database refused.
fn fork_error(failure: ForkError) -> Option<Response> {
    Some(match failure {
        ForkError::NotFound(message) => error(404, "not_found", &message),
        ForkError::AlreadyAuthored { message, .. } => error(400, "already_authored", &message),
        ForkError::PluginExists { message, .. } => error(409, "plugin_exists", &message),
        ForkError::Database(_) => return None,
    })
}

pub(crate) fn fork(request: &Request, selector: &str, ctx: &Ctx) -> Option<Response> {
    let body = match optional_json(request) {
        Ok(body) => body,
        Err(response) => return Some(response),
    };
    let as_name = match (&body, body.get("as")) {
        (JsonValue::Null, _) | (JsonValue::Object(_), None) => None,
        (JsonValue::Object(_), Some(JsonValue::String(name))) => Some(name.as_str()),
        _ => return Some(invalid_body()),
    };
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    match fork_plugin(&mctx, selector, as_name, &ForkOptions::default()) {
        Ok(fork) => Some(Response::json(
            200,
            &json!({
                "name": fork.plugin.name,
                "version": fork.plugin.version,
                "origin": "authored",
                "forked_from": fork.forked_from,
                "upstream": fork.upstream,
            }),
        )),
        Err(failure) => fork_error(failure),
    }
}

fn duplicated(plugin: &Plugin, mode: &str, linked_to: &str, upstream: &PluginUpstream) -> Response {
    Response::json(
        200,
        &json!({
            "name": plugin.name,
            "version": plugin.version,
            "mode": mode,
            "linked_to": linked_to,
            "upstream": upstream,
        }),
    )
}

pub(crate) fn duplicate(request: &Request, selector: &str, ctx: &Ctx) -> Option<Response> {
    let body = match optional_json(request) {
        Ok(body) => body,
        Err(response) => return Some(response),
    };
    let name = match (&body, body.get("name")) {
        (JsonValue::Null, _) | (JsonValue::Object(_), None) => None,
        (JsonValue::Object(_), Some(JsonValue::String(name))) => Some(name.as_str()),
        _ => return Some(invalid_body()),
    };
    let copy = match body.get("mode") {
        None => false,
        Some(JsonValue::String(mode)) if mode == "inherit" => false,
        Some(JsonValue::String(mode)) if mode == "copy" => true,
        Some(_) => return Some(invalid_body()),
    };
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    if copy {
        let options = ForkOptions {
            allow_authored: true,
            default_suffix: Some("-copy"),
        };
        return match fork_plugin(&mctx, selector, name, &options) {
            Ok(fork) => Some(duplicated(
                &fork.plugin,
                "copy",
                &fork.forked_from,
                &fork.upstream,
            )),
            Err(failure) => fork_error(failure),
        };
    }

    let Some(source) = plugin_model_rs::resolve_plugin_selector(&mctx, selector).ok()? else {
        return Some(not_found(selector));
    };
    let name = match name.map(emit_rs::js::trim).filter(|n| !n.is_empty()) {
        Some(name) => name.to_owned(),
        None => format!("{}-copy", source.name),
    };
    if plugin_model_rs::get_plugin_by_name(&mctx, &name, None)
        .ok()?
        .is_some()
    {
        return Some(plugin_exists(&name));
    }
    let base = catalog_upstream_base(&source).unwrap_or_else(|| source.name.clone());
    let upstream = build_upstream("extends", &base, &source.version);
    let child = Plugin {
        id: String::new(),
        name: name.clone(),
        upstream: None,
        ..source.clone()
    };
    if let Err(message) = assert_no_extends_cycle(&mctx, &child, &upstream, Some(&source.id)) {
        return extends_error(&message);
    }
    let created = plugin_model_rs::transaction(&mctx, || {
        let created = plugin_model_rs::create_plugin(
            &mctx,
            &CreatePluginInput {
                name,
                version: Some("1.0.0".to_owned()),
                description: Some(source.description.clone()),
                tags: Some(source.tags.clone()),
                needs: source.needs.clone(),
                origin: Some("authored".to_owned()),
                ..CreatePluginInput::default()
            },
        )?;
        set_plugin_upstream(&mctx, &created.id, &upstream, &source.id)?;
        Ok(created)
    })
    .ok()?;
    let linked_to = format_upstream_label(&upstream);
    Some(duplicated(&created, "inherit", &linked_to, &upstream))
}

/// `forkErrorResponse` for an `ExtendsError` on a link; `None` for any other failure.
fn extends_error(message: &str) -> Option<Response> {
    if message.ends_with(" is a cycle.") || message.contains(" cannot extend itself (") {
        Some(error(400, "cycle", message))
    } else {
        None
    }
}

pub(crate) fn detach(selector: &str, ctx: &Ctx) -> Option<Response> {
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let Some(plugin) = plugin_model_rs::resolve_plugin_selector(&mctx, selector).ok()? else {
        return Some(not_found(selector));
    };
    if plugin.upstream.as_ref().is_none_or(|u| u.kind != "extends") {
        return Some(error(
            400,
            "not_extends",
            &format!(
                "{} does not keep in sync with a parent; there is nothing to detach.",
                plugin.name
            ),
        ));
    }
    let message = list_composed_items(&mctx, &plugin.id).err()?;
    if message == plugin_model_rs::extends::parent_missing_error(&plugin) {
        return Some(error(409, "parent_missing", &message));
    }
    extends_error(&message)
}

pub(crate) fn detach_undo(request: &Request, selector: &str, ctx: &Ctx) -> Option<Response> {
    let body = match optional_json(request) {
        Ok(body) => body,
        Err(response) => return Some(response),
    };
    if !matches!(body.get("undo_token"), Some(JsonValue::String(t)) if !t.is_empty()) {
        return Some(error(400, "invalid_body", "undo_token is required"));
    }
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    match plugin_model_rs::resolve_plugin_selector(&mctx, selector).ok()? {
        None => Some(not_found(selector)),
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::test_support::Home;

    #[test]
    fn a_detach_and_its_undo_are_held() {
        let home = Home::new("plugin-detach");
        home.sql(
            "INSERT INTO plugins (id, name, version, origin, created_at, updated_at, upstream_kind,
               upstream_ref, upstream_version_at_link) VALUES
               ('p1', 'base', '1.0.0', 'authored', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '', '', ''),
               ('p2', 'kid', '1.0.0', 'authored', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 'extends', 'base', '1.0.0');",
        );
        let kid = "/v1/library/plugins/kid";
        assert_eq!(home.held("POST", &format!("{kid}/detach"), ""), None);
        let undo = r#"{"undo_token":"t"}"#;
        assert_eq!(home.held("POST", &format!("{kid}/detach/undo"), undo), None);
        assert_eq!(
            home.call("POST", "/v1/library/plugins/base/detach", ""),
            Some(400)
        );
    }
}
