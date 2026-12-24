//! `syncConfiguredHarnesses` (`src/services/harness-union-sync.ts`): the dry
//! run (what a harness sync would write, and how many resources it would add, remove or change
//! per harness; nothing is written) and the real sync (`sync`), which writes the files
//! through the apply, makes the instruction links and plugin material
//! (`harness_sync_material`), rescans and records what it wrote. Shared configs (MCP configs, Claude
//! settings, `CLAUDE.md` and `AGENTS.md` sections, plugin registries) are merged key by key by
//! the apply, which backs up what it replaces; host plugin folders are written file by file.
//! Unmanaged or modified files are skipped with a warning.
//!
//! The steps follow the original: scan each registered harness (`scanGlobal`, then
//! `dropPluginTranslatedResources`) with the mtime of each resource's source, union them
//! (last write wins), generate every harness's files from the portable union, prefer shared
//! skill folders and pin skills to where they already live, extract plugin material for the
//! harnesses that do not load host plugin trees, pair `AGENTS.md` and `CLAUDE.md`, and count
//! the changes.
//!
//! Held (an error with `HELD_PREFIX`; the caller hands the request back): any step that
//! holds or throws, and a resource `source` that is neither a string nor nullish
//! (`isAbsolute` throws on it).

use std::collections::{HashMap, HashSet};

use harness_rs::instruction_links::{InstructionLink, LinkMode, pair_instruction_files};
use harness_rs::resource_union::{
    ScanSlice, resource_identity, to_portable_emit_resources, union_harness_resources,
};
use harness_rs::sync_preview::{Extracted as PreviewExtracted, count_harness_sync_changes};
use models_rs::Ctx;
use serde_json::{Map, Value, json};

use fs_layer_rs::capture::{
    CaptureInput, Encoding, GeneratedFile, GeneratedPlatform, SerializedFile,
    capture_managed_snapshot_state,
};
use fs_layer_rs::materialization_ownership::{
    OwnedFile, PlatformWriteResult, ResourceOwnership, persist_written_materializations,
};
use fs_layer_rs::safe_removal::{Ownership, classify_managed_path_ownership};
use harness_rs::project_identity::{
    Identity, ensure_project_for_root, find_project_for_root, resolve_project_identity,
};
use models_rs::harness::{get_harness_preference, get_project_harness_config};
use models_rs::resource::{ConflictPolicy as ModelConflictPolicy, find_resource_by_key};
use models_rs::snapshot::create_snapshot;

use crate::HELD_PREFIX;
use crate::applier::{ApplyResult, GenerateFilesOptions, generate_files};
use crate::base::SerializerTarget;
use crate::harness_sync_material::{
    MaterialInput, MaterialPlan, check_project_links, plan_material, write_material,
};
use crate::host_plugin_extract::{Extracted, extract_host_plugin_material};
use crate::host_plugin_material::{
    ExtractedSkill, SkillHubPlan, plan_plugin_skill_hub, portable_harnesses_for_plugin_fanout,
};
use crate::js::join;
use crate::materialize::{
    MaterializationResult, MaterializeOptions, check_materialize_files,
    claude_settings_only_json_parse_reads, materialize_files, semantically_matches_existing,
};
use crate::platform_serializers::get_platform_serializer;
use crate::scan_persist::{PersistScanOptions, check_scan_results, persist_scan_results};
use crate::scanner::ScanResult;
use crate::scanner::{drop_plugin_translated_resources, scan_platform};
use crate::shared_emit_paths::{
    collect_managed_skill_placements, flatten_unique_files, pin_skill_emits_to_existing_live_paths,
    prefer_shared_skill_emits,
};
use crate::sync_replace_guard::{LeftAlone, left_alone_message};

fn held(what: &str) -> String {
    format!("{HELD_PREFIX}harness sync dry run {what}")
}

/// `PluginResourceMode` as the payload prints it.
fn link_mode(mode: &str) -> Result<LinkMode, String> {
    match mode {
        "copy" => Ok(LinkMode::Copy),
        "symlink" => Ok(LinkMode::Symlink),
        "clone" => Ok(LinkMode::Clone),
        other => Err(held(&format!("with plugin resource mode {other:?}"))),
    }
}

/// `statSync(path).mtimeMs`: seconds times 1000 plus nanoseconds over a million.
fn mtime_ms(path: &str) -> Option<f64> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    let (secs, nanos) = match modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as f64, f64::from(d.subsec_nanos())),
        Err(e) => {
            let d = e.duration();
            (-(d.as_secs() as f64), -f64::from(d.subsec_nanos()))
        }
    };
    Some(secs * 1e3 + nanos / 1e6)
}

/// `resourceMtimeMs(rootPath, source)`.
fn resource_mtime_ms(root_path: &str, resource: &Value) -> Result<Option<f64>, String> {
    let source = match resource.get("source") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(s)) if s.is_empty() => return Ok(None),
        Some(Value::String(s)) => s,
        Some(_) => return Err(held("with a resource source that is not a string")),
    };
    let full = if source.starts_with('/') {
        source.clone()
    } else {
        join(&[root_path, source])
    };
    Ok(mtime_ms(&full))
}

