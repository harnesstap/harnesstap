//! `POST /v1/profiles/:name/file-diff` (`handleProfileFileDiff` in
//! `src/agent/profile-file-diff-handlers.ts`, `getManagedFileDiff` in
//! `src/services/profile-file-diff.ts`): the expected and current text of one managed file.
//!
//! Answered: every body check, a profile that is missing or not tagged `profile`, a project where
//! no harness is detected (or `harness` filters them all out), which has no expected files (the
//! `agent` live-file echo or `Path is not a managed file`), and a project where a harness is
//! detected: the files `generateFiles` would write for the profile stack
//! (`mergePluginsForApply`), matched by path, or by a `resource`'s identity
//! (`resourceKeyFromManagedPath`), or a stacked dependency that is missing. An `mcp_server`,
//! `permission`, `hook` or `env_var` resource picks the shared config file and cuts it down to
//! that resource (`applyResourceScope`); the original scopes JSON only, other text is unchanged.
//!
//! The home scope takes the files the dry run of `applyProfilePlugin` would write; `empty` has none.
//!
//! Held (`None`): what that dry run holds, a `resource` whose name holds
//! U+FFFD when a harness is detected, a scoped config nested past `js_json_rs::MAX_DEPTH`, with a
//! non-finite number in what is kept, or whose kept text holds U+FFFD, a hook name other than
//! ASCII or a hooks file `serde_json` refuses, what `generateFiles` holds or throws, a relative project
//! path, a name `decodeURIComponent`
//! rejects, a path or project path holding U+FFFD, and a library that cannot be read.

use apm_rs::hook_serialization::parse_hooks_json_content;
use emit_rs::js::trim;
use fs_layer_rs::merged_host_config::is_mergeable_host_config_path;
use harness_rs::project_identity::{Identity, find_project_for_root, resolve_project_identity};
use js_json_rs::JsonValue;
use serde_json::Value;
use serde_json::json;
use serializers_rs::managed_paths::resource_key_from_managed_path;
use serializers_rs::materialize::ConflictPolicy;
use serializers_rs::profile_apply::{ProfileApplyError, ProfileApplyOptions, dry_run_profile};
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
    // `process.cwd()`, for `installedPackageForResource` on the MCP servers the profile links.
    // Without a readable UTF-8 cwd those servers hold, as before; the rest still answers.
    let cwd = crate::library_resource_files::process_cwd();
    let (root, expected) = match expected_files(&parsed, ctx, cwd.as_deref())? {
        Ok(found) => found,
        Err(message) => return failed("file_diff_failed", message),
    };
    let resource = parsed.resource.as_ref();
    if let Some((_, name)) = resource
        && !expected.is_empty()
        // A lone surrogate the original keeps would compare unlike U+FFFD.
        && name.contains('\u{FFFD}')
    {
        return None;
    }
    let one_to_one =
        resource.is_some_and(|(kind, _)| ONE_TO_ONE_DIFF_TYPES.contains(&kind.as_str()));
    let live_absolute = resolve_live_absolute(&parsed.path, &root);
    if let Some(ExpectedFile { path, content, .. }) =
        find_expected_managed_file(&expected, &parsed, &root)
    {
        // `resolveCurrentAbsolute`.
        let relative = normalize_managed_path(path, Some(&root));
        // The requested file is read when it is that file, or a config file of the same sort.
        let requested = paths_refer_to_same_managed_file(path, &parsed.path, &root)
            || is_mcp_config_path(&parsed.path, &root)
            || is_mergeable_host_config_path(&normalize_managed_path(&parsed.path, Some(&root)));
        let live = !one_to_one && requested && std::path::Path::new(&live_absolute).exists();
        let absolute = if live {
            live_absolute
        } else {
            serializers_rs::js::join(&[&root, &relative])
        };
        if crate::scope_path::leaves(&root, &absolute) {
            return failed("file_diff_failed", crate::scope_path::outside(&parsed.path));
        }
        let current = read_live_file(&absolute);
        let (content, current) = match resource {
            Some((kind, name)) => {
                apply_resource_scope(&relative, &root, kind, name, content, current)?
            }
            None => (content.clone(), current),
        };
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
        && resource_key_from_managed_path(&parsed.path, &root).is_some_and(|(k, _)| k == "agent")
        && !crate::scope_path::leaves(&root, &live_absolute)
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

/// `ONE_TO_ONE_DIFF_TYPES`.
const ONE_TO_ONE_DIFF_TYPES: [&str; 5] = ["skill", "agent", "command", "rule", "instruction"];
/// `HOST_CONFIG_DIFF_TYPES`.
const HOST_CONFIG_DIFF_TYPES: [&str; 3] = ["permission", "hook", "env_var"];

/// `isMcpConfigManagedPath(path, rootPath)`.
fn is_mcp_config_path(path: &str, root: &str) -> bool {
    serializers_rs::materialize::is_mcp_config_managed_path(&normalize_managed_path(
        path,
        Some(root),
    ))
}

/// `findExpectedManagedFile`.
fn find_expected_managed_file<'a>(
    expected: &'a [ExpectedFile],
    parsed: &Parsed,
    root: &str,
) -> Option<&'a ExpectedFile> {
    let by_path = expected
        .iter()
        .find(|file| paths_refer_to_same_managed_file(&file.path, &parsed.path, root));
    let Some((kind, name)) = &parsed.resource else {
        return by_path;
    };
    // The aggregate configs: the requested file if it is one, else the first expected one.
    let aggregate = |is_config: &dyn Fn(&str) -> bool| {
        by_path
            .filter(|file| is_config(&file.path))
            .or_else(|| expected.iter().find(|file| is_config(&file.path)))
            .or(by_path)
    };
    if kind == "mcp_server" {
        return aggregate(&|path| is_mcp_config_path(path, root));
    }
    if HOST_CONFIG_DIFF_TYPES.contains(&kind.as_str()) {
        return aggregate(&is_mergeable_host_config_path);
    }
    let matches = |path: &str| {
        resource_key_from_managed_path(path, root)
            .is_some_and(|(k, n)| k == kind.as_str() && n.to_lowercase() == name.to_lowercase())
    };
    if ONE_TO_ONE_DIFF_TYPES.contains(&kind.as_str())
        && let Some(file) = by_path
        && matches(&file.path)
    {
        return Some(file);
    }
    expected.iter().find(|file| matches(&file.path)).or(by_path)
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
pub(crate) struct ExpectedFile {
    pub(crate) path: String,
    pub(crate) content: String,
    /// The content is base64: the file is not text.
    pub(crate) base64: bool,
}

