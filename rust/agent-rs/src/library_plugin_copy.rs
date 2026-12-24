//! `POST /v1/library/plugins/:sel/fork`, `/duplicate`, `/detach` and `/detach/undo` of
//! `src/agent/parity-handlers/library-plugins.ts`, over `plugin-fork.ts` and
//! `plugin-duplicate.ts`.
//!
//! `None` is a library that cannot answer; nothing is written then.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use js_json_rs::JsonValue;
use plugin_model_rs::extends::{
    ComposedItem, assert_no_extends_cycle, catalog_upstream_base, list_composed_items,
    list_plugin_excludes, write_plugin_excludes,
};
use plugin_model_rs::fork::{ForkError, ForkOptions, fork_plugin};
use plugin_model_rs::upstream::{
    PluginUpstream, build_upstream, format_upstream_label, set_plugin_upstream,
};
use plugin_model_rs::versioning::{mark_plugin_clean, mark_plugin_dirty};
use plugin_model_rs::{CreatePluginInput, Plugin};
use serde_json::json;

use crate::boot::{model, open_library};
use crate::library_plugins::{error, invalid_body, not_found, optional_json, plugin_exists};
use crate::state::locked;
use crate::{Ctx, Request, Response};

/// `DETACH_UNDO_TTL_MS`.
const UNDO_LIMIT: Duration = Duration::from_secs(10 * 60);

/// What the undo of each detach needs, by plugin id (`detachUndoSnapshots`).
#[derive(Default)]
pub(crate) struct DetachUndos(Mutex<HashMap<String, DetachUndo>>);

/// `DetachUndoSnapshot`.
#[derive(Clone)]
struct DetachUndo {
    token: String,
    upstream: PluginUpstream,
    upstream_plugin_id: String,
    excludes: Vec<String>,
    own_order: Vec<String>,
    added: Vec<String>,
    was_dirty: bool,
    working: Option<WorkingSnapshot>,
    made: Instant,
}

/// The row of `plugin_working_snapshots`: source version, payload, creation date.
type WorkingSnapshot = (String, String, String);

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
    let upstream = plugin.upstream.clone()?;
    let items = match list_composed_items(&mctx, &plugin.id) {
        Ok(items) => items,
        Err(message) if message == plugin_model_rs::extends::parent_missing_error(&plugin) => {
            return Some(error(409, "parent_missing", &message));
        }
        Err(message) => return extends_error(&message),
    };
    let undo = detach_from_parent(&mctx, &plugin, upstream.clone(), &items).ok()?;
    let answer = json!({
        "name": plugin.name,
        "upstream": PluginUpstream { kind: "fork".to_owned(), ..upstream },
        "materialized": undo.added.len(),
        "hidden_cleared": undo.excludes,
        "undo_token": undo.token,
    });
    let mut undos = locked(&ctx.state.detaches.0);
    undos.retain(|_, undo| undo.made.elapsed() < UNDO_LIMIT);
    undos.insert(plugin.id, undo);
    Some(Response::json(200, &answer))
}

