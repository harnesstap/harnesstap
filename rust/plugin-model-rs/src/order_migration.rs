//! `src/services/order-to-override-migration.ts`: `migrate resolve-order` and
//! `POST /v1/migrate/resolve-order`.
//!
//! The overrides are written as they are found, since the next project's resolution reads
//! them. The caller holds a transaction: an `Err` is something the port does not word, to roll
//! back and hand to the original.

use std::collections::HashMap;

use models_rs::project::list_projects;
use models_rs::snapshot::get_latest_snapshot;
use models_rs::{Ctx, Result};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::resolve::{get_plugin_overrides, resolve_composition};
use crate::{get_plugin_by_id, get_plugin_resources, list_plugin_dependencies, list_plugins};

/// One entry of `overridesWritten`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WrittenOverride {
    pub root: String,
    pub key: String,
    pub winner: String,
}

/// `OrderMigrationReport`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderMigrationReport {
    pub projects_with_snapshot: usize,
    pub projects_without_snapshot: usize,
    pub overrides_written: Vec<WrittenOverride>,
    pub warnings: Vec<OrderWarning>,
}

/// A warning of the report, serialized as its whole text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderWarning {
    /// What it says before the command it suggests.
    pub about: String,
    /// The plugin of the suggested `ht plugin apply <plugin> --explain`, with the words before it.
    pub explain: Option<(&'static str, String)>,
}

impl std::fmt::Display for OrderWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.about)?;
        match &self.explain {
            Some((lead, plugin)) => {
                write!(f, "{lead} `ht plugin apply {plugin} --explain` to inspect.")
            }
            None => Ok(()),
        }
    }
}

impl Serialize for OrderWarning {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

/// `setPluginResourceOverride`. `Err` when the stored overrides are not the objects the
/// original writes, since it would spread them differently.
pub fn set_plugin_resource_override(
    ctx: &Ctx,
    plugin_id: &str,
    key: &str,
    winner: &str,
) -> Result<()> {
    let raw: Option<String> = ctx
        .db
        .conn
        .query_row(
            "SELECT overrides FROM plugins WHERE id = ?",
            [plugin_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if let Some(raw) = raw.filter(|r| !r.is_empty()) {
        let parsed: Value = serde_json::from_str(&raw).map_err(|e| format!("overrides: {e}"))?;
        let plain = |v: Option<&Value>| v.is_none_or(|v| v.is_null() || v.is_object());
        if !parsed.is_object() || !plain(parsed.get("versions")) || !plain(parsed.get("resources"))
        {
            return Err("overrides: not an object".to_owned());
        }
    }
    let mut overrides = get_plugin_overrides(ctx, plugin_id)?;
    overrides.resources.insert(key.to_owned(), winner.into());
    let value = json!({ "versions": overrides.versions, "resources": overrides.resources });
    ctx.db.run(
        "UPDATE plugins SET overrides = ?, updated_at = ? WHERE id = ?",
        [
            emit_rs::json::stringify(&value, ""),
            ctx.clock.now_iso(),
            plugin_id.to_owned(),
        ],
    )?;
    Ok(())
}

/// `state.<key> ?? []` of a snapshot.
fn list<'a>(state: &'a Value, key: &str) -> Result<&'a [Value]> {
    match state.get(key) {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(items)) => Ok(items),
        Some(_) => Err(format!("snapshot: {key} is not a list")),
    }
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("snapshot: no {key}"))
}

/// `resolutionKey` of a resource as the snapshot holds it.
fn snapshot_key(resource: &Value) -> Result<String> {
    let (kind, name) = (text(resource, "type")?, text(resource, "name")?);
    if kind != "env_var" {
        return Ok(format!("{kind}:{name}"));
    }
    let empty = Map::new();
    let metadata = match resource.get("metadata") {
        None | Some(Value::Null) => return Err("snapshot: no metadata".to_owned()),
        Some(Value::Object(map)) => map,
        Some(_) => &empty,
    };
    let key = metadata.get("key").filter(|k| emit_rs::js::truthy(k));
    Ok(format!(
        "env_var:{}",
        key.map_or_else(|| name.to_owned(), emit_rs::js::to_string)
    ))
}

