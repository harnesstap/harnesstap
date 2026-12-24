//! What creating an environment from plugins or a project finds
//! (`src/services/environment-requirements.ts`, `environment-capture.ts` and
//! `environment-create.ts`): the env keys and agent models a set of plugins needs, and the value,
//! secret ref or lack of each.
//!
//! Each function returns `None` to hand back (metadata the original reads in a way this port
//! does not reproduce, a database error), `Some(Err(message))` for an error the original throws.
//! Only [`Material::persist`] writes.

use std::collections::BTreeSet;

use crate::environment_cascade::js_ordered;
use emit_rs::js::{ordered_entries, trim, truthy};
use models_rs::Ctx;
use models_rs::environment::{
    add_secret_ref_to_environment, upsert_environment_env_var, upsert_environment_model_config,
};
use models_rs::harness::{get_harness_preference, get_project_harness_config};
use models_rs::project::{get_project_by_local_path, get_project_plugins};
use models_rs::resource::{ListFilters, list_resources};
use plugin_model_rs::extends::get_composed_plugin_resources;
use plugin_model_rs::graph::{GraphError, resolve_plugin_graph};
use plugin_model_rs::{get_plugin_by_id, resolve_plugin_selector};
use serde_json::{Map, Value, json};
use serializer_services_rs::mcp_config_bridge::collect_environment_var_placeholders;

