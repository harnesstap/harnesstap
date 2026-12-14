//! The port of `src/services/environment-cascade.ts` and of `src/services/secret-resolver.ts`,
//! which it calls: the environment an apply resolves (the home's active environment, then each
//! configured plugin's default environment, later keys winning) and the resources it becomes.
//!
//! Objects are `serde_json` maps, which keep an overwritten key in its first place as a spread
//! does; [`js_ordered`] puts array-index keys first, as JavaScript enumerates them.
//!
//! Held (an error with `HELD_PREFIX`; nothing here writes):
//! - an environment file whose `values` or `secret_refs` is an array, or that holds a number
//!   JSON cannot write back (`1e999`);
//! - an `env_var` resource whose metadata has no string `key` and `value`;
//! - a secret ref that is not an object with a string `provider` and `ref`;
//! - a resolved environment whose `vars` is not an object, `null` and absent aside (those throw
//!   the original's `TypeError`).

use crate::HELD_PREFIX;
use crate::js::{JsResult, join};
use crate::support::type_error;
use emit_rs::js::{ordered_entries, trim};
use models_rs::Ctx;
use models_rs::environment::{
    get_environment_by_name, get_environment_resources, get_environment_secret_refs,
};
use serde_json::{Map, Value, json};
use std::fs;
use std::path::Path;

/// `ENVIRONMENT_RESOURCE_TYPES` (`resource-classification.ts`).
const ENVIRONMENT_RESOURCE_TYPES: [&str; 3] = ["env_var", "model_config", "permission"];

/// `EnvironmentFragment`: `vars` by key and `secretRefs` (`{ provider, ref }`) by key.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EnvironmentFragment {
    pub vars: Map<String, Value>,
    pub secret_refs: Map<String, Value>,
}

impl EnvironmentFragment {
    /// The fragment as `JSON.stringify` prints it.
    pub fn to_value(&self) -> Value {
        json!({ "vars": js_ordered(&self.vars), "secretRefs": js_ordered(&self.secret_refs) })
    }

    fn is_empty(&self) -> bool {
        self.vars.is_empty() && self.secret_refs.is_empty()
    }
}

fn held(message: impl AsRef<str>) -> String {
    format!("{HELD_PREFIX}environment-cascade {}", message.as_ref())
}

