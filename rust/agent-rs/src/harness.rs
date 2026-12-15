//! `GET` and `PUT /v1/harness` (`src/agent/harness-settings-handlers.ts`, with
//! `getHarnessSettings` and `putHarnessSettings` from `src/services/harness-settings.ts`).
//!
//! Held (`None`, the original answers): a library that cannot be read or written, a project
//! path that is not absolute (the original resolves it against its own working folder), a
//! project to move from its path to its git origin (`migratePathProjectToOrigin`), and a harness name or project path holding U+FFFD (it may come from a lone surrogate, which the
//! original writes back as an escape).

use harness_rs::project_identity::{
    Identity, ensure_project_for_root, find_project_for_root, move_pending,
    resolve_project_identity,
};
use harness_rs::registered_from_legacy_parts;
use js_json_rs::JsonValue;
use models_rs::harness::{
    ProjectHarnessConfig, ProjectHarnessInput, delete_project_harness_config,
    get_harness_preference, get_project_harness_config, normalize_registered_harnesses,
    set_harness_preference, set_project_harness_config,
};
use models_rs::js_trim;
use serde_json::{Map, Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::{Ctx, Request, Response, Target};

/// `DEDICATED_SERIALIZER_PLATFORM_IDS` (`src/services/platform-serializers.ts`).
const DEDICATED_SERIALIZER_PLATFORM_IDS: [&str; 12] = [
    "claude-code",
    "cursor",
    "codex",
    "goose",
    "opencode",
    "github-copilot",
    "copilot-cli",
    "gemini-cli",
    "grok-build",
    "deepseek-harness",
    "muse-code",
    "minimax-code",
];

/// `PLATFORM_FEATURES` (`src/types.ts`).
const PLATFORM_FEATURES: [&str; 10] = [
    "instructions",
    "skills",
    "rules",
    "mcp",
    "permissions",
    "hooks",
    "agents",
    "commands",
    "env_vars",
    "model_config",
];

/// `catalog()`.
pub(crate) fn catalog() -> Vec<Value> {
    platforms_rs::get_all_platforms()
        .iter()
        .map(|p| {
            let supports: Vec<&str> = PLATFORM_FEATURES
                .iter()
                .copied()
                .filter(|f| p.supports(f))
                .collect();
            json!({
                "id": p.id,
                "name": p.name,
                "supported": DEDICATED_SERIALIZER_PLATFORM_IDS.contains(&p.id),
                "supports": supports,
            })
        })
        .collect()
}

/// The identity of an absolute project folder; `None` holds.
fn identity_of(project_path: &str) -> Option<Identity> {
    project_path
        .starts_with('/')
        .then(|| resolve_project_identity("/", project_path))
}

/// A project block with its stored config (`registeredHarnessesOf` of a list the model has
/// already normalized).
fn configured_block(config: &ProjectHarnessConfig) -> Value {
    json!({
        "available": true,
        "override": true,
        "registered_harnesses": config.registered_harnesses,
        "materialization_strategy": config.materialization_strategy,
    })
}

fn unconfigured_block() -> Value {
    json!({ "available": true, "override": false })
}

pub(crate) fn handle_harness_get(
    request: &Request,
    target: &Target,
    ctx: &Ctx,
) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    // `get("project") ?? get("projectPath")`, then `projectPath ? ... : {}`.
    let project = target
        .param("project")
        .or_else(|| target.param("projectPath"))
        .filter(|p| !p.is_empty());
    let identity = match &project {
        Some(path) => Some(identity_of(path)?),
        None => None,
    };
    let db = open_library(ctx.env).ok()?;
    let model = model(&db, ctx.env);
    let preference = get_harness_preference(&model).ok()?;
    let registered = preference
        .map(|p| p.registered_harnesses)
        .unwrap_or_default();
    let mut payload = Map::new();
    payload.insert(
        "global".into(),
        json!({ "registered_harnesses": registered }),
    );
    if let Some(identity) = identity {
        let found = find_project_for_root(&model, &identity)?.ok()?;
        let config = match found {
            Some(project) => get_project_harness_config(&model, &project.id).ok()?,
            None => None,
        };
        let block = config
            .as_ref()
            .map_or_else(unconfigured_block, configured_block);
        payload.insert("project".into(), block);
    }
    payload.insert("harnesses".into(), Value::Array(catalog()));
    Some(Response::json(200, &Value::Object(payload)))
}

fn error(status: u16, code: &str, message: &str) -> Response {
    Response::json(status, &json!({ "error": code, "message": message }))
}

/// `asStringArray` for a value that is present: the strings of an array, `None` otherwise.
fn as_string_array(value: &JsonValue) -> Option<Vec<String>> {
    match value {
        JsonValue::Array(items) => Some(
            items
                .iter()
                .filter_map(|i| match i {
                    JsonValue::String(s) => Some(s.clone()),
                    _ => None,
                })
                .collect(),
        ),
        _ => None,
    }
}

/// `parseRegistered`'s three outcomes.
#[derive(Debug, PartialEq)]
enum Registered {
    Absent,
    Invalid,
    Harnesses(Vec<String>),
}

