//! `POST /v1/migrate/resolve-order` (`src/agent/parity-handlers/resolve-order.ts`,
//! `migrateOrderToOverrides` in `src/services/order-to-override-migration.ts`): keeps what each
//! project last applied by writing an override wherever resolution now picks another winner.
//!
//! An override written for one project changes what the next one resolves to, so the whole run
//! is one transaction: whatever the port cannot repeat rolls it back and the original answers.

use std::collections::HashMap;

use js_json_rs::JsonValue;
use models_rs::project::list_projects;
use models_rs::snapshot::get_latest_snapshot;
use plugin_model_rs::resolve::{resolve_composition, set_plugin_resource_override};
use plugin_model_rs::{get_plugin_resources, list_plugin_dependencies, list_plugins};
use serde_json::{Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::{Ctx, Request, Response};

pub(crate) fn handle_resolve_order(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let body = match request_json(request) {
        None => return Some(Response::json(400, &json!({"error": "invalid_json"}))),
        Some(body @ JsonValue::Object(_)) => body,
        Some(_) => return Some(Response::json(400, &json!({"error": "invalid_body"}))),
    };
    let dry_run = match body.get("dryRun") {
        None => false,
        Some(JsonValue::Bool(dry_run)) => *dry_run,
        Some(_) => {
            return Some(Response::json(
                400,
                &json!({"error": "invalid_dry_run", "message": "dryRun must be a boolean"}),
            ));
        }
    };
    let db = open_library(ctx.env).ok()?;
    // Dropped without a commit, it rolls back.
    let transaction = db.conn.unchecked_transaction().ok()?;
    let report = migrate(&model(&db, ctx.env), dry_run)?;
    transaction.commit().ok()?;
    Some(Response::json(200, &report))
}

fn migrate(mctx: &models_rs::Ctx, dry_run: bool) -> Option<Value> {
    let mut with_snapshot = 0;
    let mut without_snapshot = 0;
    let mut written: Vec<Value> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut never_applied: Vec<String> = Vec::new();

    for project in list_projects(mctx).ok()? {
        let snapshot = get_latest_snapshot(mctx, &project.id).ok()?;
        if snapshot.is_none() {
            never_applied.push(project.name.clone());
        }
        let state = snapshot.map_or(Value::Null, |s| s.state);
        let root = match state.get("plugins") {
            None | Some(Value::Null) => None,
            Some(Value::Array(plugins)) => plugins.last().filter(|p| !p.is_null()),
            Some(_) => return None,
        };
        let Some(root) = root else {
            without_snapshot += 1;
            continue;
        };
        with_snapshot += 1;
        let root = root.get("name")?.as_str()?;
        let Ok(resolution) = resolve_composition(mctx, &[root.to_owned()], None) else {
            warnings.push(format!(
                "{}: {root} no longer resolves; run `ht plugin apply {root} --explain` to inspect.",
                project.name
            ));
            continue;
        };

        // `ownerPluginName`: the first selected plugin that attaches the resource.
        let mut owners: HashMap<String, &str> = HashMap::new();
        for frame in &resolution.selected {
            for attached in get_plugin_resources(mctx, &frame.plugin_id).ok()? {
                owners.entry(attached.resource.id).or_insert(&frame.name);
            }
        }
        let mut previous: HashMap<String, &str> = HashMap::new();
        let applied = match state.get("resources") {
            None | Some(Value::Null) => &[][..],
            Some(Value::Array(resources)) => resources.as_slice(),
            Some(_) => return None,
        };
        for resource in applied {
            if let Some(owner) = resource
                .get("id")
                .and_then(Value::as_str)
                .and_then(|id| owners.get(id))
            {
                previous.insert(resolution_key(resource)?, owner);
            }
        }
        for decision in &resolution.decisions {
            let Some(&winner) = previous.get(&decision.key) else {
                continue;
            };
            if winner == decision.winner.plugin_name {
                continue;
            }
            if !dry_run {
                set_plugin_resource_override(
                    mctx,
                    &resolution.root.plugin_id,
                    &decision.key,
                    winner,
                )
                .ok()?;
            }
            written.push(json!({
                "root": resolution.root.name,
                "key": decision.key,
                "winner": winner,
            }));
        }
    }

    if !never_applied.is_empty() {
        let (keys, explain_root) = contested_keys(mctx)?;
        for project in never_applied {
            let mut warning =
                format!("{project}: no apply snapshot recorded, so previous winners are unknown.");
            if !keys.is_empty() {
                warning.push_str(&format!(
                    " Contested: {}. Run `ht plugin apply {explain_root} --explain` to inspect.",
                    keys.join(", ")
                ));
            }
            warnings.push(warning);
        }
    }
    Some(json!({
        "projectsWithSnapshot": with_snapshot,
        "projectsWithoutSnapshot": without_snapshot,
        "overridesWritten": written,
        "warnings": warnings,
    }))
}

/// `resolutionKey` of a resource as the snapshot recorded it.
fn resolution_key(resource: &Value) -> Option<String> {
    let kind = resource.get("type")?.as_str()?;
    let name = resource.get("name")?.as_str()?;
    if kind == "env_var" {
        match resource.get("metadata")?.as_object()?.get("key") {
            None | Some(Value::Null) => {}
            Some(Value::String(key)) if key.is_empty() => {}
            Some(Value::String(key)) => return Some(format!("env_var:{key}")),
            Some(_) => return None,
        }
    }
    Some(format!("{kind}:{name}"))
}

/// `collectContestedKeys`: every key more than one plugin offers, and the first plugin with
/// dependencies that resolves.
fn contested_keys(mctx: &models_rs::Ctx) -> Option<(Vec<String>, String)> {
    let mut keys: Vec<String> = Vec::new();
    let mut explain_root = None;
    for plugin in list_plugins(mctx).ok()? {
        if list_plugin_dependencies(mctx, &plugin.id).ok()?.is_empty() {
            continue;
        }
        let Ok(resolution) = resolve_composition(mctx, std::slice::from_ref(&plugin.name), None)
        else {
            continue;
        };
        for decision in resolution.decisions {
            if !decision.losers.is_empty() && !keys.contains(&decision.key) {
                keys.push(decision.key);
            }
        }
        explain_root.get_or_insert(plugin.name);
    }
    Some((keys, explain_root.unwrap_or_else(|| "<root>".to_owned())))
}

#[cfg(test)]
mod tests {
    use crate::test_support::Home;

    /// The first project gets its override, then the second one's snapshot cannot be read.
    #[test]
    fn a_hold_rolls_back_the_overrides_already_written() {
        let home = Home::new("resolve-order-held");
        let plugin = |id: &str, name: &str| {
            format!(
                "INSERT INTO plugins (id, name, created_at, updated_at)
                   VALUES ('{id}', '{name}', '', '');"
            )
        };
        let resource = |id: &str, kind: &str, name: &str, namespace: &str| {
            format!(
                "INSERT INTO resources (id, type, name, content, namespace, created_at, updated_at)
                   VALUES ('{id}', '{kind}', '{name}', '{id}', '{namespace}', '', '');"
            )
        };
        let attach = |plugin: &str, resource: &str, order: u8| {
            format!(
                "INSERT INTO plugin_resources (plugin_id, resource_id, \"order\", harness_scope)
                   VALUES ('{plugin}', '{resource}', {order}, 'all');"
            )
        };
        let project = |id: &str, state: &str| {
            format!(
                "INSERT INTO projects (id, git_origin, local_id, name, local_path, created_at)
                   VALUES ('{id}', '', '{id}', '{id}', '/nowhere/{id}', '{id}');
                 INSERT INTO snapshots (id, project_id, state, created_at)
                   VALUES ('s-{id}', '{id}', '{state}', '');"
            )
        };
        let sql = [
            plugin("root", "root"),
            plugin("lib", "lib"),
            resource("dep", "plugin", "lib", ""),
            resource("mine", "rule", "same", "r"),
            resource("theirs", "rule", "same", "l"),
            attach("root", "dep", 0),
            attach("root", "mine", 1),
            attach("lib", "theirs", 0),
            project(
                "1",
                r#"{"plugins":[{"name":"root"}],"resources":[{"id":"theirs","type":"rule","name":"same"}]}"#,
            ),
        ];
        home.sql(&sql.concat());
        let target = "/v1/migrate/resolve-order";
        assert_eq!(home.held("POST", target, r#"{"dryRun":true}"#), Some(200));
        home.sql(&project("2", r#"{"plugins":"odd"}"#));
        assert_eq!(home.held("POST", target, "{}"), None);
        // Without the odd one, the override is written.
        home.sql("DELETE FROM snapshots WHERE project_id = '2'");
        let before = home.rows();
        assert_eq!(home.call("POST", target, "{}"), Some(200));
        assert_ne!(home.rows(), before);
    }
}
