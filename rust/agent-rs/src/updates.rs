//! `GET /v1/updates` and `POST /v1/updates/:plugin/dismiss` (`src/agent/parity-handlers/updates.ts`,
//! `listUpdates` in `src/services/upstream-check-runner.ts`, `dismissUpstreamUpdate` in
//! `src/services/upstream-check.ts`).
//!
//! `POST /v1/updates/check` only opens a job ([`crate::update_jobs`]): the server then has it run.

use std::collections::{HashMap, HashSet};

use js_json_rs::JsonValue;
use plugin_model_rs::extends::list_composed_dependencies;
use plugin_model_rs::profile::is_profile_plugin;
use plugin_model_rs::{Plugin, list_plugins};
use serde_json::{Map, Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_text;
use crate::boot::{model, open_library};
use crate::library_plugins::error;
use crate::library_resource_files::decode_uri_component;
use crate::status::upstream_check_summary;
use crate::{Ctx, Request, Response};

/// `None` for a path or a method that is not one of these routes.
pub(crate) fn handle_updates(request: &Request, pathname: &str, ctx: &Ctx) -> Option<Response> {
    let rest = pathname.strip_prefix("/v1/updates")?;
    let auth = || require_agent_bearer_auth(request, ctx.token);
    match request.method.as_str() {
        "GET" if rest.is_empty() => Some(auth().unwrap_or_else(|| {
            let listed = open_library(ctx.env).and_then(|db| list_updates(&model(&db, ctx.env)));
            answered(listed.map(|list| Response::json(200, &list)))
        })),
        "GET" => {
            let id = rest.strip_prefix("/check/")?;
            if id.is_empty() || id.contains('/') {
                return None;
            }
            Some(
                auth().unwrap_or_else(|| match ctx.state.update_jobs.get(id) {
                    Some(job) => Response::json(200, &job),
                    None => Response::json(404, &json!({ "error": "not_found" })),
                }),
            )
        }
        "POST" if rest == "/check" => Some(auth().unwrap_or_else(|| {
            let job = ctx.state.update_jobs.request();
            let body = json!({ "job_id": job["job_id"], "state": job["state"] });
            Response::json(202, &body)
        })),
        "POST" => {
            let plugin = rest
                .strip_prefix('/')?
                .strip_suffix("/dismiss")
                .filter(|name| !name.is_empty() && !name.contains('/'))?;
            Some(auth().unwrap_or_else(|| answered(dismiss(request, plugin, ctx))))
        }
        _ => None,
    }
}

fn answered(result: Result<Response, String>) -> Response {
    result.unwrap_or_else(|message| error(500, "internal_error", &message))
}

fn dismiss(request: &Request, raw_plugin: &str, ctx: &Ctx) -> Result<Response, String> {
    let text = request_text(request);
    let version = if emit_rs::js::trim(&text).is_empty() {
        None
    } else {
        let Ok(body) = js_json_rs::parse(&text) else {
            return Ok(Response::json(400, &json!({"error": "invalid_json"})));
        };
        match (&body, body.get("version")) {
            (JsonValue::Object(_), None) => None,
            (JsonValue::Object(_), Some(JsonValue::String(version)))
                if !emit_rs::js::trim(version).is_empty() =>
            {
                Some(emit_rs::js::trim(version).to_owned())
            }
            _ => return Ok(Response::json(400, &json!({"error": "invalid_body"}))),
        }
    };
    // A name that cannot be decoded is no plugin's.
    let plugin = decode_uri_component(raw_plugin).unwrap_or_else(|| raw_plugin.to_owned());
    let db = open_library(ctx.env)?;
    let mctx = model(&db, ctx.env);
    // Dropped without a commit, it rolls back.
    let transaction = db.conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let dismissed = db
        .run(
            "UPDATE upstream_checks SET dismissed_version = COALESCE(?1,
               CASE status WHEN 'update' THEN latest_in_range ELSE latest_major END)
             WHERE plugin_name = ?2 AND status IN ('update', 'major')",
            (&version, &plugin),
        )
        .map_err(|e| e.to_string())?;
    if dismissed == 0 {
        return Ok(Response::json(
            404,
            &json!({"error": "not_found", "message": format!("No pending update for {plugin}.")}),
        ));
    }
    let updates = list_updates(&mctx)?;
    transaction.commit().map_err(|e| e.to_string())?;
    Ok(Response::json(200, &updates))
}

/// `readUpstreamChecks`: every column, in the table's order.
fn upstream_checks(mctx: &models_rs::Ctx) -> Result<Vec<Map<String, Value>>, String> {
    let mut stmt = mctx
        .db
        .conn
        .prepare("SELECT * FROM upstream_checks ORDER BY plugin_name, ref")
        .map_err(|e| e.to_string())?;
    let columns: Vec<String> = stmt.column_names().iter().map(|&c| c.to_owned()).collect();
    stmt.query_map([], |row| {
        columns
            .iter()
            .enumerate()
            .map(|(i, name)| Ok((name.clone(), Value::String(row.get(i)?))))
            .collect()
    })
    .map_err(|e| e.to_string())?
    .collect::<Result<_, _>>()
    .map_err(|e| e.to_string())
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
fn list_updates(mctx: &models_rs::Ctx) -> Result<Value, String> {
    let rows = upstream_checks(mctx)?;
    let plugins: Vec<Plugin> = list_plugins(mctx)?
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
    let summary = upstream_check_summary(mctx.db).ok_or("The stored checks cannot be read")?;
    Ok(json!({"rows": rows, "summary": summary}))
}

#[cfg(test)]
mod tests {
    use crate::test_support::Home;

    #[test]
    fn other_update_paths_are_not_found() {
        let home = crate::test_support::Home::new("updates-paths");
        for (method, path) in [
            ("GET", "/v1/updates/other"),
            ("GET", "/v1/updates/check/"),
            ("POST", "/v1/updates"),
            ("DELETE", "/v1/updates/check"),
        ] {
            assert_eq!(home.call(method, path, ""), Some(404), "{method} {path}");
        }
    }

    #[test]
    fn a_requested_check_is_one_job_until_it_ends() {
        let home = Home::new("updates-jobs");
        home.sql("SELECT 1");
        let state = crate::state::AgentState::default();
        let ask = |method: &str, target: &str| {
            let request = crate::Request {
                method: method.into(),
                target: target.into(),
                headers: vec![("Authorization".into(), "Bearer t".into())],
                body: Vec::new(),
            };
            let answer = home
                .with(&state, |ctx| crate::handle(&request, ctx))
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&answer.body).unwrap();
            (answer.status, body)
        };
        let (status, first) = ask("POST", "/v1/updates/check");
        assert_eq!((status, &first["state"]), (202, &"running".into()));
        assert_eq!(ask("POST", "/v1/updates/check").1, first);
        let job = format!("/v1/updates/check/{}", first["job_id"].as_str().unwrap());
        assert_eq!(ask("GET", &job).1["state"], "running");
        let taken = state.update_jobs.take_requested().unwrap();
        state
            .update_jobs
            .finish(&taken, "done", serde_json::json!({ "checked": 2 }));
        let (_, over) = ask("GET", &job);
        assert_eq!(
            (&over["state"], &over["checked"]),
            (&"done".into(), &2.into())
        );
        assert_ne!(
            ask("POST", "/v1/updates/check").1["job_id"],
            first["job_id"]
        );
        assert_eq!(ask("GET", "/v1/updates/check/%E0%A4%A").0, 404);
        assert_eq!(ask("POST", "/v1/updates/%E0%A4%A/dismiss").0, 404);
    }
}
