//! The persisting half of `src/services/scanner.ts`: `persistScanResults` (with
//! `cleanupSharedInstructionDuplicates`), `reconcileLocalSnapshotScan`, `applyScanConflicts` and
//! `persistPluginSourceScanResults`, and `persistMergedProjectScan`, which scans a project (and
//! the plugin source it may be) and runs them, on the models-rs resource and imported-snapshot
//! models. It
//! writes only the rows the original writes. Held (an error with `HELD_PREFIX`, returned before
//! that call writes anything): a scanned field the original would bind to SQLite as is because it
//! is not a string, metadata that is not an object, a `marketplace_name` that `String()` would
//! print as an object, and a `null` metadata row the original's `isLiveLibraryRef` throws on.

use models_rs::Ctx;
use models_rs::imported_snapshot::{
    ImportedSnapshot, NewImportedSnapshot, create_imported_snapshot,
};
use models_rs::resource::{
    ConflictPolicy, ListFilters, Resource, UpsertResourceInput, UpsertResult, delete_resource,
    list_resources, list_resources_matching_origin_ref, upsert_resource,
};
use platforms_rs::get_all_platforms;
use serde_json::Value;

use crate::HELD_PREFIX;
use crate::js::JsResult;
use crate::scanner::{
    ScanResult, drop_harness_skills_duplicating_plugin_source, scan_project_with_plugin_source,
};

fn held(message: impl std::fmt::Display) -> String {
    format!("{HELD_PREFIX}scanner {message}")
}

/// `PersistScanOptions`.
#[derive(Debug, Clone, Copy, Default)]
pub struct PersistScanOptions<'a> {
    pub conflict_policy: Option<ConflictPolicy>,
    pub namespace: Option<&'a str>,
    pub origin_ref: Option<&'a str>,
}

/// `ScanConflict`.
#[derive(Debug, Clone)]
pub struct ScanConflict {
    pub platform_id: String,
    pub existing: Resource,
    pub incoming: UpsertResourceInput,
}

/// `PersistedScanResults`; `imported_counts` keeps the `Map`'s insertion order.
#[derive(Debug, Clone, Default)]
pub struct PersistedScanResults {
    pub resources: Vec<Resource>,
    pub resolved: Vec<Resource>,
    pub imported_counts: Vec<(String, usize)>,
    pub conflicts: Vec<ScanConflict>,
}

/// `PersistedPluginSourceResults` without `imports` (the caller's input, returned as is).
#[derive(Debug, Clone, Default)]
pub struct PersistedPluginSourceResults {
    pub resources: Vec<Resource>,
    pub snapshots: Vec<ImportedSnapshot>,
}

/// A field `?? fallback` (`null` and absent take the fallback); a value that is not a string is
/// held, as the original would bind it to SQLite as is.
fn field<'a>(r: &'a Value, key: &str) -> JsResult<Option<&'a str>> {
    match r.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(other) => Err(held(format!("would store {key} {other} as is"))),
    }
}

fn required<'a>(r: &'a Value, key: &str) -> JsResult<&'a str> {
    field(r, key)?.ok_or_else(|| held(format!("would store a resource without {key}")))
}

/// `normalizeResourceInput({ ...r, namespace, origin_kind, origin_ref })`, where each of the three
/// is the scanned value when set and the given default otherwise.
pub fn normalized(
    r: &Value,
    namespace: &str,
    origin_kind: &str,
    origin_ref: &dyn Fn() -> JsResult<String>,
) -> JsResult<UpsertResourceInput> {
    let metadata = match r.get("metadata") {
        Some(m @ Value::Object(_)) => m.clone(),
        other => return Err(held(format!("would store metadata {other:?} as is"))),
    };
    Ok(UpsertResourceInput {
        resource_type: required(r, "type")?.to_owned(),
        name: required(r, "name")?.to_owned(),
        namespace: field(r, "namespace")?.unwrap_or(namespace).to_owned(),
        description: required(r, "description")?.to_owned(),
        content: required(r, "content")?.to_owned(),
        metadata,
        source: required(r, "source")?.to_owned(),
        origin_kind: field(r, "origin_kind")?.unwrap_or(origin_kind).to_owned(),
        origin_ref: match field(r, "origin_ref")? {
            Some(o) => o.to_owned(),
            None => origin_ref()?,
        },
    })
}

