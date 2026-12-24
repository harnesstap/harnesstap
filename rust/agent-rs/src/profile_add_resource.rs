//! `POST /v1/profiles/:name/add-resource`, `POST /v1/profiles/:name/add-all-resources` and
//! `POST /v1/profiles/:name/commit-resource` (`src/agent/profile-add-resource-handlers.ts`, with
//! `addResourceToProfile` and `addAllUntrackedResourcesToProfile` in
//! `src/services/profile-untracked-resources.ts` and `commitManagedResourceFromLive` in
//! `src/services/profile-commit-resource.ts`): import live harness resources into the library and
//! attach them to the profile, or snapshot a resource the profile already has.
//!
//! Every request is answered: a refusal or a failure is a 400 in the route's own shape, and rolls
//! back what the request had written to the library. A scanned resource whose text is not valid is
//! refused by name rather than imported changed. A commit that rewrites the skill's other copies in
//! the home takes the profile apply lock and leaves alone a copy behind a link.

use emit_rs::js::trim;
use models_rs::resource::{AttachedResource, ConflictPolicy, Resource};
use serde_json::{Value, json};
use serializer_services_rs::mcp_target::source_matches_managed_path;
use serializers_rs::base::SerializerTarget;
use serializers_rs::managed_paths::resource_key_from_managed_path;
use serializers_rs::profile_owned_paths::{normalize_managed_path, profile_owned_paths};
use serializers_rs::scan_persist::{PersistScanOptions, check_scan_results, persist_scan_results};
use serializers_rs::scanner::ScanResult;

use crate::boot::{model, open_library};
use crate::profile_discard::{
    Input, bad_request, is_material, is_merged_container, lock_home, parse_request, plain, text,
    trimmed_field,
};
use crate::{Ctx, Request, Response};

/// `^/v1/profiles/([^/]+)/add-resource$`: the still-encoded name.
pub(crate) fn add_segment(pathname: &str) -> Option<&str> {
    segment(pathname, "/add-resource")
}

/// `^/v1/profiles/([^/]+)/add-all-resources$`: the still-encoded name.
pub(crate) fn add_all_segment(pathname: &str) -> Option<&str> {
    segment(pathname, "/add-all-resources")
}

/// `^/v1/profiles/([^/]+)/commit-resource$`: the still-encoded name.
pub(crate) fn commit_segment(pathname: &str) -> Option<&str> {
    segment(pathname, "/commit-resource")
}

fn segment<'a>(pathname: &'a str, suffix: &str) -> Option<&'a str> {
    pathname
        .strip_prefix("/v1/profiles/")?
        .strip_suffix(suffix)
        .filter(|s| !s.is_empty() && !s.contains('/'))
}

/// A failure the original throws: its message, answered 400 under the route's error code.
pub(crate) type Thrown<T> = Result<T, String>;

pub(crate) fn handle_profile_add_resource(request: &Request, segment: &str, ctx: &Ctx) -> Response {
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
    let outcome = in_transaction(ctx, |mctx| add_resource(&input, ctx, mctx, &kind, &name));
    match outcome {
        Ok(resource) => Response::json(200, &json!({ "resource": resource })),
        Err(message) => bad_request("add_resource_failed", Some(&message)),
    }
}

/// Runs `work` on the library in one transaction: a failure rolls back what it wrote.
fn in_transaction<T>(ctx: &Ctx, work: impl FnOnce(&models_rs::Ctx) -> Thrown<T>) -> Thrown<T> {
    let db = open_library(ctx.env).map_err(plain)?;
    let mctx = model(&db, ctx.env);
    let tx = db.conn.unchecked_transaction().map_err(plain)?;
    let done = work(&mctx)?;
    tx.commit().map_err(plain)?;
    Ok(done)
}

/// `addResourceToProfile`.
fn add_resource(
    input: &Input,
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    kind: &str,
    name: &str,
) -> Thrown<Value> {
    let profile = profile_for(input, mctx)?;
    if !is_material(kind) {
        return Err(format!("Unsupported resource type: {kind}"));
    }
    let key = format!("{kind}:{name}");
    let (origin, tracked, results) = untracked_scan(input, ctx, mctx, &profile)?;
    let already = tracked.iter().any(|(k, _)| *k == key);
    let matching = filter_results(results, |r| resource_key(r) == key);
    if matching.is_empty() {
        return Err(format!("Resource not found on disk: {key}"));
    }
    let resource = persist(mctx, &matching, &origin)?
        .into_iter()
        .find(|r| r.resource_type == kind && r.name == name)
        .ok_or_else(|| format!("Could not import resource: {key}"))?;
    mark_dirty(mctx, &profile.id)?;
    if !already {
        attach(mctx, &profile.id, &resource)?;
    }
    plugin_model_rs::touch_plugin_updated_at(mctx, &profile.id).map_err(plain)?;
    let mut contents = contents(mctx, ctx, resource)?;
    contents["not_staged_kind"] = json!(if already { "update" } else { "add" });
    Ok(contents)
}

