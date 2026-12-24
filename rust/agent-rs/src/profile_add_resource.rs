//! `POST /v1/profiles/:name/add-resource`, `POST /v1/profiles/:name/add-all-resources` and
//! `POST /v1/profiles/:name/commit-resource` (`src/agent/profile-add-resource-handlers.ts`, with
//! `addResourceToProfile` and `addAllUntrackedResourcesToProfile` in
//! `src/services/profile-untracked-resources.ts` and `commitManagedResourceFromLive` in
//! `src/services/profile-commit-resource.ts`): import live harness resources into the library and
//! attach them to the profile, or snapshot a resource the profile already has.
//!
//! Answered: every body check, the refusals, and the adds and commits themselves
//! (`resolveUntrackedScanResults` with `filterScanResultsToNotStaged`, `persistScanResults` with
//! `overwrite`, `markPluginDirty`, `addResourceToPlugin` with `diskCaptureHarnessScope`, the
//! skill mirror of a commit).
//!
//! Held (`None`, the original answers), all before the first write or inside a transaction that a
//! hold rolls back: a skill mirror file that does not open for writing, a `path` the map would
//! lower with a code point whose lowercase may differ from the original's, a stack or composition that fails
//! other than a missing local dependency, a relative project path or HOME, a name
//! `decodeURIComponent` rejects, U+FFFD in a string the request sends or the scan finds, a scan,
//! `profileOwnedPaths` or `persistScanResults` that holds, metadata the not-staged fingerprint
//! cannot print as the original does, a library that cannot be read.

use emit_rs::js::trim;
use models_rs::resource::{AttachedResource, ConflictPolicy, Resource};
use serde_json::{Value, json};
use serializers_rs::base::SerializerTarget;
use serializers_rs::managed_paths::resource_key_from_managed_path;
use serializers_rs::profile_owned_paths::{normalize_managed_path, profile_owned_paths};
use serializers_rs::scan_persist::{PersistScanOptions, check_scan_results, persist_scan_results};
use serializers_rs::scanner::ScanResult;

use crate::boot::{model, open_library};
use crate::profile_discard::{
    Input, bad_request, is_material, is_merged_container, parse_request, text, trimmed_field,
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

fn has_fffd<'a>(strings: impl IntoIterator<Item = Option<&'a str>>) -> bool {
    strings
        .into_iter()
        .flatten()
        .any(|s| s.contains('\u{FFFD}'))
}

/// Code points Rust's `to_lowercase` may lower unlike the original's runtime.
fn lowercase_may_differ(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            '\u{A7DD}' | '\u{A7E2}' | '\u{AB6C}' | '\u{AB6D}' | '\u{1DF40}'..='\u{1DF7E}'
        )
    })
}

/// A failure the original throws: its message, answered 400 under the route's error code.
type Thrown<T> = Result<T, String>;