/// The map in `Object.keys` order.
pub fn js_ordered(map: &Map<String, Value>) -> Map<String, Value> {
    ordered_entries(map)
        .into_iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// `{ ...base, ...next }` (the order array-index keys go in does not matter: they are
/// enumerated first whatever it is).
fn spread(base: &mut Map<String, Value>, next: &Map<String, Value>) {
    for (k, v) in next {
        base.insert(k.clone(), v.clone());
    }
}

/// `resolveEnvironmentCascade({ home, pluginDefaults })`.
pub fn resolve_environment_cascade(
    home: Option<&EnvironmentFragment>,
    plugin_defaults: &[EnvironmentFragment],
) -> EnvironmentFragment {
    let mut acc = EnvironmentFragment::default();
    for fragment in home.into_iter().chain(plugin_defaults) {
        spread(&mut acc.vars, &fragment.vars);
        spread(&mut acc.secret_refs, &fragment.secret_refs);
    }
    acc
}

/// `environmentResourcesToFragment(resources, secretRefs)`, on resource values and
/// `(key, provider, ref)` rows.
pub fn environment_resources_to_fragment(
    resources: &[Value],
    secret_refs: &[(String, String, String)],
) -> JsResult<EnvironmentFragment> {
    let mut vars = Map::new();
    for resource in resources {
        if resource.get("type").and_then(Value::as_str) != Some("env_var") {
            continue;
        }
        let meta = resource.get("metadata");
        let key = meta.and_then(|m| m.get("key")).and_then(Value::as_str);
        let value = meta.and_then(|m| m.get("value")).and_then(Value::as_str);
        let (Some(key), Some(value)) = (key, value) else {
            return Err(held(
                "with an env_var resource whose metadata has no string key and value",
            ));
        };
        vars.insert(key.to_owned(), value.into());
    }
    let secret_refs = secret_refs
        .iter()
        .map(|(key, provider, reference)| {
            (
                key.clone(),
                json!({ "provider": provider, "ref": reference }),
            )
        })
        .collect();
    Ok(EnvironmentFragment { vars, secret_refs })
}

/// `fragmentFromEnvironmentId(environmentId)`.
pub fn fragment_from_environment_id(
    ctx: &Ctx,
    environment_id: &str,
) -> JsResult<EnvironmentFragment> {
    let resources: Vec<Value> = get_environment_resources(ctx, environment_id)?
        .into_iter()
        .map(|r| serde_json::to_value(r.resource).map_err(|e| e.to_string()))
        .collect::<Result<_, _>>()?;
    let refs: Vec<(String, String, String)> = get_environment_secret_refs(ctx, environment_id)?
        .into_iter()
        .map(|r| (r.key, r.provider, r.reference))
        .collect();
    environment_resources_to_fragment(&resources, &refs)
}

/// `record[key]` when it is an object (`typeof === "object"` and truthy), else `{}`.
fn object_member(record: &Map<String, Value>, key: &str) -> JsResult<Map<String, Value>> {
    match record.get(key) {
        Some(Value::Object(map)) => Ok(map.clone()),
        Some(Value::Array(_)) => Err(held(format!(
            "with an environment file whose {key} is an array"
        ))),
        _ => Ok(Map::new()),
    }
}

/// `JSON.parse(readFileSync(path, "utf-8"))`, `None` where either throws.
fn read_json(path: &str) -> JsResult<Option<Value>> {
    let Ok(bytes) = fs::read(path) else {
        return Ok(None);
    };
    let parsed = js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes))
        .ok_or_else(|| held(format!("reading {path}, nested too deep")))?;
    let Ok(parsed) = parsed else {
        return Ok(None);
    };
    parsed.to_value().map(Some).ok_or_else(|| {
        held(format!(
            "reading {path}, which holds a number JSON cannot write"
        ))
    })
}

/// `readEnvironmentFile(path)` (with `parseEnvironmentJson`).
fn read_environment_file(path: &str) -> JsResult<EnvironmentFragment> {
    if !Path::new(path).exists() {
        return Ok(EnvironmentFragment::default());
    }
    match read_json(path)? {
        Some(Value::Object(record)) => Ok(EnvironmentFragment {
            vars: object_member(&record, "values")?,
            secret_refs: object_member(&record, "secret_refs")?,
        }),
        _ => Ok(EnvironmentFragment::default()),
    }
}

/// `readActiveEnvironmentName(baseDir)`.
fn read_active_environment_name(base_dir: &str) -> JsResult<Option<String>> {
    let json_path = join(&[base_dir, "active-environment.json"]);
    if Path::new(&json_path).exists()
        && let Some(Value::String(name)) =
            read_json(&json_path)?.as_ref().and_then(|r| r.get("name"))
        && !name.is_empty()
    {
        return Ok(Some(name.clone()));
    }
    let text_path = join(&[base_dir, "active-environment"]);
    if Path::new(&text_path).exists() {
        // The original reads it outside its `try`: a folder throws Node's EISDIR (its message
        // names no path); any other failure is held.
        let bytes = fs::read(&text_path).map_err(|e| match e.raw_os_error() {
            Some(21) => "Error: EISDIR: illegal operation on a directory, read".to_owned(),
            _ => held(format!("reading {text_path} failed ({e})")),
        })?;
        let name = trim(&String::from_utf8_lossy(&bytes)).to_owned();
        if !name.is_empty() {
            return Ok(Some(name));
        }
    }
    Ok(None)
}

/// `loadActiveEnvironmentFragment(baseDir)`.
fn load_active_environment_fragment(
    ctx: &Ctx,
    base_dir: &str,
) -> JsResult<Option<EnvironmentFragment>> {
    let Some(name) = read_active_environment_name(base_dir)? else {
        return Ok(None);
    };
    let file = read_environment_file(&join(&[base_dir, "environments", &format!("{name}.json")]))?;
    if !file.is_empty() {
        return Ok(Some(file));
    }
    match get_environment_by_name(ctx, &name)? {
        Some(environment) => fragment_from_environment_id(ctx, &environment.id).map(Some),
        None => Ok(None),
    }
}