/// `detachPlugin`'s writes, in one transaction: the parent's items become the plugin's own.
fn detach_from_parent(
    mctx: &models_rs::Ctx,
    plugin: &Plugin,
    upstream: PluginUpstream,
    items: &[ComposedItem],
) -> Result<DetachUndo, String> {
    plugin_model_rs::transaction(mctx, || {
        let own_order: Vec<String> = plugin_model_rs::get_plugin_resources(mctx, &plugin.id)?
            .into_iter()
            .map(|own| own.resource.id)
            .collect();
        let conn = &mctx.db.conn;
        let upstream_plugin_id = conn
            .query_row(
                "SELECT upstream_plugin_id FROM plugins WHERE id = ?",
                [&plugin.id],
                |row| row.get::<_, Option<String>>(0),
            )
            .map_err(|e| e.to_string())?
            .unwrap_or_default();
        let working = conn
            .prepare(
                "SELECT source_version, payload, created_at FROM plugin_working_snapshots
                 WHERE plugin_id = ?",
            )
            .and_then(|mut found| {
                found
                    .query_map([&plugin.id], |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                    })?
                    .next()
                    .transpose()
            })
            .map_err(|e| e.to_string())?;
        let excludes = list_plugin_excludes(mctx, &plugin.id)?;
        mark_plugin_dirty(mctx, &plugin.id)?;
        let mut held: HashSet<&str> = own_order.iter().map(String::as_str).collect();
        let mut added = Vec::new();
        for ComposedItem { resource, source } in items {
            let id = resource.resource.id.as_str();
            if *source != "parent" || !held.insert(id) {
                continue;
            }
            let scope = serde_json::to_value(&resource.harness_scope).map_err(|e| e.to_string())?;
            plugin_model_rs::add_resource_to_plugin(mctx, &plugin.id, id, Some(&scope))?;
            added.push(id.to_owned());
        }
        let order: Vec<&str> = items
            .iter()
            .map(|item| item.resource.resource.id.as_str())
            .collect();
        plugin_model_rs::set_plugin_resource_order(mctx, &plugin.id, &order)?;
        let fork = PluginUpstream {
            kind: "fork".to_owned(),
            ..upstream.clone()
        };
        set_plugin_upstream(mctx, &plugin.id, &fork, &upstream_plugin_id)?;
        write_plugin_excludes::<&str>(mctx, &plugin.id, &[])?;
        Ok(DetachUndo {
            token: uuid::Uuid::new_v4().to_string(),
            upstream,
            upstream_plugin_id,
            excludes,
            own_order,
            added,
            was_dirty: plugin.dirty,
            working,
            made: Instant::now(),
        })
    })
}

pub(crate) fn detach_undo(request: &Request, selector: &str, ctx: &Ctx) -> Option<Response> {
    let body = match optional_json(request) {
        Ok(body) => body,
        Err(response) => return Some(response),
    };
    let token = match body.get("undo_token") {
        Some(JsonValue::String(token)) if !token.is_empty() => token,
        _ => return Some(error(400, "invalid_body", "undo_token is required")),
    };
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let Some(plugin) = plugin_model_rs::resolve_plugin_selector(&mctx, selector).ok()? else {
        return Some(not_found(selector));
    };
    let mut undos = locked(&ctx.state.detaches.0);
    let undo = undos.get(&plugin.id).filter(|undo| {
        undo.token == *token
            && undo.made.elapsed() < UNDO_LIMIT
            && plugin
                .upstream
                .as_ref()
                .is_some_and(|u| u.kind == "fork" && u.reference == undo.upstream.reference)
    });
    let Some(undo) = undo else {
        let message = format!("Undo is no longer available for {}.", plugin.name);
        return Some(error(409, "undo_expired", &message));
    };
    reattach(&mctx, &plugin, undo).ok()?;
    let answer = json!({ "name": plugin.name, "upstream": undo.upstream });
    undos.remove(&plugin.id);
    Some(Response::json(200, &answer))
}

