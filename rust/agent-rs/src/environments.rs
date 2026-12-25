//! `src/agent/environment-handlers.ts` (`GET /v1/environments`) and
//! `src/agent/parity-handlers/environments.ts` (the other environment routes), with what they call
//! of `src/services/environment-commands.ts`, `environment-session.ts` and `environment-status.ts`.
//!
//! Unlike the original, a write is refused (409) while a profile is applied, a write that fails is
//! rolled back, a resource without the fields of its type is left out, and a keychain secret is
//! never read here: the status says so in a warning.

use db_rs::connection::Db;
use emit_rs::js::{ordered_entries, trim};
use models_rs::environment::{
    self as env_model, Environment, EnvironmentLookup, resolve_environment_selector,
};
use serde_json::{Map, Value, json};
use serializers_rs::environment_capture;
use serializers_rs::environment_cascade::{
    EnvironmentFragment, fragment_from_environment_id, js_ordered, resolve_secret_ref,
};
use serializers_rs::js::join;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_text;
use crate::boot::{model, open_library};
use crate::{Ctx, Request, Response, Target, apply_lock_held};

/// The names every plain object inherits: an update that leaves one out keeps it, and the status
/// finds it different where the process does not set it.
const INHERITED: [&str; 11] = [
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
    "constructor",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toLocaleString",
    "toString",
    "valueOf",
];

/// `GET /v1/environments`.
pub(crate) fn handle_environments_list(request: &Request, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    let environments = open_library(ctx.env)
        .map_err(failed)
        .and_then(|db| env_model::list_environments(&model(&db, ctx.env)).map_err(failed));
    let environments = match environments {
        Ok(environments) => environments,
        Err(refused) => return refused,
    };
    let environments: Vec<Value> = environments
        .iter()
        .map(|e| {
            json!({
                "id": e.id,
                "name": e.name,
                // `environment.description || null`
                "description": if e.description.is_empty() { Value::Null } else { json!(e.description) },
            })
        })
        .collect();
    Response::json(200, &json!({ "environments": environments }))
}

/// A library or a file that cannot be read or written.
fn failed(e: impl std::fmt::Display) -> Response {
    let message = e.to_string();
    let message = message.strip_prefix("Error: ").unwrap_or(&message);
    error(500, "internal_error", message)
}

enum Route {
    List,
    Status,
    Show(String),
    Create,
    Update(String),
    Delete(String),
    Use(String),
    /// A name that does not decode.
    Undecodable(String),
}

/// `parseEnvironmentRoute`.
fn parse_route(method: &str, pathname: &str) -> Option<Route> {
    let named = |name: &str, route: fn(String) -> Route| {
        let decoded = crate::library_resource_files::decode_uri_component(name);
        decoded.map_or_else(|| Route::Undecodable(name.to_owned()), route)
    };
    let rest = pathname.strip_prefix("/v1/environments")?;
    match (method, rest) {
        ("GET", "/" | "/list") => return Some(Route::List),
        ("POST", "" | "/") => return Some(Route::Create),
        ("GET", "/status") => return Some(Route::Status),
        _ => {}
    }
    let rest = rest.strip_prefix('/')?;
    let segment = |s: &str| !s.is_empty() && !s.contains('/');
    if method == "POST" {
        let name = rest.strip_suffix("/use").filter(|n| segment(n))?;
        return Some(named(name, Route::Use));
    }
    if !segment(rest) {
        return None;
    }
    match method {
        "GET" => Some(named(rest, Route::Show)),
        "PUT" => Some(named(rest, Route::Update)),
        "DELETE" => Some(named(rest, Route::Delete)),
        _ => None,
    }
}

/// Whether `tryHandle` answers this method and path.
pub(crate) fn owns(method: &str, pathname: &str) -> bool {
    parse_route(method, pathname).is_some()
}

fn error(status: u16, error: &str, message: &str) -> Response {
    Response::json(status, &json!({ "error": error, "message": message }))
}

/// `tryHandle`.
pub(crate) fn handle_environments(
    request: &Request,
    target: &Target,
    ctx: &Ctx,
) -> Option<Response> {
    let route = parse_route(&request.method.to_uppercase(), &target.pathname)?;
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    Some(answer(route, request, target, ctx).unwrap_or_else(|refused| refused))
}

fn not_found(selector: &str) -> Response {
    let message = format!("Environment not found: {selector}");
    error(404, "not_found", &message)
}

