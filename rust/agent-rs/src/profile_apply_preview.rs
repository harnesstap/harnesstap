//! `POST /v1/profiles/apply-preview` (`handleProfileApplyPreview` in
//! `src/agent/profile-apply-preview-handlers.ts`, `previewProfileApply` in
//! `src/services/profile-apply-preview.ts`): what applying a profile would change. The one write:
//! a resource on disk the library does not know is recorded as a reference to its file, and a
//! plugin a harness already installed is added to the library when a profile lists it.

use emit_rs::js::trim;
use js_json_rs::JsonValue;
use models_rs::resource::{
    AttachedResource, ConflictPolicy, Resource, UpsertResourceInput, create_resource,
    find_resource_by_key, upsert_resource,
};
use serde_json::{Map, Value, json};
use serializers_rs::harness_live_status::{
    DeclaredMcp, declared_mcp_from_files, harness_live_status, harnesses_value,
};
use serializers_rs::plugin_source::scan_plugin_source_for_merge;
use serializers_rs::scanner::{
    drop_harness_skills_duplicating_plugin_source, has_plugin_source_layout,
};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::health::resolve_home_root_in;
use crate::host_managed::host_managed;
use crate::preview_changes::{
    by_type_and_name, changes, owned_resources, removals, removals_value,
};
use crate::profile_add_resource::{self as add, Mode, Thrown};
use crate::profile_detail::{contents_resource_now, registered_harness_ids};
use crate::profile_discard::{Input, plain};
use crate::profile_expected::{Expected, collect};
use crate::profile_file_diff::Parsed;
use crate::{Ctx, Request, Response};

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
    let relative = |p: &String| !os_rs::is_absolute(p);
    if parsed.project && parsed.project_path.as_ref().is_some_and(relative) {
        return Some(bad_request(
            "invalid_project_path",
            Some("projectPath must be an absolute path"),
        ));
    }
    Some(match preview(&parsed, ctx) {
        Ok(body) => Response::json(200, &body),
        Err(message) => Response::json(
            500,
            &json!({ "error": "apply_preview_failed", "message": message }),
        ),
    })
}

/// `previewProfileApply`.
fn preview(parsed: &Parsed, ctx: &Ctx) -> Thrown<Value> {
    let db = open_library(ctx.env).map_err(plain)?;
    let mctx = &model(&db, ctx.env);
    let home = resolve_home_root_in(ctx.env);
    let profile = parsed.profile.as_str();
    let unread = || "The library cannot be read".to_owned();

    // Profiles created before installed plugins were adopted still list those pins. Adding the
    // copies already on disk is safe to repeat and never removes a plugin the user has.
    if let Ok(Some(found)) = plugin_model_rs::resolve_plugin_selector(mctx, profile) {
        let _ = crate::host_pins::adopt(ctx, mctx, &found.id);
    }

    let expected = collect(parsed, ctx, mctx)?;
    let contents = crate::profile_contents::build(mctx, ctx, profile)?.unwrap_or_default();
    let not_staged = not_staged(
        mctx,
        ctx,
        &Input {
            selector: profile.to_owned(),
            project: parsed.project,
            project_path: parsed.project_path.clone(),
            harness: parsed.harness.clone(),
        },
    )?;
    let active = plugin_model_rs::profile::active_profile_name(ctx.env).flatten();
    let not_set_up =
        parsed.harness.is_none() && registered_harness_ids(mctx).ok_or_else(unread)?.is_empty();

    let mut out = Map::new();
    let scope = if parsed.project { "project" } else { "home" };
    out.insert("profile".into(), json!(profile));
    out.insert("scope".into(), json!(scope));
    out.insert("contents".into(), contents.clone());
    out.insert("not_staged".into(), json!(not_staged));
    out.insert("untracked_resources".into(), json!(not_staged));
    if !parsed.project
        && let Some(harnesses) = harnesses(mctx, &home, profile, &expected)?
    {
        out.insert("harnesses".into(), harnesses);
    }
    let groups = removals(mctx, &expected);
    let mut files = Map::new();
    files.insert("expected_count".into(), json!(expected.files.len()));
    files.insert("changes".into(), changes(mctx, &home, &expected, &groups)?);
    files.insert("root_path".into(), json!(expected.root));
    if parsed.project || expected.warning.is_none() {
        files.insert("owned_resources".into(), owned_resources(&expected.files));
    }
    out.insert("files".into(), Value::Object(files));
    out.insert("removals".into(), removals_value(&groups));
    out.insert(
        "relative_to_active".into(),
        json!(active.as_deref() == Some(profile)),
    );
    if !parsed.project {
        out.insert("host_managed".into(), host_managed(&home, &contents)?);
    }
    if let Some(mut warning) = expected.warning {
        if expected.missing_plugins.is_some()
            && let Ok(Some(plugin)) = plugin_model_rs::resolve_plugin_selector(mctx, profile)
        {
            let reasons = crate::host_pins::explain_missing(ctx, mctx, &plugin.id);
            if !reasons.is_empty() {
                warning = format!("{warning}\n{}", reasons.join("\n"));
            }
        }
        out.insert("warning".into(), json!(warning));
    }
    if let Some(recovery) = expected.recovery_actions {
        out.insert("recovery_actions".into(), recovery);
    }
    if let Some(missing) = expected.missing_plugins {
        out.insert("missing_plugins".into(), missing);
    }
    if not_set_up {
        out.insert("not_set_up".into(), json!(true));
    }
    Ok(Value::Object(out))
}