/// `undoDetachPlugin`'s writes, in one transaction. No resource is deleted.
fn reattach(mctx: &models_rs::Ctx, plugin: &Plugin, undo: &DetachUndo) -> Result<(), String> {
    plugin_model_rs::transaction(mctx, || {
        for id in &undo.added {
            plugin_model_rs::remove_resource_from_plugin(mctx, &plugin.id, id)?;
        }
        plugin_model_rs::set_plugin_resource_order(mctx, &plugin.id, &undo.own_order)?;
        set_plugin_upstream(mctx, &plugin.id, &undo.upstream, &undo.upstream_plugin_id)?;
        write_plugin_excludes(mctx, &plugin.id, &undo.excludes)?;
        if undo.was_dirty {
            return Ok(());
        }
        mark_plugin_clean(mctx, &plugin.id)?;
        mctx.db.run(
            "DELETE FROM plugin_working_snapshots WHERE plugin_id = ?",
            [&plugin.id],
        )?;
        if let Some((version, payload, created)) = &undo.working {
            mctx.db.run(
                "INSERT INTO plugin_working_snapshots (plugin_id, source_version, payload, created_at)
                 VALUES (?, ?, ?, ?)",
                [&plugin.id, version, payload, created],
            )?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::state::AgentState;
    use crate::test_support::Home;

    fn home(name: &str) -> Home {
        let home = Home::new(name);
        let at = "'2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'";
        home.sql(&format!(
            "INSERT INTO plugins (id, name, version, origin, created_at, updated_at, upstream_kind,
               upstream_ref, upstream_version_at_link, upstream_plugin_id) VALUES
               ('p1', 'base', '1.0.0', 'authored', {at}, '', '', '', ''),
               ('p2', 'kid', '1.0.0', 'authored', {at}, 'extends', 'base', '1.0.0', 'p1');
             INSERT INTO resources (id, type, name, namespace, content, created_at, updated_at) VALUES
               ('r1', 'command', 'one', '', 'a', {at}),
               ('r2', 'command', 'two', '', 'b', {at}),
               ('r3', 'command', 'three', '', 'c', {at});
             INSERT INTO plugin_resources (plugin_id, resource_id, \"order\") VALUES
               ('p1', 'r1', 0), ('p1', 'r2', 1), ('p2', 'r3', 0);
             INSERT INTO plugin_excludes (plugin_id, entry, created_at)
               VALUES ('p2', 'command:two', '2026-01-01T00:00:00.000Z');",
        ));
        home
    }

    const DETACH: &str = "/v1/library/plugins/kid/detach";
    const UNDO: &str = "/v1/library/plugins/kid/detach/undo";

    #[test]
    fn a_detach_is_undone_once() {
        let home = home("plugin-detach");
        let state = AgentState::default();
        let without_dates = |rows: Option<Vec<String>>| {
            let mut rows = rows.unwrap();
            rows.retain(|row| !row.contains("T"));
            rows
        };
        let before = without_dates(home.rows());
        let (status, body) = home.send(&state, "POST", DETACH, &json!({}));
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["upstream"]["kind"], "fork");
        assert_eq!(body["materialized"], 1);
        assert_eq!(body["hidden_cleared"], json!(["command:two"]));
        let (_, detail) = home.send(&state, "GET", "/v1/library/plugins/kid", &Value::Null);
        assert_eq!(detail["resources"].as_array().unwrap().len(), 2, "{detail}");
        let wrong = json!({"undo_token": "other"});
        assert_eq!(home.send(&state, "POST", UNDO, &wrong).0, 409);
        let token = json!({"undo_token": body["undo_token"]});
        assert_eq!(
            home.send(&AgentState::default(), "POST", UNDO, &token).0,
            409
        );
        let (status, body) = home.send(&state, "POST", UNDO, &token);
        assert_eq!(
            (status, &body["upstream"]["kind"]),
            (200, &json!("extends"))
        );
        assert_eq!(without_dates(home.rows()), before);
        assert_eq!(home.send(&state, "POST", UNDO, &token).0, 409);
    }

    #[test]
    fn a_detach_needs_a_parent() {
        let home = home("plugin-detach-refused");
        assert_eq!(
            home.held("POST", "/v1/library/plugins/base/detach", ""),
            Some(400)
        );
        assert_eq!(
            home.held("POST", "/v1/library/plugins/none/detach", ""),
            Some(404)
        );
        home.sql("DELETE FROM plugins WHERE id = 'p1'");
        assert_eq!(home.held("POST", DETACH, ""), Some(409));
        assert_eq!(home.held("POST", UNDO, "{}"), Some(400));
    }
}