/// The resources of one scan, as the update of a plugin's origin stores them.
pub fn scanned_resources(scan: &Value) -> JsResult<Vec<UpsertResourceInput>> {
    let resources = scan.get("resources").and_then(Value::as_array);
    let input = |r| normalized(r, "", "marketplace_link", &|| Ok(String::new()));
    resources.into_iter().flatten().map(input).collect()
}

/// `resourceDedupKey`.
fn dedup_key(resource_type: &str, name: &str, namespace: &str) -> String {
    format!("{resource_type}:{name}:{namespace}")
}

/// `canonicalInstructionNameForSource`.
fn canonical_instruction_name(source: &str) -> Option<&'static str> {
    (source == "AGENTS.md").then_some("agents-instructions")
}

/// `cleanupSharedInstructionDuplicates`.
fn cleanup_shared_instruction_duplicates(ctx: &Ctx, resources: &[Resource]) -> JsResult<()> {
    let existing = list_resources(ctx, &ListFilters::default())?;
    let synthetic: Vec<String> = get_all_platforms()
        .iter()
        .map(|p| format!("{}-instructions", p.id))
        .collect();
    for resource in resources
        .iter()
        .filter(|r| r.resource_type == "instruction")
    {
        let Some(canonical) = canonical_instruction_name(&resource.source) else {
            continue;
        };
        for duplicate in &existing {
            if duplicate.resource_type == "instruction"
                && duplicate.source == resource.source
                && duplicate.content == resource.content
                && synthetic.contains(&duplicate.name)
                && duplicate.name != canonical
            {
                delete_resource(ctx, &duplicate.id)?;
            }
        }
    }
    Ok(())
}

/// `persistScanResults`.
pub fn persist_scan_results(
    ctx: &Ctx,
    results: &[ScanResult],
    options: PersistScanOptions,
) -> JsResult<PersistedScanResults> {
    let inputs = scan_inputs(results, options)?;
    write_scan_inputs(ctx, inputs, options)
}

/// Whether `persist_scan_results` would hold on these results; writes nothing.
pub fn check_scan_results(results: &[ScanResult], options: PersistScanOptions) -> JsResult<()> {
    scan_inputs(results, options).map(|_| ())
}

/// The rows `persistScanResults` would upsert, each checked (held) before any is written.
fn scan_inputs<'r>(
    results: &'r [ScanResult],
    options: PersistScanOptions,
) -> JsResult<Vec<(&'r String, UpsertResourceInput)>> {
    let namespace = options.namespace.unwrap_or("");
    let origin_ref = options.origin_ref.unwrap_or("");
    let mut inputs = Vec::new();
    for result in results {
        for r in &result.resources {
            let fallback = || -> JsResult<String> {
                Ok(if origin_ref.is_empty() {
                    required(r, "source")?.to_owned()
                } else {
                    origin_ref.to_owned()
                })
            };
            inputs.push((
                &result.platform_id,
                normalized(r, namespace, "local_snapshot", &fallback)?,
            ));
        }
    }
    Ok(inputs)
}

