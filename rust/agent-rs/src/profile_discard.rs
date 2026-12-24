//! `POST /v1/profiles/:name/discard-resource` and `POST /v1/profiles/:name/discard-all-resources`
//! (`handleProfileDiscardResource` and `handleProfileDiscardAllResources` in
//! `src/agent/profile-discard-live-handlers.ts`, `discardLiveResourceFromHarness` and
//! `discardAllLiveResourcesFromHarness` in `src/services/profile-untracked-resources.ts`): removes
//! live harness files for resources that are not in the profile stack, then rescans and reconciles
//! the library's local snapshot rows.
//!
//! Answered: every body check, an unsupported type, a resource in the profile, a profile that is
//! missing or not tagged `profile`, and the discard itself when the profile's owned paths are
//! provably empty: a profile with no material resource, or a scan that found no harness.
//!
//! Held (`None`, the original answers), all before the first write: a profile whose composed
//! dependencies stack other plugins (`collectProfilePluginIds`), a composition that fails, a
//! profile with material resources where the scan found a harness (`profileOwnedPaths` is ported
//! in `serializers_rs::profile_owned_paths`, but `filterScanResultsToNotStaged` and
//! `liveDiffersFromTracked` are not), a relative project path or HOME, a name
//! `decodeURIComponent` rejects, U+FFFD in a string the request sends or the scan finds, a scan
//! that fails, a library that cannot be read. A rescan or reconcile that fails after the removal
//! answers 400 with the Rust error text.

use std::collections::HashSet;

use emit_rs::js::trim;
use fs_layer_rs::safe_removal::{RemovalMode, SafeFileRemovalOptions};
use js_json_rs::JsonValue;
use serde_json::{Map, Value, json};
use serializers_rs::scanner::ScanResult;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::{Ctx, Request, Response};
use serializers_rs::profile_owned_paths::normalize_managed_path;

/// `PROFILE_PLUGIN_TAG`.
const PROFILE_PLUGIN_TAG: &str = "profile";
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

/// What the handlers parsed, past the token and the body checks.
pub(crate) struct Input {
    pub(crate) selector: String,
    pub(crate) project: bool,
    pub(crate) project_path: Option<String>,
    pub(crate) harness: Option<String>,
}

/// The route's decode, the token, the JSON body and `parseAddResourceBody`. `None` holds.
pub(crate) fn parse_request(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Option<Result<(Input, JsonValue), Response>> {
    // The route decodes the name before the handler checks the token.
    let selector = crate::library_resource_files::decode_uri_component(segment)?;
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(Err(denied));
    }
    let Some(body) = request_json(request) else {
        return Some(Err(bad_request("invalid_json", None)));
    };
    Some(
        parse_add_resource_body(&body).map(|(project, project_path, harness)| {
            (
                Input {
                    selector,
                    project,
                    project_path,
                    harness,
                },
                body,
            )
        }),
    )
}

pub(crate) fn handle_profile_discard_resource(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Option<Response> {
    let (input, body) = match parse_request(request, segment, ctx)? {
        Ok(parsed) => parsed,
        Err(response) => return Some(response),
    };
    let required = |key: &str, error: &str, message: &str| {
        Some(trimmed_field(&body, key))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| bad_request(error, Some(message)))
    };
    let kind = match required(
        "resourceType",
        "invalid_resource_type",
        "resourceType is required",
    ) {
        Ok(kind) => kind,
        Err(response) => return Some(response),
    };
    let name = match required(
        "resourceName",
        "invalid_resource_name",
        "resourceName is required",
    ) {
        Ok(name) => name,
        Err(response) => return Some(response),
    };
    let failed = |message: String| Some(bad_request("discard_resource_failed", Some(&message)));
    if [&kind, &name].iter().any(|s| s.contains('\u{FFFD}')) {
        return None;
    }
    if !is_material(&kind) {
        return failed(format!("Unsupported resource type: {kind}"));
    }
    let key = format!("{kind}:{name}");
    let outcome = discard(&input, ctx, Some(&key), Some(std::slice::from_ref(&key)))?;
    match outcome {
        Err(message) => failed(message),
        Ok(done) => {
            let resource = done
                .resources
                .into_iter()
                .find(|r| r["type"] == kind.as_str() && r["name"] == name.as_str());
            match resource {
                Some(resource) => Some(Response::json(
                    200,
                    &json!({"removed_paths": done.removed_paths, "resource": resource}),
                )),
                None => failed(format!("Could not discard resource: {key}")),
            }
        }
    }
}

