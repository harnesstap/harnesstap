//! `src/agent/environment-handlers.ts` (`GET /v1/environments`) and
//! `src/agent/parity-handlers/environments.ts` (the other environment routes), with what they call
//! of `src/services/environment-commands.ts`, `environment-session.ts` and `environment-status.ts`.
//!
//! Held (`None`, before any write or rolled back with it): a name `decodeURIComponent` rejects
//! (the original throws), a body holding U+FFFD (it may be a lone surrogate) or a number JSON
//! cannot write, `__proto__` as a key, a write to an environment `resolve_to_write` does not take, a keychain secret or one read from
//! a variable every object inherits,
//! a write while `profile-apply.lock` exists, creating from a project or plugins it does not find
//! or cannot read as the original does, and a library or
//! an active environment file that cannot be read or written.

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

/// The names every plain object inherits: `key in object` is true of them.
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

/// `None`: the library cannot be opened, the original answers.
pub(crate) fn handle_environments_list(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let db = open_library(ctx.env).ok()?;
    let environments = models_rs::environment::list_environments(&model(&db, ctx.env)).ok()?;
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
    Some(Response::json(
        200,
        &json!({ "environments": environments }),
    ))
}

enum Route {
    List,
    Status,
    Show(String),
    Create,
    Update(String),
    Delete(String),
    Use(String),
}

/// `parseEnvironmentRoute`. `None` also holds a name `decodeURIComponent` rejects.
fn parse_route(method: &str, pathname: &str) -> Option<Route> {
    let decode = crate::library_resource_files::decode_uri_component;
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
        return decode(name).map(Route::Use);
    }
    if !segment(rest) {
        return None;
    }
    match method {
        "GET" => decode(rest).map(Route::Show),
        "PUT" => decode(rest).map(Route::Update),
        "DELETE" => decode(rest).map(Route::Delete),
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
    if !matches!(route, Route::List | Route::Status | Route::Show(_)) {
        if crate::switch::in_progress(ctx) {
            return Some(crate::switch::busy());
        }
        // Another process applies a profile.
        if apply_lock_held(ctx) {
            return None;
        }
    }
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    match route {
        Route::List => list(&mctx, ctx),
        Route::Status => status(&mctx, ctx),
        Route::Show(name) => match resolve(&mctx, &name)? {
            Ok(environment) => show_with_drift(&mctx, ctx, &environment),
            Err(refused) => Some(refused),
        },
        Route::Create => create(request, &db, &mctx, ctx),
        Route::Update(name) => update(request, &name, &db, &mctx),
        Route::Delete(name) => delete(request, target, &name, &db, &mctx),
        Route::Use(name) => use_environment(request, &name, &mctx, ctx),
    }
}

/// `resolveEnvironmentOrThrow`, its errors as `mapEnvironmentError` answers them.
fn resolve(mctx: &models_rs::Ctx, selector: &str) -> Option<Result<Environment, Response>> {
    Some(match resolve_environment_selector(mctx, selector).ok()? {
        EnvironmentLookup::Found { environment } => Ok(environment),
        EnvironmentLookup::NotFound => {
            let message = format!("Environment not found: {selector}");
            Err(error(404, "not_found", &message))
        }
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
    })
}

/// `resolveEnvironmentOrThrow` for a write. `None` holds a selector that finds no single
/// environment (the original does not await its write handlers inside its `try`, so the server's
/// own error page answers) and an id the original would look up again by prefix.
fn resolve_to_write(mctx: &models_rs::Ctx, selector: &str) -> Option<Environment> {
    let environment = resolve(mctx, selector)?.ok()?;
    let ulid = environment.id.len() == 26
        && environment
            .id
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase());
    ulid.then_some(environment)
}

/// `readActiveEnvironmentName`: the file's string `name`, when it parses and is not empty.
/// `None` holds: the file nests too deep to read.
fn read_active_name(path: &str) -> Option<Option<String>> {
    let Ok(bytes) = std::fs::read(path) else {
        return Some(None);
    };
    let Ok(parsed) = js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes))? else {
        return Some(None);
    };
    Some(match parsed.get("name") {
        Some(js_json_rs::JsonValue::String(name)) if !name.is_empty() => Some(name.clone()),
        _ => None,
    })
}