/// What `persistScanResults` writes for inputs `scan_inputs` checked.
fn write_scan_inputs(
    ctx: &Ctx,
    inputs: Vec<(&String, UpsertResourceInput)>,
    options: PersistScanOptions,
) -> JsResult<PersistedScanResults> {
    let policy = options.conflict_policy.unwrap_or(ConflictPolicy::Skip);
    let namespace = options.namespace.unwrap_or("");
    let mut out = PersistedScanResults::default();
    let mut seen: Vec<String> = Vec::new();
    for (platform_id, incoming) in inputs {
        let key = dedup_key(&incoming.resource_type, &incoming.name, &incoming.namespace);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        let upserted = match upsert_resource(ctx, &incoming, Some(policy), None) {
            Ok(u) => u,
            Err(_) => {
                let existing = list_resources(ctx, &ListFilters::default())?
                    .into_iter()
                    .find(|r| {
                        r.resource_type == incoming.resource_type
                            && r.name == incoming.name
                            && r.namespace == incoming.namespace
                    });
                match existing {
                    Some(existing) => {
                        out.conflicts.push(ScanConflict {
                            platform_id: platform_id.clone(),
                            existing,
                            incoming,
                        });
                        continue;
                    }
                    None => {
                        let at = if namespace.is_empty() {
                            String::new()
                        } else {
                            format!("@{namespace}")
                        };
                        return Err(format!(
                            "Resource conflict: {}:{}{at}",
                            incoming.resource_type, incoming.name
                        ));
                    }
                }
            }
        };
        match upserted {
            UpsertResult::Skipped { existing } => {
                out.resolved.push(existing.clone());
                if matches!(policy, ConflictPolicy::Prompt | ConflictPolicy::Fail) {
                    out.conflicts.push(ScanConflict {
                        platform_id: platform_id.clone(),
                        existing,
                        incoming,
                    });
                }
            }
            UpsertResult::Unchanged { resource } => out.resolved.push(resource),
            UpsertResult::Created { resource } | UpsertResult::Updated { resource } => {
                out.resolved.push(resource.clone());
                out.resources.push(resource);
                match out
                    .imported_counts
                    .iter_mut()
                    .find(|(p, _)| p == platform_id)
                {
                    Some((_, n)) => *n += 1,
                    None => out.imported_counts.push((platform_id.clone(), 1)),
                }
            }
        }
    }
    cleanup_shared_instruction_duplicates(ctx, &out.resources)?;
    Ok(out)
}

/// `isLiveLibraryRef`; `None` where the original would read a property of `null` and throw.
pub(crate) fn is_live_library_ref(resource: &Resource) -> Option<bool> {
    match &resource.metadata {
        Value::Null => None,
        m => Some(m.get("content_status") == Some(&Value::from("live"))),
    }
}

/// `reconcileLocalSnapshotScan(originRef, results, namespace)`.
pub fn reconcile_local_snapshot_scan(
    ctx: &Ctx,
    origin_ref: &str,
    results: &[ScanResult],
    namespace: &str,
) -> JsResult<Vec<Resource>> {
    let fresh = reconcile_keys(results, namespace)?;
    let candidates = reconcile_candidates(ctx, origin_ref)?;
    let mut removed = Vec::new();
    for resource in candidates {
        let reconcileable = resource.origin_kind == "local_snapshot"
            || is_live_library_ref(&resource) == Some(true);
        if !reconcileable
            || fresh.contains(&dedup_key(
                &resource.resource_type,
                &resource.name,
                &resource.namespace,
            ))
        {
            continue;
        }
        if delete_resource(ctx, &resource.id)? {
            removed.push(resource);
        }
    }
    Ok(removed)
}

/// The key of each normalized input `reconcileLocalSnapshotScan` reads.
fn reconcile_keys(results: &[ScanResult], namespace: &str) -> JsResult<Vec<String>> {
    let mut fresh: Vec<String> = Vec::new();
    for result in results {
        for r in &result.resources {
            let namespace = field(r, "namespace")?.unwrap_or(namespace);
            fresh.push(dedup_key(
                required(r, "type")?,
                required(r, "name")?,
                namespace,
            ));
        }
    }
    Ok(fresh)
}

/// The rows `reconcileLocalSnapshotScan` weighs, held where the original would throw on one.
fn reconcile_candidates(ctx: &Ctx, origin_ref: &str) -> JsResult<Vec<Resource>> {
    let candidates = list_resources_matching_origin_ref(ctx, origin_ref)?;
    if candidates
        .iter()
        .any(|r| r.origin_kind != "local_snapshot" && is_live_library_ref(r).is_none())
    {
        return Err(held("would read content_status of null metadata and throw"));
    }
    Ok(candidates)
}