/// The answer, or the refusal, which leaves everything as it was.
fn answer(
    route: Route,
    request: &Request,
    target: &Target,
    ctx: &Ctx,
) -> Result<Response, Response> {
    if let Route::Undecodable(name) = &route {
        return Err(not_found(name));
    }
    let reads = matches!(route, Route::List | Route::Status | Route::Show(_));
    if !reads && (crate::switch::in_progress(ctx) || apply_lock_held(ctx)) {
        return Err(crate::switch::busy());
    }
    let db = open_library(ctx.env).map_err(failed)?;
    let mctx = model(&db, ctx.env);
    match route {
        Route::List => list(&mctx, ctx),
        Route::Status => status(&mctx, ctx),
        Route::Show(name) => show_with_drift(&mctx, ctx, &resolve(&mctx, &name)?),
        Route::Create => create(request, &db, &mctx, ctx),
        Route::Update(name) => update(request, &name, &db, &mctx),
        Route::Delete(name) => delete(request, target, &name, &db, &mctx),
        Route::Use(name) => use_environment(request, &name, &mctx, ctx),
        Route::Undecodable(name) => Err(not_found(&name)),
    }
}

/// `resolveEnvironmentOrThrow`, its errors as `mapEnvironmentError` answers them. The selector is a
/// name, an id or the start of one, never a pattern.
fn resolve(mctx: &models_rs::Ctx, selector: &str) -> Result<Environment, Response> {
    match resolve_environment_selector(mctx, selector).map_err(failed)? {
        // `%` and `_` in a selector are not patterns: only a name or an id prefix finds one.
        EnvironmentLookup::Found { environment }
            if environment.name != selector
                && !environment
                    .id
                    .to_ascii_lowercase()
                    .starts_with(&selector.to_ascii_lowercase()) =>
        {
            Err(not_found(selector))
        }
        EnvironmentLookup::Found { environment } => Ok(environment),
        EnvironmentLookup::NotFound => Err(not_found(selector)),
        EnvironmentLookup::Ambiguous { matches } => {
            let ids: Vec<String> = matches.into_iter().map(|e| e.id).collect();
            let message = format!(
                "Environment selector is ambiguous: {selector} ({})",
                ids.join(", ")
            );
            // `mapEnvironmentError` looks for these words anywhere, the selector included.
            Err(
                if message.contains("UNIQUE constraint failed")
                    || message.contains("already exists")
                {
                    error(409, "environment_exists", &message)
                } else {
                    error(500, "internal_error", &message)
                },
            )
        }
    }
}

/// `readActiveEnvironmentName`: the file's string `name`, when it parses and is not empty.
/// A file that cannot be read names none.
fn read_active_name(path: &str) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let parsed = js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes))?.ok()?;
    match parsed.get("name") {
        Some(js_json_rs::JsonValue::String(name)) if !name.is_empty() => Some(name.clone()),
        _ => None,
    }
}

/// `globalActiveEnvironmentPath`.
fn global_active_path(ctx: &Ctx) -> String {
    let dir = db_rs::paths::harnesstap_dir(ctx.env);
    join(&[&dir, "active-environment.json"])
}

/// `getGlobalActiveEnvironmentName`; a file that cannot be read names none.
pub(crate) fn global_active_name(ctx: &Ctx) -> Option<String> {
    read_active_name(&global_active_path(ctx))
}

/// `getLocalActiveEnvironmentName`.
fn local_active_name(ctx: &Ctx) -> Option<String> {
    let set = |name: &str| ctx.env.var(name).filter(|v| !v.is_empty());
    if let Some(name) = set("HARNESSTAP_LOCAL_ENVIRONMENT") {
        return Some(name);
    }
    // `environmentSessionKey`: `process.ppid` when the variable names none.
    let key = set("HARNESSTAP_SESSION")
        .or_else(|| os_rs::parent_id().map(|id| id.to_string()))
        .unwrap_or_default();
    let dir = db_rs::paths::harnesstap_dir(ctx.env);
    read_active_name(&join(&[&dir, "sessions", &key, "active-environment.json"]))
}

/// `handleList`.
fn list(mctx: &models_rs::Ctx, ctx: &Ctx) -> Result<Response, Response> {
    let active = global_active_name(ctx);
    let mut environments = Vec::new();
    for e in env_model::list_environments(mctx).map_err(failed)? {
        environments.push(json!({
            "id": e.id,
            "name": e.name,
            "description": if e.description.is_empty() { Value::Null } else { json!(e.description) },
            "value_count": env_model::get_environment_resources(mctx, &e.id).map_err(failed)?.len(),
            "secret_ref_count": env_model::get_environment_secret_refs(mctx, &e.id).map_err(failed)?.len(),
            "reference_count": env_model::list_environment_references(mctx, &e.id).map_err(failed)?.plugins.len(),
            "is_global_active": active.as_deref() == Some(e.name.as_str()),
        }));
    }
    Ok(Response::json(
        200,
        &json!({ "environments": environments }),
    ))
}