pub(crate) fn handle_profile_add_all_resources(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Response {
    let (input, _body) = match parse_request(request, segment, ctx) {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    match in_transaction(ctx, |mctx| add_all(&input, ctx, mctx)) {
        Ok(result) => Response::json(200, &result),
        Err(message) => bad_request("add_all_resources_failed", Some(&message)),
    }
}

/// `addAllUntrackedResourcesToProfile`.
fn add_all(input: &Input, ctx: &Ctx, mctx: &models_rs::Ctx) -> Thrown<Value> {
    const NONE_LEFT: &str = "No untracked resources to add to profile.";
    let profile = profile_for(input, mctx)?;
    let (origin, _tracked, results) = untracked_scan(input, ctx, mctx, &profile)?;
    if results.is_empty() {
        return Err(NONE_LEFT.to_owned());
    }
    let material: Vec<Resource> = persist(mctx, &results, &origin)?
        .into_iter()
        .filter(|r| is_material(&r.resource_type))
        .collect();
    if material.is_empty() {
        return Err(NONE_LEFT.to_owned());
    }
    mark_dirty(mctx, &profile.id)?;
    for resource in &material {
        attach(mctx, &profile.id, resource)?;
    }
    plugin_model_rs::touch_plugin_updated_at(mctx, &profile.id).map_err(plain)?;
    let count = material.len();
    let resources = material
        .into_iter()
        .map(|r| contents(mctx, ctx, r))
        .collect::<Thrown<Vec<Value>>>()?;
    Ok(json!({ "resources": resources, "added_count": count }))
}

pub(crate) fn handle_profile_commit_resource(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Response {
    let (input, body) = match parse_request(request, segment, ctx) {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    let path = trimmed_field(&body, "path");
    let kind = trimmed_field(&body, "resourceType");
    let name = trimmed_field(&body, "resourceName");
    if path.is_empty() && (kind.is_empty() || name.is_empty()) {
        return bad_request(
            "invalid_commit_target",
            Some("path or resourceType+resourceName is required"),
        );
    }
    let path_alone = kind.is_empty() && name.is_empty();
    let outcome = if path_alone {
        commit_path(&input, ctx, &path)
    } else {
        commit_and_mirror(&input, ctx, &kind, &name, &path).map(|resource| vec![resource])
    };
    match outcome {
        Ok(resources) => {
            let first = resources.first().cloned().unwrap_or(Value::Null);
            let body = if path_alone {
                json!({ "resource": first, "resources": resources })
            } else {
                json!({ "resource": first })
            };
            Response::json(200, &body)
        }
        Err(message) => bad_request("commit_resource_failed", Some(&message)),
    }
}

/// `commitManagedPathFromLive` for a path alone.
fn commit_path(input: &Input, ctx: &Ctx, path: &str) -> Thrown<Vec<Value>> {
    if let Some((kind, name)) = resource_key_from_managed_path(path, "") {
        return commit_and_mirror(input, ctx, kind, &name, path).map(|resource| vec![resource]);
    }
    if is_source_bound_commit_path(path) {
        return in_transaction(ctx, |mctx| commit_aggregate(input, ctx, mctx, path));
    }
    Err(format!("Cannot map path to a resource for commit: {path}"))
}

/// `isSourceBoundCommitPath`: a shared config, instruction or plugin registry file.
fn is_source_bound_commit_path(path: &str) -> bool {
    const INSTRUCTIONS: &[&str] = &[
        "claude.md",
        "agents.md",
        "agents.local.md",
        "agent.md",
        "gemini.md",
        "amazonq.md",
        "conventions.md",
        "jules.md",
        ".windsurfrules",
        ".cursorrules",
        ".goosehints",
        ".rules",
        "copilot-instructions.md",
    ];
    let normalized = normalize_managed_path(path, None);
    let base = normalized.rsplit('/').next().unwrap_or("").to_lowercase();
    is_shared_config_path(path)
        || INSTRUCTIONS.contains(&base.as_str())
        || is_platform_path(&normalized, |paths| {
            vec![paths.instructions, paths.legacy_instructions]
        })
}

/// The config files of [`is_source_bound_commit_path`]: they hold the settings of more than one
/// resource, and the user's own.
pub(crate) fn is_shared_config_path(path: &str) -> bool {
    use serializers_rs::materialize::{
        is_mcp_config_managed_path, is_plugin_registry_managed_path,
    };
    is_mcp_config_managed_path(path)
        || is_plugin_registry_managed_path(path)
        || fs_layer_rs::merged_host_config::is_mergeable_host_config_path(path)
        || is_platform_path(&normalize_managed_path(path, None), |paths| {
            let alternates = paths.path_alternates.as_ref().and_then(|a| a.settings);
            [paths.mcp, paths.settings, paths.hooks, paths.permissions]
                .into_iter()
                .chain(alternates.unwrap_or_default().iter().map(|p| Some(*p)))
                .collect()
        })
}

/// Whether a harness keeps one of the files `of` names at `normalized`.
fn is_platform_path(
    normalized: &str,
    of: impl Fn(&platforms_rs::PlatformPaths) -> Vec<Option<&'static str>>,
) -> bool {
    platforms_rs::get_all_platforms().iter().any(|platform| {
        [&platform.project_paths, &platform.global_paths]
            .into_iter()
            .flat_map(&of)
            .flatten()
            .any(|known| {
                !known.is_empty()
                    && !known.ends_with('/')
                    && normalize_managed_path(known, None) == normalized
            })
    })
}

/// `commitAggregateConfigFromLive`: the file is the source of truth for the resources bound to
/// it, so the profile loses those it no longer holds.
fn commit_aggregate(
    input: &Input,
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    path: &str,
) -> Thrown<Vec<Value>> {
    let committable = |kind: &str| is_material(kind) || kind == "plugin";
    let profile = profile_for(input, mctx)?;
    let origin = origin_for(input, ctx)?;
    let matching = filter_results(scan(input, mctx, &origin, None)?, |r| {
        source_matches_managed_path(r.get("source").and_then(Value::as_str), path, &origin)
    });
    // A file that is there but gives nothing back may only be broken: the profile keeps what it
    // has rather than losing it.
    if matching.is_empty() {
        assert_readable_config(&origin, path)?;
    }
    let mut live_keys: Vec<String> = Vec::new();
    let mut committed = Vec::new();
    if !matching.is_empty() {
        let resolved = persist(mctx, &matching, &origin)?;
        mark_dirty(mctx, &profile.id)?;
        for resource in resolved {
            if !committable(&resource.resource_type) {
                continue;
            }
            live_keys.push(live_key(&resource));
            let attached = stack_resources(mctx, &profile)?.iter().any(|r| {
                r.resource_type == resource.resource_type
                    && r.name == resource.name
                    && r.namespace == resource.namespace
            });
            if !attached {
                attach(mctx, &profile.id, &resource)?;
            }
            committed.push(contents(mctx, ctx, resource)?);
        }
        if committed.is_empty() {
            return Err(format!("Could not commit resources from: {path}"));
        }
    }
    let gone: Vec<Resource> = stack_resources(mctx, &profile)?
        .into_iter()
        .filter(|r| {
            committable(&r.resource_type)
                && source_matches_managed_path(Some(&r.source), path, &origin)
                && !live_keys.contains(&live_key(r))
        })
        .collect();
    if !gone.is_empty() {
        mark_dirty(mctx, &profile.id)?;
        for resource in &gone {
            plugin_model_rs::remove_resource_from_plugin(mctx, &profile.id, &resource.id)
                .map_err(plain)?;
        }
    }
    Ok(committed)
}

/// Refuses a config file that is there and cannot be read, or whose JSON does not parse.
fn assert_readable_config(origin: &str, path: &str) -> Thrown<()> {
    let full = db_rs::paths::posix_resolve(origin, &normalize_managed_path(path, Some(origin)));
    let text = match std::fs::read(&full) {
        Ok(bytes) => String::from_utf8(bytes)
            .map_err(|_| format!("The live file is not valid text: {path}"))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(fs_layer_rs::node_error(&e, "open", &full)),
    };
    if full.ends_with(".json")
        && !trim(&text).is_empty()
        && serde_json::from_str::<Value>(&text).is_err()
    {
        return Err(format!("The live file is not valid JSON: {path}"));
    }
    Ok(())
}

/// `resourceLiveKey`.
fn live_key(resource: &Resource) -> String {
    match resource.resource_type.as_str() {
        "plugin" if !resource.origin_ref.is_empty() => format!("plugin:{}", resource.origin_ref),
        kind => format!("{kind}:{}:{}", resource.namespace, resource.name),
    }
}

/// Commits one resource, then rewrites the skill's other copies with its content. Every copy is
/// checked before the library changes.
fn commit_and_mirror(
    input: &Input,
    ctx: &Ctx,
    kind: &str,
    name: &str,
    path: &str,
) -> Thrown<Value> {
    let _lock = (!input.project).then(|| lock_home(ctx)).transpose()?;
    let (resource, mirror) = in_transaction(ctx, |mctx| {
        let (resource, mirror) = commit(input, ctx, mctx, kind, name, path)?;
        for (target, _) in &mirror {
            std::fs::OpenOptions::new()
                .write(true)
                .open(target)
                .map_err(|e| fs_layer_rs::node_error(&e, "open", target))?;
        }
        Ok((resource, mirror))
    })?;
    for (target, content) in mirror {
        std::fs::write(&target, content)
            .map_err(|e| fs_layer_rs::node_error(&e, "open", &target))?;
    }
    Ok(resource)
}

/// A committed resource's contents and the skill files to rewrite with its content.
type Committed = (Value, Vec<(String, String)>);

/// `commitManagedResourceFromLive`.
fn commit(
    input: &Input,
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    kind: &str,
    name: &str,
    path: &str,
) -> Thrown<Committed> {
    let profile = profile_for(input, mctx)?;
    // Only one of the two with a `path`: `resourceKeyFromManagedPath(path)`, no root.
    let mapped;
    let (kind, name) = if kind.is_empty() || name.is_empty() {
        mapped = resource_key_from_managed_path(path, "")
            .ok_or_else(|| format!("Cannot map path to a single resource for commit: {path}"))?;
        (mapped.0, mapped.1.as_str())
    } else {
        (kind, name)
    };
    // `profileHasResource`: any type, the first match.
    let attached = stack_resources(mctx, &profile)?
        .into_iter()
        .find(|r| r.resource_type == kind && r.name == name)
        .ok_or_else(|| format!("Resource is not in profile: {kind}:{name}"))?;
    let origin = origin_for(input, ctx)?;
    let filter = input.harness.as_deref().filter(|_| path.is_empty());
    let matching = filter_results(scan(input, mctx, &origin, filter)?, |r| {
        text(r, "type") == kind
            && text(r, "name") == name
            && (path.is_empty()
                || source_matches_managed_path(
                    r.get("source").and_then(Value::as_str),
                    path,
                    &origin,
                ))
    });
    if matching.is_empty() {
        if !path.is_empty() && attached.resource_type == "instruction" {
            let resource = commit_instruction(mctx, &profile, attached, &origin, path)?;
            return Ok((contents(mctx, ctx, resource)?, Vec::new()));
        }
        return Err(format!("Resource not found on disk: {kind}:{name}"));
    }
    let resolved = persist(mctx, &matching, &origin)?;
    mark_dirty(mctx, &profile.id)?;
    let resource = match resolved
        .into_iter()
        .find(|r| r.resource_type == kind && r.name == name)
    {
        Some(resource) => resource,
        None => models_rs::resource::find_resource_by_key(mctx, kind, name, &attached.namespace)
            .map_err(plain)?
            .ok_or_else(|| format!("Could not commit resource: {kind}:{name}"))?,
    };
    let mut mirror = Vec::new();
    if resource.resource_type == "skill" {
        let placements =
            serializers_rs::shared_emit_paths::collect_managed_skill_placements(mctx, &origin);
        for dir in placements.get(&resource.name).into_iter().flatten() {
            let relative = format!("{dir}{}/SKILL.md", resource.name);
            // A copy behind a link, or outside the root, is left as it is.
            let Ok(full) =
                serializers_rs::materialize::assert_materialized_path_is_safe(&origin, &relative)
            else {
                continue;
            };
            if std::fs::symlink_metadata(&full).is_ok_and(|m| m.is_file()) {
                mirror.push((full, resource.content.clone()));
            }
        }
    }
    Ok((contents(mctx, ctx, resource)?, mirror))
}

/// The instruction fallback of `commitManagedResourceFromLive`: the scan names the file
/// otherwise, so the attached resource takes the text at `path`.
fn commit_instruction(
    mctx: &models_rs::Ctx,
    profile: &plugin_model_rs::Plugin,
    attached: Resource,
    origin: &str,
    path: &str,
) -> Thrown<Resource> {
    let relative = normalize_managed_path(path, Some(origin));
    let full = serializers_rs::materialize::assert_materialized_path_is_safe(origin, &relative)
        .map_err(plain)?;
    let bytes = std::fs::read(&full).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => format!("Live file not found: {path}"),
        _ => fs_layer_rs::node_error(&e, "open", &full),
    })?;
    let content =
        String::from_utf8(bytes).map_err(|_| format!("The live file is not valid text: {path}"))?;
    mark_dirty(mctx, &profile.id)?;
    let input = models_rs::resource::UpsertResourceInput {
        resource_type: attached.resource_type,
        name: attached.name,
        namespace: attached.namespace,
        description: attached.description,
        content,
        metadata: attached.metadata,
        source: attached.source,
        origin_kind: "local_snapshot".to_owned(),
        origin_ref: Some(attached.origin_ref)
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| origin.to_owned()),
    };
    use models_rs::resource::UpsertResult;
    match models_rs::resource::upsert_resource(mctx, &input, Some(ConflictPolicy::Overwrite), None)
        .map_err(plain)?
    {
        UpsertResult::Created { resource }
        | UpsertResult::Unchanged { resource }
        | UpsertResult::Updated { resource } => Ok(resource),
        UpsertResult::Skipped { existing } => Err(format!(
            "Could not update resource: instruction:{}",
            existing.name
        )),
    }
}

/// `resolvePluginSelector` and `isProfilePlugin`, with the original's messages.
fn profile_for(input: &Input, mctx: &models_rs::Ctx) -> Thrown<plugin_model_rs::Plugin> {
    let profile = plugin_model_rs::resolve_plugin_selector(mctx, &input.selector)
        .map_err(plain)?
        .ok_or_else(|| format!("Profile not found: {}", input.selector))?;
    if !plugin_model_rs::profile::is_profile_plugin(&profile) {
        return Err(format!(
            "Plugin \"{}\" is not tagged as a profile",
            profile.name
        ));
    }
    Ok(profile)
}

/// `mergePluginsForApply(collectProfilePluginIds(profile)).resources`.
pub(crate) fn stack_resources(
    mctx: &models_rs::Ctx,
    profile: &plugin_model_rs::Plugin,
) -> Thrown<Vec<Resource>> {
    let ids = plugin_model_rs::profile::collect_profile_plugin_ids(mctx, profile).map_err(plain)?;
    let merged =
        plugin_model_rs::apply_merge::merge_plugins_for_apply(mctx, &ids).map_err(plain)?;
    Ok(merged.resources.into_iter().map(|r| r.resource).collect())
}

/// `trackedResourceMap`: the profile's material resources by `type:name`.
pub(crate) fn tracked_map(
    mctx: &models_rs::Ctx,
    profile: &plugin_model_rs::Plugin,
) -> Thrown<Vec<(String, Resource)>> {
    Ok(stack_resources(mctx, profile)?
        .into_iter()
        .filter(|r| is_material(&r.resource_type))
        .map(|r| (format!("{}:{}", r.resource_type, r.name), r))
        .collect())
}

/// The project's absolute path, or the home. A relative path would depend on the folder the
/// server was started in, so it is refused.
pub(crate) fn origin_for(input: &Input, ctx: &Ctx) -> Thrown<String> {
    if input.project {
        return match input.project_path.as_deref() {
            Some(path) if path.starts_with('/') => Ok(db_rs::paths::posix_resolve("/", path)),
            _ => Err("projectPath must be an absolute path".to_owned()),
        };
    }
    home_root(ctx)
}

/// The home folder, without a trailing or doubled slash.
pub(crate) fn home_root(ctx: &Ctx) -> Thrown<String> {
    let home = crate::health::resolve_home_root_in(ctx.env);
    if !home.starts_with('/') {
        return Err("The home folder must be an absolute path".to_owned());
    }
    Ok(db_rs::paths::posix_resolve("/", &home))
}

/// `scanProject(origin)`, or `scanHomeDefaults(harness ? resolveRegisteredScanTargets(harness)[0]
/// : undefined, origin)`.
pub(crate) fn scan(
    input: &Input,
    mctx: &models_rs::Ctx,
    origin: &str,
    harness: Option<&str>,
) -> Thrown<Vec<ScanResult>> {
    if input.project {
        return serializers_rs::scanner::scan_project(mctx, origin, None).map_err(plain);
    }
    let filter = match harness {
        None => None,
        Some(_) => scan_targets(mctx, harness, origin)?.into_iter().next(),
    };
    scan_home(mctx, filter.as_deref(), origin)
}

/// `scanHomeDefaults(filter, home)`.
pub(crate) fn scan_home(
    mctx: &models_rs::Ctx,
    filter: Option<&str>,
    home: &str,
) -> Thrown<Vec<ScanResult>> {
    let (results, _warnings) =
        serializers_rs::scanner::scan_home_defaults(mctx, filter, home).map_err(plain)?;
    Ok(results
        .into_iter()
        .map(|r| ScanResult {
            platform_id: r.platform_id,
            resources: r.resources,
        })
        .collect())
}

/// `resolveRegisteredScanTargets(harness)`: never empty.
pub(crate) fn scan_targets(
    mctx: &models_rs::Ctx,
    harness: Option<&str>,
    home: &str,
) -> Thrown<Vec<String>> {
    use apm_rs::targets::{
        TargetError, assert_supported_harness_targets, parse_platform_filter,
        unique_harness_targets,
    };
    let supported = |targets: Vec<String>| match assert_supported_harness_targets(&targets) {
        Ok(()) => Ok(targets),
        Err(TargetError::Unsupported(message)) => Err(message),
        Err(TargetError::Flag(_)) => Err("Unsupported harness".to_owned()),
    };
    let explicit = unique_harness_targets(&parse_platform_filter(harness).unwrap_or_default());
    if !explicit.is_empty() {
        return supported(explicit);
    }
    let registered = models_rs::harness::get_harness_preference(mctx)
        .map_err(plain)?
        .map(|pref| models_rs::harness::normalize_registered_harnesses(&pref.registered_harnesses))
        .unwrap_or_default();
    if !registered.is_empty() {
        return supported(registered);
    }
    let detected: Vec<String> = serializers_rs::scanner::detect_home_platforms(home)
        .map_err(plain)?
        .into_iter()
        .map(|platform| platform.platform_id)
        .collect();
    if detected.is_empty() {
        return Err(
            "No harnesses configured. Run ht harness set or pass --harness <slugs>.".to_owned(),
        );
    }
    Ok(detected)
}

/// The origin, the profile's tracked resources and what `resolveUntrackedScanResults` keeps.
type Untracked = (String, Vec<(String, Resource)>, Vec<ScanResult>);

fn untracked_scan(
    input: &Input,
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    profile: &plugin_model_rs::Plugin,
) -> Thrown<Untracked> {
    let tracked = tracked_map(mctx, profile)?;
    let origin = origin_for(input, ctx)?;
    let scanned = scan(input, mctx, &origin, input.harness.as_deref())?;
    let results = not_staged(input, mctx, &origin, scanned, &tracked, Mode::NotStaged)?;
    Ok((origin, tracked, results))
}

/// Which scanned resources [`not_staged`] drops because the profile tracks them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Those the live copy does not differ from.
    NotStaged,
    /// All of them.
    Untracked,
}