/// `scanConfiguredSlices(platformIds, "global", rootPath)`.
fn scan_slices(
    ctx: &Ctx,
    platforms: &[String],
    target: SerializerTarget,
    root_path: &str,
) -> Result<Vec<ScanSlice>, String> {
    let mut slices = Vec::new();
    for platform_id in platforms {
        let resources = match target {
            SerializerTarget::Global => {
                let scanned = get_platform_serializer(platform_id)?.scan_global(root_path)?;
                drop_plugin_translated_resources(ctx, root_path, scanned)?
            }
            SerializerTarget::Project => scan_platform(ctx, platform_id, root_path)?.resources,
        };
        let mut mtimes = HashMap::new();
        for resource in &resources {
            if let Some(mtime) = resource_mtime_ms(root_path, resource)? {
                mtimes.insert(resource_identity(resource), mtime);
            }
        }
        slices.push(ScanSlice {
            platform_id: platform_id.clone(),
            resources,
            mtimes_ms: Some(mtimes),
        });
    }
    Ok(slices)
}

fn surface_warnings(results: &[ApplyResult]) -> Vec<Value> {
    results
        .iter()
        .flat_map(|r| r.surface_warnings.iter().cloned())
        .collect()
}

/// What `syncConfiguredHarnesses` decides before its `dryRun` check: the payload, and what the
/// writes after it would take.
struct Planned {
    payload: Map<String, Value>,
    mode: LinkMode,
    slices: Vec<ScanSlice>,
    emit_resources: Vec<Value>,
    /// `[...preferred, ...extraResults]`.
    results: Vec<ApplyResult>,
    /// `paired.files`, what `materializeFiles` writes.
    files: Vec<Value>,
    links: Vec<InstructionLink>,
    skill_hub_plans: Vec<SkillHubPlan>,
    extracted: Extracted,
    extra_results: Vec<ApplyResult>,
    portable_platforms: Vec<String>,
    target: SerializerTarget,
    skill_cursor_mode: Option<String>,
}

/// Where a sync writes: the home (`global`) or a project folder with its own Cursor skill mode.
#[derive(Debug, Clone, Copy)]
pub struct SyncScope<'a> {
    pub target: SerializerTarget,
    pub root_path: &'a str,
    pub home_root: &'a str,
    pub skill_cursor_mode: Option<&'a str>,
}

impl<'a> SyncScope<'a> {
    pub fn global(home_root: &'a str) -> Self {
        SyncScope {
            target: SerializerTarget::Global,
            root_path: home_root,
            home_root,
            skill_cursor_mode: None,
        }
    }
}

/// `uniqueHarnessTargets`: no empties, first occurrence wins.
fn unique_harness_targets(harnesses: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for harness in harnesses {
        if !harness.is_empty() && !out.contains(harness) {
            out.push(harness.clone());
        }
    }
    out
}

/// What a caller asks of [`sync_configured`].
pub struct SyncRequest<'a> {
    /// The project to sync; `None` for the home.
    pub project: Option<&'a Identity>,
    pub dry_run: bool,
    /// The request's mode; `None` for the settings'.
    pub plugin_resource_mode: Option<&'a str>,
    /// The working folder relative plugin refs resolve against.
    pub cwd: &'a str,
}

/// Why [`sync_configured`] has no payload.
#[derive(Debug, PartialEq, Eq)]
pub enum SyncError {
    /// `HarnessUnionSyncError("no_registered_harnesses")`.
    NoHarnesses,
    /// `HarnessUnionSyncError("need_two_harnesses")`.
    NeedTwoHarnesses,
    /// Nothing was written, and only the original can answer.
    Held,
    /// `error.message` of what the original throws.
    Failed(String),
}

impl SyncError {
    pub fn message(&self) -> &str {
        match self {
            SyncError::NoHarnesses => {
                "No harnesses configured. Run ht harness set --harnesses <slugs>."
            }
            SyncError::NeedTwoHarnesses => "Add another harness to sync.",
            SyncError::Held => "",
            SyncError::Failed(message) => message,
        }
    }
}

/// `syncConfiguredHarnesses` with its `resolveConfiguredSelection`: the project's own harness
/// set and Cursor skill mode when it has one, else the global preference. What the steps print
/// goes to `stderr`.
pub fn sync_configured(
    ctx: &Ctx,
    request: &SyncRequest,
    stderr: &mut Vec<String>,
) -> Result<Value, SyncError> {
    let held = |_| SyncError::Held;
    let mut platforms = Vec::new();
    let mut skill_cursor_mode = None;
    if let Some(identity) = request.project
        && let Some(project) = find_project_for_root(ctx, identity)
            .ok_or(SyncError::Held)?
            .map_err(held)?
        && let Some(config) = get_project_harness_config(ctx, &project.id).map_err(held)?
    {
        platforms = unique_harness_targets(&config.registered_harnesses);
        if !platforms.is_empty() {
            skill_cursor_mode = config.cursor_skill_mode;
        }
    }
    if platforms.is_empty() {
        platforms = get_harness_preference(ctx)
            .map_err(held)?
            .map(|p| unique_harness_targets(&p.registered_harnesses))
            .unwrap_or_default();
    }
    match platforms.len() {
        0 => return Err(SyncError::NoHarnesses),
        1 => return Err(SyncError::NeedTwoHarnesses),
        _ => {}
    }
    let mode = request.plugin_resource_mode.map_or_else(
        || settings_rs::load_settings(&db_rs::paths::harnesstap_dir(ctx.env)).plugin_resources,
        str::to_owned,
    );
    let home_root = plugin_model_rs::claude_pins::resolve_home_root(ctx.env);
    let scope = match request.project {
        Some(Identity::Path { root, .. } | Identity::Origin { root, .. }) => SyncScope {
            target: SerializerTarget::Project,
            root_path: root,
            home_root: &home_root,
            skill_cursor_mode: skill_cursor_mode.as_deref(),
        },
        None => SyncScope::global(&home_root),
    };
    if request.dry_run {
        // Nothing is written: any error is the original's to word.
        return dry_run(ctx, &platforms, scope, &mode, request.cwd).map_err(|_| SyncError::Held);
    }
    sync(ctx, &platforms, scope, &mode, request.cwd, stderr).map_err(|e| {
        if e.starts_with(HELD_PREFIX) {
            SyncError::Held
        } else {
            // The thrown error's text without its `Error: ` name.
            SyncError::Failed(e.strip_prefix("Error: ").unwrap_or(&e).to_owned())
        }
    })
}