pub(crate) fn handle_profile_discard_all_resources(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Option<Response> {
    let (input, body) = match parse_request(request, segment, ctx)? {
        Ok(parsed) => parsed,
        Err(response) => return Some(response),
    };
    let selectors = match parse_selectors(&body) {
        Ok(selectors) => selectors.filter(|s| !s.is_empty()),
        Err(response) => return Some(response),
    };
    if selectors.iter().flatten().any(|s| s.contains('\u{FFFD}')) {
        return None;
    }
    match discard(&input, ctx, None, selectors.as_deref())? {
        Err(message) => Some(bad_request("discard_all_resources_failed", Some(&message))),
        Ok(done) => Some(Response::json(
            200,
            &json!({
                "removed_paths": done.removed_paths,
                "discarded_count": done.resources.len(),
                "resources": done.resources,
            }),
        )),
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
) -> Option<Result<Discarded, String>> {
    let echoed = [Some(input.selector.as_str()), input.project_path.as_deref()];
    if echoed.into_iter().flatten().any(|s| s.contains('\u{FFFD}')) {
        return None;
    }
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let plugin = plugin_model_rs::resolve_plugin_selector(&mctx, &input.selector).ok()?;
    // `trackedResourceKeys` runs for any plugin the selector resolves, tagged or not.
    let tracked = match &plugin {
        Some(plugin) => tracked_keys(&mctx, plugin)?,
        None => Vec::new(),
    };
    if let Some(key) = in_profile
        && tracked.iter().any(|k| k == key)
    {
        return Some(Err(format!("Resource is in profile: {key}")));
    }
    if !plugin.is_some_and(|p| p.tags.iter().any(|t| t == PROFILE_PLUGIN_TAG)) {
        return Some(Err(format!("Profile not found: {}", input.selector)));
    }
    let origin = match (&input.project, &input.project_path) {
        (true, Some(path)) if path.starts_with('/') => db_rs::paths::posix_resolve("/", path),
        (true, _) => return None,
        (false, _) => {
            // The raw HOME, as `resolveHomeRoot()`: one `resolve` would rewrite holds.
            let home = crate::health::resolve_home_root_in(ctx.env);
            if !home.starts_with('/') || db_rs::paths::posix_resolve("/", &home) != home {
                return None;
            }
            home
        }
    };
    let scan = |mctx: &models_rs::Ctx| -> Result<Vec<ScanResult>, String> {
        if input.project {
            serializers_rs::scanner::scan_project(mctx, &origin, None)
        } else {
            let (results, _warnings) =
                serializers_rs::scanner::scan_home_defaults(mctx, None, &origin)?;
            Ok(results
                .into_iter()
                .map(|r| ScanResult {
                    platform_id: r.platform_id,
                    resources: r.resources,
                })
                .collect())
        }
    };
    let scanned = scan(&mctx).ok()?;
    // ponytail: `filterScanResultsToNotStaged` (with `liveDiffersFromTracked`) is not ported, so a
    // profile with material resources holds once a harness is found; port it to answer those.
    if !tracked.is_empty() && !scanned.is_empty() {
        return None;
    }
    // `discardableNotInProfileScanResults`, then the `type:name` selection.
    let mut results: Vec<ScanResult> = Vec::new();
    for result in scanned.clone() {
        let resources: Vec<Value> = result
            .resources
            .into_iter()
            .filter(|r| {
                let key = format!("{}:{}", text(r, "type"), text(r, "name"));
                is_material(text(r, "type"))
                    && !serializers_rs::materialize::is_cursor_host_managed_skills_path(text(
                        r, "source",
                    ))
                    && !tracked.contains(&key)
                    && keys.is_none_or(|keys| keys.contains(&key))
            })
            .collect();
        if !resources.is_empty() {
            results.push(ScanResult {
                platform_id: result.platform_id,
                resources,
            });
        }
    }
    if let Some(key) = in_profile
        && results.is_empty()
    {
        return Some(Err(format!("Resource not found on disk: {key}")));
    }
    // `discardScanResultsFromHarness`.
    let resources = discarded_contents(&results);
    if resources.is_empty() {
        return Some(Err("No live resources to discard.".to_owned()));
    }
    let ht_dir = db_rs::paths::harnesstap_dir_for_home_root(ctx.env, &origin);
    let paths = discard_source_paths(&results, &origin, &ht_dir);
    if paths.is_empty() {
        return Some(Err("No managed files to remove for discard.".to_owned()));
    }
    // A name the scan read lossily would point the removal at another file.
    if paths.iter().any(|p| p.contains('\u{FFFD}'))
        || Value::Array(resources.clone())
            .to_string()
            .contains('\u{FFFD}')
    {
        return None;
    }
    // The reconcile that follows the removal, tried first and rolled back: a scan or library
    // row it would hold holds here, before anything is removed.
    {
        let _rollback = db.conn.unchecked_transaction().ok()?;
        serializers_rs::scan_persist::reconcile_local_snapshot_scan(&mctx, &origin, &scanned, "")
            .ok()?;
    }
    let options = SafeFileRemovalOptions {
        mode: RemovalMode::Listed,
        ..Default::default()
    };
    let written = (|| {
        serializers_rs::materialize::remove_global_materialized_files(
            &mctx, &origin, &paths, &options,
        )?;
        let rescanned = scan(&mctx)?;
        serializers_rs::scan_persist::reconcile_local_snapshot_scan(
            &mctx, &origin, &rescanned, "",
        )?;
        Ok::<(), String>(())
    })();
    Some(written.map(|()| Discarded {
        removed_paths: paths,
        resources,
    }))
}

/// `trackedResourceKeys`: the `type:name` of every material resource `mergePluginsForApply`
/// gives the profile stack. `None` holds a stack of other plugins or a composition that fails.
fn tracked_keys(mctx: &models_rs::Ctx, plugin: &plugin_model_rs::Plugin) -> Option<Vec<String>> {
    if plugin_model_rs::extends::list_composed_dependencies(mctx, &plugin.id)
        .ok()?
        .iter()
        .any(|d| plugin_model_rs::profile::is_profile_stack_dependency(&d.reference))
    {
        return None;
    }
    let merged = plugin_model_rs::merge_plugins_by_id(mctx, &[&plugin.id]).ok()?;
    let mut kinds: Vec<(String, String)> = merged
        .resources
        .into_iter()
        .map(|r| (r.resource.resource_type, r.resource.name))
        .collect();
    if let Some(environment) = &plugin.default_environment_id {
        kinds.extend(
            models_rs::environment::get_environment_resources(mctx, environment)
                .ok()?
                .into_iter()
                .map(|r| (r.resource.resource_type, r.resource.name)),
        );
    }
    Some(
        kinds
            .into_iter()
            .filter(|(kind, _)| is_material(kind))
            .map(|(kind, name)| format!("{kind}:{name}"))
            .collect(),
    )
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
    let absolute = if posix.starts_with('/') || drive {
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
    fn post(name: &str, route: &str, body: &str) -> Request {
        Request {
            method: "POST".into(),
            target: format!("/v1/profiles/{name}/{route}"),
            headers: vec![("Authorization".into(), "Bearer t".into())],
            body: body.as_bytes().to_vec(),
        }
    }

    /// Every hold comes before the removal: nothing on disk or in the library changes.
    #[test]
    fn holds_touch_nothing() {
        let root = std::env::temp_dir().join(format!("agent-rs-discard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        for (path, text) in [
            (
                ".claude/agents/helper.md",
                "---\nname: helper\n---\nHelp.\n",
            ),
            (
                ".claude/skills/alpha/SKILL.md",
                "---\nname: alpha\n---\n\nA.\n",
            ),
        ] {
            std::fs::create_dir_all(home.join(path).parent().unwrap()).unwrap();
            std::fs::write(home.join(path), text).unwrap();
        }
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        crate::boot::boot(&env).unwrap();
        let db_path = home.join(".harnesstap/harnesstap.db");
        let db = rusqlite::Connection::open(&db_path).unwrap();
        db.execute_batch(
            "INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, \
             tags, dirty, created_at, updated_at) VALUES \
             ('01JDT000000000000000000001', 'work', '1.0.0', '', '', 'authored', '', \
             '[\"profile\"]', 0, '', ''), \
             ('01JDT000000000000000000002', 'withrule', '1.0.0', '', '', 'authored', '', \
             '[\"profile\"]', 0, '', ''), \
             ('01JDT000000000000000000003', 'stacked', '1.0.0', '', '', 'authored', '', \
             '[\"profile\"]', 0, '', ''); \
             INSERT INTO resources (id, type, name, description, content, metadata, source, \
             namespace, origin_kind, origin_ref, created_at, updated_at) VALUES \
             ('01JDT000000000000000000011', 'rule', 'r', '', 'R', '{}', 'manual', 'team', \
             'manual', '', '', ''), \
             ('01JDT000000000000000000012', 'plugin', 'dep', '', '', '{}', '', 'team', \
             'manual', '', '', ''); \
             INSERT INTO plugin_resources (plugin_id, resource_id, \"order\", harness_scope) \
             VALUES ('01JDT000000000000000000002', '01JDT000000000000000000011', 0, 'all'), \
             ('01JDT000000000000000000003', '01JDT000000000000000000012', 0, 'all');",
        )
        .unwrap();
        let rows = |db: &rusqlite::Connection| -> i64 {
            db.query_row("SELECT count(*) FROM resources", [], |r| r.get(0))
                .unwrap()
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
        let one = |name: &str, body: &str| post(name, "discard-resource", body);
        let all = |name: &str, body: &str| post(name, "discard-all-resources", body);
        let helper = r#""resourceType":"agent","resourceName":"helper""#;
        let held = [
            // `profileOwnedPaths` would run `generateFiles`.
            one("withrule", &format!(r#"{{"scope":"home",{helper}}}"#)),
            all("withrule", r#"{"scope":"home"}"#),
            // `collectProfilePluginIds` stacks another plugin.
            one("stacked", &format!(r#"{{"scope":"home",{helper}}}"#)),
            all("stacked", r#"{"scope":"home"}"#),
            one(
                "work",
                &format!(r#"{{"scope":"project","projectPath":"rel",{helper}}}"#),
            ),
            one(
                "work",
                r#"{"scope":"home","resourceType":"agent","resourceName":"\ud800"}"#,
            ),
            all(
                "work",
                r#"{"scope":"home","resources":[{"resourceType":"agent","resourceName":"\ud800"}]}"#,
            ),
            all("work", r#"{"scope":"project","projectPath":"/x/\ud800"}"#),
            all("w\u{FFFD}", r#"{"scope":"home"}"#),
            all("%E0", r#"{"scope":"home"}"#),
        ];
        for (i, request) in held.iter().enumerate() {
            assert!(crate::handle(request, &ctx).is_none(), "held request {i}");
        }
        let answered = crate::handle(
            &one(
                "work",
                r#"{"scope":"home","resourceType":"agent","resourceName":"nope"}"#,
            ),
            &ctx,
        )
        .unwrap();
        assert_eq!(answered.status, 400);
        assert!(home.join(".claude/agents/helper.md").exists());
        assert!(home.join(".claude/skills/alpha/SKILL.md").exists());
        assert!(!home.join(".harnesstap/trash").exists());
        assert_eq!(rows(&db), before);
        let _ = std::fs::remove_dir_all(&root);
    }
}