/// `applyScanConflicts(conflicts, resolution)`; `overwrite` false is `skip`.
pub fn apply_scan_conflicts(
    ctx: &Ctx,
    conflicts: &[ScanConflict],
    overwrite: bool,
) -> JsResult<Vec<Resource>> {
    let policy = if overwrite {
        ConflictPolicy::Overwrite
    } else {
        ConflictPolicy::Skip
    };
    let mut updated = Vec::new();
    for conflict in conflicts {
        match upsert_resource(ctx, &conflict.incoming, Some(policy), None)? {
            UpsertResult::Created { resource }
            | UpsertResult::Updated { resource }
            | UpsertResult::Unchanged { resource } => updated.push(resource),
            UpsertResult::Skipped { .. } => {}
        }
    }
    Ok(updated)
}

/// `String(value)` for the values the port prints as the original does.
fn js_string(value: &Value) -> JsResult<String> {
    match value {
        Value::String(s) => Ok(s.clone()),
        Value::Number(n) => Ok(emit_rs::js::number_to_string(n)),
        Value::Bool(b) => Ok(b.to_string()),
        other => Err(held(format!("would print {other} with String()"))),
    }
}

/// `persistPluginSourceScanResults(imports)`; each import is a `PluginSourceScanResult` as JSON.
pub fn persist_plugin_source_scan_results(
    ctx: &Ctx,
    imports: &[Value],
) -> JsResult<PersistedPluginSourceResults> {
    let prepared = plugin_inputs(imports)?;
    write_plugin_inputs(ctx, prepared)
}

/// One import as `persistPluginSourceScanResults` stores it: its snapshot fields and its rows.
type PluginInput<'a> = (
    &'a str,
    &'a str,
    &'a str,
    Option<&'a str>,
    &'a Value,
    Vec<UpsertResourceInput>,
);

/// The imports `persistPluginSourceScanResults` would store, each checked (held) before any is
/// written.
fn plugin_inputs(imports: &[Value]) -> JsResult<Vec<PluginInput<'_>>> {
    let mut prepared = Vec::new();
    for result in imports {
        let source_kind = required(result, "source_kind")?;
        let source_label = required(result, "source_label")?;
        let plugin_name = required(result, "plugin_name")?;
        let plugin_version = field(result, "plugin_version")?;
        let metadata = match result.get("metadata") {
            Some(m @ Value::Object(_)) => m,
            other => return Err(held(format!("would read marketplace_name of {other:?}"))),
        };
        // `String(metadata.marketplace_name ?? source_label ?? plugin_name)`
        let marketplace_name = match metadata.get("marketplace_name") {
            None | Some(Value::Null) => source_label.to_owned(),
            Some(v) => js_string(v)?,
        };
        let origin_ref = if source_kind == "marketplace" {
            format!("{plugin_name}@{marketplace_name}")
        } else {
            format!("{plugin_name}@{plugin_name}")
        };
        let mut inputs = Vec::new();
        for r in result
            .get("resources")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let mut r = r.as_object().cloned().unwrap_or_default();
            r.insert("namespace".into(), Value::from(plugin_name));
            r.insert("origin_kind".into(), Value::from("marketplace_link"));
            r.insert("origin_ref".into(), Value::from(origin_ref.as_str()));
            let r = Value::Object(r);
            inputs.push(normalized(&r, "", "manual", &|| Ok(String::new()))?);
        }
        if result.get("resources").is_some_and(|r| !r.is_array()) {
            return Err(held("would iterate resources that are not an array"));
        }
        prepared.push((
            source_kind,
            source_label,
            plugin_name,
            plugin_version,
            metadata,
            inputs,
        ));
    }
    Ok(prepared)
}