/// The dry run of either scope: the payload the original answers with; nothing is written.
/// `platforms` are the unique registered harnesses (two or more), `cwd` the working folder
/// relative plugin refs resolve against.
pub fn dry_run(
    ctx: &Ctx,
    platforms: &[String],
    scope: SyncScope,
    plugin_resource_mode: &str,
    cwd: &str,
) -> Result<Value, String> {
    plan(ctx, platforms, scope, plugin_resource_mode, cwd)
        .map(|planned| Value::Object(planned.payload))
}

fn plan(
    ctx: &Ctx,
    platforms: &[String],
    scope: SyncScope,
    plugin_resource_mode: &str,
    cwd: &str,
) -> Result<Planned, String> {
    let root_path = scope.root_path;
    let home_root = scope.home_root;
    let target = scope.target;
    let mode = link_mode(plugin_resource_mode)?;
    let slices = scan_slices(ctx, platforms, target, root_path)?;
    let unioned =
        union_harness_resources(&slices).map_err(|_| held("where the union would throw"))?;
    let emit_resources = to_portable_emit_resources(&unioned.resources)
        .map_err(|_| held("where the portable form would throw"))?;
    let portable_platforms = portable_harnesses_for_plugin_fanout(platforms);

    let previous = collect_managed_skill_placements(ctx, root_path);
    let skip_skill_names: HashSet<String> = previous.keys().cloned().collect();
    // Passing `None` instead is equivalent here (both callees read the same placements again
    // when given none, and nothing is written in between); kept for the original's shape.
    let pin_from_previous = (!previous.is_empty()).then_some(&previous);
    let options = GenerateFilesOptions {
        target: Some(target),
        previous_managed_placements: pin_from_previous,
        skill_cursor_mode: scope.skill_cursor_mode,
        ..GenerateFilesOptions::default()
    };
    let generated = generate_files(ctx, &emit_resources, platforms, root_path, &options)?;
    let preferred = pin_skill_emits_to_existing_live_paths(
        ctx,
        root_path,
        prefer_shared_skill_emits(generated, platforms, target, Some(&skip_skill_names)),
        platforms,
        target,
        pin_from_previous,
    );

    let mut extra_results: Vec<ApplyResult> = Vec::new();
    let mut extracted = Extracted::default();
    let mut skill_hub_plans = Vec::new();
    if target == SerializerTarget::Global && !portable_platforms.is_empty() {
        let occupied: Vec<String> = unioned.resources.iter().map(resource_identity).collect();
        extracted = extract_host_plugin_material(
            ctx,
            ctx.clock,
            &unioned.resources,
            home_root,
            &occupied,
            cwd,
        )?;
        if !extracted.resources.is_empty() {
            let extra_emit = to_portable_emit_resources(&extracted.resources)
                .map_err(|_| held("where the portable form would throw"))?;
            let extra_generated =
                generate_files(ctx, &extra_emit, &portable_platforms, root_path, &options)?;
            extra_results = pin_skill_emits_to_existing_live_paths(
                ctx,
                root_path,
                prefer_shared_skill_emits(
                    extra_generated,
                    &portable_platforms,
                    target,
                    Some(&skip_skill_names),
                ),
                &portable_platforms,
                target,
                pin_from_previous,
            );
        }
        let skills: Vec<ExtractedSkill> = extracted
            .skills
            .iter()
            .map(|s| ExtractedSkill {
                name: s.name.clone(),
                source_dir: s.source_dir.clone(),
            })
            .collect();
        skill_hub_plans = plan_plugin_skill_hub(&skills, &portable_platforms, target);
    }

    let all_results: Vec<ApplyResult> = preferred
        .into_iter()
        .chain(extra_results.iter().cloned())
        .collect();
    let paired = pair_instruction_files(&flatten_unique_files(&all_results), mode)
        .map_err(|_| held("where pairing instruction files would throw"))?;
    let mut file_paths: Vec<String> = Vec::new();
    let mut add = |path: String| {
        if !file_paths.contains(&path) {
            file_paths.push(path);
        }
    };
    for file in &paired.files {
        let Some(path) = file.get("path").and_then(Value::as_str) else {
            return Err(held("with a file whose path is not a string"));
        };
        add(path.replace('\\', "/"));
    }
    for link in &paired.links {
        add(link.path.clone());
    }
    for plan in &skill_hub_plans {
        add(plan.skill_md_path.clone());
    }

    let skill_values: Vec<Value> = extracted
        .skills
        .iter()
        .map(|s| json!({ "name": s.name }))
        .collect();
    let changes = count_harness_sync_changes(
        platforms,
        &slices,
        &unioned.resources,
        PreviewExtracted {
            skills: &skill_values,
            resources: &extracted.resources,
        },
    )
    .map_err(|_| held("where counting the changes would throw"))?;

    let mut payload = Map::new();
    payload.insert("registered_harnesses".into(), json!(platforms));
    payload.insert("conflict_policy".into(), json!("last-write"));
    payload.insert("platforms_synced".into(), json!(platforms));
    payload.insert("files_written".into(), json!(file_paths.len()));
    payload.insert(
        "harness_changes".into(),
        Value::Array(
            changes
                .iter()
                .map(|c| {
                    json!({
                        "harness": c.harness,
                        "added": c.added,
                        "removed": c.removed,
                        "modified": c.modified,
                        "changes": c.changes,
                    })
                })
                .collect(),
        ),
    );
    payload.insert(
        "conflicts".into(),
        Value::Array(
            unioned
                .conflicts
                .iter()
                .map(|c| {
                    json!({
                        "identity": c.identity,
                        "winnerPlatformId": c.winner_platform_id,
                        "loserPlatformId": c.loser_platform_id,
                    })
                })
                .collect(),
        ),
    );
    payload.insert("files".into(), json!(file_paths));
    payload.insert("plugin_resource_mode".into(), json!(plugin_resource_mode));
    payload.insert(
        "surface_warnings".into(),
        Value::Array(surface_warnings(&all_results)),
    );
    Ok(Planned {
        payload,
        mode,
        slices,
        emit_resources,
        results: all_results,
        files: paired.files,
        links: paired.links,
        skill_hub_plans,
        extracted,
        extra_results,
        portable_platforms,
        target,
        skill_cursor_mode: scope.skill_cursor_mode.map(str::to_owned),
    })
}

