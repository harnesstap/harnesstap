//! `POST /v1/profiles/:name/file-diff` (`handleProfileFileDiff` in
//! `src/agent/profile-file-diff-handlers.ts`, `getManagedFileDiff` in
//! `src/services/profile-file-diff.ts`): the expected and current text of one managed file.
//!
//! Answered: every body check, a profile that is missing or not tagged `profile`, a project where
//! no harness is detected (or `harness` filters them all out), which has no expected files (the
//! `agent` live-file echo or `Path is not a managed file`), and a project where a harness is
//! detected, without a `resource`: the files `generateFiles` would write for the profile stack
//! (`mergePluginsForApply`), matched by path, or a stacked dependency that is missing.
//!
//! Held (`None`, the original answers): the home scope for a profile and for `empty`
//! (`applyProfilePlugin` and `clearGlobalProfileApply` dry runs), a `resource` when a harness is
//! detected (`resourceKeyFromManagedPath` and the MCP and host config scoping are not ported),
//! what `generateFiles` holds or throws, a relative project path, a project folder with a git
//! `origin` or a stored snapshot, a name `decodeURIComponent` rejects, a path or project path
//! holding U+FFFD, and a library that cannot be read.

use emit_rs::js::trim;
use harness_rs::project_identity::{Identity, find_project_for_root, resolve_project_identity};
use js_json_rs::JsonValue;
use serde_json::json;
use serializers_rs::profile_owned_paths::normalize_managed_path;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::{Ctx, Request, Response};

/// `CLEARED_GLOBAL_PROFILE_NAME`.
const CLEARED_GLOBAL_PROFILE_NAME: &str = "empty";
/// `PROFILE_PLUGIN_TAG`.
const PROFILE_PLUGIN_TAG: &str = "profile";

/// `^/v1/profiles/([^/]+)/file-diff$`: the still-encoded name.
pub(crate) fn file_diff_segment(pathname: &str) -> Option<&str> {
    pathname
        .strip_prefix("/v1/profiles/")?
        .strip_suffix("/file-diff")
        .filter(|s| !s.is_empty() && !s.contains('/'))
}

fn bad_request(error: &str, message: Option<&str>) -> Response {
    match message {
        Some(message) => Response::json(400, &json!({"error": error, "message": message})),
        None => Response::json(400, &json!({"error": error})),
    }
}

/// The body `parseFileDiffBody` (or `parseRestoreFileBody`) returns, with the trimmed name.
pub(crate) struct Parsed {
    pub(crate) profile: String,
    pub(crate) project: bool,
    pub(crate) project_path: Option<String>,
    pub(crate) harness: Option<String>,
    pub(crate) path: String,
    pub(crate) resource: Option<(String, String)>,
}

/// `parseFileDiffBody`; without `with_resource`, `parseRestoreFileBody`.
fn parse_body(body: &JsonValue, with_resource: bool) -> Result<Parsed, Response> {
    if !matches!(body, JsonValue::Object(_)) {
        return Err(bad_request("invalid_body", None));
    }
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
        Some(JsonValue::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(bad_request(error, Some(message))),
    };
    let project_path = optional_string(
        "projectPath",
        "invalid_project_path",
        "projectPath must be a string",
    )?;
    let harness = optional_string("harness", "invalid_harness", "harness must be a string")?;
    if project && project_path.as_deref().is_none_or(|p| trim(p).is_empty()) {
        return Err(bad_request(
            "project_path_required",
            Some("projectPath is required for project scope"),
        ));
    }
    let path = match body.get("path") {
        Some(JsonValue::String(s)) => trim(s).to_owned(),
        _ => String::new(),
    };
    if path.is_empty() {
        return Err(bad_request("invalid_path", Some("path is required")));
    }
    let resource = match body.get("resource").filter(|_| with_resource) {
        None => None,
        Some(value @ JsonValue::Object(_)) => {
            let field = |key: &str| match value.get(key) {
                Some(JsonValue::String(s)) => trim(s).to_owned(),
                _ => String::new(),
            };
            let (kind, name) = (field("type"), field("name"));
            if kind.is_empty() || name.is_empty() {
                return Err(bad_request(
                    "invalid_resource",
                    Some("resource.type and resource.name are required"),
                ));
            }
            Some((kind, name))
        }
        Some(_) => {
            return Err(bad_request(
                "invalid_resource",
                Some("resource must be an object"),
            ));
        }
    };
    let non_blank = |s: Option<String>| s.map(|s| trim(&s).to_owned()).filter(|s| !s.is_empty());
    Ok(Parsed {
        profile: String::new(),
        project,
        project_path: non_blank(project_path),
        harness: non_blank(harness),
        path,
        resource,
    })
}