/// `filterScanResultsToNotStaged` and `filterScanResultsToUntracked`: the scanned material
/// resources the profile does not have, without what it wrote itself.
pub(crate) fn not_staged(
    input: &Input,
    mctx: &models_rs::Ctx,
    origin: &str,
    scanned: Vec<ScanResult>,
    tracked: &[(String, Resource)],
    mode: Mode,
) -> Thrown<Vec<ScanResult>> {
    let platforms: Vec<String> = scanned.iter().map(|r| r.platform_id.clone()).collect();
    let target = if input.project {
        SerializerTarget::Project
    } else {
        SerializerTarget::Global
    };
    let owned =
        profile_owned_paths(mctx, &input.selector, origin, &platforms, target).map_err(plain)?;
    Ok(filter_results(scanned, |resource| {
        if !is_material(text(resource, "type")) {
            return false;
        }
        let key = resource_key(resource);
        if let Some((_, found)) = tracked.iter().find(|(k, _)| *k == key) {
            return mode == Mode::NotStaged && live_differs_from_tracked(resource, found);
        }
        let source = text(resource, "source");
        let path = normalize_managed_path(source, Some(origin));
        path.is_empty()
            || !owned.contains(&path)
            || is_merged_container(text(resource, "type"), source, origin)
    }))
}