fn held_write(what: &str) -> String {
    format!("{HELD_PREFIX}harness sync {what}")
}

/// Every path `materializeFiles` may write, relative with `/`.
fn planned_paths(planned: &Planned) -> Vec<String> {
    planned
        .files
        .iter()
        .map(|f| {
            f.get("path")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .replace('\\', "/")
        })
        .collect()
}

fn material_input<'a>(
    root_path: &'a str,
    planned: &'a Planned,
    planned_paths: &'a [String],
) -> MaterialInput<'a> {
    MaterialInput {
        root_path,
        mode: planned.mode,
        links: &planned.links,
        skill_hub_plans: &planned.skill_hub_plans,
        extracted: &planned.extracted,
        extra_results: &planned.extra_results,
        portable_platforms: &planned.portable_platforms,
        target: planned.target,
        skill_cursor_mode: planned.skill_cursor_mode.as_deref(),
        planned_paths,
    }
}

/// The holds a real sync checks before it writes anything: those of [`plan_material`] and of
/// `materializeFiles`. `Ok` is what to write beside the files.
fn check_writes(
    ctx: &Ctx,
    planned: &Planned,
    material: &MaterialInput,
) -> Result<MaterialPlan, String> {
    let plan = plan_material(material)?;
    if claude_settings_only_json_parse_reads(material.root_path, &planned.files) {
        return Err(held_write(
            "where the Claude settings file is one only JSON.parse reads",
        ));
    }
    check_materialize_files(ctx, &planned.files, material.root_path)?;
    Ok(plan)
}

/// `leftAloneWarnings`: one warning per link or skill folder the sync left as it was.
fn left_alone_warnings(left: &[LeftAlone], results: &[ApplyResult]) -> Vec<Value> {
    left.iter()
        .map(|item| {
            let harness = results
                .iter()
                .find(|r| {
                    r.files
                        .iter()
                        .any(|f| f.get("path").and_then(Value::as_str) == Some(item.path.as_str()))
                })
                .map_or("", |r| r.platform_id.as_str());
            json!({
                "harness": harness,
                "path": item.path,
                "category": "unowned-file",
                "message": left_alone_message(item),
                "alias_harnesses": [],
            })
        })
        .collect()
}

/// `skippedUnownedWarnings`: one warning per file the apply left alone because HarnessTap does
/// not own it, unless it already holds the bytes the sync would write.
fn skipped_unowned_warnings(
    ctx: &Ctx,
    root_path: &str,
    materialized: &MaterializationResult,
    results: &[ApplyResult],
) -> Vec<Value> {
    let unchanged = materialized.unchanged_files.clone().unwrap_or_default();
    let mut harness_of: Vec<(&str, &str)> = Vec::new();
    let mut file_of: Vec<(&str, &Value)> = Vec::new();
    for result in results {
        for file in &result.files {
            let path = file.get("path").and_then(Value::as_str).unwrap_or_default();
            if !harness_of.iter().any(|(p, _)| *p == path) {
                harness_of.push((path, &result.platform_id));
            }
            if !file_of.iter().any(|(p, _)| *p == path) {
                file_of.push((path, file));
            }
        }
    }
    let same_bytes = |path: &str| {
        file_of
            .iter()
            .find(|(p, _)| *p == path)
            .is_some_and(|(_, file)| {
                // The apply's plan already held on a file nested too deep to read.
                semantically_matches_existing(&join(&[root_path, path]), file).unwrap_or(false)
            })
    };
    materialized
        .skipped_files
        .iter()
        .filter(|path| !unchanged.contains(path) && !same_bytes(path))
        .map(|path| {
            let message =
                if classify_managed_path_ownership(ctx, root_path, path) == Ownership::Modified {
                    format!("{path} changed after HarnessTap wrote it. Left it as it is.")
                } else {
                    format!(
                        "{path} is already there and HarnessTap did not write it. Left it as it is."
                    )
                };
            json!({
                "harness": harness_of.iter().find(|(p, _)| p == path).map_or("", |(_, h)| *h),
                "path": path,
                "category": "unowned-file",
                "message": message,
                "alias_harnesses": [],
            })
        })
        .collect()
}