/// What `persistPluginSourceScanResults` writes for imports `plugin_inputs` checked.
fn write_plugin_inputs(
    ctx: &Ctx,
    prepared: Vec<PluginInput>,
) -> JsResult<PersistedPluginSourceResults> {
    let mut out = PersistedPluginSourceResults::default();
    let mut returned: Vec<String> = Vec::new();
    for (source_kind, source_label, plugin_name, plugin_version, metadata, inputs) in prepared {
        let mut ids = Vec::new();
        for input in inputs {
            let saved = match upsert_resource(ctx, &input, Some(ConflictPolicy::Overwrite), None)? {
                UpsertResult::Skipped { existing } => existing,
                UpsertResult::Created { resource }
                | UpsertResult::Updated { resource }
                | UpsertResult::Unchanged { resource } => resource,
            };
            ids.push(Value::from(saved.id.as_str()));
            if !returned.contains(&saved.id) {
                returned.push(saved.id.clone());
                out.resources.push(saved);
            }
        }
        out.snapshots.push(create_imported_snapshot(
            ctx,
            &NewImportedSnapshot {
                source_kind,
                source_label,
                plugin_name,
                plugin_version,
                resource_ids: &Value::Array(ids),
                metadata,
            },
        )?);
    }
    Ok(out)
}

/// `PersistMergedProjectScanResults`. `plugin.imports` and `scan.plugin` are `scan_plugin`.
#[derive(Debug, Clone, Default)]
pub struct PersistedMergedProjectScan {
    pub harness: PersistedScanResults,
    pub plugin: PersistedPluginSourceResults,
    pub resources: Vec<Resource>,
    pub scan_harness: Vec<ScanResult>,
    pub scan_plugin: Vec<Value>,
}

