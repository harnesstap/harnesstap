//! `POST /v1/profiles/apply-preview` (`handleProfileApplyPreview` in
//! `src/agent/profile-apply-preview-handlers.ts`, `previewProfileApply` in
//! `src/services/profile-apply-preview.ts`): what applying a profile would change.
//!
//! Answered: every body check, a profile that is missing or not tagged `profile` (home and
//! project scope), and `empty` in a project when its plugin row is not tagged `profile` and the
//! project has no stored snapshot: no expected files, so empty file changes and removals.
//!
//! Held (`None`, the original answers): a profile tagged `profile` (`buildProfileContents`,
//! `detectNotStagedProfileResources` and the apply dry runs are not ported; the not-staged scan
//! also writes live library refs through `ensureLiveLibraryRef`), `empty` in the home scope
//! (`clearGlobalProfileApply`), an `empty` row tagged `profile`, what
//! `project_root_without_expected_files` holds (a relative project path, a project folder with
//! a git `origin` or a stored snapshot), a profile or project path holding U+FFFD, a Cursor skill
//! folder or `SKILL.md` that is not UTF-8, and a library that cannot be read.

use emit_rs::js::trim;
use js_json_rs::JsonValue;
use serde_json::{Map, Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::health::resolve_home_root_in;
use crate::inventory::scan_cursor_host_managed_skills;
use crate::profile_file_diff::{Parsed, project_root_without_expected_files};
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

/// `handleProfileApplyPreview`'s body checks: the trimmed profile, the scope, and the trimmed,
/// non-blank `projectPath` and `harness`.
fn parse_body(body: &JsonValue) -> Result<Parsed, Response> {
    if !matches!(body, JsonValue::Object(_)) {
        return Err(bad_request("invalid_body", None));
    }
    let profile = match body.get("profile") {
        Some(JsonValue::String(s)) if !trim(s).is_empty() => trim(s).to_owned(),
        _ => {
            return Err(bad_request("invalid_profile", Some("profile is required")));
        }
    };
    let project = match body.get("scope") {
        Some(JsonValue::String(s)) if s == "home" => false,
        Some(JsonValue::String(s)) if s == "project" => true,
        _ => {
            return Err(bad_request(
                "invalid_scope",
                Some("scope must be home or project"),
            ));
        }
    };
    let optional_string = |key: &str, error: &str, message: &str| match body.get(key) {
        None => Ok(None),
        Some(JsonValue::String(s)) => Ok(Some(trim(s).to_owned()).filter(|s| !s.is_empty())),
        Some(_) => Err(bad_request(error, Some(message))),
    };
    let project_path = optional_string(
        "projectPath",
        "invalid_project_path",
        "projectPath must be a string",
    )?;
    let harness = optional_string("harness", "invalid_harness", "harness must be a string")?;
    if project && project_path.is_none() {
        return Err(bad_request(
            "project_path_required",
            Some("projectPath is required for project scope"),
        ));
    }
    Ok(Parsed {
        profile,
        project,
        project_path,
        harness,
        path: String::new(),
        resource: None,
    })
}

pub(crate) fn handle_profile_apply_preview(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let Some(body) = request_json(request) else {
        return Some(bad_request("invalid_json", None));
    };
    let parsed = match parse_body(&body) {
        Ok(parsed) => parsed,
        Err(response) => return Some(response),
    };
    // A lone surrogate the original would echo back.
    if parsed.profile.contains('\u{FFFD}') {
        return None;
    }
    let profile = parsed.profile.as_str();
    let is_empty_builtin = profile == CLEARED_GLOBAL_PROFILE_NAME;
    // `collectHomeExpectedManagedFiles`: the `empty` dry run is held.
    if !parsed.project && is_empty_builtin {
        return None;
    }
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let plugin = plugin_model_rs::resolve_plugin_selector(&mctx, profile).ok()?;
    let tagged = plugin
        .as_ref()
        .is_some_and(|p| p.tags.iter().any(|t| t == PROFILE_PLUGIN_TAG));
    // `buildProfileContents` and the not-staged scan of a tagged profile are not ported.
    if tagged {
        return None;
    }
    let (warning, recovery) = match &plugin {
        None => (Some(format!("missing plugin \"{profile}\"")), None),
        Some(p) if !is_empty_builtin => (
            Some(format!("plugin \"{}\" is not tagged as a profile", p.name)),
            Some(json!([{
                "id": "tag-as-profile",
                "label": format!("Tag {} as a profile", p.name),
                "pluginName": p.name,
            }])),
        ),
        // An untagged `empty` row in a project.
        Some(_) => (None, None),
    };
    let home = resolve_home_root_in(ctx.env);
    let root = if parsed.project {
        match project_root_without_expected_files(&parsed, ctx)? {
            Ok(root) => root,
            Err(_) => db_rs::paths::posix_resolve("/", parsed.project_path.as_deref()?),
        }
    } else {
        home.clone()
    };
    let contents = if is_empty_builtin {
        json!({
            "plugins": [],
            "stack_resource_count": 0,
            "stack_summary": null,
            "type_counts": {},
            "resources": [],
            "plugin_pins": [],
            "mcp_servers": [],
        })
    } else {
        Value::Null
    };
    let active = plugin_model_rs::profile::active_profile_name(ctx.env)?;
    let not_set_up = parsed.harness.is_none()
        && crate::profile_detail::registered_harness_ids(&mctx)?.is_empty();

    let mut files = Map::new();
    files.insert("expected_count".into(), json!(0));
    files.insert("changes".into(), json!([]));
    files.insert("root_path".into(), json!(root));
    // `previewFilesResult` (the project scope) adds `owned_resources`; the home warning path
    // builds `files` by hand without it.
    if parsed.project {
        files.insert("owned_resources".into(), json!([]));
    }
    let mut out = Map::new();
    out.insert("profile".into(), json!(profile));
    out.insert(
        "scope".into(),
        json!(if parsed.project { "project" } else { "home" }),
    );
    out.insert("contents".into(), contents);
    out.insert("not_staged".into(), json!([]));
    out.insert("untracked_resources".into(), json!([]));
    out.insert("files".into(), Value::Object(files));
    out.insert(
        "removals".into(),
        json!({"owned_unmodified": [], "owned_modified": [], "unmanaged": []}),
    );
    out.insert(
        "relative_to_active".into(),
        json!(active.as_deref() == Some(profile)),
    );
    if !parsed.project {
        out.insert("host_managed".into(), host_managed(&home)?);
    }
    if let Some(warning) = warning {
        out.insert("warning".into(), json!(warning));
    }
    if let Some(recovery) = recovery {
        out.insert("recovery_actions".into(), recovery);
    }
    if not_set_up {
        out.insert("not_set_up".into(), json!(true));
    }
    Some(Response::json(200, &Value::Object(out)))
}

/// `buildHostManagedStatus` with no profile skills (`contents` has no resources in every
/// answered branch), so the only collisions are user skills of the same name.
fn host_managed(home: &str) -> Option<Value> {
    let cursor = platforms_rs::get_platform("cursor");
    let configured = cursor
        .and_then(|p| p.host_managed_paths)
        .and_then(|h| h.skills)
        .unwrap_or("~/.cursor/skills-cursor/");
    let user_configured = cursor
        .and_then(|p| p.global_paths.skills)
        .unwrap_or("~/.cursor/skills/");
    let skills = scan_cursor_host_managed_skills(home, configured).ok()?;
    let user_root = serializers_rs::scanner::resolve_configured_path(home, user_configured);
    let user_display = user_configured.strip_suffix('/').unwrap_or(user_configured);
    let collisions: Vec<Value> = skills
        .iter()
        .filter(|skill| {
            std::path::Path::new(&serializers_rs::js::join(&[
                &user_root,
                &skill.name,
                "SKILL.md",
            ]))
            .exists()
        })
        .map(|skill| {
            json!({
                "name": skill.name,
                "host_source": skill.source,
                "user_source": format!("{user_display}/{}/SKILL.md", skill.name),
                "overlap": "user_skill",
            })
        })
        .collect();
    let skills: Vec<Value> = skills
        .iter()
        .map(|skill| {
            json!({"name": skill.name, "source": skill.source, "description": skill.description})
        })
        .collect();
    Some(json!({"cursor": {"skills": skills, "collisions": collisions}}))
}