/// A generated file as the snapshot capture reads it.
pub(crate) fn generated_file(file: &Value) -> GeneratedFile {
    let owned = owned_file(file).file;
    GeneratedFile {
        path: owned.path,
        content: file
            .get("content")
            .and_then(Value::as_str)
            .map(str::to_owned),
        encoding: owned.encoding,
    }
}

pub(crate) fn owned_file(file: &Value) -> OwnedFile {
    let text = |key: &str| file.get(key).and_then(Value::as_str).unwrap_or_default();
    OwnedFile {
        file: SerializedFile {
            path: text("path").to_owned(),
            content: text("content").to_owned(),
            encoding: match text("encoding") {
                "base64" => Some(Encoding::Base64),
                "utf8" => Some(Encoding::Utf8),
                _ => None,
            },
            managed_keys: file.get("managedKeys").cloned(),
            managed_entries: file
                .get("managedEntries")
                .and_then(Value::as_object)
                .cloned(),
        },
        ownership: file
            .get("ownership")
            .and_then(Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .map(|o| ResourceOwnership {
                        resource_id: o["resource_id"].as_str().unwrap_or_default().to_owned(),
                        action: match o["action"].as_str() {
                            Some("edit-file") => "edit-file",
                            Some("delete-directory") => "delete-directory",
                            _ => "delete-file",
                        },
                        ownership_key: o["ownership_key"].as_str().unwrap_or_default().to_owned(),
                        managed_container: o["managed_container"].as_bool().unwrap_or(false),
                    })
                    .collect()
            }),
    }
}

/// `withResourceRowIds`: each `sync:` ownership id replaced by the id of the library row of the
/// same type, name and namespace; an ownership with no row is dropped.
fn with_resource_row_ids(
    ctx: &Ctx,
    results: &[ApplyResult],
    emitted: &[Value],
) -> Result<Vec<(String, Vec<OwnedFile>)>, String> {
    let mut row_ids: Vec<(String, Option<String>)> = Vec::new();
    for resource in emitted {
        let text = |key: &str| {
            resource
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
        };
        let id = text("id");
        if row_ids.iter().any(|(known, _)| known == id) {
            continue;
        }
        let row = find_resource_by_key(ctx, text("type"), text("name"), text("namespace"))
            .map_err(|e| e.to_string())?;
        row_ids.push((id.to_owned(), row.map(|r| r.id)));
    }
    Ok(results
        .iter()
        .map(|result| {
            let files = result
                .files
                .iter()
                .map(|file| {
                    let mut owned = owned_file(file);
                    if let Some(ownership) = owned.ownership.take() {
                        if ownership.is_empty() {
                            owned.ownership = Some(ownership);
                        } else {
                            owned.ownership = Some(
                                ownership
                                    .into_iter()
                                    .filter_map(|mut entry| {
                                        if entry.resource_id.starts_with("sync:") {
                                            entry.resource_id = row_ids
                                                .iter()
                                                .find(|(id, _)| *id == entry.resource_id)
                                                .and_then(|(_, row)| row.clone())?;
                                        }
                                        (!entry.resource_id.is_empty()).then_some(entry)
                                    })
                                    .collect(),
                            );
                        }
                    }
                    owned
                })
                .collect();
            (result.platform_id.clone(), files)
        })
        .collect())
}

fn scan_results(slices: &[ScanSlice]) -> Vec<ScanResult> {
    slices
        .iter()
        .map(|slice| ScanResult {
            platform_id: slice.platform_id.clone(),
            resources: slice.resources.clone(),
        })
        .collect()
}