impl ExpectedFile {
    pub(crate) fn bytes(&self) -> Vec<u8> {
        if self.base64 {
            return fs_layer_rs::js_bytes::from_base64(&self.content);
        }
        self.content.clone().into_bytes()
    }
}

/// The expected files of the request's scope (`collectExpectedManagedFiles`): see
/// [`project_expected_files`] and [`home_expected_files`]. Nothing here writes.
pub(crate) fn expected_files(
    parsed: &Parsed,
    ctx: &Ctx,
    cwd: Option<&str>,
) -> Option<Result<(String, Vec<ExpectedFile>), String>> {
    if parsed.project {
        return project_expected_files(parsed, ctx, cwd);
    }
    home_expected_files(parsed, ctx, cwd)
}

/// `collectHomeExpectedManagedFiles`: the files the dry run of the profile would write under
/// the home folder.
fn home_expected_files(
    parsed: &Parsed,
    ctx: &Ctx,
    cwd: Option<&str>,
) -> Option<Result<(String, Vec<ExpectedFile>), String>> {
    if parsed.path.contains('\u{FFFD}') {
        return None;
    }
    let root = crate::health::resolve_home_root_in(ctx.env);
    let profile = parsed.profile.as_str();
    // Clearing the global profile only removes files.
    if profile == CLEARED_GLOBAL_PROFILE_NAME {
        return Some(Ok((root, Vec::new())));
    }
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let Some(plugin) = plugin_model_rs::resolve_plugin_selector(&mctx, profile).ok()? else {
        return Some(Err(missing(profile)));
    };
    if !is_profile(&plugin) {
        return Some(Err(not_a_profile(&plugin)));
    }
    let options = ProfileApplyOptions {
        harness: parsed.harness.as_deref(),
        conflict_policy: ConflictPolicy::Replace,
        pull: Some(false),
        any_plugin: false,
        force_unicode: false,
        force_remove: false,
        pin_skill_emits: Some(false),
        merge_live_skill_markdown: Some(false),
        plan_plugin_folders: false,
        cwd: cwd?,
    };
    match dry_run_profile(&mctx, profile, &options, &mut Vec::new()) {
        Ok(run) => Some(Ok((root, unique_files(run.expected_files.iter())?))),
        Err(ProfileApplyError::Thrown { message, .. }) => Some(Err(message)),
        Err(ProfileApplyError::Held(_)) => None,
    }
}

