//! `GET /v1/updates` and `POST /v1/updates/:plugin/dismiss` (`src/agent/parity-handlers/updates.ts`,
//! `listUpdates` in `src/services/upstream-check-runner.ts`, `dismissUpstreamUpdate` in
//! `src/services/upstream-check.ts`).
//!
//! Held: starting a check and reading its job, which live in the original's memory and go to
//! the network, and a plugin name `decodeURIComponent` rejects.

use std::collections::{HashMap, HashSet};

use js_json_rs::JsonValue;
use plugin_model_rs::extends::list_composed_dependencies;
use plugin_model_rs::profile::is_profile_plugin;
use plugin_model_rs::{Plugin, list_plugins};
use serde_json::{Map, Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_text;
use crate::boot::{model, open_library};
use crate::library_resource_files::decode_uri_component;
use crate::status::upstream_check_summary;
use crate::{Ctx, Request, Response};

pub(crate) fn handle_updates(request: &Request, pathname: &str, ctx: &Ctx) -> Option<Response> {
    let rest = pathname.strip_prefix("/v1/updates")?;
    match request.method.as_str() {
        "GET" if rest.is_empty() => {
            if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
                return Some(denied);
            }
            let db = open_library(ctx.env).ok()?;
            Some(Response::json(200, &list_updates(&model(&db, ctx.env))?))
        }
        "POST" => {
            let plugin = rest
                .strip_prefix('/')?
                .strip_suffix("/dismiss")
                .filter(|name| !name.is_empty() && !name.contains('/'))?;
            require_agent_bearer_auth(request, ctx.token).or_else(|| dismiss(request, plugin, ctx))
        }
        _ => None,
    }
}

fn dismiss(request: &Request, raw_plugin: &str, ctx: &Ctx) -> Option<Response> {
    let text = request_text(request);
    let version = if emit_rs::js::trim(&text).is_empty() {
        None
    } else {
        let Ok(body) = js_json_rs::parse(&text) else {
            return Some(Response::json(400, &json!({"error": "invalid_json"})));
        };
        match (&body, body.get("version")) {
            (JsonValue::Object(_), None) => None,
            (JsonValue::Object(_), Some(JsonValue::String(version)))
                if !emit_rs::js::trim(version).is_empty() =>
            {
                Some(emit_rs::js::trim(version).to_owned())
            }
            _ => return Some(Response::json(400, &json!({"error": "invalid_body"}))),
        }
    };
    let plugin = decode_uri_component(raw_plugin)?;
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    // Dropped without a commit, it rolls back.
    let transaction = db.conn.unchecked_transaction().ok()?;
    let dismissed = db
        .run(
            "UPDATE upstream_checks SET dismissed_version = COALESCE(?1,
               CASE status WHEN 'update' THEN latest_in_range ELSE latest_major END)
             WHERE plugin_name = ?2 AND status IN ('update', 'major')",
            (&version, &plugin),
        )
        .ok()?;
    if dismissed == 0 {
        return Some(Response::json(
            404,
            &json!({"error": "not_found", "message": format!("No pending update for {plugin}.")}),
        ));
    }
    let updates = list_updates(&mctx)?;
    transaction.commit().ok()?;
    Some(Response::json(200, &updates))
}

/// `readUpstreamChecks`: every column, in the table's order.
fn upstream_checks(mctx: &models_rs::Ctx) -> Option<Vec<Map<String, Value>>> {
    let mut stmt = mctx
        .db
        .conn
        .prepare("SELECT * FROM upstream_checks ORDER BY plugin_name, ref")
        .ok()?;
    let columns: Vec<String> = stmt.column_names().iter().map(|&c| c.to_owned()).collect();
    stmt.query_map([], |row| {
        columns
            .iter()
            .enumerate()
            .map(|(i, name)| Ok((name.clone(), Value::String(row.get(i)?))))
            .collect()
    })
    .ok()?
    .collect::<Result<_, _>>()
    .ok()
}

/// `isPendingUpdate`: an update not set aside at that version.
fn is_pending(row: &Map<String, Value>) -> bool {
    match row["status"].as_str() {
        Some("update") => row["dismissed_version"] != row["latest_in_range"],
        Some("major") => row["dismissed_version"] != row["latest_major"],
        _ => false,
    }
}

/// `listUpdates`.
fn list_updates(mctx: &models_rs::Ctx) -> Option<Value> {
    let rows = upstream_checks(mctx)?;
    let plugins: Vec<Plugin> = list_plugins(mctx)
        .ok()?
        .into_iter()
        .filter(|plugin| plugin.frozen_at.as_deref().is_none_or(str::is_empty))
        .collect();
    let by_name: HashMap<&str, &Plugin> = plugins.iter().map(|p| (p.name.as_str(), p)).collect();
    let profiles: Vec<(&Plugin, HashSet<String>)> = plugins
        .iter()
        .filter(|plugin| is_profile_plugin(plugin))
        .map(|profile| {
            let names = list_composed_dependencies(mctx, &profile.id)
                .map(|deps| deps.into_iter().map(|d| d.name).collect())
                .unwrap_or_default();
            (profile, names)
        })
        .collect();
    let rows: Vec<Value> = rows
        .into_iter()
        .map(|mut row| {
            let name = row["plugin_name"].as_str().unwrap_or_default().to_owned();
            let reference = row["ref"].as_str().unwrap_or_default();
            // upstreamRefBase.
            let base = match reference.rfind('@') {
                Some(at) if at > 0 => reference[..at].to_owned(),
                _ => reference.to_owned(),
            };
            let plugin = by_name.get(name.as_str());
            let kind = match plugin {
                Some(Plugin {
                    upstream: Some(upstream),
                    ..
                }) => json!(upstream.kind),
                Some(plugin) if plugin.origin == "catalog" => json!("catalog"),
                _ => json!("unknown"),
            };
            let pending = is_pending(&row);
            let affected: Vec<&str> = profiles
                .iter()
                .filter(|(profile, deps)| {
                    pending
                        && (profile.name == name || deps.contains(&name) || deps.contains(&base))
                })
                .map(|(profile, _)| profile.name.as_str())
                .collect();
            row.insert("kind".into(), kind);
            row.insert("pending".into(), json!(pending));
            row.insert("profiles".into(), json!(affected));
            Value::Object(row)
        })
        .collect();
    Some(json!({"rows": rows, "summary": upstream_check_summary(mctx.db)?}))
}

#[cfg(test)]
mod tests {
    use crate::test_support::Home;

    #[test]
    fn checks_and_undecodable_names_are_held() {
        let home = Home::new("updates-held");
        home.sql("SELECT 1");
        for (method, target) in [
            ("POST", "/v1/updates/check"),
            ("GET", "/v1/updates/check/some-job"),
            ("POST", "/v1/updates/%E0%A4%A/dismiss"),
        ] {
            assert_eq!(home.held(method, target, ""), None, "{method} {target}");
        }
    }
}