/// `resolveSecretRefsBestEffort`, then `detectVarDrift`: the warnings and the drift.
fn drift(
    mctx: &models_rs::Ctx,
    ctx: &Ctx,
    fragment: &EnvironmentFragment,
) -> (Vec<Value>, Vec<Value>) {
    let mut expected = fragment.vars.clone();
    let mut warnings = Vec::new();
    for (key, secret_ref) in ordered_entries(&fragment.secret_refs) {
        let provider = secret_ref.get("provider").and_then(Value::as_str);
        let resolved = if provider == Some("keychain") {
            Err("Secret ref was not checked: the agent does not read the keychain".to_owned())
        } else {
            resolve_secret_ref(mctx, secret_ref)
        };
        match resolved {
            Ok(value) => {
                expected.insert(key.clone(), value.into());
            }
            Err(e) => {
                let message = e.strip_prefix(serializers_rs::HELD_PREFIX).unwrap_or(&e);
                let message = message.strip_prefix("Error: ").unwrap_or(message);
                warnings.push(json!({ "key": key, "message": message }));
            }
        }
    }
    let mut entries = ordered_entries(&expected);
    entries.sort_by(|a, b| collate_rs::locale_compare(a.0, b.0));
    let mut drift = Vec::new();
    for (key, want) in entries {
        let actual = ctx.env.var(key);
        if actual.is_none() && INHERITED.contains(&key.as_str()) {
            drift.push(json!({ "key": key, "expected": want, "kind": "mismatch" }));
            continue;
        }
        let kind = match &actual {
            None => "missing",
            Some(actual) if Some(actual.as_str()) != want.as_str() => "mismatch",
            Some(_) => continue,
        };
        drift.push(json!({ "key": key, "expected": want, "actual": actual, "kind": kind }));
    }
    (warnings, drift)
}

/// `detectEnvironmentStatus({})`.
fn status(mctx: &models_rs::Ctx, ctx: &Ctx) -> Result<Response, Response> {
    let global = global_active_name(ctx);
    let local = local_active_name(ctx);
    let effective = local.clone().or_else(|| global.clone());
    let active = match &effective {
        Some(name) => env_model::get_environment_by_name(mctx, name).map_err(failed)?,
        None => None,
    };
    let resolved = match active {
        Some(environment) => fragment_from_environment_id(mctx, &environment.id).map_err(failed)?,
        None => EnvironmentFragment::default(),
    };
    let (warnings, drift) = drift(mctx, ctx, &resolved);
    Ok(Response::json(
        200,
        &json!({
            "global_environment": global,
            "local_environment": local,
            "effective_environment": effective,
            "plugin_defaults": [],
            "resolved": resolved.to_value(),
            "secret_warnings": warnings,
            "has_drift": !drift.is_empty(),
            "drift": drift,
        }),
    ))
}

/// `showEnvironmentCommand` of an environment.
fn show(mctx: &models_rs::Ctx, environment: &Environment) -> Result<Map<String, Value>, Response> {
    let mut env_vars = Map::new();
    let mut model_configs: Vec<(String, Value)> = Vec::new();
    let mut permissions: Vec<(String, Value)> = Vec::new();
    for row in env_model::get_environment_resources(mctx, &environment.id).map_err(failed)? {
        let r = row.resource;
        let text = |key: &str| r.metadata.get(key).and_then(Value::as_str);
        match r.resource_type.as_str() {
            "env_var" => {
                if let (Some(key), Some(value)) = (text("key"), text("value")) {
                    env_vars.insert(key.to_owned(), value.into());
                }
            }
            "model_config" => {
                let Some(model) = text("model") else { continue };
                let mut entry = json!({ "name": r.name, "model": model });
                if let Some(provider) = text("provider").filter(|p| !p.is_empty()) {
                    entry["provider"] = json!(provider);
                }
                model_configs.push((r.name.clone(), entry));
            }
            "permission" => {
                let (Some(action), Some(pattern)) = (text("action"), text("pattern")) else {
                    continue;
                };
                let entry = json!({ "name": r.name, "action": action, "pattern": pattern });
                permissions.push((r.name.clone(), entry));
            }
            _ => {}
        }
    }
    let sorted = |mut rows: Vec<(String, Value)>| -> Vec<Value> {
        rows.sort_by(|a, b| collate_rs::locale_compare(&a.0, &b.0));
        rows.into_iter().map(|(_, value)| value).collect()
    };
    let secret_refs: Map<String, Value> =
        env_model::get_environment_secret_refs(mctx, &environment.id)
            .map_err(failed)?
            .into_iter()
            .map(|r| (r.key, json!({ "provider": r.provider, "ref": r.reference })))
            .collect();
    let references =
        env_model::list_environment_references(mctx, &environment.id).map_err(failed)?;
    let mut payload = Map::new();
    payload.insert("environment".into(), json!(environment));
    payload.insert(
        "values".into(),
        json!({
            "env_vars": js_ordered(&env_vars),
            "model_configs": sorted(model_configs),
            "permissions": sorted(permissions),
        }),
    );
    payload.insert("secret_refs".into(), json!(js_ordered(&secret_refs)));
    payload.insert("references".into(), json!(references));
    Ok(payload)
}