pub(crate) fn handle_profile_add_resource(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Option<Response> {
    let (input, body) = match parse_request(request, segment, ctx)? {
        Ok(parsed) => parsed,
        Err(response) => return Some(response),
    };
    let kind = trimmed_field(&body, "resourceType");
    if kind.is_empty() {
        return Some(bad_request(
            "invalid_resource_type",
            Some("resourceType is required"),
        ));
    }
    let name = trimmed_field(&body, "resourceName");
    if name.is_empty() {
        return Some(bad_request(
            "invalid_resource_name",
            Some("resourceName is required"),
        ));
    }
    if has_fffd([Some(kind.as_str()), Some(name.as_str())]) {
        return None;
    }
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let tx = db.conn.unchecked_transaction().ok()?;
    let outcome = add_resource(&input, ctx, &mctx, &kind, &name)?;
    tx.commit().ok()?;
    Some(match outcome {
        Ok(resource) => Response::json(200, &json!({ "resource": resource })),
        Err(message) => bad_request("add_resource_failed", Some(&message)),
    })
}

/// `addResourceToProfile`.
fn add_resource(
    input: &Input,
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    kind: &str,
    name: &str,
) -> Option<Thrown<Value>> {
    let profile = match profile_for(input, mctx)? {
        Ok(profile) => profile,
        Err(message) => return Some(Err(message)),
    };
    if !is_material(kind) {
        return Some(Err(format!("Unsupported resource type: {kind}")));
    }
    let key = format!("{kind}:{name}");
    let untracked = match untracked_scan(input, ctx, mctx, &profile)? {
        Ok(untracked) => untracked,
        Err(message) => return Some(Err(message)),
    };
    let already = untracked.tracked.iter().any(|(k, _)| *k == key);
    let matching = filter_keys(untracked.results, |k| k == key);
    if matching.is_empty() {
        return Some(Err(format!("Resource not found on disk: {key}")));
    }
    let resolved = persist(mctx, &matching, &untracked.origin)?;
    let Some(resource) = resolved
        .into_iter()
        .find(|r| r.resource_type == kind && r.name == name)
    else {
        return Some(Err(format!("Could not import resource: {key}")));
    };
    if let Err(message) = mark_dirty(mctx, &profile.id)? {
        return Some(Err(message));
    }
    if !already {
        attach(mctx, &profile.id, &resource)?;
    }
    plugin_model_rs::touch_plugin_updated_at(mctx, &profile.id).ok()?;
    let mut contents = contents(mctx, ctx, resource)?;
    contents.as_object_mut()?.insert(
        "not_staged_kind".into(),
        json!(if already { "update" } else { "add" }),
    );
    Some(Ok(contents))
}

pub(crate) fn handle_profile_add_all_resources(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Option<Response> {
    let (input, _body) = match parse_request(request, segment, ctx)? {
        Ok(parsed) => parsed,
        Err(response) => return Some(response),
    };
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let tx = db.conn.unchecked_transaction().ok()?;
    let outcome = add_all(&input, ctx, &mctx)?;
    tx.commit().ok()?;
    Some(match outcome {
        Ok(result) => Response::json(200, &result),
        Err(message) => bad_request("add_all_resources_failed", Some(&message)),
    })
}

/// `addAllUntrackedResourcesToProfile`.
fn add_all(input: &Input, ctx: &Ctx, mctx: &models_rs::Ctx) -> Option<Thrown<Value>> {
    const NONE_LEFT: &str = "No untracked resources to add to profile.";
    let profile = match profile_for(input, mctx)? {
        Ok(profile) => profile,
        Err(message) => return Some(Err(message)),
    };
    let untracked = match untracked_scan(input, ctx, mctx, &profile)? {
        Ok(untracked) => untracked,
        Err(message) => return Some(Err(message)),
    };
    if untracked.results.is_empty() {
        return Some(Err(NONE_LEFT.to_owned()));
    }
    let material: Vec<Resource> = persist(mctx, &untracked.results, &untracked.origin)?
        .into_iter()
        .filter(|r| is_material(&r.resource_type))
        .collect();
    if material.is_empty() {
        return Some(Err(NONE_LEFT.to_owned()));
    }
    if let Err(message) = mark_dirty(mctx, &profile.id)? {
        return Some(Err(message));
    }
    for resource in &material {
        attach(mctx, &profile.id, resource)?;
    }
    plugin_model_rs::touch_plugin_updated_at(mctx, &profile.id).ok()?;
    let count = material.len();
    let resources = material
        .into_iter()
        .map(|r| contents(mctx, ctx, r))
        .collect::<Option<Vec<Value>>>()?;
    Some(Ok(json!({ "resources": resources, "added_count": count })))
}

pub(crate) fn handle_profile_commit_resource(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Option<Response> {
    let (input, body) = match parse_request(request, segment, ctx)? {
        Ok(parsed) => parsed,
        Err(response) => return Some(response),
    };
    let path = trimmed_field(&body, "path");
    let kind = trimmed_field(&body, "resourceType");
    let name = trimmed_field(&body, "resourceName");
    if path.is_empty() && (kind.is_empty() || name.is_empty()) {
        return Some(bad_request(
            "invalid_commit_target",
            Some("path or resourceType+resourceName is required"),
        ));
    }
    if has_fffd([
        Some(path.as_str()),
        Some(kind.as_str()),
        Some(name.as_str()),
    ]) {
        return None;
    }
    if (kind.is_empty() || name.is_empty()) && lowercase_may_differ(&path) {
        return None;
    }
    // `commitManagedPathFromLive` maps the path before anything else; an unmapped one is a file
    // that holds several resources, or refused.
    let path_alone = kind.is_empty() && name.is_empty();
    let (kind, name) = if path_alone {
        let Some((kind, name)) = resource_key_from_managed_path(&path, "") else {
            return commit_file_response(&input, ctx, &path);
        };
        // A cut inside a surrogate pair: the original keeps the lone surrogate.
        if name.contains('\u{FFFD}') {
            return None;
        }
        (kind.to_owned(), name)
    } else {
        (kind, name)
    };
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let tx = db.conn.unchecked_transaction().ok()?;
    let outcome = commit(&input, ctx, &mctx, &kind, &name, &path)?;
    // `mirrorCommittedSkillContent` rewrites only files that exist, after the rows are in. Each
    // must open for writing before the commit: one that does not holds, and the transaction
    // rolls back.
    if let Ok((_, mirror)) = &outcome {
        for (target, _) in mirror {
            std::fs::OpenOptions::new().write(true).open(target).ok()?;
        }
    }
    tx.commit().ok()?;
    match outcome {
        Ok((resource, mirror)) => {
            // A write that still fails answers as the original's catch does, with Node's text.
            // ponytail: an errno `node_error` does not know prints as EIO.
            for (target, content) in mirror {
                if let Err(e) = std::fs::write(&target, content) {
                    let message = fs_layer_rs::node_error(&e, "open", &target);
                    return Some(bad_request("commit_resource_failed", Some(&message)));
                }
            }
            let body = if path_alone {
                json!({ "resource": resource, "resources": [resource] })
            } else {
                json!({ "resource": resource })
            };
            Some(Response::json(200, &body))
        }
        Err(message) => Some(bad_request("commit_resource_failed", Some(&message))),
    }
}

/// The answer to a commit of a whole file, in one transaction.
fn commit_file_response(input: &Input, ctx: &Ctx, path: &str) -> Option<Response> {
    if !serializers_rs::materialize::is_source_bound_commit_path(path) {
        let message = format!("Cannot map path to a resource for commit: {path}");
        return Some(bad_request("commit_resource_failed", Some(&message)));
    }
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let tx = db.conn.unchecked_transaction().ok()?;
    let resources = match commit_file(input, ctx, &mctx, path)? {
        Ok(resources) => resources,
        // Dropping the transaction leaves the library as it was.
        Err(message) => return Some(bad_request("commit_resource_failed", Some(&message))),
    };
    tx.commit().ok()?;
    Some(Response::json(
        200,
        &json!({ "resource": resources.first(), "resources": resources }),
    ))
}

/// `commitAggregateConfigFromLive`: every resource the live file holds goes into the library and
/// the profile, and the profile drops those bound to the file that it no longer holds.
fn commit_file(
    input: &Input,
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    path: &str,
) -> Option<Thrown<Vec<Value>>> {
    let profile = match profile_for(input, mctx)? {
        Ok(profile) => profile,
        Err(message) => return Some(Err(message)),
    };
    let origin = match origin_for(input, ctx)? {
        Ok(origin) => origin,
        Err(message) => return Some(Err(message)),
    };
    let leaves = |path: &str| {
        let relative = normalize_managed_path(path, Some(&origin));
        let relative = relative.strip_prefix("~/").unwrap_or(&relative);
        crate::scope_path::leaves(&origin, &db_rs::paths::posix_resolve(&origin, relative))
    };
    if leaves(path) {
        return Some(Err(crate::scope_path::outside(path)));
    }
    let scanned = match scan(input, mctx, &origin, None)? {
        Ok(scanned) => scanned,
        Err(message) => return Some(Err(message)),
    };
    let bound = |source: Option<&str>| {
        serializer_services_rs::mcp_target::source_matches_managed_path(source, path, &origin)
    };
    let committable = |kind: &str| is_material(kind) || kind == "plugin";
    let live_key = |r: &Resource| {
        if r.resource_type != "plugin" {
            return format!("{}:{}:{}", r.resource_type, r.namespace, r.name);
        }
        if r.origin_ref.is_empty() {
            return format!("plugin:{}:{}", r.namespace, r.name);
        }
        format!("plugin:{}", r.origin_ref)
    };
    let matching = filter_results(scanned, |r| bound(r.get("source").and_then(Value::as_str)));
    if let Some(source) = flat(&matching)
        .iter()
        .filter_map(|r| r.get("source").and_then(Value::as_str))
        .find(|source| leaves(source))
    {
        return Some(Err(crate::scope_path::outside(source)));
    }
    if has_fffd([Some(Value::Array(flat(&matching)).to_string().as_str())]) {
        return None;
    }
    let mut stack = match stack_resources(mctx, &profile)? {
        Ok(stack) => stack,
        Err(message) => return Some(Err(message)),
    };
    let mut live = Vec::new();
    let mut committed = Vec::new();
    if !matching.is_empty() {
        let resolved = persist(mctx, &matching, &origin)?;
        if let Err(message) = mark_dirty(mctx, &profile.id)? {
            return Some(Err(message));
        }
        for resource in resolved {
            if !committable(&resource.resource_type) {
                continue;
            }
            live.push(live_key(&resource));
            let attached = stack.iter().any(|r| {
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
            return Some(Err(format!("Could not commit resources from: {path}")));
        }
        stack = match stack_resources(mctx, &profile)? {
            Ok(stack) => stack,
            Err(message) => return Some(Err(message)),
        };
    }
    let gone = stack.iter().filter(|r| {
        committable(&r.resource_type)
            && bound(Some(r.source.as_str()))
            && !live.contains(&live_key(r))
    });
    for (i, resource) in gone.enumerate() {
        if i == 0
            && let Err(message) = mark_dirty(mctx, &profile.id)?
        {
            return Some(Err(message));
        }
        plugin_model_rs::remove_resource_from_plugin(mctx, &profile.id, &resource.id).ok()?;
    }
    Some(Ok(committed))
}

/// The attached instruction with new content, as a local snapshot.
fn update_instruction(
    mctx: &models_rs::Ctx,
    attached: Resource,
    content: String,
    origin: &str,
) -> Option<Resource> {
    let origin_ref = match attached.origin_ref.as_str() {
        "" => origin.to_owned(),
        origin_ref => origin_ref.to_owned(),
    };
    let input = models_rs::resource::UpsertResourceInput {
        resource_type: attached.resource_type,
        name: attached.name,
        namespace: attached.namespace,
        description: attached.description,
        content,
        metadata: attached.metadata,
        source: attached.source,
        origin_kind: "local_snapshot".to_owned(),
        origin_ref,
    };
    models_rs::resource::upsert_resource(mctx, &input, Some(ConflictPolicy::Overwrite), None)
        .ok()?;
    models_rs::resource::find_resource_by_key(
        mctx,
        &input.resource_type,
        &input.name,
        &input.namespace,
    )
    .ok()?
}

/// The instruction file at `path`, which must be inside `origin` once links are followed.
fn read_instruction(origin: &str, path: &str) -> Thrown<String> {
    let full = db_rs::paths::posix_resolve(origin, &normalize_managed_path(path, Some(origin)));
    let Ok(real) = std::fs::canonicalize(&full) else {
        return Err(format!("Live file not found: {path}"));
    };
    if !crate::scope_path::stays_inside(origin, &full) {
        return Err(crate::scope_path::outside(path));
    }
    match std::fs::read(&real) {
        Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Err(e) => Err(fs_layer_rs::node_error(&e, "open", &full)),
    }
}

/// A committed resource's contents and the skill files to rewrite with its content.
type Committed = (Value, Vec<(String, String)>);

/// `commitManagedResourceFromLive` with `resourceType` and `resourceName` set.
fn commit(
    input: &Input,
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    kind: &str,
    name: &str,
    path: &str,
) -> Option<Thrown<Committed>> {
    let profile = match profile_for(input, mctx)? {
        Ok(profile) => profile,
        Err(message) => return Some(Err(message)),
    };
    // Only one of the two with a `path`: `resourceKeyFromManagedPath(path)`, no root.
    let mapped;
    let (kind, name) = if kind.is_empty() || name.is_empty() {
        let Some((kind, name)) = resource_key_from_managed_path(path, "") else {
            return Some(Err(format!(
                "Cannot map path to a single resource for commit: {path}"
            )));
        };
        // A cut inside a surrogate pair: the original keeps the lone surrogate.
        if name.contains('\u{FFFD}') {
            return None;
        }
        mapped = name;
        (kind, mapped.as_str())
    } else {
        (kind, name)
    };
    let stack = match stack_resources(mctx, &profile)? {
        Ok(stack) => stack,
        Err(message) => return Some(Err(message)),
    };
    // `profileHasResource`: any type, the first match.
    let Some(attached) = stack
        .into_iter()
        .find(|r| r.resource_type == kind && r.name == name)
    else {
        return Some(Err(format!("Resource is not in profile: {kind}:{name}")));
    };
    let origin = match origin_for(input, ctx)? {
        Ok(origin) => origin,
        Err(message) => return Some(Err(message)),
    };
    let filter = if path.is_empty() {
        input.harness.as_deref()
    } else {
        None
    };
    let scanned = match scan(input, mctx, &origin, filter)? {
        Ok(scanned) => scanned,
        Err(message) => return Some(Err(message)),
    };
    let matching = filter_results(scanned, |r| {
        text(r, "type") == kind
            && text(r, "name") == name
            && (path.is_empty()
                || serializer_services_rs::mcp_target::source_matches_managed_path(
                    r.get("source").and_then(Value::as_str),
                    path,
                    &origin,
                ))
    });
    if matching.is_empty() {
        // An instruction the scan names otherwise: the file at `path` is its content.
        if !path.is_empty() && attached.resource_type == "instruction" {
            let content = match read_instruction(&origin, path) {
                Ok(content) => content,
                Err(message) => return Some(Err(message)),
            };
            if let Err(message) = mark_dirty(mctx, &profile.id)? {
                return Some(Err(message));
            }
            let updated = update_instruction(mctx, attached, content, &origin)?;
            return Some(Ok((contents(mctx, ctx, updated)?, Vec::new())));
        }
        return Some(Err(format!("Resource not found on disk: {kind}:{name}")));
    }
    if has_fffd([Some(Value::Array(flat(&matching)).to_string().as_str())]) {
        return None;
    }
    check_scan_results(&matching, persist_options(&origin)).ok()?;
    if let Err(message) = mark_dirty(mctx, &profile.id)? {
        return Some(Err(message));
    }
    let resolved = persist_scan_results(mctx, &matching, persist_options(&origin)).ok()?;
    let resource = match resolved
        .resolved
        .into_iter()
        .find(|r| r.resource_type == kind && r.name == name)
    {
        Some(resource) => resource,
        None => {
            match models_rs::resource::find_resource_by_key(mctx, kind, name, &attached.namespace)
                .ok()?
            {
                Some(resource) => resource,
                None => return Some(Err(format!("Could not commit resource: {kind}:{name}"))),
            }
        }
    };
    let mut mirror = Vec::new();
    if resource.resource_type == "skill" {
        let placements =
            serializers_rs::shared_emit_paths::collect_managed_skill_placements(mctx, &origin);
        for dir in placements.get(&resource.name).into_iter().flatten() {
            let full =
                db_rs::paths::posix_resolve(&origin, &format!("{dir}{}/SKILL.md", resource.name));
            if std::path::Path::new(&full).exists() {
                mirror.push((full, resource.content.clone()));
            }
        }
    }
    let contents = contents(mctx, ctx, resource)?;
    Some(Ok((contents, mirror)))
}

/// `resolvePluginSelector` and `isProfilePlugin`, with the original's messages.
fn profile_for(input: &Input, mctx: &models_rs::Ctx) -> Option<Thrown<plugin_model_rs::Plugin>> {
    if has_fffd([
        Some(input.selector.as_str()),
        input.project_path.as_deref(),
        input.harness.as_deref(),
    ]) {
        return None;
    }
    let Some(profile) = plugin_model_rs::resolve_plugin_selector(mctx, &input.selector).ok()?
    else {
        return Some(Err(format!("Profile not found: {}", input.selector)));
    };
    if !plugin_model_rs::profile::is_profile_plugin(&profile) {
        return Some(Err(format!(
            "Plugin \"{}\" is not tagged as a profile",
            profile.name
        )));
    }
    Some(Ok(profile))
}

/// `mergePluginsForApply(collectProfilePluginIds(profile)).resources`. A missing local
/// dependency is thrown with the original's message; any other failure holds.
pub(crate) fn stack_resources(
    mctx: &models_rs::Ctx,
    profile: &plugin_model_rs::Plugin,
) -> Option<Thrown<Vec<Resource>>> {
    let ids = match plugin_model_rs::profile::collect_profile_plugin_ids(mctx, profile) {
        Ok(ids) => ids,
        Err(e) if e.starts_with("Missing local plugin dependency ") => return Some(Err(e)),
        Err(_) => return None,
    };
    let merged = plugin_model_rs::apply_merge::merge_plugins_for_apply(mctx, &ids).ok()?;
    Some(Ok(merged
        .resources
        .into_iter()
        .map(|r| r.resource)
        .collect()))
}

/// `resolve(projectPath)` or `resolveHomeRoot()`; a relative path holds.
fn origin_for(input: &Input, ctx: &Ctx) -> Option<Thrown<String>> {
    if input.project {
        let path = input.project_path.as_deref()?;
        if !path.starts_with('/') {
            return None;
        }
        return Some(Ok(db_rs::paths::posix_resolve("/", path)));
    }
    // `resolveHomeRoot()` is the raw HOME: one that `resolve` would rewrite (`/home/u/`,
    // `/home//u`) keys the rows and the mirror lookup by a path this does not use.
    let home = crate::health::resolve_home_root_in(ctx.env);
    if !home.starts_with('/') || db_rs::paths::posix_resolve("/", &home) != home {
        return None;
    }
    Some(Ok(home))
}

/// `scanProject(origin)`, or `scanHomeDefaults(harness ? resolveRegisteredScanTargets(harness)[0]
/// : undefined, origin)`.
fn scan(
    input: &Input,
    mctx: &models_rs::Ctx,
    origin: &str,
    harness: Option<&str>,
) -> Option<Thrown<Vec<ScanResult>>> {
    if input.project {
        return Some(Ok(serializers_rs::scanner::scan_project(
            mctx, origin, None,
        )
        .ok()?));
    }
    let filter = match harness {
        None => None,
        Some(harness) => match scan_targets(mctx, Some(harness), origin)? {
            Ok(targets) => targets.into_iter().next(),
            Err(message) => return Some(Err(message)),
        },
    };
    let (results, _warnings) =
        serializers_rs::scanner::scan_home_defaults(mctx, filter.as_deref(), origin).ok()?;
    Some(Ok(results
        .into_iter()
        .map(|r| ScanResult {
            platform_id: r.platform_id,
            resources: r.resources,
        })
        .collect()))
}

/// `resolveRegisteredScanTargets(harness)`, never empty.
pub(crate) fn scan_targets(
    mctx: &models_rs::Ctx,
    harness: Option<&str>,
    home: &str,
) -> Option<Thrown<Vec<String>>> {
    use apm_rs::targets::{
        TargetError, assert_supported_harness_targets, parse_platform_filter,
        unique_harness_targets,
    };
    let supported = |targets: Vec<String>| -> Option<Thrown<Vec<String>>> {
        match assert_supported_harness_targets(&targets) {
            Ok(()) => Some(Ok(targets)),
            Err(TargetError::Unsupported(message)) => Some(Err(message)),
            Err(TargetError::Flag(_)) => None,
        }
    };
    let explicit = unique_harness_targets(&parse_platform_filter(harness).unwrap_or_default());
    if !explicit.is_empty() {
        return supported(explicit);
    }
    let registered = models_rs::harness::get_harness_preference(mctx)
        .ok()?
        .map(|pref| models_rs::harness::normalize_registered_harnesses(&pref.registered_harnesses))
        .unwrap_or_default();
    if !registered.is_empty() {
        return supported(registered);
    }
    let detected = serializers_rs::scanner::detect_home_platforms(home).ok()?;
    if detected.is_empty() {
        return Some(Err(
            "No harnesses configured. Run ht harness set or pass --harness <slugs>.".to_owned(),
        ));
    }
    Some(Ok(detected.into_iter().map(|p| p.platform_id).collect()))
}

/// What `resolveUntrackedScanResults` gives: the origin, the not-staged scan results and the
/// profile's tracked material resources (`trackedResourceMap`).
pub(crate) struct Untracked {
    pub(crate) origin: String,
    pub(crate) results: Vec<ScanResult>,
    pub(crate) tracked: Vec<(String, Resource)>,
}

/// `trackedResourceMap`, then `resolveUntrackedScanResults` in `not-staged` mode.
pub(crate) fn untracked_scan(
    input: &Input,
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    profile: &plugin_model_rs::Plugin,
) -> Option<Thrown<Untracked>> {
    let tracked: Vec<(String, Resource)> = match stack_resources(mctx, profile)? {
        Ok(stack) => stack
            .into_iter()
            .filter(|r| is_material(&r.resource_type))
            .map(|r| (format!("{}:{}", r.resource_type, r.name), r))
            .collect(),
        Err(message) => return Some(Err(message)),
    };
    let origin = match origin_for(input, ctx)? {
        Ok(origin) => origin,
        Err(message) => return Some(Err(message)),
    };
    let scanned = match scan(input, mctx, &origin, input.harness.as_deref())? {
        Ok(scanned) => scanned,
        Err(message) => return Some(Err(message)),
    };
    let platforms: Vec<String> = scanned.iter().map(|r| r.platform_id.clone()).collect();
    let target = if input.project {
        SerializerTarget::Project
    } else {
        SerializerTarget::Global
    };
    let owned = profile_owned_paths(mctx, &input.selector, &origin, &platforms, target).ok()?;
    // `filterScanResultsToNotStaged`.
    let mut results = Vec::new();
    for result in scanned {
        let mut resources = Vec::new();
        for resource in result.resources {
            let kind = text(&resource, "type");
            if !is_material(kind) {
                continue;
            }
            let key = format!("{kind}:{}", text(&resource, "name"));
            let found = tracked.iter().find(|(k, _)| *k == key).map(|(_, r)| r);
            if let Some(found) = found
                && !live_differs_from_tracked(&resource, found)?
            {
                continue;
            }
            let source = match resource.get("source") {
                None | Some(Value::Null) => "",
                Some(Value::String(s)) => s,
                Some(_) => return None,
            };
            let source_path = normalize_managed_path(source, Some(&origin));
            if !source_path.is_empty()
                && owned.contains(&source_path)
                && !is_merged_container(kind, source, &origin)
                && found.is_none()
            {
                continue;
            }
            resources.push(resource);
        }
        if !resources.is_empty() {
            results.push(ScanResult {
                platform_id: result.platform_id,
                resources,
            });
        }
    }
    // A name the scan read lossily would import another resource.
    if Value::Array(flat(&results))
        .to_string()
        .contains('\u{FFFD}')
    {
        return None;
    }
    Some(Ok(Untracked {
        origin,
        results,
        tracked,
    }))
}

fn flat(results: &[ScanResult]) -> Vec<Value> {
    results.iter().flat_map(|r| r.resources.clone()).collect()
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

/// `filterScanResultsForResourceKeys`.
fn filter_keys(results: Vec<ScanResult>, keep: impl Fn(&str) -> bool) -> Vec<ScanResult> {
    filter_results(results, |r| {
        keep(&format!("{}:{}", text(r, "type"), text(r, "name")))
    })
}

/// `liveDiffersFromTracked`; `None` where the original would throw or print the metadata in a
/// way this does not.
fn live_differs_from_tracked(live: &Value, tracked: &Resource) -> Option<bool> {
    // `isLiveLibraryRef` reads a property of the metadata: `null` throws.
    match &tracked.metadata {
        Value::Null => return None,
        m if m.get("content_status") == Some(&json!("live")) => return Some(false),
        _ => {}
    }
    let field = |key: &str| match live.get(key) {
        None | Some(Value::Null) => Some(""),
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => None,
    };
    let live_print = fingerprint(
        field("description")?,
        field("content")?,
        live.get("metadata"),
    )?;
    let tracked_print = fingerprint(
        &tracked.description,
        &tracked.content,
        Some(&tracked.metadata),
    )?;
    Some(live_print != tracked_print)
}

/// `materialFingerprint`.
fn fingerprint(description: &str, content: &str, metadata: Option<&Value>) -> Option<String> {
    let metadata = match metadata {
        // `JSON.stringify` prints integer-like keys first, at every depth; `stringify` keeps
        // insertion order, so such metadata is not compared here.
        Some(m @ Value::Object(_)) if has_integer_like_key(m) => return None,
        // `{ ...array }` spreads index keys: not ported.
        Some(Value::Array(_)) => return None,
        Some(Value::Object(map)) => {
            let mut map = map.clone();
            map.shift_remove("content_status");
            Value::Object(map)
        }
        // `!metadata || typeof metadata !== "object"`; a string spreads nothing either way.
        _ => json!({}),
    };
    Some(format!(
        "{}\n{}\n{}",
        trim(description),
        trim(&content.replace("\r\n", "\n")),
        emit_rs::json::stringify(&metadata, "")
    ))
}

/// Whether an object key at any depth is an array index, which `JSON.stringify` prints first.
fn has_integer_like_key(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(k, v)| {
            let index = k == "0"
                || (!k.starts_with('0')
                    && k.bytes().all(|b| b.is_ascii_digit())
                    && k.parse::<u64>().is_ok_and(|n| n < u64::from(u32::MAX)));
            index || has_integer_like_key(v)
        }),
        Value::Array(items) => items.iter().any(has_integer_like_key),
        _ => false,
    }
}

fn persist_options(origin: &str) -> PersistScanOptions<'_> {
    PersistScanOptions {
        conflict_policy: Some(ConflictPolicy::Overwrite),
        namespace: None,
        origin_ref: Some(origin),
    }
}

/// `persistScanResults(results, { conflictPolicy: "overwrite", originRef })`, checked first.
pub(crate) fn persist(
    mctx: &models_rs::Ctx,
    results: &[ScanResult],
    origin: &str,
) -> Option<Vec<Resource>> {
    check_scan_results(results, persist_options(origin)).ok()?;
    Some(
        persist_scan_results(mctx, results, persist_options(origin))
            .ok()?
            .resolved,
    )
}

/// `markPluginDirty`: a frozen profile throws the original's message; other failures hold.
fn mark_dirty(mctx: &models_rs::Ctx, plugin_id: &str) -> Option<Thrown<()>> {
    match plugin_model_rs::versioning::mark_plugin_dirty(mctx, plugin_id) {
        Ok(()) => Some(Ok(())),
        Err(e) if e.ends_with(" is frozen and cannot be marked dirty") => Some(Err(e)),
        Err(_) => None,
    }
}

/// `addResourceToPlugin(profile, resource, diskCaptureHarnessScope(resource))`.
fn attach(mctx: &models_rs::Ctx, plugin_id: &str, resource: &Resource) -> Option<()> {
    let scope =
        harness_scope_rs::port::disk_capture_harness_scope(serde_json::to_value(resource).ok()?)
            .ok()?;
    plugin_model_rs::add_resource_to_plugin(mctx, plugin_id, &resource.id, Some(&scope)).ok()
}

/// `toContentsResource(resource)`.
pub(crate) fn contents(mctx: &models_rs::Ctx, ctx: &Ctx, resource: Resource) -> Option<Value> {
    crate::profile_detail::to_contents_resource(mctx, ctx, &AttachedResource::from(resource))
}

#[cfg(test)]
mod tests {
    #[test]
    fn metadata_with_index_keys_is_not_compared() {
        let print = |m: serde_json::Value| fingerprint("d", "c", Some(&m));
        assert!(print(serde_json::json!({"a": 1, "b": {"c": [1]}})).is_some());
        assert!(print(serde_json::json!({"a": 1, "1": 2})).is_none());
        assert!(print(serde_json::json!({"a": {"0": true}})).is_none());
        assert!(print(serde_json::json!({"a": [{"7": 1}]})).is_none());
        assert!(print(serde_json::json!({"01": 1, "4294967295": 2})).is_some());
    }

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
            print(json!({"content_status": "live", "b": 1.0, "a": [1]})).unwrap(),
            "d\na\nb\n{\"b\":1,\"a\":[1]}"
        );
        assert_eq!(print(json!("x")).unwrap(), "d\na\nb\n{}");
        assert_eq!(print(json!([1])), None);
        assert_eq!(fingerprint("", "", None).unwrap(), "\n\n{}");
    }

    /// Holds come before the first write: nothing on disk or in the library changes.
    #[test]
    fn holds_touch_nothing() {
        let root = std::env::temp_dir().join(format!("agent-rs-add-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let skill = home.join(".claude/skills/alpha/SKILL.md");
        std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
        std::fs::write(&skill, "---\nname: alpha\n---\n\nA.\n").unwrap();
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        crate::boot::boot(&env).unwrap();
        let db = rusqlite::Connection::open(home.join(".harnesstap/harnesstap.db")).unwrap();
        db.execute_batch(
            "INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, \
             tags, dirty, created_at, updated_at) VALUES ('01JDT000000000000000000001', 'work', \
             '1.0.0', '', '', 'authored', '', '[\"profile\"]', 0, '', '');",
        )
        .unwrap();
        let rows = |db: &rusqlite::Connection| -> (i64, i64) {
            let count = |sql: &str| db.query_row(sql, [], |r| r.get(0)).unwrap();
            (
                count("SELECT count(*) FROM resources"),
                count("SELECT count(*) FROM plugin_resources"),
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
        let post = |name: &str, route: &str, body: &str| Request {
            method: "POST".into(),
            target: format!("/v1/profiles/{name}/{route}"),
            headers: vec![("Authorization".into(), "Bearer t".into())],
            body: body.as_bytes().to_vec(),
        };
        let alpha = r#""resourceType":"skill","resourceName":"alpha""#;
        let held = [
            post(
                "%E0",
                "add-resource",
                &format!(r#"{{"scope":"home",{alpha}}}"#),
            ),
            post("w\u{FFFD}", "add-all-resources", r#"{"scope":"home"}"#),
            post(
                "work",
                "add-resource",
                r#"{"scope":"home","resourceType":"skill","resourceName":"\ud800"}"#,
            ),
            post(
                "work",
                "add-all-resources",
                r#"{"scope":"project","projectPath":"rel"}"#,
            ),
            // Lowercase the original may compute otherwise.
            post(
                "work",
                "commit-resource",
                r#"{"scope":"home","path":".claude/skills/\ua7dd/SKILL.md"}"#,
            ),
            post(
                "work",
                "commit-resource",
                r#"{"scope":"home","path":".claude/skills/a\ud837\udf40/SKILL.md","resourceType":"skill"}"#,
            ),
            // `İ` lowers to two units, so the cut splits the emoji's surrogate pair.
            post(
                "work",
                "commit-resource",
                r#"{"scope":"home","path":"\u0130/.claude/skills/\ud83d\ude00/SKILL.md"}"#,
            ),
            post(
                "work",
                "commit-resource",
                r#"{"scope":"home","path":"\u0130/.claude/skills/\ud83d\ude00/SKILL.md","resourceType":"skill"}"#,
            ),
        ];
        for (i, request) in held.iter().enumerate() {
            assert!(crate::handle(request, &ctx).is_none(), "held request {i}");
        }
        assert_eq!(rows(&db), before);
        // A path no resource is bound to, one that holds none, and one outside the home.
        for (path, status) in [("x", 400), ("~/.claude/CLAUDE.md", 200), ("../x.md", 400)] {
            let body = format!(r#"{{"scope":"home","path":"{path}"}}"#);
            let answered = crate::handle(&post("work", "commit-resource", &body), &ctx).unwrap();
            assert_eq!(answered.status, status, "{path}");
        }
        assert_eq!(rows(&db), before);
        let added = crate::handle(
            &post(
                "work",
                "add-resource",
                &format!(r#"{{"scope":"home",{alpha}}}"#),
            ),
            &ctx,
        )
        .unwrap();
        assert_eq!(added.status, 200);
        // The boot already imported the skill: the add attaches it.
        assert_eq!(rows(&db), (before.0, before.1 + 1));
        // A mirror target that cannot be written holds before the commit: no row changes.
        let mirror = home.join(".agents/skills/alpha/SKILL.md");
        std::fs::create_dir_all(mirror.parent().unwrap()).unwrap();
        std::fs::write(&mirror, "old").unwrap();
        db.execute_batch(&format!(
            "INSERT INTO resource_materializations (id, resource_id, scope, root_path, \
             platform_id, path, action, ownership_key, generated_hash, created_at, updated_at) \
             SELECT 'm1', id, 'global', '{home_str}', 'codex', '.agents/skills/alpha/SKILL.md', \
             'delete-file', 'skill:alpha', 'h', '', '' FROM resources \
             WHERE type = 'skill' AND name = 'alpha'",
        ))
        .unwrap();
        std::fs::write(&skill, "---\nname: alpha\n---\n\nB.\n").unwrap();
        let library = |db: &rusqlite::Connection| -> String {
            db.query_row(
                "SELECT (SELECT group_concat(content || updated_at) FROM resources) || \
                 (SELECT group_concat(dirty) FROM plugins)",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        let snapshot = library(&db);
        let set_mode = |mode: u32| {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&mirror, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let commit_alpha = || {
            crate::handle(
                &post(
                    "work",
                    "commit-resource",
                    r#"{"scope":"home","path":"~/.claude/skills/alpha/SKILL.md"}"#,
                ),
                &ctx,
            )
        };
        set_mode(0o444);
        assert!(commit_alpha().is_none());
        assert_eq!(library(&db), snapshot);
        assert_eq!(std::fs::read_to_string(&mirror).unwrap(), "old");
        set_mode(0o644);
        let committed = crate::handle(
            &post(
                "work",
                "commit-resource",
                r#"{"scope":"home","path":"~/.claude/skills/alpha/SKILL.md"}"#,
            ),
            &ctx,
        )
        .unwrap();
        assert_eq!(committed.status, 200);
        let body: Value = serde_json::from_slice(&committed.body).unwrap();
        assert_eq!(body["resources"][0], body["resource"]);
        assert_ne!(library(&db), snapshot);
        assert!(std::fs::read_to_string(&mirror).unwrap().contains("B."));
        let _ = std::fs::remove_dir_all(&root);
    }
}