/// `persistMergedProjectScan(projectRoot, platformFilter, options)`. Every hold of the scan, the
/// harness rows, the reconcile and the plugin imports is checked before the first write; a
/// library row the reconcile would throw on holds even where the harness upsert would first
/// overwrite it (the port refuses a run the original might finish).
pub fn persist_merged_project_scan(
    ctx: &Ctx,
    project_root: &str,
    platform_filter: Option<&str>,
    options: PersistScanOptions,
) -> JsResult<PersistedMergedProjectScan> {
    let (raw, plugin) = scan_project_with_plugin_source(ctx, project_root, platform_filter)?;
    let harness = drop_harness_skills_duplicating_plugin_source(raw, &plugin)?;
    let origin_ref = options.origin_ref.unwrap_or(project_root);
    let namespace = options.namespace.unwrap_or("project");
    let options = PersistScanOptions {
        origin_ref: Some(origin_ref),
        namespace: Some(namespace),
        ..options
    };
    // `scan_inputs` also checks every field the reconcile reads
    let harness_inputs = scan_inputs(&harness, options)?;
    reconcile_candidates(ctx, origin_ref)?;
    let plugin_inputs = plugin_inputs(&plugin)?;

    let harness_persisted = write_scan_inputs(ctx, harness_inputs, options)?;
    reconcile_local_snapshot_scan(ctx, origin_ref, &harness, namespace)?;
    let plugin_persisted = write_plugin_inputs(ctx, plugin_inputs)?;

    let mut seen: Vec<String> = Vec::new();
    let mut resources = Vec::new();
    for resource in harness_persisted
        .resolved
        .iter()
        .chain(&plugin_persisted.resources)
    {
        let key = dedup_key(&resource.resource_type, &resource.name, &resource.namespace);
        if !seen.contains(&key) {
            seen.push(key);
            resources.push(resource.clone());
        }
    }
    Ok(PersistedMergedProjectScan {
        harness: harness_persisted,
        plugin: plugin_persisted,
        resources,
        scan_harness: harness,
        scan_plugin: plugin,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use db_rs::connection::Db;
    use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
    use serde_json::json;

    fn with_ctx(f: impl FnOnce(&Ctx)) {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
        let db = Db::from_connection(conn, ":memory:");
        let env = |_: &str| None;
        f(&Ctx {
            db: &db,
            env: &env,
            clock: &models_rs::SystemClock,
            ids: &models_rs::UlidIds,
        });
    }

    fn rows(ctx: &Ctx) -> i64 {
        ctx.db
            .conn
            .query_row("SELECT count(*) FROM resources", [], |r| r.get(0))
            .unwrap()
    }

    fn is_held<T>(r: JsResult<T>) -> bool {
        r.is_err_and(|e| e.starts_with(HELD_PREFIX))
    }

    /// A field the original would bind as is, or metadata it would read a property of: held
    /// before anything of the call is written.
    #[test]
    fn inputs_the_original_would_store_as_is_are_held_before_any_write() {
        with_ctx(|ctx| {
            let good = json!({ "type": "skill", "name": "a", "description": "", "content": "", "metadata": {}, "source": "a.md" });
            for bad in [
                json!({ "type": "skill", "name": 1, "description": "", "content": "", "metadata": {}, "source": "a.md" }),
                json!({ "type": "skill", "name": "b", "content": "", "metadata": {}, "source": "a.md" }),
                json!({ "type": "skill", "name": "b", "description": "", "content": "", "metadata": [], "source": "a.md" }),
                json!({ "type": "skill", "name": "b", "description": "", "content": "", "metadata": {}, "source": "a.md", "origin_ref": 2 }),
            ] {
                let results = [ScanResult {
                    platform_id: "codex".into(),
                    resources: vec![good.clone(), bad.clone()],
                }];
                assert!(is_held(persist_scan_results(
                    ctx,
                    &results,
                    PersistScanOptions::default()
                )));
                assert_eq!(
                    is_held(reconcile_local_snapshot_scan(ctx, "", &results, "")),
                    !bad["name"].is_string()
                );
                assert_eq!(rows(ctx), 0);
                // a plugin import sets its own origin_ref
                let import = json!([{ "source_kind": "marketplace", "source_label": "m", "plugin_name": "p", "metadata": {}, "resources": [good, bad] }]);
                assert_eq!(
                    is_held(persist_plugin_source_scan_results(
                        ctx,
                        import.as_array().unwrap()
                    )),
                    bad.get("origin_ref").is_none()
                );
                ctx.db
                    .exec("DELETE FROM imported_snapshots; DELETE FROM resources")
                    .unwrap();
            }
            for import in [
                json!({ "source_kind": "marketplace", "source_label": "m", "plugin_name": "p", "metadata": { "marketplace_name": {} }, "resources": [good] }),
                json!({ "source_kind": "marketplace", "source_label": "m", "plugin_name": "p", "metadata": null, "resources": [good] }),
                json!({ "source_kind": "marketplace", "source_label": "m", "plugin_name": "p", "metadata": {}, "resources": {} }),
                json!({ "source_kind": "marketplace", "source_label": "m", "plugin_name": 1, "metadata": {}, "resources": [good] }),
            ] {
                assert!(is_held(persist_plugin_source_scan_results(ctx, &[import])));
            }
            assert_eq!(rows(ctx), 0);
        });
    }

    /// `String(true)` and `String(7)` as the original prints them in an origin ref.
    #[test]
    fn marketplace_names_print_as_string_does() {
        with_ctx(|ctx| {
            for (name, origin) in [
                (json!(true), "p@true"),
                (json!(7.5), "p@7.5"),
                (json!(null), "p@m"),
            ] {
                let r = json!({ "type": "skill", "name": origin, "description": "", "content": "", "metadata": {}, "source": "a.md" });
                let import = json!({ "source_kind": "marketplace", "source_label": "m", "plugin_name": "p", "metadata": { "marketplace_name": name }, "resources": [r] });
                let out = persist_plugin_source_scan_results(ctx, &[import]).unwrap();
                assert_eq!(out.resources[0].origin_ref, origin);
            }
        });
    }

    /// Metadata stored as `null` makes the original's `isLiveLibraryRef` throw; a `local_snapshot`
    /// row never reaches it.
    #[test]
    fn null_metadata_on_a_manual_row_is_held() {
        with_ctx(|ctx| {
            for (kind, held) in [("manual", true), ("local_snapshot", false)] {
                ctx.db.exec("DELETE FROM resources").unwrap();
                ctx.db
                    .run(
                        "INSERT INTO resources (id, type, name, namespace, description, content, metadata, source, origin_kind, origin_ref, created_at, updated_at) VALUES ('r1', 'skill', 'a', '', '', '', 'null', 'a.md', ?1, '/w', 'x', 'x')",
                        [kind],
                    )
                    .unwrap();
                assert_eq!(
                    is_held(reconcile_local_snapshot_scan(ctx, "/w", &[], "")),
                    held
                );
            }
        });
    }
}