/// `handleShow`.
fn show_with_drift(
    mctx: &models_rs::Ctx,
    ctx: &Ctx,
    environment: &Environment,
) -> Result<Response, Response> {
    let mut payload = show(mctx, environment)?;
    let fragment = fragment_from_environment_id(mctx, &environment.id).map_err(failed)?;
    let (_, drift) = drift(mctx, ctx, &fragment);
    payload.insert("has_detected_drift".into(), (!drift.is_empty()).into());
    Ok(Response::json(200, &Value::Object(payload)))
}

/// `readJsonObject`.
fn read_object(request: &Request) -> Result<Map<String, Value>, Response> {
    let raw = request_text(request);
    if trim(&raw).is_empty() {
        return Ok(Map::new());
    }
    let Ok(parsed) = js_json_rs::parse(&raw) else {
        return Err(error(400, "invalid_json", "Request body must be JSON"));
    };
    match parsed.to_value() {
        Some(Value::Object(body)) => Ok(body),
        Some(_) => Err(invalid("Request body must be an object")),
        None => Err(invalid("Request body holds a number out of range")),
    }
}

fn invalid(message: &str) -> Response {
    error(400, "invalid_body", message)
}

/// `setGlobalActiveEnvironment`: the file it wrote.
pub(crate) fn write_active(ctx: &Ctx, name: &str) -> Option<String> {
    let path = global_active_path(ctx);
    let text = serde_json::to_string_pretty(&json!({ "name": name })).ok()?;
    std::fs::write(&path, format!("{text}\n")).ok()?;
    Some(path)
}

/// `handleCreate`.
fn create(
    request: &Request,
    db: &Db,
    mctx: &models_rs::Ctx,
    ctx: &Ctx,
) -> Result<Response, Response> {
    let body = read_object(request)?;
    let text = |key: &str| body.get(key).and_then(Value::as_str).map_or("", trim);
    let name = text("name");
    if name.is_empty() {
        return Err(error(400, "invalid_name", "name is required"));
    }
    let mode = body.get("mode").and_then(Value::as_str);
    if !matches!(mode, Some("blank" | "from-project" | "from-plugin")) {
        return Err(invalid("mode must be blank, from-project, or from-plugin"));
    }
    if env_model::get_environment_by_name(mctx, name)
        .map_err(failed)?
        .is_some()
    {
        let message = format!("Environment already exists: {name}");
        return Err(error(409, "environment_exists", &message));
    }
    let source = match mode {
        Some("from-project") => {
            let root = text("projectPath");
            if !os_rs::is_absolute(root) {
                return Err(error(
                    400,
                    "projectPath_required",
                    "from-project requires an absolute projectPath",
                ));
            }
            let found = source(environment_capture::capture(mctx, "/", root, &[], false))?;
            Some(Source {
                mode: "from-project",
                description: format!("captured environment {name}"),
                requirements: found.requirements,
                material: found.material,
                models: found.models,
            })
        }
        Some("from-plugin") => {
            let plugins = body.get("plugins").and_then(Value::as_array);
            let plugins = plugins.into_iter().flatten().filter_map(Value::as_str);
            let plugins: Vec<&str> = plugins.filter(|p| !trim(p).is_empty()).collect();
            if plugins.is_empty() {
                return Err(invalid("from-plugin requires a non-empty plugins array"));
            }
            let found = source(environment_capture::derive(mctx, &plugins))?;
            Some(Source {
                mode: "from-plugin",
                description: text("description").to_owned(),
                requirements: found.requirements,
                material: found.material,
                models: found.models,
            })
        }
        _ => None,
    };
    let tx = db.conn.unchecked_transaction().map_err(failed)?;
    let description = source.as_ref().map(|s| s.description.as_str());
    let description = description.unwrap_or_else(|| text("description"));
    let created = env_model::create_environment(mctx, name, Some(description)).map_err(failed)?;
    if let Some(source) = &source {
        let written = source.material.persist(mctx, &created.id, &source.models);
        written.map_err(failed)?;
    }
    let environment = show(mctx, &created)?;
    // The file goes before the commit: a write that fails rolls back.
    if body.get("useAfterCreate") == Some(&Value::Bool(true)) {
        let previous = std::fs::read(global_active_path(ctx)).ok();
        let path = write_active(ctx, name).ok_or_else(active_not_written)?;
        if let Err(e) = tx.commit() {
            let _ = match previous {
                Some(bytes) => std::fs::write(&path, bytes),
                None => std::fs::remove_file(&path),
            };
            return Err(failed(e));
        }
    } else {
        tx.commit().map_err(failed)?;
    }
    let answer = match source {
        None => json!({ "mode": "blank", "environment": environment, "missing_keys": [] }),
        Some(source) => json!({
            "mode": source.mode,
            "environment": environment,
            "missing_keys": source.material.missing_keys(&source.requirements, false),
            "persisted": true,
        }),
    };
    Ok(Response::json(200, &answer))
}