/// `type:name`.
pub(crate) fn resource_key(resource: &Value) -> String {
    format!("{}:{}", text(resource, "type"), text(resource, "name"))
}

pub(crate) fn filter_results(
    results: Vec<ScanResult>,
    keep: impl Fn(&Value) -> bool,
) -> Vec<ScanResult> {
    results
        .into_iter()
        .filter_map(|result| {
            let resources: Vec<Value> = result.resources.into_iter().filter(&keep).collect();
            (!resources.is_empty()).then_some(ScanResult {
                platform_id: result.platform_id,
                resources,
            })
        })
        .collect()
}

/// `liveDiffersFromTracked`.
fn live_differs_from_tracked(live: &Value, tracked: &Resource) -> bool {
    if tracked.metadata.get("content_status") == Some(&json!("live")) {
        return false;
    }
    let live_print = fingerprint(
        text(live, "description"),
        text(live, "content"),
        live.get("metadata"),
    );
    live_print
        != fingerprint(
            &tracked.description,
            &tracked.content,
            Some(&tracked.metadata),
        )
}

/// `materialFingerprint`.
fn fingerprint(description: &str, content: &str, metadata: Option<&Value>) -> String {
    let metadata = match metadata {
        Some(Value::Object(map)) => {
            let mut map = map.clone();
            map.shift_remove("content_status");
            Value::Object(map)
        }
        Some(array @ Value::Array(_)) => array.clone(),
        _ => json!({}),
    };
    format!(
        "{}\n{}\n{}",
        trim(description),
        trim(&content.replace("\r\n", "\n")),
        emit_rs::json::stringify(&metadata, "")
    )
}

