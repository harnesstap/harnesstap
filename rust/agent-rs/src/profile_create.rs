//! `POST /v1/profiles/preview` and `POST /v1/profiles` (`handleProfileCreatePreview` and
//! `handleProfileCreate` in `src/agent/profile-create-handlers.ts`; `previewProfileCreate` and
//! `commitProfileCreate` in `src/services/profile-create.ts`): preview or create a profile
//! composed from library plugins and resources, or from the home folder or a project.
//!
//! A create runs in one transaction: a refusal or a failure leaves the library as it was. It is a
//! 409 while a switch or an apply runs. A project path that is not absolute, or not a folder, is a
//! 400.

use std::collections::HashMap;

use js_json_rs::JsonValue;
use models_rs::resource::{ConflictPolicy, ListFilters, Resource, list_resources};
use plugin_model_rs::composition::{
    AddAttachment, CompositionHost, add_plugin_attachment, format_plugin_ref,
};
use plugin_model_rs::{CreatePluginInput, Plugin};
use serde_json::{Map, Value, json};
use serializers_rs::scan_persist::{
    PersistScanOptions, persist_merged_project_scan, persist_scan_results,
};
use serializers_rs::scanner::{
    HomeScanResult, ScanResult, scan_home_defaults, scan_project_with_plugin_source,
};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::health::resolve_home_root_in;
use crate::profile_detail::{unreadable_library, unsaved_change};
use crate::profile_discard::plain;
use crate::project_config::absolute_project_path;
use crate::{Ctx, Request, Response};

/// `CLEARED_GLOBAL_PROFILE_NAME`.
const CLEARED_GLOBAL_PROFILE_NAME: &str = "empty";
/// `PROFILE_PLUGIN_TAG`.
const PROFILE_PLUGIN_TAG: &str = "profile";

fn bad_request(error: &str, message: Option<&str>) -> Response {
    match message {
        Some(message) => Response::json(400, &json!({"error": error, "message": message})),
        None => Response::json(400, &json!({"error": error})),
    }
}

/// `ProfileCreateInput`, as `parseProfileCreateInput` builds it.
enum Source {
    Compose {
        plugin_ids: Vec<String>,
        resource_ids: Vec<String>,
    },
    Home {
        policy: ConflictPolicy,
        platform: Option<String>,
    },
    Project {
        path: String,
        policy: ConflictPolicy,
        platform: Option<String>,
    },
}

struct Input {
    name: String,
    description: Option<String>,
    source: Source,
}

fn optional_string(body: &JsonValue, key: &str) -> Result<Option<String>, Response> {
    match body.get(key) {
        None => Ok(None),
        Some(JsonValue::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(bad_request(
            "invalid_body",
            Some(&format!("{key} must be a string")),
        )),
    }
}

fn optional_boolean(body: &JsonValue, key: &str) -> Result<(), Response> {
    match body.get(key) {
        None | Some(JsonValue::Bool(_)) => Ok(()),
        Some(_) => Err(bad_request(
            "invalid_body",
            Some(&format!("{key} must be a boolean")),
        )),
    }
}

fn optional_string_array(body: &JsonValue, key: &str) -> Result<Vec<String>, Response> {
    let invalid = || {
        bad_request(
            "invalid_body",
            Some(&format!("{key} must be an array of strings")),
        )
    };
    match body.get(key) {
        None => Ok(Vec::new()),
        Some(JsonValue::Array(items)) => items
            .iter()
            .map(|item| match item {
                JsonValue::String(s) => Ok(s.clone()),
                _ => Err(invalid()),
            })
            .collect(),
        Some(_) => Err(invalid()),
    }
}

fn conflict_policy(body: &JsonValue) -> Result<ConflictPolicy, Response> {
    match body.get("conflictPolicy") {
        Some(JsonValue::String(s)) if s == "skip" => Ok(ConflictPolicy::Skip),
        Some(JsonValue::String(s)) if s == "overwrite" => Ok(ConflictPolicy::Overwrite),
        _ => Err(bad_request("invalid_conflict_policy", None)),
    }
}

/// The harness to scan; an empty one is every harness.
fn platform(body: &JsonValue) -> Result<Option<String>, Response> {
    Ok(optional_string(body, "platform")?.filter(|id| !id.is_empty()))
}

/// `parseProfileCreateInput`, every check in the original's order.
fn parse_input(body: &JsonValue) -> Result<Input, Response> {
    if !matches!(body, JsonValue::Object(_)) {
        return Err(bad_request("invalid_body", None));
    }
    let source = match body.get("source") {
        Some(JsonValue::String(s)) if s == "compose" => "compose",
        Some(JsonValue::String(s)) if s == "home" => "home",
        Some(JsonValue::String(s)) if s == "project" => "project",
        _ => return Err(bad_request("invalid_source", None)),
    };
    let name = match body.get("name") {
        Some(JsonValue::String(s)) if !emit_rs::js::trim(s).is_empty() => {
            emit_rs::js::trim(s).to_owned()
        }
        _ => return Err(bad_request("invalid_name", None)),
    };
    let description = optional_string(body, "description")?;
    optional_boolean(body, "use")?;
    let source = match source {
        "compose" => Source::Compose {
            plugin_ids: optional_string_array(body, "pluginIds")?,
            resource_ids: optional_string_array(body, "resourceIds")?,
        },
        "home" => Source::Home {
            policy: conflict_policy(body)?,
            platform: platform(body)?,
        },
        _ => {
            let path = match body.get("projectPath") {
                Some(JsonValue::String(s)) if !emit_rs::js::trim(s).is_empty() => s,
                _ => return Err(bad_request("projectPath_required", None)),
            };
            Source::Project {
                policy: conflict_policy(body)?,
                platform: platform(body)?,
                path: absolute_project_path(path)?,
            }
        }
    };
    Ok(Input {
        name,
        description,
        source,
    })
}

/// The token check, then (create only) the switch check, then `request.json()` and the parse.
fn prologue(request: &Request, ctx: &Ctx, create: bool) -> Result<Input, Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Err(denied);
    }
    if create && (crate::apply_lock_held(ctx) || crate::switch::in_progress(ctx)) {
        return Err(crate::switch::busy());
    }
    let body = request_json(request).ok_or_else(|| bad_request("invalid_json", None))?;
    parse_input(&body)
}