/// The plugins and MCP servers each harness has or lacks. `None` for a profile that is missing.
fn harnesses(
    mctx: &models_rs::Ctx,
    home: &str,
    profile: &str,
    expected: &Expected,
) -> Thrown<Option<Value>> {
    let empty = profile == serializers_rs::profile_apply::CLEARED_GLOBAL_PROFILE_NAME;
    let (pins, declared) = match &expected.plugin_ids {
        None if expected.warning.is_some() || !empty => return Ok(None),
        None => Default::default(),
        Some(ids) => {
            let merged =
                plugin_model_rs::apply_merge::merge_plugins_for_apply(mctx, ids).map_err(plain)?;
            let declared = match &expected.apply {
                Some(run) => declared_mcp_from_files(&run.harnesses, &expected.files),
                None => declared_by_name(&merged.resources),
            };
            (merged.plugin_pins, declared)
        }
    };
    let rows = harness_live_status(mctx, home, &pins, None, &declared)?;
    Ok(Some(harnesses_value(&rows)))
}

/// `declaredMcpNamesFromMergedPlugins`: without an apply to compare with, only the names.
pub(crate) fn declared_by_name(
    resources: &[AttachedResource],
) -> std::collections::HashMap<String, DeclaredMcp> {
    let names: Vec<String> = resources
        .iter()
        .filter(|r| r.resource.resource_type == "mcp_server")
        .map(|r| r.resource.name.clone())
        .collect();
    serializers_rs::harness_live_status::PANEL_HARNESSES
        .map(|harness| {
            let declared = DeclaredMcp {
                names: names.clone(),
                configs: None,
            };
            (harness.to_owned(), declared)
        })
        .into()
}