fn active_not_written() -> Response {
    failed("The active environment file could not be written")
}

/// What an environment is created from, or why it cannot be read.
fn source<T>(found: Option<Result<T, String>>) -> Result<T, Response> {
    let found = found.unwrap_or_else(|| {
        Err("The project or the plugins hold data that cannot be read".to_owned())
    });
    found.map_err(|e| {
        let e = e.strip_prefix(serializers_rs::HELD_PREFIX).unwrap_or(&e);
        let message = e.strip_prefix("Error: ").unwrap_or(e);
        error(400, "source_unreadable", message)
    })
}

/// What `handleCreate` fills an environment with, other than a blank one.
struct Source {
    mode: &'static str,
    description: String,
    requirements: environment_capture::Requirements,
    material: environment_capture::Material,
    models: Vec<(String, String)>,
}

struct Permission {
    name: Option<String>,
    action: String,
    pattern: String,
}

/// What `handleUpdate` reads of the body once it is valid, in `Object.entries` order.
struct Update {
    env_vars: Vec<(String, String)>,
    /// Key, provider and ref.
    secrets: Vec<[String; 3]>,
    /// Name, model and provider.
    models: Vec<(String, String, Option<String>)>,
    permissions: Vec<Permission>,
}

/// The checks of `handleUpdate`, in its order.
fn parse_update(body: &Map<String, Value>) -> Result<Update, Response> {
    let empty = Map::new();
    let object = |key: &str, message: &str| match body.get(key) {
        None => Ok(&empty),
        Some(Value::Object(map)) => Ok(map),
        Some(_) => Err(invalid(message)),
    };
    let array = |key: &str, message: &str| match body.get(key) {
        None => Ok(&[][..]),
        Some(Value::Array(items)) => Ok(items.as_slice()),
        Some(_) => Err(invalid(message)),
    };
    let text = |entry: &Value, key: &str| entry.get(key).and_then(Value::as_str).map(str::to_owned);
    // `typeof entry.name === "string" && entry.name.trim()`: kept untrimmed.
    let name = |entry: &Value| text(entry, "name").filter(|n| !trim(n).is_empty());

    let env_vars = ordered_entries(object("env_vars", "env_vars must be an object")?)
        .into_iter()
        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
        .collect();
    let mut secrets = Vec::new();
    for (key, entry) in ordered_entries(object("secret_refs", "secret_refs must be an object")?) {
        let Some(reference) = text(entry, "ref") else {
            return Err(invalid("secret_refs entries need provider and ref"));
        };
        match text(entry, "provider") {
            Some(p) if matches!(p.as_str(), "keychain" | "env" | "file") => {
                secrets.push([key.clone(), p, reference]);
            }
            _ => {
                return Err(invalid("secret provider must be keychain, env, or file"));
            }
        }
    }
    let mut models = Vec::new();
    for entry in array("model_configs", "model_configs must be an array")? {
        let Some(model) = text(entry, "model") else {
            return Err(invalid("model_configs entries need a model"));
        };
        let name = name(entry).unwrap_or_else(|| "default".into());
        models.push((name, model, text(entry, "provider")));
    }
    let mut permissions = Vec::new();
    for entry in array("permissions", "permissions must be an array")? {
        let Some(pattern) = text(entry, "pattern") else {
            return Err(invalid("permissions entries need action and pattern"));
        };
        match text(entry, "action") {
            Some(action) if matches!(action.as_str(), "allow" | "deny" | "ask") => {
                permissions.push(Permission {
                    name: name(entry),
                    action,
                    pattern,
                });
            }
            _ => return Err(invalid("permission action must be allow, deny, or ask")),
        }
    }
    Ok(Update {
        env_vars,
        secrets,
        models,
        permissions,
    })
}

