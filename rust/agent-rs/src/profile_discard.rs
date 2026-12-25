//! `POST /v1/profiles/:name/discard-resource` and `POST /v1/profiles/:name/discard-all-resources`
//! (`handleProfileDiscardResource` and `handleProfileDiscardAllResources` in
//! `src/agent/profile-discard-live-handlers.ts`, `discardLiveResourceFromHarness` and
//! `discardAllLiveResourcesFromHarness` in `src/services/profile-untracked-resources.ts`): removes
//! live harness files for resources that are not in the profile stack, then rescans and reconciles
//! the library's local snapshot rows.
//!
//! Every request is answered. The removal takes the profile apply lock, and what it would refuse is
//! found before the first file goes: a failure answers 400 in the route's own shape. A file whose
//! path the scan could not read as text is refused rather than guessed.

use std::collections::HashSet;

use emit_rs::js::trim;
use fs_layer_rs::profile_apply_lock::{LockRefused, ProfileApplyLock};
use fs_layer_rs::safe_removal::{RemovalMode, SafeFileRemovalOptions};
use js_json_rs::JsonValue;
use serde_json::{Map, Value, json};
use serializers_rs::scanner::ScanResult;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::profile_add_resource::{self as add, Thrown};
use crate::{Ctx, Request, Response};
use serializers_rs::profile_owned_paths::normalize_managed_path;
use serializers_rs::scan_persist::reconcile_local_snapshot_scan;

/// `MATERIAL_RESOURCE_TYPES`: every listable type but `plugin`.
const MATERIAL_RESOURCE_TYPES: &[&str] = models_rs::resource::LISTABLE_RESOURCE_TYPES
    .split_at(models_rs::resource::LISTABLE_RESOURCE_TYPES.len() - 1)
    .0;

pub(crate) fn is_material(kind: &str) -> bool {
    MATERIAL_RESOURCE_TYPES.contains(&kind)
}

/// `^/v1/profiles/([^/]+)/discard-resource$`: the still-encoded name.
pub(crate) fn discard_segment(pathname: &str) -> Option<&str> {
    segment(pathname, "/discard-resource")
}

/// `^/v1/profiles/([^/]+)/discard-all-resources$`: the still-encoded name.
pub(crate) fn discard_all_segment(pathname: &str) -> Option<&str> {
    segment(pathname, "/discard-all-resources")
}

fn segment<'a>(pathname: &'a str, suffix: &str) -> Option<&'a str> {
    pathname
        .strip_prefix("/v1/profiles/")?
        .strip_suffix(suffix)
        .filter(|s| !s.is_empty() && !s.contains('/'))
}

pub(crate) fn bad_request(error: &str, message: Option<&str>) -> Response {
    match message {
        Some(message) => Response::json(400, &json!({"error": error, "message": message})),
        None => Response::json(400, &json!({"error": error})),
    }
}

/// `parseAddResourceBody`: `Ok((project, projectPath, harness))`, each trimmed; the discard
/// ignores `harness`, as it scans every detected harness.
type ParsedBody = (bool, Option<String>, Option<String>);

fn parse_add_resource_body(body: &JsonValue) -> Result<ParsedBody, Response> {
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
    let project_path = match body.get("projectPath") {
        None => None,
        Some(JsonValue::String(s)) => Some(s.clone()),
        Some(_) => {
            return Err(bad_request(
                "invalid_project_path",
                Some("projectPath must be a string"),
            ));
        }
    };
    let harness = match body.get("harness") {
        None => None,
        Some(JsonValue::String(s)) => Some(trim(s).to_owned()).filter(|h| !h.is_empty()),
        Some(_) => {
            return Err(bad_request(
                "invalid_harness",
                Some("harness must be a string"),
            ));
        }
    };
    let project_path = project_path
        .map(|p| trim(&p).to_owned())
        .filter(|p| !p.is_empty());
    if project && project_path.is_none() {
        return Err(bad_request(
            "project_path_required",
            Some("projectPath is required for project scope"),
        ));
    }
    Ok((project, project_path, harness))
}