fn missing(profile: &str) -> String {
    format!("missing plugin \"{profile}\"")
}

fn is_profile(plugin: &plugin_model_rs::Plugin) -> bool {
    plugin.tags.iter().any(|t| t == PROFILE_PLUGIN_TAG)
}

fn not_a_profile(plugin: &plugin_model_rs::Plugin) -> String {
    format!("plugin \"{}\" is not tagged as a profile", plugin.name)
}

/// `uniqueExpectedFiles`: the first file for each path.
fn unique_files<'a>(generated: impl Iterator<Item = &'a Value>) -> Option<Vec<ExpectedFile>> {
    let mut files: Vec<ExpectedFile> = Vec::new();
    for file in generated {
        let text = |key: &str| file.get(key).and_then(Value::as_str);
        let (path, content) = (text("path")?, text("content")?);
        if !files.iter().any(|f| f.path == path) {
            files.push(ExpectedFile {
                path: path.to_owned(),
                content: content.to_owned(),
                base64: text("encoding") == Some("base64"),
            });
        }
    }
    Some(files)
}

/// The expected files of a project (`collectExpectedManagedFiles`, project scope): `Ok((root,
/// files))`, none where no harness is detected (or `harness` filters them all out) or for
/// `empty`; `Err(message)` for a profile that is missing or not tagged `profile`, or a stacked
/// dependency that is missing. `None` holds every other branch; nothing here writes. `cwd` is
/// `process.cwd()` for the MCP server lookup in `generateFiles`; without it those servers hold.
pub(crate) fn project_expected_files(
    parsed: &Parsed,
    ctx: &Ctx,
    cwd: Option<&str>,
) -> Option<Result<(String, Vec<ExpectedFile>), String>> {
    // A lone surrogate the original would echo back.
    let echoed = [Some(parsed.path.as_str()), parsed.project_path.as_deref()];
    if echoed.into_iter().flatten().any(|s| s.contains('\u{FFFD}')) {
        return None;
    }
    let profile = parsed.profile.as_str();
    let is_empty_builtin = profile == CLEARED_GLOBAL_PROFILE_NAME;
    let root = match &parsed.project_path {
        Some(path) if path.starts_with('/') => db_rs::paths::posix_resolve("/", path),
        _ => return None,
    };
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let Some(plugin) = plugin_model_rs::resolve_plugin_selector(&mctx, profile).ok()? else {
        return Some(Err(missing(profile)));
    };
    if !is_profile(&plugin) && !is_empty_builtin {
        return Some(Err(not_a_profile(&plugin)));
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
        cwd,
        ..Default::default()
    };
    // A failure is a warning the original echoes; only holds and its own messages are known, so
    // every failure holds.
    let generated =
        serializers_rs::applier::generate_files(&mctx, &material, &platforms, &root, &options)
            .ok()?;
    let files = unique_files(generated.iter().flat_map(|result| &result.files))?;
    Some(Ok((root, files)))
}