const PLUGIN_NEEDS: &str = "plugin_needs";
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
pub struct Requirements {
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
pub fn configured_plugin_ids(ctx: &Ctx, selectors: &[&str]) -> Option<Result<Vec<String>, String>> {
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
pub fn requirements_of(ctx: &Ctx, configured: Vec<String>) -> Option<Result<Requirements, String>> {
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
pub fn collect_plugin_requirements(
    ctx: &Ctx,
    selectors: &[&str],
) -> Option<Result<Requirements, String>> {
    match configured_plugin_ids(ctx, selectors)? {
        Ok(ids) => requirements_of(ctx, ids),
        Err(message) => Some(Err(message)),
    }
}

/// The values, secret refs and missing keys `environment create` finds for required keys.
pub struct Material {
    pub values: Map<String, Value>,
    /// Keys read from the process environment when the environment is used.
    secrets: Vec<String>,
    pub missing: Vec<String>,
}

impl Material {
    pub fn secret_refs(&self) -> Value {
        let refs = self.secrets.iter();
        let refs = refs.map(|key| (key.clone(), json!({ "provider": "env", "ref": key })));
        Value::Object(js_ordered(&refs.collect()))
    }

    pub fn missing_keys(&self, requirements: &Requirements, strict: bool) -> Value {
        let mode = if strict { "strict" } else { "warn" };
        let missing = self.missing.iter();
        missing
            .map(|key| json!({ "key": key, "sources": requirements.sources(key), "mode": mode }))
            .collect()
    }

    /// The writes both kinds of environment start with, in the original's order.
    pub fn persist(
        &self,
        ctx: &Ctx,
        environment_id: &str,
        models: &[(String, String)],
    ) -> models_rs::Result<()> {
        for (key, value) in &js_ordered(&self.values) {
            let value = value.as_str().unwrap_or_default();
            upsert_environment_env_var(ctx, environment_id, key, value)?;
        }
        for (key, _) in self.secret_refs().as_object().into_iter().flatten() {
            add_secret_ref_to_environment(ctx, environment_id, key, "env", key)?;
        }
        for (name, model) in models {
            upsert_environment_model_config(ctx, environment_id, model, None, Some(name))?;
        }
        Ok(())
    }
}

/// `isSecretKey`.
fn is_secret_key(key: &str) -> bool {
    let key = key.to_ascii_uppercase();
    ["_TOKEN", "_SECRET", "_KEY", "_PASSWORD"]
        .iter()
        .any(|suffix| key.ends_with(suffix))
}

/// The `value` of the first `env_var` metadata with this key: `Some(None)` when there is none,
/// `None` to hand back a value that is not a string.
fn env_var_value<'a>(
    mut metadata: impl Iterator<Item = &'a Value>,
    key: &str,
) -> Option<Option<String>> {
    let found = metadata.find(|m| m.get("key").and_then(Value::as_str) == Some(key));
    match found.and_then(|m| m.get("value")) {
        None => Some(None),
        Some(Value::String(value)) => Some(Some(value.clone())),
        Some(_) => None,
    }
}

/// Resolves each required key with `stored`, else from the process environment: a secret, or
/// what a plugin says it needs, stays a reference.
fn material(
    ctx: &Ctx,
    requirements: &Requirements,
    stored: impl Fn(&str) -> Option<Option<String>>,
) -> Option<Material> {
    let mut found = Material {
        values: Map::new(),
        secrets: Vec::new(),
        missing: Vec::new(),
    };
    for key in &requirements.required_keys {
        if let Some(value) = stored(key)? {
            found.values.insert(key.clone(), value.into());
        } else if let Some(value) = ctx.env.var(key) {
            if is_secret_key(key) || requirements.sources(key).contains(&PLUGIN_NEEDS) {
                found.secrets.push(key.clone());
            } else {
                found.values.insert(key.clone(), value.into());
            }
        } else {
            found.missing.push(key.clone());
        }
    }
    Some(found)
}

/// `collectModelConfigsFromRequirements`: the library's model config of an agent's name wins
/// over the agent's own model.
fn model_configs(ctx: &Ctx, requirements: &Requirements) -> Option<Vec<(String, String)>> {
    let filters = ListFilters {
        resource_type: Some("model_config"),
        search: None,
        origin_kind: None,
        include_composition: false,
    };
    let library = list_resources(ctx, &filters).ok()?;
    let mut models = Vec::new();
    for (name, model) in &requirements.required_models {
        let entry = library.iter().find(|r| r.name == *name);
        let stored = entry.and_then(|r| r.metadata.get("model"));
        let model = match stored.filter(|m| truthy(m)) {
            Some(stored) => stored.as_str()?,
            None => model,
        };
        models.push((name.clone(), model.to_owned()));
    }
    Some(models)
}

pub fn models_value(models: &[(String, String)]) -> Value {
    let models = models.iter();
    models
        .map(|(name, model)| json!({ "name": name, "model": model }))
        .collect()
}

/// `resolveScopedConfiguredPluginIds`.
fn scoped_plugin_ids(
    mctx: &Ctx,
    cwd: &str,
    root: &str,
    selectors: &[&str],
) -> Option<Result<Vec<String>, String>> {
    if !selectors.is_empty() {
        return configured_plugin_ids(mctx, selectors);
    }
    let Some(project) = get_project_by_local_path(mctx, cwd, root).ok()? else {
        return Some(Err(format!(
            "No tracked project found at {root}; pass --plugins explicitly"
        )));
    };
    let mut ids: Vec<String> = Vec::new();
    for applied in get_project_plugins(mctx, &project.id).ok()? {
        if !ids.contains(&applied.plugin_id) {
            ids.push(applied.plugin_id);
        }
    }
    Some(if ids.is_empty() {
        Err(format!(
            "Project {root} has no applied configured plugins; pass --plugins explicitly"
        ))
    } else {
        Ok(ids)
    })
}

/// `resolveScanHarness`: the project's harness, the preferred one, else one found on disk.
fn scan_harness(mctx: &Ctx, cwd: &str, root: &str) -> Option<Option<String>> {
    if let Some(project) = get_project_by_local_path(mctx, cwd, root).ok()? {
        let config = get_project_harness_config(mctx, &project.id).ok()?;
        let first = config.and_then(|c| c.registered_harnesses.into_iter().next());
        if let Some(first) = first.filter(|h| !h.is_empty()) {
            return Some(Some(first));
        }
    }
    let preference = get_harness_preference(mctx).ok()?;
    let first = preference.and_then(|p| p.registered_harnesses.into_iter().next());
    let first = first.filter(|h| !h.is_empty());
    let detected = || {
        harness_rs::scanner::detect_platforms(root)
            .into_iter()
            .next()
    };
    Some(first.or_else(|| detected().map(str::to_owned)))
}

/// What `previewEnvironmentCapture` finds.
pub struct Captured {
    pub requirements: Requirements,
    pub harness: String,
    pub material: Material,
    /// (agent, model), by name.
    pub models: Vec<(String, String)>,
    /// (action, pattern, name).
    pub permissions: Vec<[String; 3]>,
}

/// `previewEnvironmentCapture`: `selectors`, else the plugins applied to the project at `root`,
/// with the values its harness files and the library hold.
pub fn capture(
    mctx: &Ctx,
    cwd: &str,
    root: &str,
    selectors: &[&str],
    include_permissions: bool,
) -> Option<Result<Captured, String>> {
    let requirements = match scoped_plugin_ids(mctx, cwd, root, selectors)? {
        Ok(ids) => match requirements_of(mctx, ids)? {
            Ok(requirements) => requirements,
            Err(message) => return Some(Err(message)),
        },
        Err(message) => return Some(Err(message)),
    };
    let Some(harness) = scan_harness(mctx, cwd, root)? else {
        return Some(Err(format!("No harness detected for project: {root}")));
    };
    let scanned = crate::scanner::scan_platform(mctx, &harness, root).ok()?;
    let of_type = |kind: &'static str| {
        let scanned = scanned.resources.iter();
        scanned.filter(move |r| r["type"] == kind)
    };
    let filters = ListFilters {
        resource_type: Some("env_var"),
        search: None,
        origin_kind: None,
        include_composition: false,
    };
    let library = list_resources(mctx, &filters).ok()?;
    let material = material(mctx, &requirements, |key| {
        match env_var_value(of_type("env_var").map(|r| &r["metadata"]), key)? {
            Some(value) => Some(Some(value)),
            None => env_var_value(library.iter().map(|r| &r.metadata), key),
        }
    })?;
    let mut permissions = Vec::new();
    if include_permissions {
        for r in of_type("permission") {
            let text = |key: &str| r["metadata"][key].as_str().map(str::to_owned);
            let name = r["name"].as_str()?.to_owned();
            permissions.push([text("action")?, text("pattern")?, name]);
        }
    }
    let models = model_configs(mctx, &requirements)?;
    Some(Ok(Captured {
        requirements,
        harness,
        material,
        models,
        permissions,
    }))
}

/// What `runFromPluginCreate` finds.
pub struct Derived {
    pub requirements: Requirements,
    pub material: Material,
    /// (agent, model), by name.
    pub models: Vec<(String, String)>,
}

/// `runFromPluginCreate` up to its writes; each of `given` may name several plugins, with commas.
pub fn derive(mctx: &Ctx, given: &[&str]) -> Option<Result<Derived, String>> {
    let selectors = given.iter().flat_map(|entry| entry.split(','));
    let selectors: Vec<&str> = selectors.map(trim).filter(|s| !s.is_empty()).collect();
    if selectors.is_empty() {
        return Some(Err(
            "--from-plugin requires at least one configured plugin selector.".to_owned(),
        ));
    }
    let requirements = match collect_plugin_requirements(mctx, &selectors)? {
        Ok(requirements) => requirements,
        Err(message) => return Some(Err(message)),
    };
    let material = material(mctx, &requirements, |_| Some(None))?;
    let models = model_configs(mctx, &requirements)?;
    Some(Ok(Derived {
        requirements,
        material,
        models,
    }))
}