fn persist_options(origin: &str) -> PersistScanOptions<'_> {
    PersistScanOptions {
        conflict_policy: Some(ConflictPolicy::Overwrite),
        namespace: None,
        origin_ref: Some(origin),
    }
}

/// `persistScanResults(results, { conflictPolicy: "overwrite", originRef })`, checked first: a
/// resource the scan could not read as text is refused rather than imported changed.
pub(crate) fn persist(
    mctx: &models_rs::Ctx,
    results: &[ScanResult],
    origin: &str,
) -> Thrown<Vec<Resource>> {
    if let Some(broken) = results
        .iter()
        .flat_map(|r| &r.resources)
        .find(|r| r.to_string().contains('\u{FFFD}'))
    {
        return Err(format!(
            "{} has characters that are not valid text, so it was not imported",
            resource_key(broken)
        ));
    }
    check_scan_results(results, persist_options(origin)).map_err(plain)?;
    Ok(persist_scan_results(mctx, results, persist_options(origin))
        .map_err(plain)?
        .resolved)
}

fn mark_dirty(mctx: &models_rs::Ctx, plugin_id: &str) -> Thrown<()> {
    plugin_model_rs::versioning::mark_plugin_dirty(mctx, plugin_id).map_err(plain)
}

/// `addResourceToPlugin(profile, resource, diskCaptureHarnessScope(resource))`.
fn attach(mctx: &models_rs::Ctx, plugin_id: &str, resource: &Resource) -> Thrown<()> {
    let resource_value = serde_json::to_value(resource).map_err(plain)?;
    let scope =
        harness_scope_rs::port::disk_capture_harness_scope(resource_value).map_err(plain)?;
    plugin_model_rs::add_resource_to_plugin(mctx, plugin_id, &resource.id, Some(&scope))
        .map_err(plain)
}