/// The catalogs of the marketplaces, as they were last stored.
struct StoredCatalogs;

impl StoredCatalogs {
    /// `None` without a stored catalog.
    fn read(dir: &str, marketplace: &str) -> Result<Option<Map<String, Value>>, String> {
        let unusable = || {
            format!(
                "The stored catalog of marketplace \"{marketplace}\" cannot be read. Refresh the marketplace, then try again."
            )
        };
        if marketplace.contains('/') || matches!(marketplace, "." | "..") {
            return Err(unusable());
        }
        let path =
            db_rs::paths::posix_join(&[dir, "cache", "marketplaces", marketplace, "catalog.json"]);
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(unusable()),
        };
        match js_json_rs::parse_bounded(&text).and_then(|parsed| parsed.ok()?.to_value()) {
            Some(Value::Object(raw))
                if raw.get("indexVersion").and_then(Value::as_f64) == Some(2.0) =>
            {
                Ok(Some(raw))
            }
            _ => Err(unusable()),
        }
    }

    fn list(dir: &str, marketplace: &str, key: &str) -> Result<Vec<Value>, String> {
        let raw = Self::read(dir, marketplace)?;
        let list = raw.as_ref().and_then(|raw| raw.get(key)?.as_array());
        Ok(list.cloned().unwrap_or_default())
    }
}

impl CompositionHost for StoredCatalogs {
    fn marketplace_catalog_warnings(&self, dir: &str, name: &str) -> Result<Vec<String>, String> {
        let text = |v: Value| v.as_str().map(str::to_owned);
        let warnings = Self::list(dir, name, "warnings")?;
        Ok(warnings.into_iter().filter_map(text).collect())
    }

    fn catalog_plugin_names(&self, dir: &str, name: &str) -> Result<Vec<String>, String> {
        let plugins = Self::list(dir, name, "plugins")?;
        let named = |plugin: &Value| plugin.get("name")?.as_str().map(str::to_owned);
        Ok(plugins.iter().filter_map(named).collect())
    }

    // Only an attachment that syncs asks for these two.
    fn install_marketplace_pin_into_cache(&self, _: &str, _: &str, _: &str) -> Result<(), String> {
        Err("Plugins are not installed while a profile is created".into())
    }

    fn sync_plugin_resource(&self, _: &models_rs::Ctx, _: &Resource) -> Result<(), String> {
        Err("Plugins are not synced while a profile is created".into())
    }
}

/// Why `assertProfileNameAvailable` refuses a name.
enum Taken {
    Reserved(String),
    Exists(String),
}

impl Taken {
    fn message(&self) -> &str {
        match self {
            Taken::Reserved(message) | Taken::Exists(message) => message,
        }
    }

    /// The create answer: `reserved_name` with the message, or a bare 409 `plugin_exists`.
    fn create_response(&self) -> Response {
        match self {
            Taken::Reserved(message) => bad_request("reserved_name", Some(message)),
            Taken::Exists(_) => Response::json(409, &json!({"error": "plugin_exists"})),
        }
    }
}