/// `loadHomeEnvironmentFragment()`.
pub fn load_home_environment_fragment(ctx: &Ctx) -> JsResult<Option<EnvironmentFragment>> {
    load_active_environment_fragment(ctx, &db_rs::paths::harnesstap_dir(ctx.env))
}

/// `loadProjectActiveEnvironmentFragment(projectRoot)`.
pub fn load_project_active_environment_fragment(
    ctx: &Ctx,
    project_root: &str,
) -> JsResult<Option<EnvironmentFragment>> {
    load_active_environment_fragment(ctx, &join(&[project_root, ".harnesstap"]))
}

/// `loadPluginDefaultFragments(configuredPluginIds)`.
pub fn load_plugin_default_fragments(
    ctx: &Ctx,
    configured_plugin_ids: &[String],
) -> JsResult<Vec<EnvironmentFragment>> {
    let mut fragments = Vec::new();
    for id in configured_plugin_ids {
        let plugin = plugin_model_rs::get_plugin_by_id(ctx, id)?;
        if let Some(environment_id) = plugin.and_then(|p| p.default_environment_id) {
            fragments.push(fragment_from_environment_id(ctx, &environment_id)?);
        }
    }
    Ok(fragments)
}

/// `resolveEnvironmentCascadeForApply({ configuredPluginIds })`: the cascade, its secret refs
/// resolved over its vars.
pub fn resolve_environment_cascade_for_apply(
    ctx: &Ctx,
    configured_plugin_ids: &[String],
) -> JsResult<EnvironmentFragment> {
    let home = load_home_environment_fragment(ctx)?;
    let defaults = load_plugin_default_fragments(ctx, configured_plugin_ids)?;
    let mut cascaded = resolve_environment_cascade(home.as_ref(), &defaults);
    let resolved = resolve_secret_refs(ctx, &cascaded.secret_refs)?;
    spread(&mut cascaded.vars, &resolved);
    Ok(cascaded)
}

/// `str.replace(/\n$/, "")`.
fn strip_one_newline(mut s: String) -> String {
    if s.ends_with('\n') {
        s.pop();
    }
    s
}

fn secret_error(message: String) -> String {
    format!("Error: Secret ref could not be resolved: {message}")
}

/// `resolveSecretRef({ provider, ref })` (`secret-resolver.ts`).
pub fn resolve_secret_ref(ctx: &Ctx, secret_ref: &Value) -> JsResult<String> {
    let provider = secret_ref.get("provider").and_then(Value::as_str);
    let reference = secret_ref.get("ref").and_then(Value::as_str);
    let (Some(provider), Some(reference)) = (provider, reference) else {
        return Err(held(
            "with a secret ref that is not a string provider and ref",
        ));
    };
    match provider {
        "env" => ctx.env.var(reference).ok_or_else(|| {
            secret_error(format!("environment variable \"{reference}\" is not set"))
        }),
        "file" => fs::read(reference)
            .map(|b| strip_one_newline(String::from_utf8_lossy(&b).into_owned()))
            .map_err(|_| secret_error(format!("file \"{reference}\" is missing or unreadable"))),
        "keychain" => keychain_secret(reference),
        other => Err(format!("Error: Unknown secret provider: {other}")),
    }
}

/// `resolveKeychainSecret(ref)`: `security find-generic-password` on macOS.
fn keychain_secret(reference: &str) -> JsResult<String> {
    if !cfg!(target_os = "macos") {
        return Err(secret_error(
            "keychain provider is only supported on macOS".into(),
        ));
    }
    let (service, account) = match reference.split_once('/') {
        Some((service, account)) => (service, Some(account).filter(|a| !a.is_empty())),
        None => (reference, None),
    };
    if service.is_empty() {
        return Err(secret_error(format!(
            "keychain ref \"{reference}\" must include a service name"
        )));
    }
    let mut args = vec!["find-generic-password", "-s", service, "-w"];
    if let Some(account) = account {
        args.splice(2..2, ["-a", account]);
    }
    let label = account.map_or_else(|| service.to_owned(), |a| format!("{service}/{a}"));
    match std::process::Command::new("security")
        .args(&args)
        .stdin(std::process::Stdio::null())
        .output()
    {
        Ok(out) if out.status.success() => Ok(strip_one_newline(
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )),
        _ => Err(secret_error(format!(
            "keychain item \"{label}\" was not found"
        ))),
    }
}

