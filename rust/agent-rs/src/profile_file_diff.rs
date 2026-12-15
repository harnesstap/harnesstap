//! `POST /v1/profiles/:name/file-diff` (`handleProfileFileDiff` in
//! `src/agent/profile-file-diff-handlers.ts`, `getManagedFileDiff` in
//! `src/services/profile-file-diff.ts`): the expected and current text of one managed file.
//!
//! Answered: every body check, a profile that is missing or not tagged `profile`, a project where
//! no harness is detected (or `harness` filters them all out), which has no expected files (the
//! `agent` live-file echo or `Path is not a managed file`), and a project where a harness is
//! detected: the files `generateFiles` would write for the profile stack
//! (`mergePluginsForApply`), matched by path, or by a `resource`'s identity
//! (`resourceKeyFromManagedPath`), or a stacked dependency that is missing.
//!
//! Held (`None`, the original answers): the home scope for a profile and for `empty`
//! (`applyProfilePlugin` and `clearGlobalProfileApply` dry runs), a `resource` of a type the
//! original scopes the file to (`mcp_server`, `permission`, `hook`, `env_var`) or whose name holds
//! U+FFFD when a harness is detected, what `generateFiles` holds or throws, a relative project
//! path, a project folder with a git `origin` or a stored snapshot, a name `decodeURIComponent`
//! rejects, a path or project path holding U+FFFD, and a library that cannot be read.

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
    let resource = parsed.resource.as_ref();
    if let Some((kind, name)) = resource
        && !expected.is_empty()
        // `applyResourceScope` (`scopeMcpConfigToServer`, `scopeHostConfigToResource`) is not
        // ported; a lone surrogate the original keeps would compare unlike U+FFFD.
        && (SCOPED_DIFF_TYPES.contains(&kind.as_str()) || name.contains('\u{FFFD}'))
    {
        return None;
    }
    let one_to_one =
        resource.is_some_and(|(kind, _)| ONE_TO_ONE_DIFF_TYPES.contains(&kind.as_str()));
    let live_absolute = resolve_live_absolute(&parsed.path, &root);
    if let Some((path, content)) = find_expected_managed_file(&expected, &parsed, &root) {
        // `resolveCurrentAbsolute`.
        let relative = normalize_managed_path(path, Some(&root));
        let absolute = if !one_to_one && std::path::Path::new(&live_absolute).exists() {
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

/// `ONE_TO_ONE_DIFF_TYPES`.
const ONE_TO_ONE_DIFF_TYPES: [&str; 5] = ["skill", "agent", "command", "rule", "instruction"];
/// `mcp_server` and `HOST_CONFIG_DIFF_TYPES`: the types `applyResourceScope` scopes.
const SCOPED_DIFF_TYPES: [&str; 4] = ["mcp_server", "permission", "hook", "env_var"];

/// `findExpectedManagedFile` for the types it does not scope.
fn find_expected_managed_file<'a>(
    expected: &'a [ExpectedFile],
    parsed: &Parsed,
    root: &str,
) -> Option<&'a ExpectedFile> {
    let by_path = expected
        .iter()
        .find(|(path, _)| paths_refer_to_same_managed_file(path, &parsed.path, root));
    let Some((kind, name)) = &parsed.resource else {
        return by_path;
    };
    let matches = |path: &str| {
        resource_key_from_managed_path(path, root)
            .is_some_and(|(k, n)| k == kind.as_str() && n.to_lowercase() == name.to_lowercase())
    };
    if ONE_TO_ONE_DIFF_TYPES.contains(&kind.as_str())
        && let Some(file) = by_path
        && matches(&file.0)
    {
        return Some(file);
    }
    expected.iter().find(|(path, _)| matches(path)).or(by_path)
}

#[derive(Clone, Copy)]
enum ManagedDirKind {
    Skills,
    Agents,
    Commands,
    Rules,
}

/// `MANAGED_DIR_PREFIXES`: the registry's folder paths, longest first.
fn managed_dir_prefixes() -> &'static [(String, ManagedDirKind)] {
    static PREFIXES: std::sync::OnceLock<Vec<(String, ManagedDirKind)>> =
        std::sync::OnceLock::new();
    PREFIXES.get_or_init(|| {
        let mut seen = std::collections::HashSet::new();
        let mut entries = Vec::new();
        let mut add = |raw: Option<&str>, kind: ManagedDirKind| {
            // `toManagedDirPrefix`.
            let Some(raw) = raw.filter(|r| !r.is_empty()) else {
                return;
            };
            let prefix = raw.strip_prefix("~/").unwrap_or(raw);
            if prefix.ends_with('/') && seen.insert((kind as u8, prefix.to_lowercase())) {
                entries.push((prefix.to_owned(), kind));
            }
        };
        for platform in platforms_rs::get_all_platforms() {
            for paths in [&platform.project_paths, &platform.global_paths] {
                add(paths.skills, ManagedDirKind::Skills);
                add(paths.agents, ManagedDirKind::Agents);
                add(paths.commands, ManagedDirKind::Commands);
                add(paths.rules, ManagedDirKind::Rules);
                let alternates = paths.path_alternates.as_ref();
                for (list, kind) in [
                    (alternates.and_then(|a| a.skills), ManagedDirKind::Skills),
                    (
                        alternates.and_then(|a| a.commands),
                        ManagedDirKind::Commands,
                    ),
                    (alternates.and_then(|a| a.rules), ManagedDirKind::Rules),
                ] {
                    for raw in list.unwrap_or_default() {
                        add(Some(raw), kind);
                    }
                }
            }
        }
        // A stable sort, by UTF-16 length as `prefix.length`.
        entries.sort_by_key(|(prefix, _)| std::cmp::Reverse(prefix.encode_utf16().count()));
        entries
    })
}

