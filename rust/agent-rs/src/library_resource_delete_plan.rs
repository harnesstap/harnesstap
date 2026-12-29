//! `GET /v1/library/resources/:selector/delete-plan` (`handleDeletePlan` in
//! `src/agent/parity-handlers/resource-mutate.ts`, `planResourceDiskDeletion` in
//! `src/services/resource-disk-cleanup.ts`). Read only: it lists what a disk delete would
//! remove, edit or refuse, and never touches a file.

use std::fs;

use fs_layer_rs::hash::hash_generated_content;
use models_rs::resource::{ResolveMode, Resource, ResourceLookup};
use serde_json::{Value, json};
use serializer_services_rs::mcp_target::is_claude_local_mcp_resource;
use serializers_rs::js::{dirname, resolve};
use serializers_rs::materialize::is_cursor_host_managed_skills_path;

use crate::auth::require_agent_bearer_auth;
use crate::boot::{model, open_library};
use crate::health::resolve_home_root_in;
use crate::library_resource_files::{
    decode_uri_component, invalid_selector, lookup, not_found, parse_untracked_selector,
};
use crate::{Ctx, Request, Response};
use serializers_rs::host_config_strip::{UNIDENTIFIED, is_portable, try_edit_aggregate_content};

const HASH_MISMATCH: &str = "Modified file is protected";
const ESCAPES_ROOT: &str = "Path escapes declared root";
const ROOT_DIRECTORY: &str = "Refusing to delete root directory";
const NOT_READABLE: &str = "Path is not a readable file";
const OWNED_SKILL_FILE: &str = "Owned skill file";

/// One place a resource may live on disk, before it is judged.
#[derive(Clone)]
struct Candidate {
    scope: String,
    project_id: Option<String>,
    project_name: Option<String>,
    root_path: String,
    path: String,
    relative_path: Option<String>,
    action: String,
    ownership_key: String,
    generated_hash: String,
    from_ledger: bool,
}

/// `None`: the original answers (a `plugin` resource, whose install trees the port does not
/// resolve; a scan or read the port cannot repeat exactly; a library that cannot be read).
pub(crate) fn handle_library_resource_delete_plan(
    request: &Request,
    raw_selector: &str,
    ctx: &Ctx,
) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    // decodeSelector: a malformed escape keeps the raw text.
    let selector = decode_uri_component(raw_selector).unwrap_or_else(|| raw_selector.to_owned());
    let trimmed = emit_rs::js::trim(&selector);
    if trimmed.is_empty() {
        return Some(invalid_selector());
    }
    if parse_untracked_selector(trimmed).is_some()
        || crate::codync_skills::parse_selector(trimmed).is_some()
    {
        return Some(not_found(&format!("Resource not found: {trimmed}")));
    }
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let resource = match lookup(&mctx, trimmed)? {
        Ok(resource) => resource,
        Err(answer) => return Some(answer),
    };
    if resource.resource_type == "plugin" {
        return None;
    }
    // planResourceDiskDeletion looks the resource up again by id, which only an id that is a
    // ULID finds; the original then fails, and its error answer is not ported.
    if !matches!(
        models_rs::resource::resolve_resource(&mctx, &resource.id, ResolveMode::Display).ok()?,
        ResourceLookup::Found { .. }
    ) {
        return None;
    }
    let home = resolve_home_root_in(ctx.env);
    let mut plan = plan_resource_disk_deletion(&mctx, &resource, &home)?;
    protect_codync_locations(&mut plan, ctx);
    Some(Response::json(200, &plan))
}