/// `globalActiveEnvironmentPath`.
fn global_active_path(ctx: &Ctx) -> String {
    let dir = db_rs::paths::harnesstap_dir(ctx.env);
    join(&[&dir, "active-environment.json"])
}

/// `getGlobalActiveEnvironmentName`; a file that cannot be read names none.
pub(crate) fn global_active_name(ctx: &Ctx) -> Option<String> {
    read_active_name(&global_active_path(ctx)).flatten()
}

/// `getLocalActiveEnvironmentName`.
fn local_active_name(ctx: &Ctx) -> Option<Option<String>> {
    let set = |name: &str| ctx.env.var(name).filter(|v| !v.is_empty());
    if let Some(name) = set("HARNESSTAP_LOCAL_ENVIRONMENT") {
        return Some(Some(name));
    }
    // `environmentSessionKey`: `process.ppid` when the variable names none.
    let key = set("HARNESSTAP_SESSION")
        .unwrap_or_else(|| std::os::unix::process::parent_id().to_string());
    let dir = db_rs::paths::harnesstap_dir(ctx.env);
    read_active_name(&join(&[&dir, "sessions", &key, "active-environment.json"]))
}

/// `handleList`.
fn list(mctx: &models_rs::Ctx, ctx: &Ctx) -> Option<Response> {
    let active = read_active_name(&global_active_path(ctx))?;
    let mut environments = Vec::new();
    for e in env_model::list_environments(mctx).ok()? {
        environments.push(json!({
            "id": e.id,
            "name": e.name,
            "description": if e.description.is_empty() { Value::Null } else { json!(e.description) },
            "value_count": env_model::get_environment_resources(mctx, &e.id).ok()?.len(),
            "secret_ref_count": env_model::get_environment_secret_refs(mctx, &e.id).ok()?.len(),
            "reference_count": env_model::list_environment_references(mctx, &e.id).ok()?.plugins.len(),
            "is_global_active": active.as_deref() == Some(e.name.as_str()),
        }));
    }
    Some(Response::json(
        200,
        &json!({ "environments": environments }),
    ))
}

/// `resolveSecretRefsBestEffort`, then `detectVarDrift`: the warnings and the drift. `None` holds
/// a keychain secret, which is never read here.
fn drift(
    mctx: &models_rs::Ctx,
    ctx: &Ctx,
    fragment: &EnvironmentFragment,
) -> Option<(Vec<Value>, Vec<Value>)> {
    let refs = ordered_entries(&fragment.secret_refs);
    for (_, r) in &refs {
        let field = |key: &str| r.get(key).and_then(Value::as_str);
        // `process.env` inherits these names too: the secret would be a function.
        let inherited = field("ref").is_some_and(|r| INHERITED.contains(&r));
        if field("provider") == Some("keychain") || inherited {
            return None;
        }
    }
    let mut expected = fragment.vars.clone();
    let mut warnings = Vec::new();
    for (key, secret_ref) in refs {
        match resolve_secret_ref(mctx, secret_ref) {
            Ok(value) => {
                expected.insert(key.clone(), value.into());
            }
            Err(e) if e.starts_with(serializers_rs::HELD_PREFIX) => return None,
            Err(e) => {
                let message = e.strip_prefix("Error: ").unwrap_or(&e);
                warnings.push(json!({ "key": key, "message": message }));
            }
        }
    }
    if expected.contains_key("__proto__") {
        return None;
    }
    let mut entries = ordered_entries(&expected);
    entries.sort_by(|a, b| collate_rs::locale_compare(a.0, b.0));
    let mut drift = Vec::new();
    for (key, want) in entries {
        let actual = ctx.env.var(key);
        if actual.is_none() && INHERITED.contains(&key.as_str()) {
            // `process.env[key]` is a function: a mismatch JSON leaves out.
            drift.push(json!({ "key": key, "expected": want, "kind": "mismatch" }));
            continue;
        }
        let kind = match &actual {
            None => "missing",
            Some(actual) if actual != want.as_str()? => "mismatch",
            Some(_) => continue,
        };
        drift.push(json!({ "key": key, "expected": want, "actual": actual, "kind": kind }));
    }
    Some((warnings, drift))
}