/// `parseRegistered(record)`. A key holding `null` is present (`!== undefined`).
fn parse_registered(record: &JsonValue) -> Registered {
    if let Some(value) = record.get("registered_harnesses") {
        return as_string_array(value).map_or(Registered::Invalid, Registered::Harnesses);
    }
    let main = record.get("main_harness");
    let aliases = record.get("alias_harnesses");
    if main.is_none() && aliases.is_none() {
        return Registered::Absent;
    }
    let aliases = match aliases {
        None => None,
        Some(value) => match as_string_array(value) {
            Some(list) => Some(list),
            None => return Registered::Invalid,
        },
    };
    let main = match main {
        Some(JsonValue::String(s)) => Some(s.as_str()),
        _ => None,
    };
    Registered::Harnesses(registered_from_legacy_parts(main, aliases.as_deref()))
}

/// `typeof value === "object"` and truthy: an object or an array.
fn is_object(value: Option<&JsonValue>) -> bool {
    matches!(value, Some(JsonValue::Object(_) | JsonValue::Array(_)))
}

/// The project half of a validated `PUT` body.
struct ProjectInput {
    path: String,
    override_: bool,
    registered: Option<Vec<String>>,
    copy: bool,
}

/// The validated body, or the `400` the handler answers.
fn parse_put_body(
    body: Option<JsonValue>,
) -> Result<(Vec<String>, Option<ProjectInput>), Response> {
    let Some(body) = body else {
        return Err(error(400, "invalid_json", "Request body must be JSON"));
    };
    if !is_object(Some(&body)) {
        return Err(error(400, "invalid_body", "Request body must be an object"));
    }
    let global = body.get("global");
    if !is_object(global) {
        return Err(error(400, "invalid_global", "global is required"));
    }
    let registered = match parse_registered(global.unwrap_or(&JsonValue::Null)) {
        Registered::Invalid => {
            return Err(error(
                400,
                "invalid_registered_harnesses",
                "global.registered_harnesses must be an array",
            ));
        }
        Registered::Harnesses(list) if !list.is_empty() => list,
        _ => {
            return Err(error(
                400,
                "invalid_registered_harnesses",
                "global.registered_harnesses must include at least one harness",
            ));
        }
    };
    let Some(project) = body.get("project") else {
        return Ok((registered, None));
    };
    if !is_object(Some(project)) {
        return Err(error(400, "invalid_project", "project must be an object"));
    }
    let path = match project.get("path") {
        Some(JsonValue::String(s)) if !js_trim(s).is_empty() => js_trim(s).to_owned(),
        _ => {
            return Err(error(
                400,
                "invalid_project_path",
                "project.path is required",
            ));
        }
    };
    let Some(JsonValue::Bool(override_)) = project.get("override") else {
        return Err(error(
            400,
            "invalid_override",
            "project.override must be a boolean",
        ));
    };
    let registered_project = match parse_registered(project) {
        Registered::Invalid => {
            return Err(error(
                400,
                "invalid_registered_harnesses",
                "project.registered_harnesses must be an array",
            ));
        }
        Registered::Absent => None,
        Registered::Harnesses(list) => Some(list),
    };
    let copy = matches!(project.get("materialization_strategy"), Some(JsonValue::String(s)) if s == "copy");
    Ok((
        registered,
        Some(ProjectInput {
            path,
            override_: *override_,
            registered: registered_project,
            copy,
        }),
    ))
}

/// `assertKnownHarnesses`: the first unknown name.
fn first_unknown(harnesses: &[String]) -> Option<&String> {
    harnesses
        .iter()
        .find(|h| platforms_rs::get_platform(h).is_none())
}

fn settings_failed(message: &str) -> Response {
    // `/unknown harness|required/i` picks 400.
    let lower = message.to_lowercase();
    let status = if lower.contains("unknown harness") || lower.contains("required") {
        400
    } else {
        500
    };
    error(status, "harness_settings_failed", message)
}