/// `migrateOrderToOverrides`: for each project with an apply snapshot, an override on its root
/// plugin wherever resolution now picks another plugin than the one applied.
pub fn migrate_order_to_overrides(ctx: &Ctx, dry_run: bool) -> Result<OrderMigrationReport> {
    let mut report = OrderMigrationReport::default();
    let mut unknown = Vec::new();
    for project in list_projects(ctx)? {
        let snapshot = get_latest_snapshot(ctx, &project.id)?;
        if snapshot.is_none() {
            unknown.push(project.name.clone());
        }
        let state = snapshot.map_or(Value::Null, |s| s.state);
        let root = list(&state, "plugins")?
            .last()
            .filter(|p| emit_rs::js::truthy(p));
        let Some(root) = root else {
            report.projects_without_snapshot += 1;
            continue;
        };
        report.projects_with_snapshot += 1;
        let root = text(root, "name")?;
        let Ok(resolution) = resolve_composition(ctx, &[root.to_owned()], None) else {
            report.warnings.push(OrderWarning {
                about: format!("{}: {root} no longer resolves", project.name),
                explain: Some(("; run", root.to_owned())),
            });
            continue;
        };

        // `ownerPluginName`: the first selected plugin that attaches the resource.
        let mut owners: HashMap<String, String> = HashMap::new();
        for frame in &resolution.selected {
            let Some(plugin) = get_plugin_by_id(ctx, &frame.plugin_id)? else {
                continue;
            };
            for attached in get_plugin_resources(ctx, &plugin.id)? {
                owners
                    .entry(attached.resource.id)
                    .or_insert_with(|| plugin.name.clone());
            }
        }
        let mut previous: HashMap<String, &String> = HashMap::new();
        for resource in list(&state, "resources")? {
            if let Some(owner) = owners.get(text(resource, "id")?) {
                previous.insert(snapshot_key(resource)?, owner);
            }
        }

        for decision in &resolution.decisions {
            let Some(winner) = previous.get(&decision.key).map(|w| w.as_str()) else {
                continue;
            };
            if winner.is_empty() || winner == decision.winner.plugin_name {
                continue;
            }
            if !dry_run {
                set_plugin_resource_override(
                    ctx,
                    &resolution.root.plugin_id,
                    &decision.key,
                    winner,
                )?;
            }
            report.overrides_written.push(WrittenOverride {
                root: resolution.root.name.clone(),
                key: decision.key.clone(),
                winner: winner.to_owned(),
            });
        }
    }

    if !unknown.is_empty() {
        let (keys, root) = contested_keys(ctx)?;
        for name in unknown {
            let mut warning = OrderWarning {
                about: format!(
                    "{name}: no apply snapshot recorded, so previous winners are unknown."
                ),
                explain: None,
            };
            if !keys.is_empty() {
                warning
                    .about
                    .push_str(&format!(" Contested: {}.", keys.join(", ")));
                warning.explain = Some((" Run", root.clone()));
            }
            report.warnings.push(warning);
        }
    }
    Ok(report)
}

/// `collectContestedKeys`: the keys several plugins provide, and the first plugin with
/// dependencies that resolves.
fn contested_keys(ctx: &Ctx) -> Result<(Vec<String>, String)> {
    let mut keys: Vec<String> = Vec::new();
    let mut root = None;
    for plugin in list_plugins(ctx)? {
        if list_plugin_dependencies(ctx, &plugin.id)?.is_empty() {
            continue;
        }
        let Ok(resolution) = resolve_composition(ctx, std::slice::from_ref(&plugin.name), None)
        else {
            continue;
        };
        for decision in resolution.decisions {
            if !decision.losers.is_empty() && !keys.contains(&decision.key) {
                keys.push(decision.key);
            }
        }
        root.get_or_insert(plugin.name);
    }
    Ok((keys, root.unwrap_or_else(|| "<root>".to_owned())))
}