/// `detectEnvironmentStatus({})`.
fn status(mctx: &models_rs::Ctx, ctx: &Ctx) -> Option<Response> {
    let global = read_active_name(&global_active_path(ctx))?;
    let local = local_active_name(ctx)?;
    let effective = local.clone().or_else(|| global.clone());
    let active = match &effective {
        Some(name) => env_model::get_environment_by_name(mctx, name).ok()?,
        None => None,
    };
    let resolved = match active {
        Some(environment) => fragment_from_environment_id(mctx, &environment.id).ok()?,
        None => EnvironmentFragment::default(),
    };
    let (warnings, drift) = drift(mctx, ctx, &resolved)?;
    Some(Response::json(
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

/// `showEnvironmentCommand` of an environment. `None` holds metadata the original would answer
/// otherwise.
fn show(mctx: &models_rs::Ctx, environment: &Environment) -> Option<Map<String, Value>> {
    let mut env_vars = Map::new();
    let mut model_configs: Vec<(String, Value)> = Vec::new();
    let mut permissions: Vec<(String, Value)> = Vec::new();
    for row in env_model::get_environment_resources(mctx, &environment.id).ok()? {
        let r = row.resource;
        let text = |key: &str| r.metadata.get(key).and_then(Value::as_str);
        match r.resource_type.as_str() {
            "env_var" => {
                env_vars.insert(text("key")?.to_owned(), text("value")?.into());
            }
            "model_config" => {
                let mut entry = json!({ "name": r.name, "model": text("model")? });
                match r.metadata.get("provider") {
                    None | Some(Value::Null) => {}
                    Some(Value::String(s)) if s.is_empty() => {}
                    Some(Value::String(s)) => entry["provider"] = json!(s),
                    Some(_) => return None,
                }
                model_configs.push((r.name.clone(), entry));
            }
            "permission" => {
                let entry = json!({ "name": r.name, "action": text("action")?, "pattern": text("pattern")? });
                permissions.push((r.name.clone(), entry));
            }
            _ => {}
        }
    }
    if env_vars.contains_key("__proto__") {
        return None;
    }
    let sorted = |mut rows: Vec<(String, Value)>| -> Vec<Value> {
        rows.sort_by(|a, b| collate_rs::locale_compare(&a.0, &b.0));
        rows.into_iter().map(|(_, value)| value).collect()
    };
    let secret_refs: Map<String, Value> =
        env_model::get_environment_secret_refs(mctx, &environment.id)
            .ok()?
            .into_iter()
            .map(|r| (r.key, json!({ "provider": r.provider, "ref": r.reference })))
            .collect();
    let references = env_model::list_environment_references(mctx, &environment.id).ok()?;
    let Value::Object(payload) = json!({
        "environment": environment,
        "values": {
            "env_vars": js_ordered(&env_vars),
            "model_configs": sorted(model_configs),
            "permissions": sorted(permissions),
        },
        "secret_refs": js_ordered(&secret_refs),
        "references": references,
    }) else {
        return None;
    };
    Some(payload)
}

/// `handleShow`.
fn show_with_drift(
    mctx: &models_rs::Ctx,
    ctx: &Ctx,
    environment: &Environment,
) -> Option<Response> {
    let mut payload = show(mctx, environment)?;
    let fragment = fragment_from_environment_id(mctx, &environment.id).ok()?;
    let (_, drift) = drift(mctx, ctx, &fragment)?;
    payload.insert("has_detected_drift".into(), (!drift.is_empty()).into());
    Some(Response::json(200, &Value::Object(payload)))
}

/// Whether the text of `value` may hold a lone surrogate, or one of its keys is `__proto__`.
fn unsafe_text(value: &Value) -> bool {
    match value {
        Value::String(s) => s.contains('\u{fffd}'),
        Value::Array(items) => items.iter().any(unsafe_text),
        Value::Object(map) => map
            .iter()
            .any(|(k, v)| k == "__proto__" || k.contains('\u{fffd}') || unsafe_text(v)),
        _ => false,
    }
}

/// `readJsonObject`. `None` holds.
fn read_object(request: &Request) -> Option<Result<Map<String, Value>, Response>> {
    let raw = request_text(request);
    if trim(&raw).is_empty() {
        return Some(Ok(Map::new()));
    }
    let Ok(parsed) = js_json_rs::parse(&raw) else {
        return Some(Err(error(400, "invalid_json", "Request body must be JSON")));
    };
    let parsed = parsed.to_value()?;
    if unsafe_text(&parsed) {
        return None;
    }
    Some(match parsed {
        Value::Object(body) => Ok(body),
        _ => Err(invalid("Request body must be an object")),
    })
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
fn create(request: &Request, db: &Db, mctx: &models_rs::Ctx, ctx: &Ctx) -> Option<Response> {
    let body = match read_object(request)? {
        Ok(body) => body,
        Err(refused) => return Some(refused),
    };
    let text = |key: &str| body.get(key).and_then(Value::as_str).map_or("", trim);
    let name = text("name");
    if name.is_empty() {
        return Some(error(400, "invalid_name", "name is required"));
    }
    let mode = body.get("mode").and_then(Value::as_str);
    if !matches!(mode, Some("blank" | "from-project" | "from-plugin")) {
        return Some(invalid("mode must be blank, from-project, or from-plugin"));
    }
    if env_model::get_environment_by_name(mctx, name)
        .ok()?
        .is_some()
    {
        let message = format!("Environment already exists: {name}");
        return Some(error(409, "environment_exists", &message));
    }
    let source = match mode {
        Some("from-project") => {
            let root = text("projectPath");
            if !root.starts_with('/') {
                return Some(error(
                    400,
                    "projectPath_required",
                    "from-project requires an absolute projectPath",
                ));
            }
            // An error it throws is Bun's own 500 page: held, as every `ok()?` here.
            let found = environment_capture::capture(mctx, "/", root, &[], false)?.ok()?;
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
                return Some(invalid("from-plugin requires a non-empty plugins array"));
            }
            let found = environment_capture::derive(mctx, &plugins)?.ok()?;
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
    let tx = db.conn.unchecked_transaction().ok()?;
    let description = source.as_ref().map(|s| s.description.as_str());
    let description = description.unwrap_or_else(|| text("description"));
    let created = env_model::create_environment(mctx, name, Some(description)).ok()?;
    if let Some(source) = &source {
        let written = source.material.persist(mctx, &created.id, &source.models);
        written.ok()?;
    }
    let environment = show(mctx, &created)?;
    // The file goes before the commit: a write that fails rolls back and the original answers.
    if body.get("useAfterCreate") == Some(&Value::Bool(true)) {
        let previous = std::fs::read(global_active_path(ctx)).ok();
        let path = write_active(ctx, name)?;
        if tx.commit().is_err() {
            let _ = match previous {
                Some(bytes) => std::fs::write(&path, bytes),
                None => std::fs::remove_file(&path),
            };
            return None;
        }
    } else {
        tx.commit().ok()?;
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
    Some(Response::json(200, &answer))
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
fn update(request: &Request, name: &str, db: &Db, mctx: &models_rs::Ctx) -> Option<Response> {
    let body = match read_object(request)? {
        Ok(body) => body,
        Err(refused) => return Some(refused),
    };
    let environment = resolve_to_write(mctx, name)?;
    let current = show(mctx, &environment)?;
    let next = match parse_update(&body) {
        Ok(next) => next,
        Err(refused) => return Some(refused),
    };
    let id = environment.id.as_str();
    let keys = |value: Option<&Value>| -> Vec<String> {
        let map = value.and_then(Value::as_object);
        map.map_or_else(Vec::new, |m| m.keys().cloned().collect())
    };
    let values = current.get("values")?;
    let inherited = |key: &str| INHERITED.contains(&key);

    let tx = db.conn.unchecked_transaction().ok()?;
    if let Some(Value::String(description)) = body.get("description") {
        mctx.db
            .run(
                "UPDATE environments SET description = ?, updated_at = ? WHERE id = ?",
                [description.as_str(), &mctx.clock.now_iso(), id],
            )
            .ok()?;
    }
    for key in keys(values.get("env_vars")) {
        if !inherited(&key) && !next.env_vars.iter().any(|(k, _)| *k == key) {
            env_model::remove_environment_env_var(mctx, id, &key).ok()?;
        }
    }
    for (key, value) in &next.env_vars {
        env_model::upsert_environment_env_var(mctx, id, key, value).ok()?;
    }
    for key in keys(current.get("secret_refs")) {
        if !inherited(&key) && !next.secrets.iter().any(|[k, ..]| *k == key) {
            env_model::remove_secret_ref_from_environment(mctx, id, &key).ok()?;
        }
    }
    for [key, provider, reference] in &next.secrets {
        env_model::add_secret_ref_to_environment(mctx, id, key, provider, reference).ok()?;
    }
    for existing in values.get("model_configs")?.as_array()? {
        let name = existing.get("name")?.as_str()?;
        if !next.models.iter().any(|(n, ..)| n == name) {
            env_model::remove_environment_model_config(mctx, id, Some(name)).ok()?;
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
        .ok()?;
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
    for existing in values.get("permissions")?.as_array()? {
        let field = |key: &str| existing.get(key).and_then(Value::as_str);
        let (name, action, pattern) = (field("name")?, field("action")?, field("pattern")?);
        if kept.contains(&identity(name, action, pattern)) {
            continue;
        }
        let (name, action, pattern) = if name.is_empty() {
            (None, Some(action), Some(pattern))
        } else {
            (Some(name), None, None)
        };
        env_model::remove_environment_permission(mctx, id, name, action, pattern).ok()?;
    }
    for p in &next.permissions {
        env_model::upsert_environment_permission(
            mctx,
            id,
            &p.action,
            &p.pattern,
            p.name.as_deref(),
        )
        .ok()?;
    }
    let updated = env_model::get_environment(mctx, id).ok()??;
    let payload = show(mctx, &updated)?;
    tx.commit().ok()?;
    Some(Response::json(200, &Value::Object(payload)))
}

/// `handleDelete`: a body it cannot read is ignored.
fn delete(
    request: &Request,
    target: &Target,
    name: &str,
    db: &Db,
    mctx: &models_rs::Ctx,
) -> Option<Response> {
    let environment = resolve_to_write(mctx, name)?;
    // The original builds the whole answer of `show` and only reads the environment.
    show(mctx, &environment)?;
    let force_body = match read_object(request)? {
        Ok(body) => body.get("force") == Some(&Value::Bool(true)),
        Err(_) => false,
    };
    let force = target.param("force").as_deref() == Some("true") || force_body;
    let references = env_model::list_environment_references(mctx, &environment.id).ok()?;
    if !force && !references.plugins.is_empty() {
        let message = format!(
            "Environment \"{}\" is still referenced by configured plugins",
            environment.name
        );
        return Some(Response::json(
            409,
            &json!({
                "error": "environment_referenced",
                "message": message,
                "references": references,
            }),
        ));
    }
    let tx = db.conn.unchecked_transaction().ok()?;
    for plugin in &references.plugins {
        plugin_model_rs::set_plugin_default_environment(mctx, &plugin.id, None).ok()?;
    }
    let references = env_model::list_environment_references(mctx, &environment.id).ok()?;
    let deleted = env_model::delete_environment(mctx, &environment.id).ok()?;
    tx.commit().ok()?;
    Some(Response::json(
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
) -> Option<Response> {
    let body = match read_object(request)? {
        Ok(body) => body,
        Err(refused) => return Some(refused),
    };
    if body.get("local") == Some(&Value::Bool(true)) {
        return Some(invalid("Session-local environment use is CLI-only"));
    }
    let environment = resolve_to_write(mctx, name)?;
    let path = write_active(ctx, &environment.name)?;
    Some(Response::json(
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
            ("GET", "/v1/environments/%zz"),
            ("GET", "/v1/environmentsx"),
        ] {
            assert!(!owns(method, path), "{method} {path}");
        }
        assert!(owns("PUT", "/v1/environments/list"));
        assert!(owns("POST", "/v1/environments/a%2Fb/use"));
    }

    #[test]
    fn holds_touch_nothing() {
        let home = home("environment-routes");
        let project = r#"{"name":"n","mode":"from-project","projectPath":"/p"}"#;
        let plugin = r#"{"name":"n","mode":"from-plugin","plugins":["one"]}"#;
        let surrogate = r#"{"name":"\ud800","mode":"blank"}"#;
        for body in [project, plugin, surrogate] {
            assert_eq!(home.held("POST", "/v1/environments", body), None, "{body}");
        }
        for name in ["nope", "short", "%25"] {
            let path = format!("/v1/environments/{name}");
            assert_eq!(home.held("PUT", &path, "{}"), None, "{name}");
            assert_eq!(home.held("DELETE", &path, ""), None, "{name}");
            assert_eq!(home.held("POST", &format!("{path}/use"), ""), None);
        }
        let prod = "/v1/environments/prod";
        for body in [
            r#"{"env_vars":{"__proto__":"x"}}"#,
            r#"{"env_vars":{"A":1e999}}"#,
            r#"{"description":"\udc00"}"#,
        ] {
            assert_eq!(home.held("PUT", prod, body), None, "{body}");
        }

        // An apply may be running.
        let lock = home.dot().join("profile-apply.lock");
        std::fs::write(&lock, "").unwrap();
        assert_eq!(home.held("PUT", prod, "{}"), None);
        assert_eq!(home.held("DELETE", prod, r#"{"force":true}"#), None);
        assert_eq!(home.held("GET", prod, ""), Some(200));
        std::fs::remove_file(&lock).unwrap();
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
        assert_eq!(home.held("POST", "/v1/environments", create), None);
        assert_eq!(home.held("POST", &format!("{prod}/use"), ""), None);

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
        assert_eq!(home.held("PUT", prod, update), None);
        assert_eq!(home.held("DELETE", prod, r#"{"force":true}"#), None);
        home.sql("DROP TRIGGER refuse; DROP TRIGGER refuse_delete;");
        assert_eq!(home.call("PUT", prod, update), Some(200));
        assert_eq!(home.call("DELETE", prod, r#"{"force":true}"#), Some(200));
    }

    /// The keychain is never read.
    #[test]
    fn keychain_secrets_hold() {
        let home = home("environment-routes-keychain");
        let prod = "/v1/environments/prod";
        let secret = r#"{"secret_refs":{"KEY":{"provider":"keychain","ref":"ht-fake/none"}}}"#;
        assert_eq!(home.call("PUT", prod, secret), Some(200));
        assert_eq!(home.held("GET", prod, ""), None);
        assert_eq!(home.call("POST", &format!("{prod}/use"), ""), Some(200));
        assert_eq!(home.held("GET", "/v1/environments/status", ""), None);
        assert_eq!(home.held("GET", "/v1/environments/list", ""), Some(200));
    }

    /// The original answers what creating from a source throws with Bun's own error page.
    #[test]
    fn a_source_that_fails_is_held() {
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
                None,
                "{source}"
            );
        }
        let body = r#"{"name":"new","mode":"from-plugin","plugins":["two"]}"#;
        assert_eq!(home.call("POST", "/v1/environments", body), Some(200));
    }
}