pub(crate) fn handle_harness_put(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let (registered, project) = match parse_put_body(request_json(request)) {
        Ok(parsed) => parsed,
        Err(response) => return Some(response),
    };
    let names = registered
        .iter()
        .chain(project.iter().flat_map(|p| p.registered.iter().flatten()));
    let path = project.iter().map(|p| &p.path);
    if names.chain(path).any(|n| n.contains('\u{fffd}')) {
        return None;
    }
    // `putHarnessSettings`: every check comes before the first write.
    let global = normalize_registered_harnesses(&registered);
    if global.is_empty() {
        return Some(settings_failed(
            "global.registered_harnesses must include at least one harness",
        ));
    }
    if let Some(unknown) = first_unknown(&global) {
        return Some(settings_failed(&format!("Unknown harness: {unknown}")));
    }
    let mut project_registered = Vec::new();
    if let Some(p) = project.as_ref().filter(|p| p.override_) {
        project_registered =
            normalize_registered_harnesses(p.registered.as_deref().unwrap_or_default());
        if project_registered.is_empty() {
            return Some(settings_failed(
                "Project registered_harnesses is required when override is enabled",
            ));
        }
        if let Some(unknown) = first_unknown(&project_registered) {
            return Some(settings_failed(&format!("Unknown harness: {unknown}")));
        }
    }
    let identity = match &project {
        Some(p) => Some(identity_of(&p.path)?),
        None => None,
    };
    let db = open_library(ctx.env).ok()?;
    let model = model(&db, ctx.env);
    if let Some(identity) = &identity
        && move_pending(&model, identity).ok()?
    {
        return None;
    }
    let saved = set_harness_preference(&model, &global).ok()?;
    let mut result = Map::new();
    result.insert(
        "global".into(),
        json!({ "registered_harnesses": saved.registered_harnesses }),
    );
    if let (Some(p), Some(identity)) = (project, identity) {
        let row = ensure_project_for_root(&model, &identity)?.ok()?;
        let block = if p.override_ {
            let saved = set_project_harness_config(
                &model,
                &ProjectHarnessInput {
                    project_id: &row.id,
                    registered_harnesses: &project_registered,
                    materialization_strategy: Some(if p.copy {
                        "copy"
                    } else {
                        "symlink-preferred"
                    }),
                    cursor_skill_mode: None,
                },
            )
            .ok()?;
            configured_block(&saved)
        } else {
            delete_project_harness_config(&model, &row.id).ok()?;
            unconfigured_block()
        };
        result.insert("project".into(), block);
    }
    Some(Response::json(200, &Value::Object(result)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Home;

    /// A folder with a git remote is keyed by it, unless a path-keyed project is to be moved
    /// there: held before the global preference is written.
    #[test]
    fn origin_projects_answer_until_one_is_to_be_moved() {
        let home = Home::new("harness-origin");
        let project = home.dot().join("repo");
        std::fs::create_dir(&project).unwrap();
        for args in [
            vec!["init", "-q"],
            vec![
                "remote",
                "add",
                "origin",
                "https://example.com/org/repo.git",
            ],
        ] {
            let git = std::process::Command::new("git")
                .args(args)
                .current_dir(&project)
                .status();
            assert!(git.unwrap().success());
        }
        let dir = project.to_string_lossy().into_owned();
        let get = format!("/v1/harness?projectPath={dir}");
        let put = format!(
            r#"{{"global":{{"registered_harnesses":["cursor"]}},"project":{{"path":"{dir}","override":true,"registered_harnesses":["codex"]}}}}"#
        );
        home.sql("");
        assert_eq!(home.call("GET", &get, ""), Some(200));
        assert_eq!(home.call("PUT", "/v1/harness", &put), Some(200));
        let db = rusqlite::Connection::open(home.library()).unwrap();
        let count = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        let keyed =
            "SELECT COUNT(*) FROM projects p JOIN project_harnesses h ON h.project_id = p.id
                     WHERE p.git_origin = 'https://example.com/org/repo' AND p.local_id = ''
                       AND p.name = 'org/repo'";
        assert_eq!(count(keyed), 1);

        home.sql(&format!(
            "DELETE FROM projects;
             DELETE FROM harness_preferences;
             INSERT INTO projects (id, local_id, name, local_path, created_at)
             VALUES ('p2', '{}', 'repo', '{dir}', '2026-01-01');",
            harness_rs::project_identity::path_project_id("/", &dir)
        ));
        assert_eq!(home.call("GET", &get, ""), None);
        assert_eq!(home.call("PUT", "/v1/harness", &put), None);
        assert_eq!(count("SELECT COUNT(*) FROM harness_preferences"), 0);
        assert_eq!(
            count("SELECT COUNT(*) FROM projects WHERE git_origin = ''"),
            1
        );
    }

    fn parse(text: &str) -> JsonValue {
        js_json_rs::parse(text).unwrap()
    }

    #[test]
    fn legacy_parts_and_nulls_parse_as_the_original_does() {
        assert_eq!(parse_registered(&parse("{}")), Registered::Absent);
        assert_eq!(
            parse_registered(&parse(r#"{"registered_harnesses":null}"#)),
            Registered::Invalid
        );
        assert_eq!(
            parse_registered(&parse(r#"{"alias_harnesses":null}"#)),
            Registered::Invalid
        );
        assert_eq!(
            parse_registered(&parse(r#"{"main_harness":null}"#)),
            Registered::Harnesses(vec![])
        );
        assert_eq!(
            parse_registered(&parse(
                r#"{"main_harness":"cursor","alias_harnesses":[1,"codex","cursor"]}"#
            )),
            Registered::Harnesses(vec!["cursor".into(), "codex".into()])
        );
        assert_eq!(
            parse_registered(&parse(r#"{"alias_harnesses":["codex"]}"#)),
            Registered::Harnesses(vec!["codex".into()])
        );
    }

    #[test]
    fn only_unknown_or_required_messages_are_bad_requests() {
        assert_eq!(settings_failed("Unknown harness: x").status, 400);
        assert_eq!(settings_failed("x is REQUIRED").status, 400);
        assert_eq!(
            settings_failed("must include at least one harness").status,
            500
        );
    }
}