/// A field as `typeof x === "string" ? x.trim() : ""`.
pub(crate) fn trimmed_field(value: &JsonValue, key: &str) -> String {
    match value.get(key) {
        Some(JsonValue::String(s)) => trim(s).to_owned(),
        _ => String::new(),
    }
}

/// `parseDiscardResourceSelectors`: the deduped `type:name` keys, `None` without `resources`.
fn parse_selectors(body: &JsonValue) -> Result<Option<Vec<String>>, Response> {
    let entries = match body.get("resources") {
        None => return Ok(None),
        Some(JsonValue::Array(entries)) => entries,
        Some(_) => {
            return Err(bad_request(
                "invalid_resources",
                Some("resources must be an array"),
            ));
        }
    };
    let mut keys: Vec<String> = Vec::new();
    for entry in entries {
        if !matches!(entry, JsonValue::Object(_)) {
            return Err(bad_request(
                "invalid_resources",
                Some("resources entries must be objects"),
            ));
        }
        let (kind, name) = (
            trimmed_field(entry, "resourceType"),
            trimmed_field(entry, "resourceName"),
        );
        if kind.is_empty() || name.is_empty() {
            return Err(bad_request(
                "invalid_resources",
                Some("each resource needs resourceType and resourceName"),
            ));
        }
        let key = format!("{kind}:{name}");
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    Ok(Some(keys))
}

/// A failure's text as a route answers it, without the marker of what the CLI hands
/// back or the error's class.
pub(crate) fn plain(message: impl std::fmt::Display) -> String {
    let message = message.to_string();
    let text = message
        .strip_prefix(serializers_rs::HELD_PREFIX)
        .unwrap_or(&message);
    text.strip_prefix("Error: ").unwrap_or(text).to_owned()
}

/// The name in the path, after the token: one that does not decode is a 400.
pub(crate) fn decode_name(request: &Request, segment: &str, ctx: &Ctx) -> Result<String, Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Err(denied);
    }
    crate::library_resource_files::decode_uri_component(segment).ok_or_else(|| {
        bad_request(
            "invalid_profile_name",
            Some("The profile name in the path is not valid"),
        )
    })
}

/// Takes the lock of whatever writes to the home; busy is its message.
pub(crate) fn lock_home(ctx: &Ctx) -> Thrown<ProfileApplyLock> {
    ProfileApplyLock::acquire(ctx.env).map_err(|refused| match refused {
        LockRefused::Busy(message) => message,
        LockRefused::Io(e) => format!("Cannot take the profile apply lock: {e}"),
    })
}

/// What the handlers parsed, past the token and the body checks.
pub(crate) struct Input {
    pub(crate) selector: String,
    pub(crate) project: bool,
    pub(crate) project_path: Option<String>,
    pub(crate) harness: Option<String>,
}