/// `collectExpectedManagedFiles` where it has no expected files, for `apply-preview`: `Ok(root)`
/// for a project where no harness is detected (or `harness` filters them all out), or for
/// `empty`; `Err(warning)` as [`project_expected_files`] gives it. A detected harness holds.
pub(crate) fn project_root_without_expected_files(
    parsed: &Parsed,
    ctx: &Ctx,
) -> Option<Result<String, String>> {
    let (root, _) = match project_expected_files(parsed, ctx, None)? {
        Ok(found) => found,
        // Only a detected harness reaches the dependency check, and that holds here.
        Err(warning) if warning.starts_with("Missing local plugin dependency ") => return None,
        Err(warning) => return Some(Err(warning)),
    };
    if has_stored_snapshot(&root, ctx)? {
        return None;
    }
    let detected = harness_rs::scanner::detect_platforms(&root)
        .into_iter()
        .any(|id| parsed.harness.as_deref().is_none_or(|h| h == id));
    if parsed.profile != CLEARED_GLOBAL_PROFILE_NAME && detected {
        return None;
    }
    Some(Ok(root))
}

/// Whether `snapshotPreviousPaths` has a snapshot to read for the project at `root`. A project
/// folder with a git `origin` holds.
fn has_stored_snapshot(root: &str, ctx: &Ctx) -> Option<bool> {
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let identity = resolve_project_identity("/", root);
    if matches!(identity, Identity::Origin { .. }) {
        return None;
    }
    let project = match find_project_for_root(&mctx, &identity)?.ok()? {
        Some(project) => Some(project),
        None => models_rs::project::get_project_by_local_path(&mctx, "/", root).ok()?,
    };
    let Some(project) = project else {
        return Some(false);
    };
    let snapshot = models_rs::snapshot::get_latest_snapshot(&mctx, &project.id).ok()?;
    Some(snapshot.is_some())
}

/// `applyResourceScope`: the expected and current text cut down to the resource when the file
/// is a shared MCP or host config. `None` holds.
fn apply_resource_scope(
    relative: &str,
    root: &str,
    kind: &str,
    name: &str,
    expected: &str,
    current: Option<String>,
) -> Option<(String, Option<String>)> {
    let mcp = kind == "mcp_server" && is_mcp_config_path(relative, root);
    let host = HOST_CONFIG_DIFF_TYPES.contains(&kind) && is_mergeable_host_config_path(relative);
    if !mcp && !host {
        return Some((expected.to_owned(), current));
    }
    let scope = |content: &str| match kind {
        _ if mcp => scope_mcp_config_to_server(content, name),
        "permission" => scope_to_permission(content, name),
        "hook" => scope_to_hook(content, name),
        _ => scope_to_env_var(content, name),
    };
    let current = match current {
        Some(current) => Some(scope(&current)?),
        None => None,
    };
    Some((scope(expected)?, current))
}

/// `JSON.parse(content)`: `Some(None)` when it throws or gives anything but an object, `None`
/// (hold) past the nesting [`js_json_rs::parse_bounded`] reads.
fn parse_json_object(content: &str) -> Option<Option<JsonValue>> {
    Some(match js_json_rs::parse_bounded(content)? {
        Ok(object @ JsonValue::Object(_)) => Some(object),
        _ => None,
    })
}

/// `JSON.stringify(value, null, 2) + "\n"`; holds on U+FFFD, which may stand for a lone
/// surrogate the original escapes.
fn fragment(value: &Value) -> Option<String> {
    let text = emit_rs::json::to_file_string(value);
    (!text.contains('\u{FFFD}')).then_some(text)
}

/// `scopeMcpConfigToServer` (`mcp-resource-detail.ts`): JSON only, other text unchanged.
fn scope_mcp_config_to_server(content: &str, name: &str) -> Option<String> {
    let Some(document) = parse_json_object(content)? else {
        return Some(content.to_owned());
    };
    // `mcpServersWrapperKey`.
    let wrapper = ["mcpServers", "mcp_servers", "mcp"]
        .into_iter()
        .find_map(|key| {
            let servers = document.get(key)?;
            matches!(servers, JsonValue::Object(_)).then_some((key, servers))
        });
    let Some((wrapper, servers)) = wrapper else {
        return Some(content.to_owned());
    };
    // A non-finite number (`null` in the original) holds.
    let scoped = match servers.get(name) {
        Some(entry) => json!({ name: entry.to_value()? }),
        None => json!({}),
    };
    fragment(&json!({ wrapper: scoped }))
}