/// `toContentsResource(resource)`.
pub(crate) fn contents(mctx: &models_rs::Ctx, ctx: &Ctx, resource: Resource) -> Thrown<Value> {
    crate::profile_detail::to_contents_resource(mctx, ctx, &AttachedResource::from(resource))
        .ok_or_else(|| "The library cannot be read".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments() {
        assert_eq!(add_segment("/v1/profiles/work/add-resource"), Some("work"));
        assert_eq!(
            add_all_segment("/v1/profiles/work/add-all-resources"),
            Some("work")
        );
        assert_eq!(
            commit_segment("/v1/profiles/work/commit-resource"),
            Some("work")
        );
        assert_eq!(add_segment("/v1/profiles//add-resource"), None);
        assert_eq!(add_segment("/v1/profiles/a/b/add-resource"), None);
        assert_eq!(add_segment("/v1/profiles/work/add-all-resources"), None);
    }

    #[test]
    fn fingerprint_matches_the_original() {
        let print = |m: Value| fingerprint(" d ", "a\r\nb\n", Some(&m));
        assert_eq!(
            print(json!({"content_status": "live", "b": 1.0, "a": [1]})),
            "d\na\nb\n{\"b\":1,\"a\":[1]}"
        );
        assert_eq!(print(json!("x")), "d\na\nb\n{}");
        assert_eq!(print(Value::Null), fingerprint("d", "a\nb", None));
    }

    const SKILL: &str = ".claude/skills/alpha/SKILL.md";
    const ADD: &str = "/v1/profiles/work/add-resource";
    const ADD_ALL: &str = "/v1/profiles/work/add-all-resources";
    const COMMIT: &str = "/v1/profiles/work/commit-resource";

    fn home(name: &str) -> crate::test_support::Home {
        let home = crate::test_support::Home::new(name);
        home.write(SKILL, "---\nname: alpha\n---\n\nA.\n");
        home.profile("01JDT000000000000000000001", "work", false);
        home
    }

    #[test]
    fn a_refusal_touches_nothing() {
        let home = home("add-refused");
        for (target, body) in [
            ("/v1/profiles/%E0/add-resource", r#"{"scope":"home"}"#),
            (
                ADD,
                r#"{"scope":"home","resourceType":"skill","resourceName":"\ud800"}"#,
            ),
            (
                ADD,
                r#"{"scope":"home","resourceType":"skill","resourceName":"nope"}"#,
            ),
            (ADD_ALL, r#"{"scope":"project","projectPath":"rel"}"#),
            (COMMIT, r#"{"scope":"home","path":"x"}"#),
            (
                COMMIT,
                r#"{"scope":"home","path":"~/.claude/skills/alpha/SKILL.md"}"#,
            ),
            (
                COMMIT,
                r#"{"scope":"home","path":"../x.md","resourceType":"skill"}"#,
            ),
        ] {
            assert_eq!(
                home.held("POST", target, body),
                Some(400),
                "{target} {body}"
            );
        }
        std::fs::write(home.at(SKILL), b"---\nname: alpha\n---\n\xff\n").unwrap();
        let (status, body) = home.json("POST", ADD_ALL, r#"{"scope":"home"}"#);
        assert_eq!(status, 400);
        assert!(
            body["message"].as_str().unwrap().starts_with("skill:alpha"),
            "{body}"
        );
    }

    #[test]
    fn adds_then_commits_a_skill_and_its_copies() {
        let home = home("add-commit");
        let alpha = r#"{"scope":"home","resourceType":"skill","resourceName":"alpha"}"#;
        let (status, body) = home.json("POST", ADD, alpha);
        assert_eq!(
            (status, &body["resource"]["not_staged_kind"]),
            (200, &json!("add")),
            "{body}"
        );

        let mirror = ".agents/skills/alpha/SKILL.md";
        home.write(mirror, "old");
        home.sql(&format!(
            "INSERT INTO resource_materializations (id, resource_id, scope, root_path, \
             platform_id, path, action, ownership_key, generated_hash, created_at, updated_at) \
             SELECT 'm1', id, 'global', '{}', 'codex', '{mirror}', 'delete-file', 'skill:alpha', \
             'h', '', '' FROM resources WHERE type = 'skill' AND name = 'alpha'",
            home.at("").to_string_lossy().trim_end_matches('/')
        ));
        home.write(SKILL, "---\nname: alpha\n---\n\nB.\n");
        let commit = r#"{"scope":"home","path":"~/.claude/skills/alpha/SKILL.md"}"#;
        let read_only = |yes: bool| {
            let mut permissions = std::fs::metadata(home.at(mirror)).unwrap().permissions();
            permissions.set_readonly(yes);
            std::fs::set_permissions(home.at(mirror), permissions).unwrap();
        };
        // A copy that cannot be written refuses before the library changes.
        read_only(true);
        let rows = home.rows();
        assert_eq!(home.call("POST", COMMIT, commit), Some(400));
        assert_eq!(
            (home.rows(), home.read(mirror).as_deref()),
            (rows, Some("old"))
        );
        #[allow(clippy::permissions_set_readonly_false)]
        read_only(false);
        let (status, body) = home.json("POST", COMMIT, commit);
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["resources"][0], body["resource"]);
        assert!(home.read(mirror).unwrap().contains("B."));
    }

    #[test]
    fn commits_every_resource_of_a_shared_config() {
        let home = home("commit-config");
        let config = ".cursor/mcp.json";
        let commit = r#"{"scope":"home","path":"~/.cursor/mcp.json"}"#;
        home.write(
            config,
            r#"{"mcpServers":{"one":{"command":"a"},"two":{"command":"b"}}}"#,
        );
        let (status, body) = home.json("POST", COMMIT, commit);
        assert_eq!(
            (status, body["resources"].as_array().unwrap().len()),
            (200, 2),
            "{body}"
        );
        // A file that does not parse keeps the profile as it is.
        home.write(config, "{");
        assert_eq!(home.held("POST", COMMIT, commit), Some(400));
        home.write(config, r#"{"mcpServers":{"two":{"command":"b"}}}"#);
        let (_, body) = home.json("POST", COMMIT, commit);
        assert_eq!(body["resources"][0]["name"], "two");
        let (_, detail) = home.json("GET", "/v1/profiles/work", "");
        assert_eq!(detail["resources"].as_array().unwrap().len(), 1, "{detail}");
    }
}