/// Codync owns its skills folder. A disk delete may remove harness copies, never those files.
pub(crate) fn protect_codync_locations(plan: &mut Value, ctx: &Ctx) {
    let Some(locations) = plan.get_mut("locations").and_then(Value::as_array_mut) else {
        return;
    };
    let mut blocked = false;
    for location in locations.iter_mut() {
        let Some(path) = location.get("path").and_then(Value::as_str) else {
            continue;
        };
        if crate::codync_skills::protects_disk_delete(path, ctx) {
            location["action"] = json!("protected");
            location["reason"] = json!("Codync skills are read and import only");
            blocked = true;
        }
    }
    if !blocked {
        return;
    }
    if let Some(blockers) = plan.get_mut("blockers").and_then(Value::as_array_mut) {
        let reason = json!("Codync skills are read and import only");
        if !blockers.iter().any(|b| b == &reason) {
            blockers.push(reason);
        }
    }
    plan["can_delete_from_disk"] = json!(false);
}

/// `planResourceDiskDeletion` for a resource that is not a `plugin`.
pub(crate) fn plan_resource_disk_deletion(
    mctx: &models_rs::Ctx,
    resource: &Resource,
    home: &str,
) -> Option<Value> {
    let mut candidates: Vec<Candidate> = Vec::new();
    collect_ledger_candidates(mctx, resource, home, &mut candidates)?;
    collect_source_candidates(resource, home, &mut candidates);
    collect_discovery_candidates(mctx, resource, home, &mut candidates)?;

    let mut locations = Vec::new();
    for candidate in &candidates {
        locations.push(evaluate_candidate(candidate, resource)?);
    }
    locations.sort_by(|a, b| collate_rs::locale_compare(&a.path, &b.path));

    let mut blockers: Vec<&str> = Vec::new();
    let mut confirmations: Vec<&str> = Vec::new();
    for location in &locations {
        if location.action == "protected" && !blockers.contains(&location.reason) {
            blockers.push(location.reason);
        }
        if location.reason == HASH_MISMATCH && !confirmations.contains(&location.reason) {
            confirmations.push(location.reason);
        }
    }
    let wire: Vec<Value> = locations.iter().map(Location::wire).collect();
    Some(json!({
        "resource": {
            "id": resource.id,
            "type": resource.resource_type,
            "name": resource.name,
            "namespace": resource.namespace,
        },
        "locations": wire,
        "blockers": blockers,
        "confirmations": confirmations,
        "can_delete_from_disk": blockers.is_empty(),
    }))
}

/// `upsertCandidate`: one per resolved path. A ledger row beats a found file, and a found file
/// beats the resource's own source.
fn upsert(candidates: &mut Vec<Candidate>, candidate: Candidate) {
    let key = resolve(&[&candidate.path]);
    let Some(existing) = candidates.iter_mut().find(|c| resolve(&[&c.path]) == key) else {
        candidates.push(candidate);
        return;
    };
    if candidate.from_ledger && !existing.from_ledger {
        *existing = candidate;
        return;
    }
    // A ledger row's scope is `global` or `project`, never `source`, so nothing found replaces it.
    if existing.scope == "source" && candidate.scope != "source" {
        *existing = candidate;
    }
}

/// `collectLedgerCandidates`: what the apply ledger says it wrote.
fn collect_ledger_candidates(
    mctx: &models_rs::Ctx,
    resource: &Resource,
    home: &str,
    candidates: &mut Vec<Candidate>,
) -> Option<()> {
    for row in
        models_rs::resource_materialization::list_resource_materializations(mctx, &resource.id)
            .ok()?
    {
        let absolute = to_absolute_under_root(&row.root_path, &row.path, home);
        let project_id = row.project_id.filter(|id| !id.is_empty());
        let project_name = match &project_id {
            Some(id) => models_rs::project::get_project(mctx, id)
                .ok()?
                .map(|p| p.name),
            None => None,
        };
        // Only the Cursor host-managed check reads `relative_path`. Derived from the resolved
        // path it can never match where the path does not, so only a recorded relative path,
        // kept as written, is worth carrying.
        let relative_path = (!os_rs::is_absolute(&row.path)).then(|| row.path.clone());
        upsert(
            candidates,
            Candidate {
                scope: row.scope,
                project_id,
                project_name,
                root_path: row.root_path,
                path: absolute,
                relative_path,
                action: row.action,
                ownership_key: row.ownership_key,
                generated_hash: row.generated_hash,
                from_ledger: true,
            },
        );
    }
    Some(())
}