/// `scopeToPermission` (`host-config-resource-detail.ts`).
fn scope_to_permission(content: &str, name: &str) -> Option<String> {
    // `parsePermissionResourceName`, before any parse.
    let parsed = ["allow", "deny", "ask"].into_iter().find_map(|action| {
        let pattern = name.strip_prefix(action)?.strip_prefix('-')?;
        (!pattern.is_empty()).then_some((action, pattern))
    });
    let Some((action, pattern)) = parsed else {
        return Some(content.to_owned());
    };
    let Some(document) = parse_json_object(content)? else {
        return Some(content.to_owned());
    };
    let present = matches!(
        document.get("permissions").and_then(|p| p.get(action)),
        Some(JsonValue::Array(items))
            if items.iter().any(|i| matches!(i, JsonValue::String(s) if s == pattern))
    );
    if present {
        return fragment(&json!({"permissions": { action: [pattern] }}));
    }
    fragment(&json!({"permissions": {}}))
}

/// `scopeToHook` (`host-config-resource-detail.ts`), on `hookResourcesFromContent`.
fn scope_to_hook(content: &str, name: &str) -> Option<String> {
    if parse_json_object(content)?.is_none() {
        return Some(content.to_owned());
    }
    // `toLowerCase` of other text may differ from Rust's; an ASCII needle cannot match a name
    // the two lower apart, as those lower to text other than ASCII.
    if !name.is_ascii() {
        return None;
    }
    // `parseHooksJsonContent` reads with `serde_json`, which refuses some of what `JSON.parse`
    // reads (a lone surrogate escape, a number past `f64`, deep nesting).
    let document = serde_json::from_str::<Value>(content).ok()?;
    let mut hooks = parse_hooks_json_content(content, "");
    if hooks.is_empty() {
        let wrapped = emit_rs::json::stringify(&json!({"hooks": document}), "");
        // The wrap adds a level: hold where `serde_json` now refuses the nesting, instead of
        // reading it as no hooks.
        serde_json::from_str::<Value>(&wrapped).ok()?;
        hooks = parse_hooks_json_content(&wrapped, "");
    }
    let needle = name.to_ascii_lowercase();
    let Some(hook) = hooks.iter().find(|h| h.name.to_lowercase() == needle) else {
        return fragment(&json!({"hooks": {}}));
    };
    let Some(frontmatter_rs::JsValue::String(event)) = hook.metadata.get("event") else {
        return None;
    };
    let entry = hook.metadata.get("hook_entry")?.to_json();
    fragment(&json!({"hooks": { event.as_str(): [entry] }}))
}