pub(crate) fn handle_profile_file_diff(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Option<Response> {
    let parsed = match parse_request(request, segment, ctx, true)? {
        Ok(parsed) => parsed,
        Err(response) => return Some(response),
    };
    let (root, expected) = match project_expected_files(&parsed, ctx)? {
        Ok(found) => found,
        Err(message) => return failed("file_diff_failed", message),
    };
    // `findExpectedManagedFile` by identity is not ported.
    if parsed.resource.is_some() && !expected.is_empty() {
        return None;
    }
    let live_absolute = resolve_live_absolute(&parsed.path, &root);
    if let Some((path, content)) = expected
        .iter()
        .find(|(path, _)| paths_refer_to_same_managed_file(path, &parsed.path, &root))
    {
        // `resolveCurrentAbsolute` without a resource.
        let relative = normalize_managed_path(path, Some(&root));
        let absolute = if std::path::Path::new(&live_absolute).exists() {
            live_absolute
        } else {
            serializers_rs::js::join(&[&root, &relative])
        };
        let current = read_live_file(&absolute);
        return Some(Response::json(
            200,
            &json!({
                "path": relative,
                "absolute_path": absolute,
                "expected": content,
                "current": current,
            }),
        ));
    }
    if let Some((kind, _)) = &parsed.resource
        && kind == "agent"
        && let Some(live) = read_live_file(&live_absolute)
    {
        return Some(Response::json(
            200,
            &json!({
                "path": normalize_managed_path(&live_absolute, Some(&root)),
                "absolute_path": live_absolute,
                "expected": live,
                "current": live,
            }),
        ));
    }
    failed("file_diff_failed", not_managed(&parsed.path))
}

/// `pathsReferToSameManagedFile`.
fn paths_refer_to_same_managed_file(left: &str, right: &str, root: &str) -> bool {
    let a = normalize_managed_path(left, Some(root));
    let b = normalize_managed_path(right, Some(root));
    a == b || a.ends_with(&format!("/{b}")) || b.ends_with(&format!("/{a}"))
}

/// `Path is not a managed file for this profile: ...`.
pub(crate) fn not_managed(path: &str) -> String {
    format!("Path is not a managed file for this profile: {path}")
}

pub(crate) fn failed(error: &str, message: String) -> Option<Response> {
    Some(bad_request(error, Some(&message)))
}

/// The route's decode, the token, the JSON body and `parse*Body` (`with_resource` for
/// file-diff). `None` holds; `Some(Err)` is the answer.
pub(crate) fn parse_request(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
    with_resource: bool,
) -> Option<Result<Parsed, Response>> {
    // The route decodes the name before the handler checks the token.
    let name = crate::library_resource_files::decode_uri_component(segment)?;
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(Err(denied));
    }
    let Some(body) = request_json(request) else {
        return Some(Err(bad_request("invalid_json", None)));
    };
    let mut parsed = parse_body(&body, with_resource);
    if let Ok(parsed) = &mut parsed {
        parsed.profile = trim(&name).to_owned();
    }
    Some(parsed)
}

/// An expected file: its path as `generateFiles` gives it, and its content.
pub(crate) type ExpectedFile = (String, String);

