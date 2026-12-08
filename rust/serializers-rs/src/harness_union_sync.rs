//! The dry run of `syncConfiguredHarnesses` (`src/services/harness-union-sync.ts`) at the global
//! scope: what a harness sync would write, and how many resources it would add, remove or
//! change per harness. Reads only; nothing is written.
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

use harness_rs::instruction_links::{LinkMode, pair_instruction_files};
use harness_rs::resource_union::{
    ScanSlice, resource_identity, to_portable_emit_resources, union_harness_resources,
};
use harness_rs::sync_preview::{Extracted as PreviewExtracted, count_harness_sync_changes};
use models_rs::Ctx;
use serde_json::{Map, Value, json};

use crate::HELD_PREFIX;
use crate::applier::{ApplyResult, GenerateFilesOptions, generate_files};
use crate::base::SerializerTarget;
use crate::host_plugin_extract::extract_host_plugin_material;
use crate::host_plugin_material::{
    ExtractedSkill, plan_plugin_skill_hub, portable_harnesses_for_plugin_fanout,
};
use crate::js::join;
use crate::platform_serializers::get_platform_serializer;
use crate::scanner::drop_plugin_translated_resources;
use crate::shared_emit_paths::{
    collect_managed_skill_placements, flatten_unique_files, pin_skill_emits_to_existing_live_paths,
    prefer_shared_skill_emits,
};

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
fn scan_slices(ctx: &Ctx, platforms: &[String], root_path: &str) -> Result<Vec<ScanSlice>, String> {
    let mut slices = Vec::new();
    for platform_id in platforms {
        let scanned = get_platform_serializer(platform_id)?.scan_global(root_path)?;
        let resources = drop_plugin_translated_resources(ctx, root_path, scanned)?;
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

/// `syncConfiguredHarnesses({ scope: "global", dryRun: true })` once the selection has at
/// least two harnesses: the payload the original answers with. `platforms` are the unique
/// registered harnesses, `plugin_resource_mode` the request's or the settings' mode, `cwd` the
/// working folder relative plugin refs resolve against.
pub fn global_dry_run(
    ctx: &Ctx,
    platforms: &[String],
    home_root: &str,
    plugin_resource_mode: &str,
    cwd: &str,
) -> Result<Value, String> {
    let root_path = home_root;
    let target = SerializerTarget::Global;
    let mode = link_mode(plugin_resource_mode)?;
    let slices = scan_slices(ctx, platforms, root_path)?;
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
    let mut extracted = crate::host_plugin_extract::Extracted::default();
    let mut skill_hub_plans = Vec::new();
    if !portable_platforms.is_empty() {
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

    let all_results: Vec<ApplyResult> = preferred.into_iter().chain(extra_results).collect();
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
}