/// `handleUpdate`: what the body leaves out is removed. In one transaction, where the original
/// writes one row after the other; only a value's empty blob, which the original
/// then writes too, outlives a rollback.
fn update(
    request: &Request,
    name: &str,
    db: &Db,
    mctx: &models_rs::Ctx,
) -> Result<Response, Response> {
    let body = read_object(request)?;
    let environment = resolve(mctx, name)?;
    let current = show(mctx, &environment)?;
    let next = parse_update(&body)?;
    let id = environment.id.as_str();
    let keys = |value: Option<&Value>| -> Vec<String> {
        let map = value.and_then(Value::as_object);
        map.map_or_else(Vec::new, |m| m.keys().cloned().collect())
    };
    let values = &current["values"];
    let inherited = |key: &str| INHERITED.contains(&key);
    let listed = |key: &str| values[key].as_array().cloned().unwrap_or_default();

    let tx = db.conn.unchecked_transaction().map_err(failed)?;
    if let Some(Value::String(description)) = body.get("description") {
        mctx.db
            .run(
                "UPDATE environments SET description = ?, updated_at = ? WHERE id = ?",
                [description.as_str(), &mctx.clock.now_iso(), id],
            )
            .map_err(failed)?;
    }
    for key in keys(values.get("env_vars")) {
        if !inherited(&key) && !next.env_vars.iter().any(|(k, _)| *k == key) {
            env_model::remove_environment_env_var(mctx, id, &key).map_err(failed)?;
        }
    }
    for (key, value) in &next.env_vars {
        env_model::upsert_environment_env_var(mctx, id, key, value).map_err(failed)?;
    }
    for key in keys(current.get("secret_refs")) {
        if !inherited(&key) && !next.secrets.iter().any(|[k, ..]| *k == key) {
            env_model::remove_secret_ref_from_environment(mctx, id, &key).map_err(failed)?;
        }
    }
    for [key, provider, reference] in &next.secrets {
        env_model::add_secret_ref_to_environment(mctx, id, key, provider, reference)
            .map_err(failed)?;
    }
    for existing in listed("model_configs") {
        let name = existing["name"].as_str().unwrap_or("");
        if !next.models.iter().any(|(n, ..)| n == name) {
            env_model::remove_environment_model_config(mctx, id, Some(name)).map_err(failed)?;
        }
    }
    for (name, model, provider) in &next.models {
        env_model::upsert_environment_model_config(
            mctx,
            id,
            model,
            provider.as_deref(),
            Some(name),
        )
        .map_err(failed)?;
    }
    // `permissionIdentity`
    let identity = |name: &str, action: &str, pattern: &str| match name {
        "" => format!("{action}:{pattern}"),
        name => name.to_owned(),
    };
    let kept: Vec<String> = next
        .permissions
        .iter()
        .map(|p| identity(p.name.as_deref().unwrap_or(""), &p.action, &p.pattern))
        .collect();
    for existing in listed("permissions") {
        let field = |key: &str| existing[key].as_str().unwrap_or("");
        let (name, action, pattern) = (field("name"), field("action"), field("pattern"));
        if kept.contains(&identity(name, action, pattern)) {
            continue;
        }
        let (name, action, pattern) = if name.is_empty() {
            (None, Some(action), Some(pattern))
        } else {
            (Some(name), None, None)
        };
        env_model::remove_environment_permission(mctx, id, name, action, pattern)
            .map_err(failed)?;
    }
    for p in &next.permissions {
        env_model::upsert_environment_permission(
            mctx,
            id,
            &p.action,
            &p.pattern,
            p.name.as_deref(),
        )
        .map_err(failed)?;
    }
    let updated = env_model::get_environment(mctx, id)
        .map_err(failed)?
        .ok_or_else(|| not_found(name))?;
    let payload = show(mctx, &updated)?;
    tx.commit().map_err(failed)?;
    Ok(Response::json(200, &Value::Object(payload)))
}

/// `handleDelete`: a body it cannot read is ignored.
fn delete(
    request: &Request,
    target: &Target,
    name: &str,
    db: &Db,
    mctx: &models_rs::Ctx,
) -> Result<Response, Response> {
    let environment = resolve(mctx, name)?;
    let force_body = match read_object(request) {
        Ok(body) => body.get("force") == Some(&Value::Bool(true)),
        Err(_) => false,
    };
    let force = target.param("force").as_deref() == Some("true") || force_body;
    let references =
        env_model::list_environment_references(mctx, &environment.id).map_err(failed)?;
    if !force && !references.plugins.is_empty() {
        let message = format!(
            "Environment \"{}\" is still referenced by configured plugins",
            environment.name
        );
        return Err(Response::json(
            409,
            &json!({
                "error": "environment_referenced",
                "message": message,
                "references": references,
            }),
        ));
    }
    let tx = db.conn.unchecked_transaction().map_err(failed)?;
    for plugin in &references.plugins {
        plugin_model_rs::set_plugin_default_environment(mctx, &plugin.id, None).map_err(failed)?;
    }
    let references =
        env_model::list_environment_references(mctx, &environment.id).map_err(failed)?;
    let deleted = env_model::delete_environment(mctx, &environment.id).map_err(failed)?;
    tx.commit().map_err(failed)?;
    Ok(Response::json(
        200,
        &json!({ "deleted": deleted, "references": references }),
    ))
}