/// The expected files of a project (`collectExpectedManagedFiles`, project scope): `Ok((root,
/// files))`, none where no harness is detected (or `harness` filters them all out) or for
/// `empty`; `Err(message)` for a profile that is missing or not tagged `profile`, or a stacked
/// dependency that is missing. `None` holds every other branch; nothing here writes.
pub(crate) fn project_expected_files(
    parsed: &Parsed,
    ctx: &Ctx,
) -> Option<Result<(String, Vec<ExpectedFile>), String>> {
    // A lone surrogate the original would echo back.
    let echoed = [Some(parsed.path.as_str()), parsed.project_path.as_deref()];
    if echoed.into_iter().flatten().any(|s| s.contains('\u{FFFD}')) {
        return None;
    }
    let profile = parsed.profile.as_str();
    let is_empty_builtin = profile == CLEARED_GLOBAL_PROFILE_NAME;
    // The home scope ignores `projectPath`; the project scope always has one.
    let root = match (parsed.project, &parsed.project_path) {
        // `collectHomeExpectedManagedFiles`: the `empty` dry run is held.
        (false, _) if is_empty_builtin => return None,
        (false, _) => None,
        (true, Some(path)) if path.starts_with('/') => Some(db_rs::paths::posix_resolve("/", path)),
        (true, _) => return None,
    };
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let Some(plugin) = plugin_model_rs::resolve_plugin_selector(&mctx, profile).ok()? else {
        return Some(Err(format!("missing plugin \"{profile}\"")));
    };
    let is_profile = plugin.tags.iter().any(|t| t == PROFILE_PLUGIN_TAG);
    if !is_profile && (root.is_none() || !is_empty_builtin) {
        return Some(Err(format!(
            "plugin \"{}\" is not tagged as a profile",
            plugin.name
        )));
    }
    // The home scope's `applyProfilePlugin` dry run is held.
    let root = root?;
    // `snapshotPreviousPaths` runs on every project branch and can throw; a stored snapshot holds.
    let identity = resolve_project_identity("/", &root);
    if identity == Identity::Origin {
        return None;
    }
    let project = match find_project_for_root(&mctx, &identity)?.ok()? {
        Some(project) => Some(project),
        None => models_rs::project::get_project_by_local_path(&mctx, "/", &root).ok()?,
    };
    if let Some(project) = project
        && models_rs::snapshot::get_latest_snapshot(&mctx, &project.id)
            .ok()?
            .is_some()
    {
        return None;
    }
    let platforms: Vec<String> = harness_rs::scanner::detect_platforms(&root)
        .into_iter()
        .filter(|id| parsed.harness.as_deref().is_none_or(|h| h == *id))
        .map(str::to_owned)
        .collect();
    if is_empty_builtin || platforms.is_empty() {
        return Some(Ok((root, Vec::new())));
    }
    let plugin_ids = match plugin_model_rs::profile::collect_profile_plugin_ids(&mctx, &plugin) {
        Ok(ids) => ids,
        // Only the missing dependency is the original's own message.
        Err(e) if e.starts_with("Missing local plugin dependency ") => return Some(Err(e)),
        Err(_) => return None,
    };
    let merged = plugin_model_rs::apply_merge::merge_plugins_for_apply(&mctx, &plugin_ids).ok()?;
    let material = merged
        .resources
        .iter()
        .filter(|r| r.resource.resource_type != "plugin")
        .map(serde_json::to_value)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let options = serializers_rs::applier::GenerateFilesOptions {
        target: Some(serializers_rs::base::SerializerTarget::Project),
        claude_config: merged.claude.as_ref(),
        ..Default::default()
    };
    // A failure is a warning the original echoes; only holds and its own messages are known, so
    // every failure holds.
    let generated =
        serializers_rs::applier::generate_files(&mctx, &material, &platforms, &root, &options)
            .ok()?;
    // `uniqueExpectedFiles`: the first file for each path.
    let mut files: Vec<ExpectedFile> = Vec::new();
    for file in generated.iter().flat_map(|result| &result.files) {
        let text = |key: &str| file.get(key).and_then(serde_json::Value::as_str);
        let (path, content) = (text("path")?, text("content")?);
        if !files.iter().any(|(p, _)| p == path) {
            files.push((path.to_owned(), content.to_owned()));
        }
    }
    Some(Ok((root, files)))
}

/// `collectExpectedManagedFiles` where it has no expected files, for `apply-preview`: `Ok(root)`
/// for a project where no harness is detected (or `harness` filters them all out), or for
/// `empty`; `Err(warning)` as [`project_expected_files`] gives it. A detected harness holds.
pub(crate) fn project_root_without_expected_files(
    parsed: &Parsed,
    ctx: &Ctx,
) -> Option<Result<String, String>> {
    let (root, _) = match project_expected_files(parsed, ctx)? {
        Ok(found) => found,
        // Only a detected harness reaches the dependency check, and that holds here.
        Err(warning) if warning.starts_with("Missing local plugin dependency ") => return None,
        Err(warning) => return Some(Err(warning)),
    };
    let detected = harness_rs::scanner::detect_platforms(&root)
        .into_iter()
        .any(|id| parsed.harness.as_deref().is_none_or(|h| h == id));
    if parsed.profile != CLEARED_GLOBAL_PROFILE_NAME && detected {
        return None;
    }
    Some(Ok(root))
}

/// `resolveLiveAbsolute`.
fn resolve_live_absolute(path: &str, root_path: &str) -> String {
    let normalized = normalize_managed_path(path, Some(root_path));
    if normalized.starts_with('/') {
        return normalized;
    }
    serializers_rs::js::join(&[root_path, &normalized])
}

/// `readLiveFile`: `None` when missing or unreadable (a folder), invalid UTF-8 replaced.
fn read_live_file(path: &str) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_diff_segments() {
        assert_eq!(
            file_diff_segment("/v1/profiles/work/file-diff"),
            Some("work")
        );
        assert_eq!(file_diff_segment("/v1/profiles//file-diff"), None);
        assert_eq!(file_diff_segment("/v1/profiles/a/b/file-diff"), None);
        assert_eq!(file_diff_segment("/v1/profiles/work"), None);
    }

    #[test]
    fn live_paths_resolve_against_the_root() {
        assert!(paths_refer_to_same_managed_file(
            "/r/.claude/a.md",
            "./.claude/a.md",
            "/r"
        ));
        assert!(paths_refer_to_same_managed_file(
            ".claude/a.md",
            "a.md",
            "/r"
        ));
        assert!(!paths_refer_to_same_managed_file(
            ".claude/a.md",
            "b/a.md",
            "/r"
        ));
        assert_eq!(resolve_live_absolute("a/../b.md", "/r"), "/r/b.md");
        assert_eq!(resolve_live_absolute("/abs/x", "/r"), "/abs/x");
    }
}
