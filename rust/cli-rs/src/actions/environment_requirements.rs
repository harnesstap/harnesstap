//! What a set of plugins needs from an environment (`src/services/environment-requirements.ts`):
//! the env keys and agent models `environment create` resolves and `environment show --plugin`
//! compares with an environment.
//!
//! Each function returns `None` to hand back (metadata the original reads in a way this port
//! does not reproduce, a database error), `Some(Err(message))` for an error the original throws.

use std::collections::BTreeSet;

use emit_rs::js::{ordered_entries, truthy};
use models_rs::Ctx;
use plugin_model_rs::extends::get_composed_plugin_resources;
use plugin_model_rs::graph::{GraphError, resolve_plugin_graph};
use plugin_model_rs::{get_plugin_by_id, resolve_plugin_selector};
use serde_json::{Map, Value, json};
use serializer_services_rs::mcp_config_bridge::collect_environment_var_placeholders;
use serializers_rs::environment_cascade::js_ordered;

pub(super) const PLUGIN_NEEDS: &str = "plugin_needs";
const MCP_ENV: &str = "mcp_env";

/// Names every JavaScript object has: the original's plain-object and `process.env` lookups
/// find them where a map does not.
const OBJECT_MEMBERS: [&str; 12] = [
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
    "__proto__",
    "constructor",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toLocaleString",
    "toString",
    "valueOf",
];

/// `EnvironmentRequirementCollection`.
#[derive(Default)]
pub(super) struct Requirements {
    pub configured_plugin_ids: Vec<String>,
    pub plugin_ids: Vec<String>,
    pub required_keys: Vec<String>,
    /// (agent, model), by name.
    pub required_models: Vec<(String, String)>,
    /// In the order the keys were found.
    key_sources: Vec<(String, BTreeSet<&'static str>)>,
}

impl Requirements {
    pub fn sources(&self, key: &str) -> Vec<&'static str> {
        let found = self.key_sources.iter().find(|(k, _)| k == key);
        found.map_or(Vec::new(), |(_, s)| s.iter().copied().collect())
    }

    fn remember(&mut self, key: &str, source: &'static str) {
        if key.is_empty() {
            return;
        }
        match self.key_sources.iter_mut().find(|(k, _)| k == key) {
            Some((_, sources)) => {
                sources.insert(source);
            }
            None => self
                .key_sources
                .push((key.to_owned(), BTreeSet::from([source]))),
        }
    }

    pub fn to_value(&self) -> Value {
        let sources: Map<String, Value> = self
            .key_sources
            .iter()
            .map(|(key, sources)| (key.clone(), json!(sources)))
            .collect();
        let models: Vec<Value> = self
            .required_models
            .iter()
            .map(|(name, model)| json!({ "name": name, "model": model }))
            .collect();
        json!({
            "configured_plugin_ids": self.configured_plugin_ids,
            "plugin_ids": self.plugin_ids,
            "required_keys": self.required_keys,
            "required_models": models,
            "key_sources": js_ordered(&sources),
        })
    }
}

/// An optional object of `metadata`; `None` for any other value.
fn object<'a>(metadata: &'a Value, key: &str) -> Option<Vec<(&'a String, &'a Value)>> {
    match metadata.get(key) {
        None | Some(Value::Null) => Some(Vec::new()),
        Some(Value::Object(map)) => Some(ordered_entries(map)),
        Some(_) => None,
    }
}

/// `collectRequirementsFromPlugins`.
fn collect(ctx: &Ctx, plugin_ids: Vec<String>) -> Option<Requirements> {
    let mut found = Requirements::default();
    for id in &plugin_ids {
        let Some(plugin) = get_plugin_by_id(ctx, id).ok()? else {
            continue;
        };
        for need in plugin.needs.iter().flatten() {
            found.remember(need, PLUGIN_NEEDS);
        }
        for attached in get_composed_plugin_resources(ctx, id).ok()? {
            let resource = &attached.resource;
            match resource.resource_type.as_str() {
                "mcp_server" => {
                    for (key, _) in object(&resource.metadata, "env")? {
                        found.remember(key, MCP_ENV);
                    }
                    for (_, value) in object(&resource.metadata, "headers")? {
                        for key in collect_environment_var_placeholders(value.as_str()?) {
                            found.remember(&key, MCP_ENV);
                        }
                    }
                }
                "agent" => {
                    let Some(model) = resource.metadata.get("model").filter(|m| truthy(m)) else {
                        continue;
                    };
                    let model = model.as_str()?.to_owned();
                    let models = &mut found.required_models;
                    match models.iter_mut().find(|(name, _)| *name == resource.name) {
                        Some(entry) => entry.1 = model,
                        None => models.push((resource.name.clone(), model)),
                    }
                }
                _ => {}
            }
        }
    }
    let keys = found.key_sources.iter().map(|(key, _)| key.clone());
    found.required_keys = keys.collect();
    let odd = |key: &String| OBJECT_MEMBERS.contains(&key.as_str()) || key.contains('\0');
    if found.required_keys.iter().any(odd) {
        return None;
    }
    found
        .required_keys
        .sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    found
        .required_models
        .sort_by(|a, b| collate_rs::locale_compare(&a.0, &b.0));
    found.plugin_ids = plugin_ids;
    Some(found)
}

/// The ids `selectors` name, or the original's error for the first that names no plugin.
pub(super) fn configured_plugin_ids(
    ctx: &Ctx,
    selectors: &[&str],
) -> Option<Result<Vec<String>, String>> {
    let mut ids = Vec::new();
    for selector in selectors {
        match resolve_plugin_selector(ctx, selector).ok()? {
            Some(plugin) => ids.push(plugin.id),
            None => return Some(Err(format!("Configured plugin not found: {selector}"))),
        }
    }
    Some(Ok(ids))
}

/// The requirements of the configured plugins and of what they depend on.
pub(super) fn requirements_of(
    ctx: &Ctx,
    configured: Vec<String>,
) -> Option<Result<Requirements, String>> {
    let mut plugin_ids: Vec<String> = Vec::new();
    match resolve_plugin_graph(ctx, &configured) {
        Ok(plugins) => {
            for plugin in plugins {
                if !plugin_ids.contains(&plugin.id) {
                    plugin_ids.push(plugin.id);
                }
            }
        }
        Err(GraphError::Unresolved(message)) => return Some(Err(message)),
        Err(GraphError::Failed(_)) => return None,
    }
    let mut requirements = collect(ctx, plugin_ids)?;
    requirements.configured_plugin_ids = configured;
    Some(Ok(requirements))
}

/// `collectPluginRequirements`.
pub(super) fn collect_plugin_requirements(
    ctx: &Ctx,
    selectors: &[&str],
) -> Option<Result<Requirements, String>> {
    match configured_plugin_ids(ctx, selectors)? {
        Ok(ids) => requirements_of(ctx, ids),
        Err(message) => Some(Err(message)),
    }
}