fn ownership_key(resource: &Resource) -> String {
    models_rs::resource::format_resource_selector(
        &resource.resource_type,
        &resource.name,
        &resource.namespace,
        true,
    )
}

/// `collectSourceCandidates`: the resource's `source` and `origin_ref`, where they exist.
fn collect_source_candidates(resource: &Resource, home: &str, candidates: &mut Vec<Candidate>) {
    for raw in [&resource.source, &resource.origin_ref] {
        if raw.is_empty() || raw == "manual" {
            continue;
        }
        let absolute = expand_user_path(raw, home);
        if !exists(&absolute) {
            continue;
        }
        let root_path = dirname(&absolute);
        upsert(
            candidates,
            Candidate {
                scope: "source".into(),
                project_id: None,
                project_name: None,
                relative_path: None,
                action: infer_action_from_path(&absolute).into(),
                root_path,
                path: absolute,
                ownership_key: ownership_key(resource),
                generated_hash: String::new(),
                from_ledger: false,
            },
        );
    }
}

/// `collectDiscoveryCandidates`: every harness's global scan, then each known project's scan.
fn collect_discovery_candidates(
    mctx: &models_rs::Ctx,
    resource: &Resource,
    home: &str,
    candidates: &mut Vec<Candidate>,
) -> Option<()> {
    for platform_id in platforms_rs::get_platform_ids() {
        let serializer =
            serializers_rs::platform_serializers::get_platform_serializer(platform_id).ok()?;
        for entry in serializer.scan_global(home).ok()? {
            if let Some(path) = discovered_path(&entry, resource, home, home)? {
                upsert(
                    candidates,
                    found("global", None, None, home, path, resource),
                );
            }
        }
    }
    for project in models_rs::project::list_projects(mctx).ok()? {
        // An empty `local_path` never exists either.
        if !exists(&project.local_path) {
            continue;
        }
        for platform_id in harness_rs::scanner::detect_platforms(&project.local_path) {
            let scan =
                serializers_rs::scanner::scan_platform(mctx, platform_id, &project.local_path)
                    .ok()?;
            for entry in scan.resources {
                if let Some(path) = discovered_path(&entry, resource, &project.local_path, home)? {
                    upsert(
                        candidates,
                        found(
                            "project",
                            Some(project.id.clone()),
                            Some(project.name.clone()),
                            &project.local_path,
                            path,
                            resource,
                        ),
                    );
                }
            }
        }
    }
    Some(())
}

fn found(
    scope: &str,
    project_id: Option<String>,
    project_name: Option<String>,
    root: &str,
    path: String,
    resource: &Resource,
) -> Candidate {
    Candidate {
        scope: scope.into(),
        project_id,
        project_name,
        root_path: root.to_owned(),
        relative_path: None,
        action: infer_action_from_path(&path).into(),
        path,
        ownership_key: ownership_key(resource),
        generated_hash: String::new(),
        from_ledger: false,
    }
}

/// A scanned entry's existing path when it is this resource (`matchesResource`) and has a real
/// source. `None` hands back a field the port does not read the same way.
fn discovered_path(
    entry: &Value,
    resource: &Resource,
    root: &str,
    home: &str,
) -> Option<Option<String>> {
    let text = |key: &str| -> Option<Option<&str>> {
        match entry.get(key) {
            None | Some(Value::Null) => Some(None),
            Some(Value::String(s)) => Some(Some(s.as_str())),
            Some(_) => None,
        }
    };
    if text("type")? != Some(resource.resource_type.as_str())
        || text("name")? != Some(resource.name.as_str())
        || text("namespace")?.unwrap_or("") != resource.namespace
    {
        return Some(None);
    }
    if let Some(hash) = text("content_hash")?
        && !hash.is_empty()
        && !resource.content_hash.is_empty()
        && hash != resource.content_hash
    {
        return Some(None);
    }
    let source = match text("source")? {
        Some(s) if !s.is_empty() && s != "manual" => s,
        _ => return Some(None),
    };
    let absolute = to_absolute_under_root(root, source, home);
    Some(exists(&absolute).then_some(absolute))
}