/// `assertProfileNameAvailable`. `None` where the library cannot be read.
fn name_taken(mctx: &models_rs::Ctx, name: &str) -> Option<Option<Taken>> {
    if emit_rs::js::trim(name) == CLEARED_GLOBAL_PROFILE_NAME {
        return Some(Some(Taken::Reserved(format!(
            "\"{name}\" is a reserved profile name and cannot be created, renamed to, or deleted"
        ))));
    }
    if plugin_model_rs::get_plugin_by_name(mctx, name, None)
        .ok()?
        .is_some()
    {
        return Some(Some(Taken::Exists(format!(
            "Plugin already exists: {name}"
        ))));
    }
    Some(None)
}

struct Selections {
    plugins: Vec<Plugin>,
    resources: Vec<models_rs::resource::Resource>,
}

/// `[...new Set(ids)]`: first seen order.
fn dedupe(ids: &[String]) -> Vec<&String> {
    let mut out: Vec<&String> = Vec::new();
    for id in ids {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

/// `resolveComposeSelections`. `None` where the library cannot be read; `Err` is the message.
fn resolve_selections(
    mctx: &models_rs::Ctx,
    plugin_ids: &[String],
    resource_ids: &[String],
) -> Option<Result<Selections, String>> {
    let (plugin_ids, resource_ids) = (dedupe(plugin_ids), dedupe(resource_ids));
    if plugin_ids.len() + resource_ids.len() == 0 {
        return Some(Err(
            "A composed profile requires at least one plugin or resource selection".into(),
        ));
    }
    let plugins_by_id: HashMap<String, Plugin> = plugin_model_rs::list_plugins(mctx)
        .ok()?
        .into_iter()
        .map(|plugin| (plugin.id.clone(), plugin))
        .collect();
    let resources_by_id: HashMap<String, models_rs::resource::Resource> =
        models_rs::resource::list_resources(mctx, &models_rs::resource::ListFilters::default())
            .ok()?
            .into_iter()
            .map(|resource| (resource.id.clone(), resource))
            .collect();
    let mut plugins = Vec::new();
    for id in plugin_ids {
        match plugins_by_id.get(id) {
            Some(plugin) => plugins.push(plugin.clone()),
            None => return Some(Err(format!("Plugin not found: {id}"))),
        }
    }
    let mut resources = Vec::new();
    for id in resource_ids {
        match resources_by_id.get(id) {
            Some(resource) => resources.push(resource.clone()),
            None => return Some(Err(format!("Resource not found: {id}"))),
        }
    }
    Some(Ok(Selections { plugins, resources }))
}

/// A conflict of a home preview: the same resource, stored with other contents.
fn home_conflicts(stored: &[Resource], scans: &[HomeScanResult]) -> Vec<Value> {
    let mut conflicts: Vec<Value> = Vec::new();
    for scanned in scans.iter().flat_map(|scan| &scan.resources) {
        let text = |key: &str| scanned[key].as_str().unwrap_or_default();
        let (kind, name, namespace) = (text("type"), text("name"), text("namespace"));
        let conflict = json!({
            "type": kind,
            "name": name,
            "namespace": (!namespace.is_empty()).then_some(namespace),
        });
        let differs = stored.iter().any(|r| {
            (
                r.resource_type.as_str(),
                r.name.as_str(),
                r.namespace.as_str(),
            ) == (kind, name, namespace)
                && r.content != text("content")
        });
        if differs && !conflicts.contains(&conflict) {
            conflicts.push(conflict);
        }
    }
    conflicts
}

/// `previewPluginFromProject`: the resources a plugin of that name holds with other contents. `None` where the library cannot be read.
fn project_preview(
    mctx: &models_rs::Ctx,
    name: &str,
    harness: &[ScanResult],
    plugin: &[Value],
) -> Option<Vec<Value>> {
    let sources = plugin
        .iter()
        .filter_map(|scan| scan["resources"].as_array());
    let scanned: Vec<&Value> = harness
        .iter()
        .flat_map(|scan| &scan.resources)
        .chain(sources.flatten())
        .collect();
    let mut conflicts = Vec::new();
    if let Some(existing) = plugin_model_rs::get_plugin_by_name(mctx, name, None).ok()? {
        let attached = plugin_model_rs::get_plugin_resources(mctx, &existing.id).ok()?;
        for new in &scanned {
            let same = attached.iter().map(|a| &a.resource).find(|r| {
                new["name"] == r.name.as_str() && new["type"] == r.resource_type.as_str()
            });
            if let Some(old) = same.filter(|r| new["content"] != r.content.as_str()) {
                conflicts.push(json!({
                    "existingResource": serde_json::to_value(old).ok()?,
                    "newContent": new["content"],
                    "newDescription": new["description"],
                }));
            }
        }
    }
    Some(conflicts)
}

fn missing_folder(path: &str) -> Option<String> {
    (!std::path::Path::new(path).is_dir()).then(|| format!("Project folder not found: {path}"))
}

pub(crate) fn handle_profile_create_preview(request: &Request, ctx: &Ctx) -> Response {
    match prologue(request, ctx, false) {
        Ok(input) => preview(&input, ctx).unwrap_or_else(unreadable_library),
        Err(response) => response,
    }
}

/// One thing the create would import, as the preview lists it.
fn listed(resource: &Value, harness: Option<&str>) -> Value {
    json!({"type": resource["type"], "name": resource["name"], "harness": harness})
}

fn listed_from<'a>(scans: impl Iterator<Item = (&'a str, &'a Vec<Value>)>) -> Vec<Value> {
    scans
        .flat_map(|(harness, resources)| resources.iter().map(move |r| listed(r, Some(harness))))
        .collect()
}

/// `previewProfileCreate`. `None` where the library cannot be read.
fn preview(input: &Input, ctx: &Ctx) -> Option<Response> {
    let failed = |message: String| Some(bad_request("preview_failed", Some(&plain(message))));
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let (source, items, conflicts, warnings) = match &input.source {
        Source::Compose {
            plugin_ids,
            resource_ids,
        } => {
            if let Some(taken) = name_taken(&mctx, &input.name)? {
                return failed(taken.message().to_owned());
            }
            match resolve_selections(&mctx, plugin_ids, resource_ids)? {
                Ok(found) => {
                    let plugins = found
                        .plugins
                        .iter()
                        .map(|p| json!({"type": "plugin", "name": p.name, "harness": null}));
                    let resources = found
                        .resources
                        .iter()
                        .map(|r| json!({"type": r.resource_type, "name": r.name, "harness": null}));
                    (
                        "compose",
                        plugins.chain(resources).collect(),
                        Vec::new(),
                        Vec::new(),
                    )
                }
                Err(message) => return failed(message),
            }
        }
        Source::Home { platform, .. } => {
            let home = resolve_home_root_in(ctx.env);
            let scans = match scan_home_defaults(&mctx, platform.as_deref(), &home) {
                Ok((scans, _)) => scans,
                Err(message) => return failed(message),
            };
            let items = listed_from(
                scans
                    .iter()
                    .map(|scan| (scan.platform_id.as_str(), &scan.resources)),
            );
            let stored = list_resources(&mctx, &ListFilters::default()).ok()?;
            let warnings = match items.len() {
                0 => vec!["No supported home resources found"],
                _ => Vec::new(),
            };
            ("home", items, home_conflicts(&stored, &scans), warnings)
        }
        Source::Project { path, platform, .. } => {
            if let Some(message) = missing_folder(path) {
                return failed(message);
            }
            match scan_project_with_plugin_source(&mctx, path, platform.as_deref()) {
                Ok((harness, plugin)) => {
                    let conflicts = project_preview(&mctx, &input.name, &harness, &plugin)?;
                    let mut items = listed_from(
                        harness
                            .iter()
                            .map(|scan| (scan.platform_id.as_str(), &scan.resources)),
                    );
                    let sources = plugin
                        .iter()
                        .filter_map(|scan| scan["resources"].as_array());
                    items.extend(sources.flatten().map(|r| listed(r, None)));
                    ("project", items, conflicts, Vec::new())
                }
                Err(message) => return failed(message),
            }
        }
    };
    Some(Response::json(
        200,
        &json!({
            "source": source,
            "name": input.name,
            "totalImports": items.len(),
            "items": items,
            "conflicts": conflicts,
            "warnings": warnings,
        }),
    ))
}

/// Why nothing was created.
enum Refusal {
    Answer(Response),
    /// `create_failed` with this message.
    Failed(String),
    /// The library cannot be read or written.
    Library,
}

impl From<String> for Refusal {
    fn from(message: String) -> Self {
        Refusal::Failed(message)
    }
}

pub(crate) fn handle_profile_create(request: &Request, ctx: &Ctx) -> Response {
    let input = match prologue(request, ctx, true) {
        Ok(input) => input,
        Err(response) => return response,
    };
    match create(&input, ctx) {
        Ok((profile, imported, warnings)) => {
            let mut body = json!({
                "profile": {"name": profile.name, "id": profile.id, "version": profile.version},
                "imported_count": imported,
                "used": false,
            });
            if !warnings.is_empty() {
                body["warnings"] = json!(warnings);
            }
            Response::json(201, &body)
        }
        Err(Refusal::Answer(response)) => response,
        Err(Refusal::Failed(message)) => bad_request("create_failed", Some(&plain(message))),
        Err(Refusal::Library) => unsaved_change(),
    }
}

/// `commitProfileCreate`: the profile, how many resources it was given, and why an installed
/// plugin stayed out of the library. An error drops the transaction, which rolls every write back.
fn create(input: &Input, ctx: &Ctx) -> Result<(Plugin, usize, Vec<String>), Refusal> {
    let db = open_library(ctx.env).map_err(|_| Refusal::Library)?;
    let mctx = model(&db, ctx.env);
    if let Some(taken) = name_taken(&mctx, &input.name).ok_or(Refusal::Library)? {
        return Err(Refusal::Answer(taken.create_response()));
    }
    let tx = db
        .conn
        .unchecked_transaction()
        .map_err(|_| Refusal::Library)?;
    let created = match &input.source {
        Source::Compose {
            plugin_ids,
            resource_ids,
        } => {
            let selections =
                resolve_selections(&mctx, plugin_ids, resource_ids).ok_or(Refusal::Library)??;
            let plugin = new_profile(&mctx, &input.name, input.description.as_deref())?;
            attach_selections(&mctx, &plugin, &selections)?;
            let count = selections.plugins.len() + selections.resources.len();
            (plugin, count)
        }
        Source::Home { policy, platform } => {
            let home = resolve_home_root_in(ctx.env);
            let (scans, _) = scan_home_defaults(&mctx, platform.as_deref(), &home)?;
            let scans: Vec<ScanResult> = scans
                .into_iter()
                .map(|scan| ScanResult {
                    platform_id: scan.platform_id,
                    resources: scan.resources,
                })
                .collect();
            let options = PersistScanOptions {
                conflict_policy: Some(*policy),
                namespace: None,
                origin_ref: Some(&home),
            };
            let resources = persist_scan_results(&mctx, &scans, options)?.resolved;
            let plugin = new_profile(&mctx, &input.name, input.description.as_deref())?;
            for resource in &resources {
                let value = serde_json::to_value(resource).map_err(|_| Refusal::Library)?;
                let scope = harness_scope_rs::port::disk_capture_harness_scope(value)?;
                attach(&mctx, &plugin, resource, Some(&scope))?;
            }
            (plugin, resources.len())
        }
        Source::Project {
            path,
            policy,
            platform,
        } => {
            if let Some(message) = missing_folder(path) {
                return Err(Refusal::Failed(message));
            }
            let options = PersistScanOptions {
                conflict_policy: Some(*policy),
                namespace: Some(&input.name),
                origin_ref: Some(path),
            };
            let resources =
                persist_merged_project_scan(&mctx, path, platform.as_deref(), options)?.resources;
            let inferred = format!("Inferred from {path}");
            let description = input.description.as_deref().unwrap_or(&inferred);
            let plugin = new_profile(&mctx, &input.name, Some(description))?;
            for resource in &resources {
                attach(&mctx, &plugin, resource, None)?;
            }
            (plugin, resources.len())
        }
    };
    tx.commit().map_err(|_| Refusal::Library)?;
    let warnings = if matches!(input.source, Source::Compose { .. }) {
        Vec::new()
    } else {
        crate::host_pins::adopt(ctx, &mctx, &created.0.id)
    };
    Ok((created.0, created.1, warnings))
}

/// `createNewProfilePlugin`.
fn new_profile(
    mctx: &models_rs::Ctx,
    name: &str,
    description: Option<&str>,
) -> Result<Plugin, Refusal> {
    plugin_model_rs::create_plugin(
        mctx,
        &CreatePluginInput {
            name: name.to_owned(),
            description: description.map(str::to_owned),
            tags: Some(vec![PROFILE_PLUGIN_TAG.to_owned()]),
            ..CreatePluginInput::default()
        },
    )
    .map_err(|_| Refusal::Library)
}

fn attach(
    mctx: &models_rs::Ctx,
    plugin: &Plugin,
    resource: &Resource,
    scope: Option<&Value>,
) -> Result<(), Refusal> {
    plugin_model_rs::add_resource_to_plugin(mctx, &plugin.id, &resource.id, scope)
        .map(|_| ())
        .map_err(|_| Refusal::Library)
}

/// Attaches the selected plugins, then the resources; a plugin resource attaches its ref.
fn attach_selections(
    mctx: &models_rs::Ctx,
    plugin: &Plugin,
    selections: &Selections,
) -> Result<(), Refusal> {
    let depend_on = |selector: &str| {
        let input = AddAttachment {
            selector,
            resource_type: Some("plugin"),
            ..AddAttachment::default()
        };
        add_plugin_attachment(mctx, &StoredCatalogs, plugin, &input)
    };
    for dependency in &selections.plugins {
        depend_on(&dependency.name)?;
    }
    for resource in &selections.resources {
        if resource.resource_type == "plugin" {
            depend_on(&format_plugin_ref(resource))?;
        } else {
            attach(mctx, plugin, resource, None)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::test_support::Home;

    const PREVIEW: &str = "/v1/profiles/preview";
    const CREATE: &str = "/v1/profiles";

    fn body(source: &str, name: &str, path: &str) -> String {
        json!({"source": source, "name": name, "projectPath": path, "conflictPolicy": "skip"})
            .to_string()
    }

    /// A folder with one instruction and one skill of Claude Code, under `root`.
    fn claude_files(home: &Home, root: &str) {
        home.write(&format!("{root}CLAUDE.md"), "Be kind\n");
        home.write(
            &format!("{root}.claude/skills/s1/SKILL.md"),
            "---\nname: s1\ndescription: d\n---\nDo it\n",
        );
    }

    fn attached(home: &Home, name: &str) -> Vec<Value> {
        let (status, detail) = home.json("GET", &format!("/v1/profiles/{name}"), "");
        assert_eq!(status, 200, "{detail}");
        detail["resources"].as_array().unwrap().clone()
    }

    #[test]
    fn a_project_is_previewed_then_becomes_a_profile() {
        let home = Home::new("create-project");
        home.sql("SELECT 1");
        claude_files(&home, "work/");
        let path = home.at("work").to_string_lossy().into_owned();
        let asked = body("project", "p", &path);
        let (status, preview) = home.json("POST", PREVIEW, &asked);
        assert_eq!(status, 200, "{preview}");
        let imports = preview["totalImports"].as_u64().unwrap();
        assert!(imports >= 2, "{preview}");
        let items = preview["items"].as_array().unwrap();
        assert_eq!(items.len() as u64, imports, "{preview}");
        assert!(
            items.iter().any(|i| i["type"] == "skill"
                && i["name"] == "s1"
                && i["harness"] == "claude-code"),
            "{preview}"
        );
        let (status, created) = home.json("POST", CREATE, &asked);
        assert_eq!(
            (status, &created["profile"]["name"]),
            (201, &json!("p")),
            "{created}"
        );
        let resources = attached(&home, "p");
        assert_eq!(created["imported_count"], resources.len());
        assert_eq!(home.held("POST", CREATE, &asked), Some(409));

        home.write(
            "work/.claude/skills/s1/SKILL.md",
            "---\nname: s1\ndescription: d\n---\nNew\n",
        );
        let (_, preview) = home.json("POST", PREVIEW, &asked);
        assert_eq!(
            preview["conflicts"].as_array().unwrap().len(),
            1,
            "{preview}"
        );
        assert_eq!(preview["conflicts"][0]["existingResource"]["name"], "s1");
    }

    #[test]
    fn the_home_is_previewed_then_becomes_a_profile() {
        let home = Home::new("create-home");
        home.sql("SELECT 1");
        let asked = body("home", "h", "");
        let (status, preview) = home.json("POST", PREVIEW, &asked);
        assert_eq!((status, &preview["totalImports"]), (200, &json!(0)));
        assert_eq!(preview["warnings"][0], "No supported home resources found");
        claude_files(&home, ".claude/");
        home.write(
            ".claude/skills/s1/SKILL.md",
            "---\nname: s1\ndescription: d\n---\nDo it\n",
        );
        let (status, created) = home.json("POST", CREATE, &asked);
        assert_eq!(status, 201, "{created}");
        assert!(!attached(&home, "h").is_empty());
        assert_eq!(created["imported_count"], attached(&home, "h").len());
        home.write(
            ".claude/skills/s1/SKILL.md",
            "---\nname: s1\ndescription: d\n---\nNew\n",
        );
        let (_, preview) = home.json("POST", PREVIEW, &asked);
        let conflict = json!([{"type": "skill", "name": "s1", "namespace": null}]);
        assert_eq!(preview["conflicts"], conflict, "{preview}");
    }

    #[test]
    fn refusals_and_failures_create_nothing() {
        let home = Home::new("create-refused");
        home.sql(
            "INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, \
             tags, dirty, created_at, updated_at) VALUES ('p-dep', 'dep', '1.0.0', '', '', \
             'authored', '', '[]', 0, '', ''); \
             INSERT INTO resources (id, type, name, namespace, metadata, content, created_at, \
             updated_at) VALUES ('r-skill', 'skill', 's1', '', '{}', '', '', ''), \
             ('r-mkt', 'plugin', 'mkt', 'acme', '{}', '', '', '');",
        );
        claude_files(&home, "work/");
        let path = home.at("work").to_string_lossy().into_owned();
        for (path, status) in [("work", 400), ("/nowhere/at/all", 400)] {
            for route in [PREVIEW, CREATE] {
                let asked = body("project", "p", path);
                assert_eq!(
                    home.held("POST", route, &asked),
                    Some(status),
                    "{route} {path}"
                );
            }
        }
        // A stored catalog that cannot be read: the checks of a marketplace plugin need it.
        let catalog = ".harnesstap/cache/marketplaces/acme/catalog.json";
        home.write(catalog, "{");
        let composed = r#"{"source":"compose","name":"c","pluginIds":["p-dep"],"resourceIds":["r-skill","r-mkt"]}"#;
        let rows = home.rows();
        assert_eq!(home.call("POST", CREATE, composed), Some(400));
        assert_eq!(home.rows(), rows);
        // The last write fails: the scan and the profile are rolled back with it.
        home.sql(
            "CREATE TRIGGER refuse BEFORE INSERT ON plugin_resources
             BEGIN SELECT RAISE(ABORT, 'refused'); END;",
        );
        let project = body("project", "p", &path);
        let count = |table: &str| -> i64 {
            let db = rusqlite::Connection::open(home.library()).unwrap();
            let sql = format!("SELECT COUNT(*) FROM {table}");
            db.query_row(&sql, [], |row| row.get(0)).unwrap()
        };
        let before = (count("plugins"), count("resources"));
        assert_eq!(home.call("POST", CREATE, &project), Some(500));
        assert_eq!((count("plugins"), count("resources")), before);
        home.sql("DROP TRIGGER refuse;");

        // A running switch refuses the create, not the preview.
        let lock = home.dot().join("profile-apply.lock");
        std::fs::write(&lock, "1\n").unwrap();
        assert_eq!(home.held("POST", CREATE, &project), Some(409));
        assert_eq!(home.call("POST", PREVIEW, &project), Some(200));
        std::fs::remove_file(&lock).unwrap();

        home.write(
            catalog,
            r#"{"indexVersion":2,"plugins":[{"name":"mkt"}],"warnings":[]}"#,
        );
        let (status, created) = home.json("POST", CREATE, composed);
        assert_eq!(
            (status, &created["imported_count"]),
            (201, &json!(3)),
            "{created}"
        );
    }

    /// What Claude Code records for the plugins it installed.
    fn install_in_claude(home: &Home, plugins: &[(&str, &str, &str)]) {
        let mut installed = serde_json::Map::new();
        for (name, market, version) in plugins {
            let dir = format!(".claude/plugins/cache/{market}/{name}/{version}");
            let manifest = json!({ "name": name }).to_string();
            home.write(&format!("{dir}/.claude-plugin/plugin.json"), &manifest);
            let skill = format!("---\nname: {name}-{market}\ndescription: d\n---\nDo it\n");
            home.write(&format!("{dir}/skills/{name}-{market}/SKILL.md"), &skill);
            let entry =
                json!([{"scope": "user", "installPath": home.at(&dir), "version": version}]);
            installed.insert(format!("{name}@{market}"), entry);
        }
        let file = json!({"version": 2, "plugins": installed}).to_string();
        home.write(".claude/plugins/installed_plugins.json", &file);
    }

    /// The installed plugins are in the library, and the profile applies, also when one name
    /// comes from two marketplaces.
    #[test]
    fn a_profile_from_home_has_its_installed_plugins() {
        let home = Home::new("create-from-home-plugins");
        home.write(".claude/CLAUDE.md", "Be kind\n");
        install_in_claude(
            &home,
            &[
                ("alpha", "mk", "f39d4f44b248"),
                ("twin", "m1", "1.0.0"),
                ("twin", "m2", "1.1.0"),
            ],
        );
        let harness = json!({"global": {"registered_harnesses": ["claude-code"]}});
        let state = Default::default();
        assert_eq!(home.send(&state, "PUT", "/v1/harness", &harness).0, 200);
        let (status, created) = home.json("POST", CREATE, &body("home", "h", ""));
        assert_eq!(status, 201, "{created}");

        let preview = r#"{"profile":"h","scope":"home"}"#;
        let (status, preview) = home.json("POST", "/v1/profiles/apply-preview", preview);
        assert_eq!(status, 200, "{preview}");
        assert_eq!(preview["warning"], Value::Null, "{preview}");
        assert_eq!(preview["missing_plugins"], Value::Null, "{preview}");

        let switch = json!({"profile": "h", "scope": "home", "confirmOwnedOverwrite": true});
        let (status, job) = home.send(&state, "POST", "/v1/switch", &switch);
        assert_eq!(status, 202, "{job}");
        home.with(&state, crate::switch::run_pending);
        let settings = std::fs::read_to_string(home.path().join(".claude/settings.json")).unwrap();
        for enabled in ["alpha@mk", "twin@m1", "twin@m2"] {
            assert!(settings.contains(enabled), "{settings}");
        }
    }

    /// A profile that lists installed plugins the library does not have is repaired on preview.
    /// A second preview changes nothing, and a plugin the user attached stays.
    #[test]
    fn preview_repairs_a_profile_that_lacks_its_installed_plugins() {
        let home = Home::new("preview-repairs-installed-plugins");
        home.write(".claude/CLAUDE.md", "Be kind\n");
        install_in_claude(&home, &[("alpha", "mk", "1.0.0")]);
        let harness = json!({"global": {"registered_harnesses": ["claude-code"]}});
        let state = Default::default();
        assert_eq!(home.send(&state, "PUT", "/v1/harness", &harness).0, 200);
        home.with(&state, |ctx| {
            let db = crate::boot::open_library(ctx.env).unwrap();
            let mctx = crate::boot::model(&db, ctx.env);
            let profile = plugin_model_rs::create_plugin(
                &mctx,
                &plugin_model_rs::CreatePluginInput {
                    name: "old".into(),
                    tags: Some(vec!["profile".into()]),
                    ..Default::default()
                },
            )
            .unwrap();
            let keep = plugin_model_rs::create_plugin(
                &mctx,
                &plugin_model_rs::CreatePluginInput {
                    name: "keep".into(),
                    ..Default::default()
                },
            )
            .unwrap();
            let options = plugin_model_rs::dependency::AddDependencyOptions {
                version_constraint: None,
                embed_on_export: false,
                mark_dirty: None,
            };
            plugin_model_rs::dependency::add_dependency(&mctx, &profile.id, "alpha@mk", &options)
                .unwrap();
            plugin_model_rs::dependency::add_dependency(&mctx, &profile.id, &keep.name, &options)
                .unwrap();
        });
        let preview = r#"{"profile":"old","scope":"home"}"#;
        let (status, first) = home.json("POST", "/v1/profiles/apply-preview", preview);
        assert_eq!(status, 200, "{first}");
        assert_eq!(first["missing_plugins"], Value::Null, "{first}");
        assert_eq!(first["warning"], Value::Null, "{first}");
        let plugins = || {
            home.with(&state, |ctx| {
                let db = crate::boot::open_library(ctx.env).unwrap();
                let mctx = crate::boot::model(&db, ctx.env);
                let mut names: Vec<String> = plugin_model_rs::list_plugins(&mctx)
                    .unwrap()
                    .into_iter()
                    .map(|plugin| plugin.name)
                    .collect();
                names.sort();
                names
            })
        };
        assert!(plugins().contains(&"alpha".to_owned()), "{:?}", plugins());
        let attached = || {
            home.with(&state, |ctx| {
                let db = crate::boot::open_library(ctx.env).unwrap();
                let mctx = crate::boot::model(&db, ctx.env);
                let profile = plugin_model_rs::get_plugin_by_name(&mctx, "old", None)
                    .unwrap()
                    .unwrap();
                let mut names: Vec<String> =
                    plugin_model_rs::dependency::list_dependencies(&mctx, &profile.id)
                        .unwrap()
                        .into_iter()
                        .map(|d| d.name)
                        .collect();
                names.sort();
                names
            })
        };
        assert_eq!(attached(), ["alpha", "keep"]);
        let rows = home.rows();
        let (status, second) = home.json("POST", "/v1/profiles/apply-preview", preview);
        assert_eq!(status, 200, "{second}");
        assert_eq!(home.rows(), rows);
        assert_eq!(attached(), ["alpha", "keep"]);
    }

    /// An installed plugin whose folder cannot be read stays missing, and create says why.
    #[test]
    fn create_reports_why_an_installed_plugin_was_not_added() {
        let home = Home::new("create-from-home-unreadable-plugin");
        home.write(".claude/CLAUDE.md", "Be kind\n");
        install_in_claude(&home, &[("alpha", "mk", "1.0.0")]);
        home.write("outside/secret.txt", "no\n");
        let link = home.at(".claude/plugins/cache/mk/alpha/1.0.0/skills/out");
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        os_rs::symlink(home.at("outside"), &link).unwrap();
        let harness = json!({"global": {"registered_harnesses": ["claude-code"]}});
        let state = Default::default();
        assert_eq!(home.send(&state, "PUT", "/v1/harness", &harness).0, 200);
        let (status, created) = home.json("POST", CREATE, &body("home", "h", ""));
        assert_eq!(status, 201, "{created}");
        let warnings = created["warnings"].as_array().cloned().unwrap_or_default();
        assert!(
            warnings.iter().any(|w| w
                .as_str()
                .is_some_and(|text| { text.contains("alpha@mk") && text.contains("skills/out") })),
            "{created}"
        );

        let preview = r#"{"profile":"h","scope":"home"}"#;
        let (status, preview) = home.json("POST", "/v1/profiles/apply-preview", preview);
        assert_eq!(status, 200, "{preview}");
        let warning = preview["warning"].as_str().unwrap_or_default();
        assert!(
            warning.contains("Could not add alpha@mk") && warning.contains("skills/out"),
            "{preview}"
        );
    }
}
