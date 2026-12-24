//! `POST /v1/profiles/preview` and `POST /v1/profiles` (`handleProfileCreatePreview` and
//! `handleProfileCreate` in `src/agent/profile-create-handlers.ts`; `previewProfileCreate` and
//! `commitProfileCreate` in `src/services/profile-create.ts`): preview or create a profile
//! composed from library plugins and resources, or from the home folder or a project.
//!
//! Answered: every body check, the composed profile in full (preview and create), and the
//! create refusals of a home or project profile that come before the scan (a reserved name, a
//! name already taken). Held (`None`, the original answers): the home and project previews and
//! creates past those refusals (`previewProfileFromHome`, `createProfileFromHome`,
//! `previewPluginFromProject` and `persistMergedProjectScan` scan folders), a create while
//! `profile-apply.lock` exists (a running switch, which the original answers with 409), a
//! composed create selecting a plugin the port does not attach (a marketplace ref, the catalog
//! check is not ported, or a ref typed as a material resource), a string holding U+FFFD (it may
//! come from a lone surrogate the original keeps), and a library that cannot be read or
//! written. Every hold comes before the first write: the create runs in a transaction that a
//! hold rolls back.

use std::collections::HashMap;

use js_json_rs::JsonValue;
use plugin_model_rs::composition::{AddAttachment, add_plugin_attachment, format_plugin_ref};
use plugin_model_rs::{CreatePluginInput, Plugin};
use serde_json::json;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::profile_attachments::{HELD, HeldHost, held_plugin_ref};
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
    /// `home` or `project`: only the name checks before the scan are answered.
    Scan,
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

fn conflict_policy(body: &JsonValue) -> Result<(), Response> {
    match body.get("conflictPolicy") {
        Some(JsonValue::String(s)) if s == "skip" || s == "overwrite" => Ok(()),
        _ => Err(bad_request("invalid_conflict_policy", None)),
    }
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
        "home" => {
            conflict_policy(body)?;
            optional_string(body, "platform")?;
            Source::Scan
        }
        _ => {
            match body.get("projectPath") {
                Some(JsonValue::String(s)) if !emit_rs::js::trim(s).is_empty() => {}
                _ => return Err(bad_request("projectPath_required", None)),
            }
            conflict_policy(body)?;
            optional_string(body, "platform")?;
            Source::Scan
        }
    };
    Ok(Input {
        name,
        description,
        source,
    })
}

/// The token check, then (create only) the switch check, then `request.json()` and the parse.
/// `None` holds; `Err` is the answer.
fn prologue(request: &Request, ctx: &Ctx, create: bool) -> Option<Result<Input, Response>> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(Err(denied));
    }
    if create {
        // `isAgentSwitchInProgress` lives in the original's process; a running switch holds
        // `profile-apply.lock`, so the port holds while it exists.
        let dir = db_rs::paths::harnesstap_dir(ctx.env);
        let lock = db_rs::paths::posix_join(&[&dir, "profile-apply.lock"]);
        if std::fs::symlink_metadata(lock).is_ok() {
            return None;
        }
    }
    let Some(body) = request_json(request) else {
        return Some(Err(bad_request("invalid_json", None)));
    };
    let input = match parse_input(&body) {
        Ok(input) => input,
        Err(response) => return Some(Err(response)),
    };
    let mut strings = vec![&input.name];
    strings.extend(&input.description);
    if let Source::Compose {
        plugin_ids,
        resource_ids,
    } = &input.source
    {
        strings.extend(plugin_ids.iter().chain(resource_ids));
    }
    if strings.iter().any(|s| s.contains('\u{FFFD}')) {
        return None;
    }
    Some(Ok(input))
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

/// `assertProfileNameAvailable`. `None` holds.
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

/// `resolveComposeSelections`. `None` holds; `Err` is the thrown message.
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

pub(crate) fn handle_profile_create_preview(request: &Request, ctx: &Ctx) -> Option<Response> {
    let input = match prologue(request, ctx, false)? {
        Ok(input) => input,
        Err(response) => return Some(response),
    };
    let Source::Compose {
        plugin_ids,
        resource_ids,
    } = &input.source
    else {
        return None;
    };
    let preview_failed = |message: &str| bad_request("preview_failed", Some(message));
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    if let Some(taken) = name_taken(&mctx, &input.name)? {
        return Some(preview_failed(taken.message()));
    }
    let selections = match resolve_selections(&mctx, plugin_ids, resource_ids)? {
        Ok(selections) => selections,
        Err(message) => return Some(preview_failed(&message)),
    };
    Some(Response::json(
        200,
        &json!({
            "source": "compose",
            "name": input.name,
            "totalImports": selections.plugins.len() + selections.resources.len(),
            "conflicts": [],
            "warnings": [],
        }),
    ))
}