/// The scan half of `detectNotStagedProfileResources`: what is on disk and not in the profile,
/// or not as the profile has it, once per `type:name`, each with `add` or `update`, and the
/// folder scanned. Empty without such a profile. Reads only.
pub(crate) fn not_staged_files(
    mctx: &models_rs::Ctx,
    ctx: &Ctx,
    input: &Input,
) -> Thrown<(String, Vec<(Value, &'static str)>)> {
    let Some(profile) = plugin_model_rs::resolve_plugin_selector(mctx, &input.selector)
        .map_err(plain)?
        .filter(plugin_model_rs::profile::is_profile_plugin)
    else {
        return Ok((String::new(), Vec::new()));
    };
    let tracked = add::tracked_map(mctx, &profile)?;
    let origin = add::origin_for(input, ctx)?;
    let scanned = add::scan(input, mctx, &origin, input.harness.as_deref())?;
    // A project that is itself a plugin source also has the package's own resources. A package
    // that cannot be read adds none.
    let mut package: Vec<Value> = Vec::new();
    if input.project && has_plugin_source_layout(&origin) {
        for import in scan_plugin_source_for_merge(&origin, mctx.clock).unwrap_or_default() {
            package.extend(
                import["resources"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .cloned(),
            );
        }
    }
    let imports = [json!({ "resources": package })];
    let scanned =
        drop_harness_skills_duplicating_plugin_source(scanned, &imports).map_err(plain)?;
    for resource in &mut package {
        // Its rows keep their own namespace, never the harness files' `project` one.
        if resource["namespace"].is_null() {
            resource["namespace"] = json!("");
        }
    }
    let results = add::not_staged(
        input,
        mctx,
        &origin,
        scanned,
        package,
        &tracked,
        Mode::NotStaged,
    )?;
    let mut seen = std::collections::HashSet::new();
    let found = results
        .iter()
        .flat_map(|r| &r.resources)
        .filter_map(|live| {
            let key = add::resource_key(live);
            let kind = if tracked.iter().any(|(k, _)| *k == key) {
                "update"
            } else {
                "add"
            };
            seen.insert(key).then(|| {
                let mut live = live.clone();
                // A project's harness files live in the `project` namespace.
                if input.project && live["namespace"].is_null() {
                    live["namespace"] = json!("project");
                }
                (live, kind)
            })
        })
        .collect();
    Ok((origin, found))
}

/// `detectNotStagedProfileResources`, each resource shown as the library's row for it.
fn not_staged(mctx: &models_rs::Ctx, ctx: &Ctx, input: &Input) -> Thrown<Vec<Value>> {
    let (origin, found) = not_staged_files(mctx, ctx, input)?;
    let registered =
        registered_harness_ids(mctx).ok_or_else(|| "The library cannot be read".to_owned())?;
    let mut out = Vec::new();
    for (live, kind) in found {
        let row = ensure_live_ref(mctx, &live, &origin)?;
        let mut view = contents_resource_now(mctx, ctx, &AttachedResource::from(row), &registered);
        view["not_staged_kind"] = json!(kind);
        out.push(view);
    }
    out.sort_by(by_type_and_name);
    Ok(out)
}

/// `ensureLiveLibraryRef`: the library's row for a resource on disk. A missing one is recorded
/// as a reference to the file, without its content; the Desktop app selects the resource by
/// that row's id. A row holding its own content is left as it is.
fn ensure_live_ref(mctx: &models_rs::Ctx, live: &Value, origin: &str) -> Thrown<Resource> {
    let text = |key: &str| live[key].as_str().unwrap_or_default().to_owned();
    let (kind, name, namespace) = (text("type"), text("name"), text("namespace"));
    let find = || find_resource_by_key(mctx, &kind, &name, &namespace).map_err(plain);
    let live_metadata = |metadata: &Value| {
        let mut map = metadata.as_object().cloned().unwrap_or_default();
        map.insert("content_status".into(), json!("live"));
        Value::Object(map)
    };
    let source = text("source");
    if let Some(row) = find()? {
        if row.metadata.get("content_status") != Some(&json!("live")) {
            return Ok(row);
        }
        let source = if source.is_empty() {
            row.source.clone()
        } else {
            source
        };
        if origin == row.origin_ref && source == row.source {
            return Ok(row);
        }
        let input = UpsertResourceInput {
            resource_type: row.resource_type.clone(),
            name: row.name.clone(),
            namespace: row.namespace.clone(),
            description: row.description.clone(),
            content: row.content.clone(),
            metadata: live_metadata(&row.metadata),
            source,
            origin_kind: "manual".to_owned(),
            origin_ref: origin.to_owned(),
        };
        upsert_resource(mctx, &input, Some(ConflictPolicy::Overwrite), None).map_err(plain)?;
        return Ok(find()?.unwrap_or(row));
    }
    let input = UpsertResourceInput {
        resource_type: kind.clone(),
        name: name.clone(),
        namespace: namespace.clone(),
        description: text("description"),
        content: String::new(),
        metadata: live_metadata(&live["metadata"]),
        source,
        origin_kind: "manual".to_owned(),
        origin_ref: origin.to_owned(),
    };
    // A status and a preview may record the same file at once: the row then exists already.
    match create_resource(mctx, &input) {
        Ok(row) => Ok(row),
        Err(error) => find()?.ok_or_else(|| plain(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh folder this test creates (and so may remove), booted as the sidecar boots.
    struct Home(std::path::PathBuf);

    impl Home {
        fn new(name: &str) -> Home {
            let root = std::env::temp_dir()
                .join(format!("ht-agent-preview-{name}-{}", std::process::id()));
            std::fs::create_dir(&root).unwrap();
            let home = Home(root);
            crate::boot::boot(&|n: &str| home.var(n)).unwrap();
            home
        }

        fn var(&self, name: &str) -> Option<String> {
            (name == "HOME").then(|| self.0.join("home").to_string_lossy().into_owned())
        }

        fn post(&self, body: Value) -> (u16, Value) {
            let env = |n: &str| self.var(n);
            let ctx = Ctx {
                token: "t",
                port: 7474,
                version: "0.0.0",
                first_run: false,
                state: &Default::default(),
                env: &env,
            };
            let request = Request {
                method: "POST".into(),
                target: "/v1/profiles/apply-preview".into(),
                headers: [("authorization".to_owned(), "Bearer t".to_owned())].into(),
                body: body.to_string().into_bytes(),
            };
            let response = handle_profile_apply_preview(&request, &ctx).unwrap();
            (
                response.status,
                serde_json::from_slice(&response.body).unwrap(),
            )
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_skill_the_profile_lacks_is_recorded_once_as_a_live_reference() {
        let home = Home::new("skill");
        let skill = home.0.join("home/.claude/skills/mine");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: mine\ndescription: d\n---\ntext\n",
        )
        .unwrap();
        let mut ids = Vec::new();
        for _ in 0..2 {
            let (status, body) = home.post(json!({"profile": "global default", "scope": "home"}));
            assert_eq!(status, 200, "{body}");
            assert_eq!(body["not_staged"][0]["name"], "mine");
            assert_eq!(body["not_staged"][0]["not_staged_kind"], "add");
            ids.push(body["not_staged"][0]["id"].as_str().unwrap().to_owned());
        }
        assert!(!ids[0].is_empty(), "the app selects it by this id");
        assert_eq!(ids[0], ids[1], "recorded once");
    }

    #[test]
    fn a_skill_of_a_project_is_recorded_in_the_project_namespace() {
        let home = Home::new("project");
        let project = home.0.join("project");
        let skill = project.join(".claude/skills/mine");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: mine\ndescription: d\n---\ntext\n",
        )
        .unwrap();
        let (status, body) = home.post(json!({
            "profile": "global default",
            "scope": "project",
            "projectPath": project.to_string_lossy(),
        }));
        assert_eq!(status, 200, "{body}");
        let id = body["not_staged"][0]["id"].as_str().unwrap().to_owned();
        let env = |n: &str| home.var(n);
        let db = open_library(&env).unwrap();
        let mctx = &model(&db, &env);
        let row = find_resource_by_key(mctx, "skill", "mine", "project")
            .unwrap()
            .unwrap();
        assert_eq!(row.id, id);
    }

    #[test]
    fn a_plugin_source_project_lists_the_package_s_own_resources() {
        let home = Home::new("package");
        let project = home.0.join("project");
        std::fs::create_dir_all(project.join(".claude-plugin")).unwrap();
        std::fs::write(
            project.join(".claude-plugin/plugin.json"),
            r#"{"name": "pack", "version": "1.0.0"}"#,
        )
        .unwrap();
        std::fs::create_dir_all(project.join("skills/mine")).unwrap();
        std::fs::write(
            project.join("skills/mine/SKILL.md"),
            "---\nname: mine\ndescription: d\n---\ntext\n",
        )
        .unwrap();
        let (status, body) = home.post(json!({
            "profile": "global default",
            "scope": "project",
            "projectPath": project.to_string_lossy(),
        }));
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["not_staged"][0]["name"], "mine", "{body}");
        assert_eq!(body["not_staged"][0]["not_staged_kind"], "add");
    }

    #[test]
    fn a_relative_project_path_is_refused() {
        let home = Home::new("relative");
        let body = json!({"profile": "x", "scope": "project", "projectPath": "a/b"});
        assert_eq!(home.post(body).0, 400);
    }
}