/// `inferActionFromPath` for a resource that is not a `plugin`. Its first rule (a skill's
/// `SKILL.md` is a file to delete) gives what the last one does anyway.
fn infer_action_from_path(path: &str) -> &'static str {
    if path.ends_with("mcp.json")
        || path.ends_with("hooks.json")
        || path.ends_with("installed_plugins.json")
    {
        return "edit-file";
    }
    "delete-file"
}

/// `expandUserPath`.
fn expand_user_path(value: &str, home: &str) -> String {
    let trimmed = emit_rs::js::trim(value);
    if trimmed == "~" {
        return resolve(&[home]);
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        return resolve(&[&serializers_rs::js::join(&[home, rest])]);
    }
    resolve(&[trimmed])
}

/// `toAbsoluteUnderRoot`.
fn to_absolute_under_root(root: &str, value: &str, home: &str) -> String {
    if value == "~" || value.starts_with("~/") {
        return expand_user_path(value, home);
    }
    if os_rs::is_absolute(value) {
        return resolve(&[value]);
    }
    resolve(&[root, value])
}

fn exists(path: &str) -> bool {
    std::path::Path::new(path).exists()
}

/// `realpathSync`: `Some(None)` where it throws, `None` for a path that is not UTF-8.
fn realpath(path: &str) -> Option<Option<String>> {
    match os_rs::canonicalize(path) {
        Ok(real) => real.into_os_string().into_string().ok().map(Some),
        Err(_) => Some(None),
    }
}

/// `${root}${sep}` prefix test of the original, `/` included.
fn inside(root: &str, path: &str) -> bool {
    path == root || path.starts_with(&format!("{root}/"))
}

/// `isPathInsideRoot`.
fn is_path_inside_root(root: &str, path: &str) -> bool {
    inside(&resolve(&[root]), &resolve(&[path]))
}

/// `assertSafeAbsolutePath` as a test: inside the root lexically and after symlinks.
fn is_safe_absolute_path(root: &str, path: &str) -> Option<bool> {
    if !is_path_inside_root(root, path) {
        return Some(false);
    }
    let resolved_root = if exists(root) {
        match realpath(root)? {
            Some(real) => real,
            None => return Some(false),
        }
    } else {
        resolve(&[root])
    };
    let full = resolve(&[path]);
    if exists(&full) {
        match realpath(&full)? {
            Some(real) if inside(&resolved_root, &real) => {}
            _ => return Some(false),
        }
    }
    let mut probe = dirname(&full);
    while !exists(&probe) {
        let parent = dirname(&probe);
        if parent == probe {
            return Some(false);
        }
        probe = parent;
    }
    Some(matches!(realpath(&probe)?, Some(real) if inside(&resolved_root, &real)))
}

/// `readTextIfExists`: a regular file (not through a symlink), decoded as UTF-8.
fn read_text_if_exists(path: &str) -> Option<String> {
    // `existsSync` then `lstat`: a missing path or a broken link fails `lstat` or is no file.
    if !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    fs::read(path)
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

/// One judged location of the plan (`ResourceDeleteLocation`).
struct Location {
    candidate: Candidate,
    path: String,
    action: &'static str,
    reason: &'static str,
}

impl Location {
    fn wire(&self) -> Value {
        let c = &self.candidate;
        json!({
            "scope": c.scope,
            "project_id": c.project_id,
            "project_name": c.project_name,
            "root_path": c.root_path,
            "path": self.path,
            "ownership_key": c.ownership_key,
            "action": self.action,
            "reason": self.reason,
        })
    }
}

/// The edit check of a shared config, `None` where the port cannot answer as the original.
fn aggregate_edit(content: &str, resource: &Resource) -> Option<Result<(), &'static str>> {
    is_portable(content, resource)
        .then(|| try_edit_aggregate_content(content, resource, &|_| true).map(|_| ()))
}