/// The token, the name, the JSON body and `parseAddResourceBody`.
pub(crate) fn parse_request(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Result<(Input, JsonValue), Response> {
    let selector = decode_name(request, segment, ctx)?;
    let Some(body) = request_json(request) else {
        return Err(bad_request("invalid_json", None));
    };
    let (project, project_path, harness) = parse_add_resource_body(&body)?;
    let input = Input {
        selector,
        project,
        project_path,
        harness,
    };
    Ok((input, body))
}

pub(crate) fn handle_profile_discard_resource(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Response {
    let (input, body) = match parse_request(request, segment, ctx) {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    let kind = trimmed_field(&body, "resourceType");
    if kind.is_empty() {
        return bad_request("invalid_resource_type", Some("resourceType is required"));
    }
    let name = trimmed_field(&body, "resourceName");
    if name.is_empty() {
        return bad_request("invalid_resource_name", Some("resourceName is required"));
    }
    let key = format!("{kind}:{name}");
    let outcome = if is_material(&kind) {
        discard(&input, ctx, Some(&key), Some(std::slice::from_ref(&key)))
    } else {
        Err(format!("Unsupported resource type: {kind}"))
    };
    // The selection holds one key, so what was discarded is that resource.
    match outcome.map(|done| (done.removed_paths, done.resources.into_iter().next())) {
        Ok((removed_paths, resource)) => Response::json(
            200,
            &json!({"removed_paths": removed_paths, "resource": resource}),
        ),
        Err(message) => bad_request("discard_resource_failed", Some(&message)),
    }
}

pub(crate) fn handle_profile_discard_all_resources(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Response {
    let selected = parse_request(request, segment, ctx)
        .and_then(|(input, body)| Ok((input, parse_selectors(&body)?)));
    let (input, selectors) = match selected {
        Ok((input, selectors)) => (input, selectors.filter(|s| !s.is_empty())),
        Err(response) => return response,
    };
    match discard(&input, ctx, None, selectors.as_deref()) {
        Err(message) => bad_request("discard_all_resources_failed", Some(&message)),
        Ok(done) => Response::json(
            200,
            &json!({
                "removed_paths": done.removed_paths,
                "discarded_count": done.resources.len(),
                "resources": done.resources,
            }),
        ),
    }
}

struct Discarded {
    removed_paths: Vec<String>,
    resources: Vec<Value>,
}

/// The services from `trackedResourceKeys` to the rescan. `in_profile`: the one resource the
/// discard refuses when the profile tracks it; `keys`: the `type:name` selection.
fn discard(
    input: &Input,
    ctx: &Ctx,
    in_profile: Option<&str>,
    keys: Option<&[String]>,
) -> Thrown<Discarded> {
    let _lock = lock_home(ctx)?;
    let db = open_library(ctx.env).map_err(plain)?;
    let mctx = model(&db, ctx.env);
    let plugin = plugin_model_rs::resolve_plugin_selector(&mctx, &input.selector).map_err(plain)?;
    // `trackedResourceKeys` runs for any plugin the selector resolves, tagged or not.
    let tracked: Vec<String> = match &plugin {
        Some(plugin) => add::stack_resources(&mctx, plugin)?
            .into_iter()
            .map(|r| format!("{}:{}", r.resource_type, r.name))
            .collect(),
        None => Vec::new(),
    };
    if let Some(key) = in_profile
        && tracked.iter().any(|k| k == key)
    {
        return Err(format!("Resource is in profile: {key}"));
    }
    let profile = plugin
        .filter(plugin_model_rs::profile::is_profile_plugin)
        .ok_or_else(|| format!("Profile not found: {}", input.selector))?;
    let origin = add::origin_for(input, ctx)?;
    // Every detected harness, whatever `harness` says.
    let scanned = add::scan(input, &mctx, &origin, None)?;
    let stack = add::tracked_map(&mctx, &profile)?;
    // `discardableNotInProfileScanResults`, then the `type:name` selection.
    let results: Vec<ScanResult> = add::not_staged(
        input,
        &mctx,
        &origin,
        scanned.clone(),
        Vec::new(),
        &stack,
        add::Mode::Untracked,
    )?
    .into_iter()
    .filter_map(|result| {
        let resources: Vec<Value> = result
            .resources
            .into_iter()
            .filter(|r| {
                let key = format!("{}:{}", text(r, "type"), text(r, "name"));
                !serializers_rs::materialize::is_cursor_host_managed_skills_path(text(r, "source"))
                    && keys.is_none_or(|keys| keys.contains(&key))
            })
            .collect();
        (!resources.is_empty()).then_some(ScanResult {
            platform_id: result.platform_id,
            resources,
        })
    })
    .collect();
    if let Some(key) = in_profile
        && results.is_empty()
    {
        return Err(format!("Resource not found on disk: {key}"));
    }
    // `discardScanResultsFromHarness`.
    let resources = discarded_contents(&results);
    if resources.is_empty() {
        return Err("No live resources to discard.".to_owned());
    }
    let ht_dir = db_rs::paths::harnesstap_dir_for_home_root(ctx.env, &origin);
    let paths = discard_source_paths(&results, &origin, &ht_dir);
    if paths.is_empty() {
        return Err("No managed files to remove for discard.".to_owned());
    }
    // A name the scan read lossily would point the removal at another file.
    if let Some(path) = paths.iter().find(|p| p.contains('\u{FFFD}')) {
        return Err(format!(
            "The file name is not valid text, so it was left in place: {path}"
        ));
    }
    // The reconcile that follows the removal, tried first and rolled back: a scan or library
    // row it would refuse is refused here, before anything is removed.
    {
        let _rollback = db.conn.unchecked_transaction().map_err(plain)?;
        reconcile_local_snapshot_scan(&mctx, &origin, &scanned, "").map_err(plain)?;
    }
    let options = SafeFileRemovalOptions {
        mode: RemovalMode::Listed,
        ..Default::default()
    };
    let removal = serializers_rs::materialize::remove_global_materialized_files(
        &mctx, &origin, &paths, &options,
    )
    .map_err(plain)?;
    let rescanned = add::scan(input, &mctx, &origin, None)?;
    reconcile_local_snapshot_scan(&mctx, &origin, &rescanned, "").map_err(plain)?;
    // A file that is still there was refused: say so instead of reporting it as removed.
    if removal.removed.is_empty()
        && let Some(skip) = removal.skipped.first()
        && paths
            .iter()
            .any(|p| std::fs::symlink_metadata(format!("{origin}/{p}")).is_ok())
    {
        return Err(skip.message.clone());
    }
    Ok(Discarded {
        removed_paths: paths,
        resources,
    })
}

pub(crate) fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

/// `discardedContentsFromScan`.
fn discarded_contents(results: &[ScanResult]) -> Vec<Value> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for resource in results.iter().flat_map(|r| &r.resources) {
        let (kind, name) = (text(resource, "type"), text(resource, "name"));
        if !seen.insert(format!("{kind}:{name}")) {
            continue;
        }
        let mut entry = Map::new();
        entry.insert("id".into(), json!(""));
        entry.insert("type".into(), json!(kind));
        entry.insert("name".into(), json!(name));
        if let Some(source) = resource.get("source") {
            entry.insert("source".into(), source.clone());
        }
        for key in ["origin_kind", "origin_ref"] {
            if !text(resource, key).is_empty() {
                entry.insert(key.into(), resource[key].clone());
            }
        }
        out.push(Value::Object(entry));
    }
    out
}

/// `collectDiscardSourcePaths`: unique scanned sources relative to the origin, without merged
/// containers, the package cache and Cursor's own skills.
fn discard_source_paths(results: &[ScanResult], origin: &str, ht_dir: &str) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    for resource in results.iter().flat_map(|r| &r.resources) {
        let raw_source = text(resource, "source");
        let source = trim(raw_source);
        if source.is_empty() || source == "manual" {
            continue;
        }
        let normalized = normalize_managed_path(source, Some(origin));
        if normalized.is_empty()
            || paths.contains(&normalized)
            || is_merged_container(text(resource, "type"), raw_source, origin)
            || is_package_cache_path(&normalized, origin, ht_dir)
            || serializers_rs::materialize::is_cursor_host_managed_skills_path(&normalized)
            || serializers_rs::materialize::is_cursor_host_managed_skills_path(source)
        {
            continue;
        }
        paths.push(normalized);
    }
    paths
}

fn strip_home(path: &str) -> &str {
    path.strip_prefix("~/").unwrap_or(path)
}

fn is_file_in(path: &str, file: &str) -> bool {
    let path = strip_home(path);
    path == file || path.ends_with(&format!("/{file}"))
}

/// `isMergedContainerResource`: a resource that lives inside a shared config file.
pub(crate) fn is_merged_container(kind: &str, source: &str, origin: &str) -> bool {
    let path = normalize_managed_path(source, Some(origin));
    if path.is_empty() {
        return false;
    }
    let muse = is_file_in(&path, ".config/muse/settings.json");
    match kind {
        "mcp_server" => {
            let claude_user = !strip_home(&path).contains('#') && is_file_in(&path, ".claude.json");
            is_mcp_config_path(&path)
                || claude_user
                || muse
                || is_file_in(&path, ".minimax/mcp.json")
        }
        "permission" | "env_var" | "hook" => is_file_in(&path, ".claude/settings.json") || muse,
        _ => false,
    }
}

/// `/(^|\/)(\.?mcp\.json|mcp[-_]config\.json)$/i`.
fn is_mcp_config_path(path: &str) -> bool {
    let path = strip_home(path);
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    matches!(
        name.as_str(),
        "mcp.json" | ".mcp.json" | "mcp-config.json" | "mcp_config.json"
    )
}

/// `isHarnessTapPackageCachePath`.
fn is_package_cache_path(normalized: &str, origin: &str, ht_dir: &str) -> bool {
    let posix = normalized.replace('\\', "/");
    if posix.contains("/.harnesstap/cache/")
        || posix.starts_with(".harnesstap/cache/")
        || posix.contains("/cache/packages/")
        || posix.starts_with("cache/packages/")
    {
        return true;
    }
    let slashed = |s: &str| {
        let s = s.replace('\\', "/");
        s.strip_suffix('/').map(str::to_owned).unwrap_or(s)
    };
    let (ht_dir, origin) = (slashed(ht_dir), slashed(origin));
    let b = posix.as_bytes();
    let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    let absolute = if os_rs::is_absolute(&posix) || drive {
        posix
    } else {
        format!("{origin}/{posix}")
    };
    absolute.starts_with(&format!("{ht_dir}/cache/packages/"))
        || absolute == format!("{ht_dir}/cache/packages")
        || absolute.starts_with(&format!("{ht_dir}/cache/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discard_segments() {
        assert_eq!(
            discard_segment("/v1/profiles/work/discard-resource"),
            Some("work")
        );
        assert_eq!(
            discard_all_segment("/v1/profiles/work/discard-all-resources"),
            Some("work")
        );
        assert_eq!(discard_segment("/v1/profiles//discard-resource"), None);
        assert_eq!(discard_segment("/v1/profiles/a/b/discard-resource"), None);
        assert_eq!(
            discard_segment("/v1/profiles/work/discard-all-resources"),
            None
        );
    }

    #[test]
    fn merged_containers_match_the_original() {
        for (kind, source, want) in [
            ("mcp_server", "/h/.claude.json", true),
            ("mcp_server", "/h/.claude.json#projects", false),
            ("mcp_server", "/h/.cursor/mcp.json", true),
            ("mcp_server", "/h/.vscode/MCP.JSON", true),
            ("mcp_server", "/h/x/mcp_config.json", true),
            ("mcp_server", "/h/x/mcp-config.json", true),
            ("mcp_server", "/h/x/amcp.json", false),
            ("mcp_server", "/h/.minimax/mcp.json", true),
            ("mcp_server", "/h/.config/muse/settings.json", true),
            ("mcp_server", "/h/.claude/settings.json", false),
            ("hook", "/h/.claude/settings.json", true),
            ("permission", "/h/p/.claude/settings.json", true),
            ("env_var", "/h/.config/muse/settings.json", true),
            ("env_var", "/h/.codex/config.toml", false),
            ("skill", "/h/.claude/settings.json", false),
            ("hook", "", false),
        ] {
            assert_eq!(
                is_merged_container(kind, source, "/h"),
                want,
                "{kind} {source}"
            );
        }
    }

    #[test]
    fn package_cache_paths_match_the_original() {
        let ht = "/h/.harnesstap";
        for (path, want) in [
            (".harnesstap/cache/x", true),
            ("a/.harnesstap/cache/x", true),
            ("cache/packages/x", true),
            ("a/cache/packages/x", true),
            ("/h/.harnesstap/cache", false),
            ("/h/.harnesstap/cache/", true),
            ("/elsewhere/cache/y", false),
            ("/ht/cache/z", true),
            (".claude/skills/a/SKILL.md", false),
        ] {
            let ht_dir = if path.starts_with("/ht") { "/ht/" } else { ht };
            assert_eq!(is_package_cache_path(path, "/h", ht_dir), want, "{path}");
        }
    }

    const HELPER: &str = ".claude/agents/helper.md";
    const ALPHA: &str = ".claude/skills/alpha/SKILL.md";

    fn home(name: &str) -> crate::test_support::Home {
        let home = crate::test_support::Home::new(name);
        home.write(HELPER, "---\nname: helper\n---\nHelp.\n");
        home.write(ALPHA, "---\nname: alpha\n---\n\nA.\n");
        home.profile("01JDT000000000000000000001", "work", false);
        home
    }

    #[test]
    fn a_refusal_touches_nothing() {
        let home = home("discard-refused");
        let one = "/v1/profiles/work/discard-resource";
        let all = "/v1/profiles/work/discard-all-resources";
        let helper = r#""resourceType":"agent","resourceName":"helper""#;
        for (target, body) in [
            (
                one,
                format!(r#"{{"scope":"project","projectPath":"rel",{helper}}}"#),
            ),
            (
                one,
                r#"{"scope":"home","resourceType":"agent","resourceName":"nope"}"#.into(),
            ),
            (
                one,
                r#"{"scope":"home","resourceType":"agent","resourceName":"\ud800"}"#.into(),
            ),
            (
                one,
                r#"{"scope":"home","resourceType":"other","resourceName":"x"}"#.into(),
            ),
            (
                all,
                r#"{"scope":"home","resources":[{"resourceType":"agent","resourceName":"no"}]}"#
                    .into(),
            ),
            (
                "/v1/profiles/none/discard-all-resources",
                r#"{"scope":"home"}"#.into(),
            ),
            (
                "/v1/profiles/%E0/discard-all-resources",
                r#"{"scope":"home"}"#.into(),
            ),
        ] {
            assert_eq!(
                home.held("POST", target, &body),
                Some(400),
                "{target} {body}"
            );
        }
        assert_eq!(
            home.json(
                "POST",
                one,
                r#"{"scope":"home","resourceType":"agent","resourceName":"nope"}"#
            )
            .1,
            json!({"error": "discard_resource_failed", "message": "Resource not found on disk: agent:nope"})
        );
    }

    #[test]
    fn a_running_apply_refuses() {
        let home = home("discard-busy");
        home.write(
            ".harnesstap/profile-apply.lock",
            &format!("{}\n", std::process::id()),
        );
        let (status, body) = home.json(
            "POST",
            "/v1/profiles/work/discard-all-resources",
            r#"{"scope":"home"}"#,
        );
        assert_eq!(
            (status, &body["error"]),
            (400, &json!("discard_all_resources_failed"))
        );
        assert!(home.read(HELPER).is_some());
    }

    #[test]
    fn discards_what_the_profile_does_not_have() {
        let home = home("discard-one");
        let (status, body) = home.json(
            "POST",
            "/v1/profiles/work/discard-resource",
            r#"{"scope":"home","resourceType":"agent","resourceName":"helper"}"#,
        );
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["removed_paths"], json!([HELPER]));
        assert!(home.read(HELPER).is_none() && home.read(ALPHA).is_some());
        let (status, body) = home.json(
            "POST",
            "/v1/profiles/work/discard-all-resources",
            r#"{"scope":"home"}"#,
        );
        assert_eq!(
            (status, &body["discarded_count"]),
            (200, &json!(1)),
            "{body}"
        );
        assert!(home.read(ALPHA).is_none());
    }

    /// A folder that leads out of the home keeps its files.
    #[cfg(unix)]
    #[test]
    fn a_folder_behind_a_link_is_left_alone() {
        let home = home("discard-link");
        let outside =
            std::env::temp_dir().join(format!("agent-rs-discard-out-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&outside);
        std::fs::create_dir_all(outside.join("beta")).unwrap();
        std::fs::write(outside.join("beta/SKILL.md"), "---\nname: beta\n---\nB\n").unwrap();
        std::fs::remove_dir_all(home.at(".claude/skills")).unwrap();
        os_rs::symlink(&outside, home.at(".claude/skills")).unwrap();
        home.json(
            "POST",
            "/v1/profiles/work/discard-all-resources",
            r#"{"scope":"home"}"#,
        );
        assert!(outside.join("beta/SKILL.md").exists());
        std::fs::remove_dir_all(&outside).unwrap();
    }
}