/// `resolveSecretRefs(secretRefs)`.
pub fn resolve_secret_refs(
    ctx: &Ctx,
    secret_refs: &Map<String, Value>,
) -> JsResult<Map<String, Value>> {
    let mut vars = Map::new();
    for (key, secret_ref) in ordered_entries(secret_refs) {
        vars.insert(key.clone(), resolve_secret_ref(ctx, secret_ref)?.into());
    }
    Ok(vars)
}

/// `fragmentToEnvironmentResources(fragment)`, from the fragment's `vars` (any JSON values).
pub fn fragment_to_environment_resources(ctx: &Ctx, vars: &Map<String, Value>) -> Vec<Value> {
    let now = ctx.clock.now_iso();
    ordered_entries(vars)
        .into_iter()
        .map(|(key, value)| {
            json!({
                "id": format!("cascade:{key}"),
                "type": "env_var",
                "name": key,
                "description": "",
                "content": "",
                "metadata": { "key": key, "value": value },
                "source": "environment-cascade",
                "namespace": "",
                "origin_kind": "manual",
                "origin_ref": "",
                "content_hash": "",
                "content_blob_ref": "",
                "created_at": now,
                "updated_at": now,
            })
        })
        .collect()
}

/// `mergeResolvedEnvironmentIntoResources(resources, cascade)`: the resources without their
/// environment ones, the cascade's vars after them, one per `type:name` (the last value in the
/// first place).
pub fn merge_resolved_environment_into_resources(
    ctx: &Ctx,
    resources: &[Value],
    cascade: &Value,
) -> JsResult<Vec<Value>> {
    let vars = match cascade.get("vars") {
        Some(Value::Object(vars)) => vars,
        None | Some(Value::Null) => {
            return Err(type_error("Cannot convert undefined or null to object"));
        }
        Some(_) => {
            return Err(held(
                "with a resolved environment whose vars is not an object",
            ));
        }
    };
    let mut order: Vec<String> = Vec::new();
    let mut by_key: Map<String, Value> = Map::new();
    let kept = resources.iter().filter(|r| {
        !ENVIRONMENT_RESOURCE_TYPES.contains(&r.get("type").and_then(Value::as_str).unwrap_or(""))
    });
    for resource in kept
        .cloned()
        .chain(fragment_to_environment_resources(ctx, vars))
    {
        let (Some(kind), Some(name)) = (
            resource.get("type").and_then(Value::as_str),
            resource.get("name").and_then(Value::as_str),
        ) else {
            return Err(held("with a resource whose type or name is not a string"));
        };
        let key = format!("{kind}:{name}");
        if !by_key.contains_key(&key) {
            order.push(key.clone());
        }
        by_key.insert(key, resource);
    }
    Ok(order
        .into_iter()
        .filter_map(|k| by_key.remove(&k))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cascade built here keeps keys in the order they were set; the resources come out in
    /// `Object.entries` order (array-index keys first). Recorded inputs are already in that order.
    #[test]
    fn cascade_resources_follow_object_entries_order() {
        let db = db_rs::connection::Db::from_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
            ":memory:",
        );
        let env = |_: &str| None;
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &models_rs::SystemClock,
            ids: &models_rs::UlidIds,
        };
        let mut vars = Map::new();
        vars.insert("API".into(), "a".into());
        vars.insert("10".into(), "b".into());
        vars.insert("2".into(), "c".into());
        let names: Vec<Value> = fragment_to_environment_resources(&ctx, &vars)
            .into_iter()
            .map(|r| r["name"].clone())
            .collect();
        assert_eq!(names, ["2", "10", "API"]);
    }
}