/// `handleUse`.
fn use_environment(
    request: &Request,
    name: &str,
    mctx: &models_rs::Ctx,
    ctx: &Ctx,
) -> Result<Response, Response> {
    let body = read_object(request)?;
    if body.get("local") == Some(&Value::Bool(true)) {
        return Err(invalid("Session-local environment use is CLI-only"));
    }
    let environment = resolve(mctx, name)?;
    let path = write_active(ctx, &environment.name).ok_or_else(active_not_written)?;
    Ok(Response::json(
        200,
        &json!({
            "environment_id": environment.id,
            "environment_name": environment.name,
            "scope": "global",
            "active_environment_file": path,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Home;

    const PROD: &str = "01JENVPRD00000000000000000";

    fn home(name: &str) -> Home {
        let home = Home::new(name);
        home.sql(&format!(
            r#"INSERT INTO environments (id, name, description, created_at, updated_at) VALUES
                 ('{PROD}', 'prod', '', '2026-01-01', '2026-01-01'),
                 ('short-id', 'short', '', '2026-01-01', '2026-01-01');
               INSERT INTO environment_secret_refs (environment_id, key, provider, ref)
               VALUES ('{PROD}', 'KEY', 'env', 'HT_UNSET');
               INSERT INTO plugins (id, name, version, tags, created_at, updated_at,
                 default_environment_id)
               VALUES ('p1', 'one', '1.0.0', '[]', '2026-01-01', '2026-01-01', '{PROD}');"#
        ));
        home
    }

    #[test]
    fn routes() {
        for (method, path) in [
            ("GET", "/v1/environments"),
            ("PATCH", "/v1/environments/prod"),
            ("POST", "/v1/environments/prod"),
            ("PUT", "/v1/environments/a/b"),
            ("GET", "/v1/environments/prod/use"),
            ("POST", "/v1/environments//use"),
            ("GET", "/v1/environmentsx"),
        ] {
            assert!(!owns(method, path), "{method} {path}");
        }
        assert!(owns("PUT", "/v1/environments/list"));
        assert!(owns("POST", "/v1/environments/a%2Fb/use"));
    }

    #[test]
    fn refusals_touch_nothing() {
        let home = home("environment-routes");
        let project = r#"{"name":"n","mode":"from-project","projectPath":"/p"}"#;
        assert_eq!(home.held("POST", "/v1/environments", project), Some(400));
        // The end of an id behind a `%`: a pattern would find that environment.
        let (_, shown) = home.json("GET", "/v1/environments/prod", "");
        let id = shown["environment"]["id"].as_str().unwrap();
        let end = format!("%25{}", &id[id.len() - 4..]);
        for name in ["nope", end.as_str(), "%zz"] {
            let path = format!("/v1/environments/{name}");
            for (method, path) in [
                ("GET", path.clone()),
                ("PUT", path.clone()),
                ("DELETE", path.clone()),
                ("POST", format!("{path}/use")),
            ] {
                assert_eq!(home.held(method, &path, ""), Some(404), "{method} {path}");
            }
        }
        let prod = "/v1/environments/prod";
        assert_eq!(
            home.held("PUT", prod, r#"{"env_vars":{"A":1e999}}"#),
            Some(400)
        );

        // An apply may be running.
        let lock = home.dot().join("profile-apply.lock");
        std::fs::write(&lock, "").unwrap();
        assert_eq!(home.held("PUT", prod, "{}"), Some(409));
        assert_eq!(home.held("DELETE", prod, r#"{"force":true}"#), Some(409));
        assert_eq!(home.held("GET", prod, ""), Some(200));
        std::fs::remove_file(&lock).unwrap();
    }

    /// An update that leaves out a name every object inherits keeps it.
    #[test]
    fn any_variable_name_is_kept() {
        let home = home("environment-names");
        let prod = "/v1/environments/prod";
        let vars = r#"{"env_vars":{"__proto__":"x","constructor":"y"}}"#;
        assert_eq!(home.call("PUT", prod, vars), Some(200));
        let (_, body) = home.json("GET", prod, "");
        let kept = &body["values"]["env_vars"];
        assert_eq!(
            (&kept["__proto__"], &kept["constructor"]),
            (&json!("x"), &json!("y"))
        );
        let (_, body) = home.json("PUT", prod, "{}");
        assert_eq!(body["values"]["env_vars"], json!({ "constructor": "y" }));
        assert_eq!(home.call("DELETE", "/v1/environments/short", ""), Some(200));
    }

    /// A write that fails after others takes them back.
    #[test]
    fn a_late_failure_rolls_back() {
        let home = home("environment-routes-late");
        let prod = "/v1/environments/prod";
        // The active environment file cannot be written.
        let active = home.dot().join("active-environment.json");
        std::fs::create_dir(&active).unwrap();
        let create = r#"{"name":"n","mode":"blank","useAfterCreate":true}"#;
        assert_eq!(home.held("POST", "/v1/environments", create), Some(500));
        assert_eq!(home.held("POST", &format!("{prod}/use"), ""), Some(500));

        // Leaves the value's blob in place, and no value.
        let update = r#"{"description":"new","permissions":[{"action":"ask","pattern":"x"}]}"#;
        assert_eq!(home.call("PUT", prod, update), Some(200));
        assert_eq!(home.call("PUT", prod, "{}"), Some(200));
        home.sql(
            "CREATE TRIGGER refuse BEFORE INSERT ON environment_resources
             BEGIN SELECT RAISE(ABORT, 'refused'); END;
             CREATE TRIGGER refuse_delete BEFORE DELETE ON environments
             BEGIN SELECT RAISE(ABORT, 'refused'); END;",
        );
        assert_eq!(home.held("PUT", prod, update), Some(500));
        assert_eq!(home.held("DELETE", prod, r#"{"force":true}"#), Some(500));
        home.sql("DROP TRIGGER refuse; DROP TRIGGER refuse_delete;");
        assert_eq!(home.call("PUT", prod, update), Some(200));
        assert_eq!(home.call("DELETE", prod, r#"{"force":true}"#), Some(200));
    }

    /// The keychain is never read: a warning says so.
    #[test]
    fn a_keychain_secret_is_a_warning() {
        let home = home("environment-routes-keychain");
        let prod = "/v1/environments/prod";
        let secret = r#"{"secret_refs":{"KEY":{"provider":"keychain","ref":"ht-fake/none"}}}"#;
        assert_eq!(home.call("PUT", prod, secret), Some(200));
        assert_eq!(home.held("GET", prod, ""), Some(200));
        assert_eq!(home.call("POST", &format!("{prod}/use"), ""), Some(200));
        let (status, body) = home.json("GET", "/v1/environments/status", "");
        assert_eq!((status, &body["drift"]), (200, &json!([])));
        let warning = body["secret_warnings"][0]["message"].as_str().unwrap();
        assert!(warning.contains("does not read the keychain"), "{warning}");
    }

    #[test]
    fn a_source_that_fails_is_refused() {
        let home = home("environment-source");
        home.sql(
            "INSERT INTO plugins (id, name, version, origin, needs_config, created_at, updated_at,
               upstream_kind, upstream_ref, upstream_version_at_link) VALUES
               ('01HZZZZZZZZZZZZZZZZZZZZZZ2', 'orphan', '1.0.0', 'authored', '[]', '2026-01-01', '2026-01-01', 'extends', 'ghost', '1.0.0'),
               ('01HZZZZZZZZZZZZZZZZZZZZZZ3', 'odd', '1.0.0', 'authored', '[\"constructor\"]', '2026-01-01', '2026-01-01', '', '', ''),
               ('01HZZZZZZZZZZZZZZZZZZZZZZ4', 'two', '1.0.0', 'authored', '[]', '2026-01-01', '2026-01-01', '', '', '');
             INSERT INTO projects (id, local_id, name, local_path, tracked_at, created_at) VALUES
               ('j1', 'j1', 'bare', '/nonexistent/bare', '2026-01-01', '2026-01-01'),
               ('j2', 'j2', 'none', '/nonexistent/none', '2026-01-01', '2026-01-01');
             INSERT INTO project_plugins (project_id, plugin_id, platforms, applied_at) VALUES
               ('j1', '01HZZZZZZZZZZZZZZZZZZZZZZ4', '[]', '2026-01-01');",
        );
        for source in [
            r#""mode":"from-plugin","plugins":["two","ghost"]"#,
            r#""mode":"from-plugin","plugins":[","]"#,
            r#""mode":"from-plugin","plugins":["orphan"]"#,
            r#""mode":"from-plugin","plugins":["odd"]"#,
            r#""mode":"from-project","projectPath":"/nonexistent/untracked""#,
            r#""mode":"from-project","projectPath":"/nonexistent/none""#,
            r#""mode":"from-project","projectPath":"/nonexistent/bare""#,
        ] {
            let body = format!(r#"{{"name":"new","useAfterCreate":true,{source}}}"#);
            assert_eq!(
                home.held("POST", "/v1/environments", &body),
                Some(400),
                "{source}"
            );
        }
        let body = r#"{"name":"new","mode":"from-plugin","plugins":["two"]}"#;
        assert_eq!(home.call("POST", "/v1/environments", body), Some(200));
    }
}