/// `remainderAfterManagedDir`: offsets found in the lowered text cut the original text, both in
/// UTF-16 units as the original's `slice` does.
fn remainder_after_managed_dir(normalized: &str, prefix: &str) -> Option<String> {
    let units: Vec<u16> = normalized.encode_utf16().collect();
    let lower: Vec<u16> = normalized.to_lowercase().encode_utf16().collect();
    let prefix_lower: Vec<u16> = prefix.to_lowercase().encode_utf16().collect();
    let start = if lower.starts_with(&prefix_lower) {
        prefix.encode_utf16().count()
    } else {
        let embedded: Vec<u16> = std::iter::once(u16::from(b'/'))
            .chain(prefix_lower.iter().copied())
            .collect();
        let index = lower.windows(embedded.len()).position(|w| w == embedded)?;
        index + embedded.len()
    };
    Some(String::from_utf16_lossy(
        units.get(start..).unwrap_or_default(),
    ))
}

/// `resourceKeyFromDirRemainder`: `^([^/]+)<suffix>$`, the suffix without case (ASCII only, as
/// a JS `i` regex without `u`).
fn resource_key_from_dir_remainder(
    kind: ManagedDirKind,
    remainder: &str,
) -> Option<(&'static str, String)> {
    let (resource_type, suffixes): (&str, &[&str]) = match kind {
        ManagedDirKind::Skills => ("skill", &["/SKILL.md"]),
        ManagedDirKind::Agents => ("agent", &[".md", ".toml"]),
        ManagedDirKind::Commands => ("command", &[".md"]),
        ManagedDirKind::Rules => ("rule", &[".md", ".mdc"]),
    };
    suffixes.iter().find_map(|suffix| {
        let cut = remainder.len().checked_sub(suffix.len())?;
        let (name, tail) = (remainder.get(..cut)?, remainder.get(cut..)?);
        (tail.eq_ignore_ascii_case(suffix) && !name.is_empty() && !name.contains('/'))
            .then(|| (resource_type, name.to_owned()))
    })
}

/// `resourceKeyFromManagedPath`: the material resource a managed path maps to one to one.
pub(crate) fn resource_key_from_managed_path(
    path: &str,
    root: &str,
) -> Option<(&'static str, String)> {
    let normalized = normalize_managed_path(path, Some(root));
    managed_dir_prefixes().iter().find_map(|(prefix, kind)| {
        let remainder =
            remainder_after_managed_dir(&normalized, prefix).filter(|r| !r.is_empty())?;
        resource_key_from_dir_remainder(*kind, &remainder)
    })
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

    /// Expected values are the original's `resourceKeyFromManagedPath` on the same inputs.
    #[test]
    fn managed_paths_map_to_resource_keys() {
        let cases = [
            (".claude/skills/Review/skill.MD", Some(("skill", "Review"))),
            ("/x/sub/.CLAUDE/agents/a.toml", Some(("agent", "a"))),
            (".cursor/rules/k.mdc", Some(("rule", "k"))),
            (".claude/skills/a/b/SKILL.md", None),
            ("README.md", None),
            ("/r/.clinerules/x.md", Some(("rule", "x"))),
            ("~/.codex/prompts/p.md", Some(("command", "p"))),
            ("deep/commands/c.md", Some(("command", "c"))),
            (".kiro/steering/s.md", Some(("rule", "s"))),
            (".github/instructions/i.md", Some(("rule", "i"))),
            // Lowering İ adds a unit, so the cut lands before the folder.
            ("a/\u{130}\u{130}/.claude/agents/z.md", None),
            (".claude/agents/.md", None),
            (".claude/skills/x/SKILL.md/extra", None),
            (".opencode/agent/o.md", None),
            (".gemini/config/workflows/w.md", Some(("command", "w"))),
            ("\u{212A}/.claude/rules/r.md", Some(("rule", "r"))),
            (".claude/agents/\u{C9}.md", Some(("agent", "\u{C9}"))),
        ];
        for (path, expected) in cases {
            let mapped = resource_key_from_managed_path(path, "/r");
            assert_eq!(
                mapped.as_ref().map(|(k, n)| (*k, n.as_str())),
                expected,
                "{path}"
            );
        }
    }

    /// A resource the original scopes, or whose name holds U+FFFD, holds once a harness is
    /// detected; other types are answered. Nothing on disk changes.
    #[test]
    fn scoped_resources_hold_when_a_harness_is_detected() {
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
        for kind in SCOPED_DIFF_TYPES {
            assert!(
                crate::handle(&request(kind, "helper"), &ctx).is_none(),
                "{kind}"
            );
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