/// `evaluateCandidate`. `None` hands back.
fn evaluate_candidate(candidate: &Candidate, resource: &Resource) -> Option<Location> {
    let at = |path: &str, action: &'static str, reason: &'static str| Location {
        candidate: candidate.clone(),
        path: path.to_owned(),
        action,
        reason,
    };
    let here = |action, reason| at(&candidate.path, action, reason);
    let path = candidate.path.as_str();
    let root = candidate.root_path.as_str();
    let hash_changed = |content: &str| {
        !candidate.generated_hash.is_empty()
            && hash_generated_content(content) != candidate.generated_hash
    };

    if !is_safe_absolute_path(root, path)? {
        return Some(here("protected", ESCAPES_ROOT));
    }
    // The original refuses a folder delete of the root here. The root never gets this far, its
    // parent failing the check above, except `/`, which the folder branch below refuses alike.
    if !exists(path) {
        return Some(here("protected", "Path no longer exists"));
    }
    let claude_local = json!({"source": resource.source, "metadata": resource.metadata});
    if is_claude_local_mcp_resource(&claude_local) {
        return Some(here(
            "protected",
            "Claude local-scope MCP is inventory-only",
        ));
    }
    if is_cursor_host_managed_skills_path(path)
        || candidate
            .relative_path
            .as_deref()
            .is_some_and(is_cursor_host_managed_skills_path)
    {
        return Some(here(
            "protected",
            "Cursor host-managed skills are inventory-only",
        ));
    }

    if candidate.action == "delete-file" {
        let Some(content) = read_text_if_exists(path) else {
            return Some(here("protected", NOT_READABLE));
        };
        if !candidate.generated_hash.is_empty() {
            if hash_changed(&content) {
                return Some(here("delete-file", HASH_MISMATCH));
            }
        } else if !candidate.from_ledger {
            if path.ends_with("mcp.json")
                || path.ends_with(".claude.json")
                || path.ends_with("hooks.json")
            {
                return Some(match aggregate_edit(&content, resource)? {
                    Ok(()) => here("edit-file", "Surgical edit of shared source file"),
                    Err(reason) => here("protected", reason),
                });
            }
            if resource.resource_type == "skill" && path.ends_with("SKILL.md") {
                return Some(here("delete-file", OWNED_SKILL_FILE));
            }
            return Some(here("protected", UNIDENTIFIED));
        }
        return Some(here(
            "delete-file",
            "Standalone file matches recorded content",
        ));
    }

    let skill_md = path.ends_with("/SKILL.md");
    if candidate.action == "delete-directory" && resource.resource_type == "skill" && skill_md {
        let Some(content) = read_text_if_exists(path) else {
            return Some(here("protected", NOT_READABLE));
        };
        if hash_changed(&content) {
            return Some(here("delete-file", HASH_MISMATCH));
        }
        return Some(here("delete-file", OWNED_SKILL_FILE));
    }

    if candidate.action == "delete-directory" {
        let dir = if skill_md {
            dirname(path)
        } else {
            path.to_owned()
        };
        if !is_path_inside_root(root, &dir) {
            return Some(here("protected", ESCAPES_ROOT));
        }
        if resolve(&[&dir]) == resolve(&[root]) {
            return Some(here("protected", ROOT_DIRECTORY));
        }
        if let Some(content) = read_text_if_exists(path)
            && hash_changed(&content)
        {
            return Some(at(&dir, "delete-directory", HASH_MISMATCH));
        }
        // A `plugin` resource never gets here: the route hands those back.
        return Some(at(&dir, "delete-directory", "Owned skill directory"));
    }

    // edit-file, and any other recorded action.
    let Some(content) = read_text_if_exists(path) else {
        return Some(here("protected", UNIDENTIFIED));
    };
    Some(match aggregate_edit(&content, resource)? {
        Ok(()) => here("edit-file", "Surgical edit of shared aggregate file"),
        Err(reason) => here("protected", reason),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resource(content_hash: &str) -> Resource {
        Resource {
            id: "r".into(),
            resource_type: "skill".into(),
            name: "s".into(),
            description: String::new(),
            content: String::new(),
            metadata: json!({}),
            source: String::new(),
            namespace: "ns".into(),
            origin_kind: "manual".into(),
            origin_ref: String::new(),
            content_hash: content_hash.into(),
            content_blob_ref: String::new(),
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    /// A scratch folder under the system temp folder, emptied first.
    fn scratch(name: &str) -> String {
        let dir =
            std::env::temp_dir().join(format!("ht-delete-plan-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        os_rs::canonicalize(dir)
            .unwrap()
            .into_os_string()
            .into_string()
            .unwrap()
    }

    #[test]
    fn scanned_entries_match_on_type_name_namespace_and_hash() {
        let dir = scratch("match");
        fs::write(format!("{dir}/SKILL.md"), "x").unwrap();
        let r = resource("sha256:a");
        let found = Some(Some(format!("{dir}/SKILL.md")));
        let entry = |v: Value| discovered_path(&v, &r, &dir, "/home");
        let base = json!({"type": "skill", "name": "s", "namespace": "ns", "source": "SKILL.md"});
        assert_eq!(entry(base.clone()), found);
        for (key, value) in [
            ("type", json!("rule")),
            ("name", json!("t")),
            ("namespace", json!("")),
            ("content_hash", json!("sha256:b")),
            ("source", json!("manual")),
            ("source", json!("")),
            ("source", json!("missing.md")),
        ] {
            let mut v = base.clone();
            v[key] = value;
            assert_eq!(entry(v), Some(None), "{key}");
        }
        let mut same_hash = base.clone();
        same_hash["content_hash"] = json!("sha256:a");
        assert_eq!(entry(same_hash), found);
        let mut empty_hash = base.clone();
        empty_hash["content_hash"] = json!("");
        assert_eq!(entry(empty_hash), found);
        let unhashed = resource("");
        let mut other_hash = base.clone();
        other_hash["content_hash"] = json!("sha256:b");
        assert_eq!(
            discovered_path(&other_hash, &unhashed, &dir, "/home"),
            found
        );
        let mut odd = base;
        odd["name"] = json!(5);
        assert_eq!(entry(odd), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn safe_paths_stay_inside_the_root_through_links() {
        let dir = scratch("safe");
        let root = format!("{dir}/root");
        fs::create_dir_all(format!("{root}/sub")).unwrap();
        fs::write(format!("{root}/sub/in.md"), "x").unwrap();
        fs::write(format!("{dir}/out.md"), "x").unwrap();
        os_rs::symlink(format!("{dir}/out.md"), format!("{root}/escape.md")).unwrap();
        os_rs::symlink(format!("{root}/sub/in.md"), format!("{dir}/into.md")).unwrap();
        os_rs::symlink(&dir, format!("{root}/up")).unwrap();
        os_rs::symlink(format!("{root}/sub"), format!("{dir}/side")).unwrap();
        let safe = |p: &str| is_safe_absolute_path(&root, p);
        assert_eq!(safe(&format!("{root}/sub/in.md")), Some(true));
        assert_eq!(safe(&format!("{root}/new/deeper/x.md")), Some(true));
        assert_eq!(safe(&format!("{root}/escape.md")), Some(false));
        assert_eq!(safe(&format!("{dir}/into.md")), Some(false));
        assert_eq!(safe(&format!("{root}/up/missing.md")), Some(false));
        assert_eq!(safe(&format!("{dir}/out.md")), Some(false));
        // Outside by name, though its folder links back in.
        assert_eq!(safe(&format!("{dir}/side/in.md")), Some(false));
        let _ = fs::remove_dir_all(&dir);
    }
}