pub(crate) fn handle_profile_create(request: &Request, ctx: &Ctx) -> Option<Response> {
    let input = match prologue(request, ctx, true)? {
        Ok(input) => input,
        Err(response) => return Some(response),
    };
    let create_failed = |message: &str| bad_request("create_failed", Some(message));
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    if let Some(taken) = name_taken(&mctx, &input.name)? {
        return Some(taken.create_response());
    }
    let (plugin_ids, resource_ids) = match &input.source {
        Source::Compose {
            plugin_ids,
            resource_ids,
        } => (plugin_ids, resource_ids),
        Source::Scan => return None,
    };
    let selections = match resolve_selections(&mctx, plugin_ids, resource_ids)? {
        Ok(selections) => selections,
        Err(message) => return Some(create_failed(&message)),
    };
    let plugin_refs: Vec<String> = selections
        .resources
        .iter()
        .filter(|r| r.resource_type == "plugin")
        .map(format_plugin_ref)
        .collect();
    if selections
        .plugins
        .iter()
        .map(|p| &p.name)
        .chain(&plugin_refs)
        .any(|selector| held_plugin_ref(selector))
    {
        return None;
    }

    // A hold drops the transaction, which rolls every write back.
    let tx = db.conn.unchecked_transaction().ok()?;
    let created = plugin_model_rs::create_plugin(
        &mctx,
        &CreatePluginInput {
            name: input.name.clone(),
            description: input.description.clone(),
            tags: Some(vec![PROFILE_PLUGIN_TAG.to_owned()]),
            ..CreatePluginInput::default()
        },
    );
    let plugin = match created {
        Ok(plugin) => plugin,
        // `createNewProfilePlugin`: a failed insert of a name taken meanwhile.
        Err(_) => {
            return plugin_model_rs::get_plugin_by_name(&mctx, &input.name, None)
                .ok()?
                .map(|_| Taken::Exists(String::new()).create_response());
        }
    };
    let attach = |selector: &str| {
        add_plugin_attachment(
            &mctx,
            &HeldHost,
            &plugin,
            &AddAttachment {
                selector,
                resource_type: Some("plugin"),
                ..AddAttachment::default()
            },
        )
    };
    let mut failed = None;
    let mut refs = plugin_refs.iter();
    for dependency in &selections.plugins {
        if let Err(e) = attach(&dependency.name) {
            failed = Some(e);
            break;
        }
    }
    if failed.is_none() {
        for resource in &selections.resources {
            if resource.resource_type != "plugin" {
                plugin_model_rs::add_resource_to_plugin(&mctx, &plugin.id, &resource.id, None)
                    .ok()?;
            } else if let Err(e) = attach(refs.next()?) {
                failed = Some(e);
                break;
            }
        }
    }
    match failed {
        Some(e) if e == HELD => None,
        // The original keeps what it wrote before the throw.
        Some(e) => {
            tx.commit().ok()?;
            Some(create_failed(&e))
        }
        None => {
            tx.commit().ok()?;
            Some(Response::json(
                201,
                &json!({
                    "profile": {"name": plugin.name, "id": plugin.id, "version": plugin.version},
                    "imported_count": selections.plugins.len() + selections.resources.len(),
                    "used": false,
                }),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(path: &str, body: &str) -> Request {
        Request {
            method: "POST".into(),
            target: path.into(),
            headers: vec![("Authorization".into(), "Bearer t".into())],
            body: body.as_bytes().to_vec(),
        }
    }

    /// The held branches hold before any write: the library keeps its rows.
    #[test]
    fn held_branches_leave_the_library_alone() {
        let root = std::env::temp_dir().join(format!("agent-rs-create-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        crate::boot::boot(&env).unwrap();
        let db_path = home.join(".harnesstap/harnesstap.db");
        let db = rusqlite::Connection::open(&db_path).unwrap();
        db.execute_batch(
            "INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, \
             tags, dirty, created_at, updated_at) VALUES ('p-dep', 'dep', '1.0.0', '', '', \
             'authored', '', '[]', 0, '', ''); \
             INSERT INTO resources (id, type, name, namespace, metadata, content, created_at, \
             updated_at) VALUES ('r-skill', 'skill', 's1', '', '{}', '', '', ''), \
             ('r-mkt', 'plugin', 'mkt', 'acme', '{}', '', '', '');",
        )
        .unwrap();
        let rows = |db: &rusqlite::Connection| -> (i64, i64, i64) {
            let count = |table: &str| {
                db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                    .unwrap()
            };
            (
                count("plugins"),
                count("resources"),
                count("plugin_resources"),
            )
        };
        let before = rows(&db);
        let ctx = Ctx {
            token: "t",
            port: 0,
            version: "0",
            first_run: false,
            state: &Default::default(),
            env: &env,
        };
        let (preview, create) = ("/v1/profiles/preview", "/v1/profiles");
        let home_body = r#"{"source":"home","name":"h","conflictPolicy":"skip"}"#;
        let project_body =
            r#"{"source":"project","name":"p","projectPath":"/nowhere","conflictPolicy":"skip"}"#;
        let held = [
            post(preview, home_body),
            post(create, home_body),
            post(preview, project_body),
            post(create, project_body),
            // A marketplace ref, after the plugin and the skill: nothing is created.
            post(
                create,
                r#"{"source":"compose","name":"c","pluginIds":["p-dep"],"resourceIds":["r-skill","r-mkt"]}"#,
            ),
            post(
                create,
                "{\"source\":\"compose\",\"name\":\"c\u{FFFD}\",\"resourceIds\":[\"r-skill\"]}",
            ),
            post(
                preview,
                "{\"source\":\"compose\",\"name\":\"c\",\"resourceIds\":[\"\u{FFFD}\"]}",
            ),
        ];
        for (i, request) in held.iter().enumerate() {
            assert!(crate::handle(request, &ctx).is_none(), "held request {i}");
        }
        // A running switch holds the create, not the preview.
        let lock = home.join(".harnesstap/profile-apply.lock");
        std::fs::write(&lock, "1\n").unwrap();
        let compose = r#"{"source":"compose","name":"c","resourceIds":["r-skill"]}"#;
        assert!(crate::handle(&post(create, compose), &ctx).is_none());
        assert_eq!(
            crate::handle(&post(preview, compose), &ctx).unwrap().status,
            200
        );
        std::fs::remove_file(&lock).unwrap();
        assert_eq!(rows(&db), before);
        assert_eq!(
            crate::handle(&post(create, compose), &ctx).unwrap().status,
            201
        );
        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }
}