/// The real sync of either scope: the dry run's payload, then `materializeFiles` (replace,
/// through the apply's ownership checks: a file HarnessTap does not own is skipped and warned
/// about, never overwritten), the links and plugin material, a rescan persisted over the
/// library, and the written files recorded under their resource rows.
///
/// Held before anything is written: every hold of the dry run, what `check_writes` holds, a
/// rescan the library would not store, and any error before the writes. A project whose
/// instruction link would land outside it is refused. `stderr` gets the lines the original
/// prints there on the way. From the writes on, an error is the original's, its message as
/// `Error: <message>`; a hold there (none is expected) is answered as a failure, never handed
/// back. A project sync first registers the project
/// (`ensureProjectForRoot`) and saves a snapshot of what it is about to change; both come after
/// every hold, so a held sync leaves the library as it found it.
pub fn sync(
    ctx: &Ctx,
    platforms: &[String],
    scope: SyncScope,
    plugin_resource_mode: &str,
    cwd: &str,
    stderr: &mut Vec<String>,
) -> Result<Value, String> {
    let root_path = scope.root_path;
    let target = scope.target;
    let persist = PersistScanOptions {
        conflict_policy: Some(ModelConflictPolicy::Overwrite),
        namespace: None,
        origin_ref: Some(root_path),
    };
    // Nothing is written yet: any error here hands the request back.
    let as_held = |e: String| {
        if e.starts_with(HELD_PREFIX) {
            e
        } else {
            held_write(&format!(
                "before its writes, where the original throws ({e})"
            ))
        }
    };
    let mut planned = plan(ctx, platforms, scope, plugin_resource_mode, cwd).map_err(as_held)?;
    let paths = planned_paths(&planned);
    let material = material_input(root_path, &planned, &paths);
    check_project_links(&material)?;
    let material_plan = check_writes(ctx, &planned, &material).map_err(as_held)?;
    check_scan_results(&scan_results(&planned.slices), persist).map_err(as_held)?;
    // Checked here so that it holds before the writes; read again after the rescan below, which
    // creates the rows a first project sync records under (the original reads them there).
    let emitted: Vec<Value> = planned
        .emit_resources
        .iter()
        .cloned()
        .chain(
            to_portable_emit_resources(&planned.extracted.resources)
                .map_err(|_| held_write("where the portable form would throw"))?,
        )
        .collect();
    with_resource_row_ids(ctx, &planned.results, &emitted).map_err(as_held)?;

    let project =
        (target == SerializerTarget::Project).then(|| resolve_project_identity("/", root_path));
    if let Some(identity) = &project {
        // The project (an idempotent upsert) and its snapshot are the first writes: a failure
        // here hands the request back, whose wording this port does not model.
        let failed = |e: String| held_write(&format!("where the snapshot step fails ({e})"));
        let project = ensure_project_for_root(ctx, identity)
            .ok_or_else(|| held_write("for a project to move to its git origin"))?
            .map_err(failed)?;
        // A project sync extracts no plugin material, so its results are the original's
        // `preferred`.
        let generated: Vec<GeneratedPlatform> = planned
            .results
            .iter()
            .map(|r| GeneratedPlatform {
                platform_id: r.platform_id.clone(),
                files: r.files.iter().map(generated_file).collect(),
            })
            .collect();
        let state = capture_managed_snapshot_state(&CaptureInput {
            root_path,
            resources: Some(planned.emit_resources.clone()),
            generated: &generated,
            ..CaptureInput::default()
        });
        let label = format!("Before harness sync ({})", platforms.join(", "));
        create_snapshot(ctx, &project.id, &label, &state).map_err(failed)?;
    }

    // No policy is the original's `conflictPolicy: "replace"` (`plan_materialization`'s default).
    let mut options = MaterializeOptions::default();
    let materialized = materialize_files(ctx, &planned.files, root_path, &mut options, None);
    stderr.append(&mut options.stderr);
    let materialized = materialized?;
    let after = || -> Result<Vec<Value>, String> {
        let mut warnings =
            skipped_unowned_warnings(ctx, root_path, &materialized, &planned.results);
        let scope_name = match target {
            SerializerTarget::Global => "global",
            SerializerTarget::Project => "project",
        };
        let apply_id = ctx.ids.ulid();
        let made = write_material(ctx, scope_name, &material, &material_plan, &apply_id)?;
        warnings.extend(left_alone_warnings(&made.left, &planned.results));
        let after_slices = scan_slices(ctx, platforms, target, root_path)?;
        persist_scan_results(ctx, &scan_results(&after_slices), persist)?;
        let row_files = with_resource_row_ids(ctx, &planned.results, &emitted)?;
        let written: Vec<String> = materialized
            .written_files
            .iter()
            .map(|p| p.replace('\\', "/"))
            .chain(made.linked)
            .collect();
        let platform_results: Vec<PlatformWriteResult> = row_files
            .into_iter()
            .map(|(platform_id, files)| PlatformWriteResult {
                written_paths: files
                    .iter()
                    .map(|f| f.file.path.replace('\\', "/"))
                    .filter(|p| written.contains(p))
                    .collect(),
                platform_id,
                files,
                unchanged_paths: Vec::new(),
            })
            .collect();
        persist_written_materializations(ctx, scope_name, None, root_path, &platform_results)?;
        Ok(warnings)
    };
    // A hold past this point would hand the original a half-written home: answer as a failure.
    let warnings =
        after().map_err(|e| e.strip_prefix(HELD_PREFIX).map_or(e.clone(), str::to_owned))?;
    let mut payload = std::mem::take(&mut planned.payload);
    if let Some(Value::Array(list)) = payload.get_mut("surface_warnings") {
        list.extend(warnings);
    }
    Ok(Value::Object(payload))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    #[test]
    fn modes_map_and_others_are_held() {
        assert_eq!(link_mode("copy"), Ok(LinkMode::Copy));
        assert_eq!(link_mode("symlink"), Ok(LinkMode::Symlink));
        assert_eq!(link_mode("clone"), Ok(LinkMode::Clone));
        assert_eq!(
            link_mode("hardlink"),
            Err(format!(
                "{HELD_PREFIX}harness sync dry run with plugin resource mode \"hardlink\""
            ))
        );
    }

    fn file_modified_at(dir: &Path, name: &str, at: SystemTime) -> String {
        let path = dir.join(name);
        std::fs::write(&path, "x").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(at)
            .unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn mtimes_are_stat_mtime_ms() {
        let dir = std::env::temp_dir().join(format!("harness-union-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let after = file_modified_at(
            &dir,
            "after",
            UNIX_EPOCH + Duration::new(1_700_000_000, 250_000_000),
        );
        assert_eq!(mtime_ms(&after), Some(1_700_000_000_250.0));
        let before = file_modified_at(&dir, "before", UNIX_EPOCH - Duration::new(2, 500_000_000));
        assert_eq!(mtime_ms(&before), Some(-2_500.0));
        assert_eq!(mtime_ms(&dir.join("missing").to_string_lossy()), None);

        let root = dir.to_string_lossy().into_owned();
        let source = |v: Value| resource_mtime_ms(&root, &json!({ "source": v }));
        assert_eq!(source(json!("after")), Ok(Some(1_700_000_000_250.0)));
        assert_eq!(source(json!(after)), Ok(Some(1_700_000_000_250.0)));
        assert_eq!(source(json!("missing")), Ok(None));
        assert_eq!(source(json!("")), Ok(None));
        assert_eq!(source(Value::Null), Ok(None));
        assert_eq!(resource_mtime_ms(&root, &json!({})), Ok(None));
        assert_eq!(
            source(json!(5)),
            Err(format!(
                "{HELD_PREFIX}harness sync dry run with a resource source that is not a string"
            ))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn with_ctx(f: impl FnOnce(&Ctx)) {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        db_rs::schema::initialize_schema(&conn, Default::default()).unwrap();
        let db = db_rs::connection::Db::from_connection(conn, ":memory:");
        let env = |_: &str| None;
        f(&Ctx {
            db: &db,
            env: &env,
            clock: &models_rs::SystemClock,
            ids: &models_rs::UlidIds,
        });
    }

    fn planned(files: Vec<Value>, mode: LinkMode) -> Planned {
        Planned {
            payload: Map::new(),
            mode,
            slices: Vec::new(),
            emit_resources: Vec::new(),
            results: Vec::new(),
            files,
            links: Vec::new(),
            skill_hub_plans: Vec::new(),
            extracted: Extracted::default(),
            extra_results: Vec::new(),
            portable_platforms: Vec::new(),
            target: SerializerTarget::Global,
            skill_cursor_mode: None,
        }
    }

    fn held_for(ctx: &Ctx, root: &str, planned: &Planned) -> Option<String> {
        let paths = planned_paths(planned);
        check_writes(ctx, planned, &material_input(root, planned, &paths))
            .err()
            .map(|e| {
                e.strip_prefix(&format!("{HELD_PREFIX}harness sync "))
                    .unwrap()
                    .to_owned()
            })
    }

    #[test]
    fn writes_the_port_does_not_make_are_held_and_config_merges_are_not() {
        let dir = std::env::temp_dir().join(format!("harness-union-write-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".claude")).unwrap();
        std::fs::write(dir.join(".claude/CLAUDE.md"), "Mine.").unwrap();
        let root = dir.to_string_lossy().into_owned();
        with_ctx(|ctx| {
            let file = |path: &str, content: &str| json!({ "path": path, "content": content });
            let plain = planned(
                vec![file(".claude/skills/a/SKILL.md", "A")],
                LinkMode::Symlink,
            );
            assert_eq!(held_for(ctx, &root, &plain), None);

            // A link is written over nothing, and looks at what is there when it gets to it.
            let link = |path: &str| InstructionLink {
                path: path.to_owned(),
                target: ".codex/AGENTS.md".to_owned(),
            };
            let mut linked = planned(Vec::new(), LinkMode::Symlink);
            linked.links = vec![link(".claude/CLAUDE.md")];
            assert_eq!(held_for(ctx, &root, &linked), None);
            linked.mode = LinkMode::Copy;
            assert_eq!(held_for(ctx, &root, &linked), None);
            linked.mode = LinkMode::Symlink;
            linked.links = vec![link("CLAUDE.md")];
            assert_eq!(held_for(ctx, &root, &linked), None);

            // Plugin registries and host plugin folders are written through the apply.
            for path in [
                ".claude/plugins/installed_plugins.json",
                ".claude/plugins/known_marketplaces.json",
                ".claude/plugins/cache/m/p/1/x.md",
                ".harnesstap/cache/native-agent-plugins/p/x.md",
            ] {
                assert_eq!(
                    held_for(ctx, &root, &planned(vec![file(path, "{}")], LinkMode::Copy)),
                    None
                );
            }

            // Shared configs merge key by key and are backed up by the apply: written, even
            // when already there with other bytes.
            let keyed = json!({ "path": ".cursor/mcp.json", "content": "{}", "managedKeys": {}, "managedEntries": {} });
            for files in [
                vec![keyed],
                vec![file(".claude/CLAUDE.md", "Theirs.")],
                vec![file(".claude/settings.json", "{}")],
                vec![file(".codex/AGENTS.md", "x")],
            ] {
                assert_eq!(held_for(ctx, &root, &planned(files, LinkMode::Copy)), None);
            }
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn owned_files_read_encoding_and_actions() {
        let file = json!({
            "path": "a.md",
            "content": "QQ==",
            "encoding": "base64",
            "managedKeys": { "k": true },
            "managedEntries": { "e": [] },
            "ownership": [
                { "resource_id": "r1", "action": "edit-file", "ownership_key": "k1", "managed_container": false },
                { "resource_id": "r2", "action": "delete-directory", "ownership_key": "k2", "managed_container": true },
                { "resource_id": "r3", "action": "delete-file", "ownership_key": "k3" },
            ],
        });
        let owned = owned_file(&file);
        assert_eq!(owned.file.path, "a.md");
        assert_eq!(owned.file.content, "QQ==");
        assert_eq!(owned.file.encoding, Some(Encoding::Base64));
        assert_eq!(owned.file.managed_keys, Some(json!({ "k": true })));
        assert_eq!(
            owned.file.managed_entries,
            json!({ "e": [] }).as_object().cloned()
        );
        let ownership = owned.ownership.unwrap();
        let actions: Vec<_> = ownership
            .iter()
            .map(|o| {
                (
                    o.resource_id.as_str(),
                    o.action,
                    o.ownership_key.as_str(),
                    o.managed_container,
                )
            })
            .collect();
        assert_eq!(
            actions,
            [
                ("r1", "edit-file", "k1", false),
                ("r2", "delete-directory", "k2", true),
                ("r3", "delete-file", "k3", false)
            ]
        );
        assert_eq!(
            owned_file(&json!({ "path": "b", "encoding": "utf8" }))
                .file
                .encoding,
            Some(Encoding::Utf8)
        );
        let bare = owned_file(&json!({ "path": "c" }));
        assert_eq!((bare.file.encoding, bare.ownership), (None, None));
    }

    #[test]
    fn scan_results_keep_each_slice() {
        let slices = vec![
            ScanSlice {
                platform_id: "a".into(),
                resources: vec![json!({ "name": "x" })],
                mtimes_ms: None,
            },
            ScanSlice {
                platform_id: "b".into(),
                resources: Vec::new(),
                mtimes_ms: None,
            },
        ];
        let results = scan_results(&slices);
        let got: Vec<_> = results
            .iter()
            .map(|r| (r.platform_id.as_str(), r.resources.clone()))
            .collect();
        assert_eq!(
            got,
            [("a", vec![json!({ "name": "x" })]), ("b", Vec::new())]
        );
    }

    fn insert_resource(ctx: &Ctx, id: &str, kind: &str, name: &str) {
        ctx.db
            .conn
            .execute(
                "INSERT INTO resources (id, type, name, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, '2026-01-01', '2026-01-01')",
                [id, kind, name],
            )
            .unwrap();
    }

    #[test]
    fn sync_ownerships_take_the_library_row_ids() {
        with_ctx(|ctx| {
            insert_resource(ctx, "row-a", "skill", "a");
            insert_resource(ctx, "row-b", "skill", "b");
            let emitted = vec![
                json!({ "id": "sync:a", "type": "skill", "name": "a", "namespace": "" }),
                json!({ "id": "sync:a", "type": "skill", "name": "b", "namespace": "" }),
                json!({ "id": "sync:b", "type": "skill", "name": "b", "namespace": "" }),
                json!({ "id": "sync:c", "type": "skill", "name": "c", "namespace": "" }),
            ];
            let own = |id: &str| json!({ "resource_id": id, "action": "delete-file", "ownership_key": id, "managed_container": false });
            let results = vec![
                ApplyResult {
                    platform_id: "p1".into(),
                    files: vec![
                        json!({ "path": "a", "content": "", "ownership": [own("sync:a"), own("sync:b"), own("sync:c"), own("kept")] }),
                        json!({ "path": "e", "content": "", "ownership": [] }),
                        json!({ "path": "n", "content": "" }),
                    ],
                    surface_warnings: Vec::new(),
                },
                ApplyResult {
                    platform_id: "p2".into(),
                    files: Vec::new(),
                    surface_warnings: Vec::new(),
                },
            ];
            let got = with_resource_row_ids(ctx, &results, &emitted).unwrap();
            assert_eq!(got.len(), 2);
            assert_eq!((got[0].0.as_str(), got[1].0.as_str()), ("p1", "p2"));
            let ids = |i: usize| {
                got[0].1[i]
                    .ownership
                    .as_ref()
                    .map(|o| o.iter().map(|e| e.resource_id.clone()).collect::<Vec<_>>())
            };
            assert_eq!(
                ids(0),
                Some(vec!["row-a".into(), "row-b".into(), "kept".into()])
            );
            assert_eq!(ids(1), Some(Vec::new()));
            assert_eq!(ids(2), None);
        });
    }

    #[test]
    fn skipped_files_warn_once_each_with_the_first_harness() {
        let dir = std::env::temp_dir().join(format!("harness-union-warn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, content) in [("mine", "mine"), ("same", "S"), ("kept", "k")] {
            std::fs::write(dir.join(name), content).unwrap();
        }
        let root = dir.to_string_lossy().into_owned();
        with_ctx(|ctx| {
            let file = |path: &str, content: &str| json!({ "path": path, "content": content });
            let results = vec![
                ApplyResult {
                    platform_id: "first".into(),
                    files: vec![file("mine", "theirs"), file("same", "S")],
                    surface_warnings: Vec::new(),
                },
                ApplyResult {
                    platform_id: "second".into(),
                    files: vec![file("mine", "other"), file("kept", "x"), file("only", "o")],
                    surface_warnings: Vec::new(),
                },
            ];
            let materialized = MaterializationResult {
                cancelled: false,
                written_files: Vec::new(),
                skipped_files: vec!["mine".into(), "same".into(), "kept".into(), "only".into()],
                adopted_files: None,
                unchanged_files: Some(vec!["kept".into()]),
                conflicts: Vec::new(),
            };
            let warnings = skipped_unowned_warnings(ctx, &root, &materialized, &results);
            let got: Vec<_> = warnings
                .iter()
                .map(|w| (w["harness"].as_str().unwrap(), w["path"].as_str().unwrap()))
                .collect();
            assert_eq!(got, [("first", "mine"), ("second", "only")]);
            assert_eq!(
                warnings[0],
                json!({
                    "harness": "first",
                    "path": "mine",
                    "category": "unowned-file",
                    "message": "mine is already there and HarnessTap did not write it. Left it as it is.",
                    "alias_harnesses": [],
                })
            );
            let none = MaterializationResult {
                unchanged_files: None,
                ..materialized
            };
            assert_eq!(
                skipped_unowned_warnings(ctx, &root, &none, &results).len(),
                3
            );
            let unknown = skipped_unowned_warnings(
                ctx,
                &root,
                &MaterializationResult {
                    skipped_files: vec!["ghost".into()],
                    ..none
                },
                &[],
            );
            assert_eq!(unknown[0]["harness"], "");
        });
        let _ = std::fs::remove_dir_all(&dir);
    }
}