/// `scopeToEnvVar` (`host-config-resource-detail.ts`).
fn scope_to_env_var(content: &str, name: &str) -> Option<String> {
    let Some(document) = parse_json_object(content)? else {
        return Some(content.to_owned());
    };
    match document.get("env").and_then(|env| env.get(name)) {
        Some(value) => fragment(&json!({"env": { name: value.to_value()? }})),
        None => fragment(&json!({"env": {}})),
    }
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

    /// A resource whose name holds U+FFFD holds once a harness is detected; the scoped types are
    /// answered, here with no shared config to scope. Nothing on disk changes.
    #[test]
    fn resources_answer_when_a_harness_is_detected() {
        let root = std::env::temp_dir().join(format!("agent-rs-file-diff-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        crate::boot::boot(&env).unwrap();
        let db = rusqlite::Connection::open(home.join(".harnesstap/harnesstap.db")).unwrap();
        db.execute_batch(
            "INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, \
             tags, dirty, created_at, updated_at) VALUES ('01JDT000000000000000000001', 'work', \
             '1.0.0', '', '', 'authored', '', '[\"profile\"]', 0, '', ''); \
             INSERT INTO resources (id, type, name, metadata, content, created_at, updated_at) \
             VALUES ('a', 'agent', 'helper', '{}', 'Help.', '', ''); \
             INSERT INTO plugin_resources (plugin_id, resource_id, \"order\") \
             VALUES ('01JDT000000000000000000001', 'a', 0);",
        )
        .unwrap();
        drop(db);
        let project = root.join("claude");
        std::fs::create_dir_all(project.join(".claude")).unwrap();
        std::fs::write(project.join("CLAUDE.md"), "mine\n").unwrap();
        let ctx = Ctx {
            token: "t",
            port: 0,
            version: "0",
            first_run: false,
            state: &Default::default(),
            env: &env,
        };
        let request = |kind: &str, name: &str| Request {
            method: "POST".into(),
            target: "/v1/profiles/work/file-diff".into(),
            headers: vec![("Authorization".into(), "Bearer t".into())],
            body: serde_json::to_vec(&json!({
                "scope": "project",
                "projectPath": project.to_string_lossy(),
                "path": ".claude/agents/helper.md",
                "resource": {"type": kind, "name": name},
            }))
            .unwrap(),
        };
        for kind in ["mcp_server", "permission", "hook", "env_var"] {
            let answered = crate::handle(&request(kind, "helper"), &ctx).unwrap();
            assert_eq!(answered.status, 200, "{kind}");
        }
        assert!(crate::handle(&request("agent", "h\u{FFFD}"), &ctx).is_none());
        let answered = crate::handle(&request("agent", "HELPER"), &ctx).unwrap();
        assert_eq!(answered.status, 200);
        let listing = |dir: &std::path::Path| {
            std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect::<Vec<_>>()
        };
        let mut top = listing(&project);
        top.sort();
        assert_eq!(top, [".claude", "CLAUDE.md"]);
        assert!(listing(&project.join(".claude")).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// What the original's scoping reads differently, or prints differently, holds (`None`);
    /// text that is not a JSON object comes back unchanged.
    #[test]
    fn scoping_holds_what_it_cannot_match() {
        // Top-level hook events nested 127 deep: the `{hooks: doc}` wrap reaches 128.
        let wrapped_deep = format!(
            "{{\"E\":[{{\"command\":\"a\",\"d\":{}{}}}]}}",
            "[".repeat(124),
            "]".repeat(124)
        );
        assert_eq!(scope_to_hook(&wrapped_deep, "E-1"), None);
        let deep = format!(
            "{{\"mcpServers\":{{\"srv\":{}{}}}}}",
            "[".repeat(130),
            "]".repeat(130)
        );
        assert_eq!(scope_mcp_config_to_server(&deep, "srv"), None);
        // `JSON.stringify` prints `Infinity` as `null`.
        let infinite = r#"{"mcpServers":{"srv":{"n":1e400},"x":{"n":1e400}}}"#;
        assert_eq!(scope_mcp_config_to_server(infinite, "srv"), None);
        assert_eq!(
            scope_mcp_config_to_server(infinite, "y").as_deref(),
            Some("{\n  \"mcpServers\": {}\n}\n")
        );
        // A lone surrogate the original escapes when it prints it.
        let lone = r#"{"mcpServers":{"srv":{"c":"\ud800"}}}"#;
        assert_eq!(scope_mcp_config_to_server(lone, "srv"), None);
        assert_eq!(scope_to_env_var(r#"{"env":{"A":"\udc00"}}"#, "A"), None);
        assert_eq!(
            scope_to_env_var(r#"{"env":{"A":"\udc00","B":"b"}}"#, "B").as_deref(),
            Some("{\n  \"env\": {\n    \"B\": \"b\"\n  }\n}\n")
        );
        // A needle other than ASCII, and hooks `serde_json` refuses.
        assert_eq!(scope_to_hook(r#"{"hooks":{}}"#, "\u{C9}-1"), None);
        let refused = r#"{"hooks":{"E":[{"command":"\ud800"}]}}"#;
        assert_eq!(scope_to_hook(refused, "E-1"), None);
        assert_eq!(scope_to_hook(&deep, "E-1"), None);
        // Not a JSON object: unchanged, a permission name that does not parse before any read.
        for content in ["not json {", "[1]", "# x\n"] {
            assert_eq!(
                scope_mcp_config_to_server(content, "srv").as_deref(),
                Some(content)
            );
            assert_eq!(scope_to_hook(content, "E-1").as_deref(), Some(content));
            assert_eq!(scope_to_env_var(content, "A").as_deref(), Some(content));
        }
        assert_eq!(
            scope_to_permission(&deep, "Bash").as_deref(),
            Some(deep.as_str())
        );
        assert_eq!(scope_to_permission(&deep, "allow-Bash"), None);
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
