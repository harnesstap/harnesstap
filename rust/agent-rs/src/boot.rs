//! The sidecar's boot (`bootAgentDatabase` in `src/agent/serve.ts`): `assertHomeWritable`,
//! then `bootstrapLocalLibrary` (`src/services/bootstrap-local-library.ts`): the schema,
//! `ensureDefaultEnvironment`, `scanAndPersistHomeDefaults` and
//! `seedDefaultProfileFromLibrary`. The status refresh worker and the update check schedule
//! are not started here.
//!
//! Every row is written in one transaction, committed once the boot is through; the two
//! pointer files are written just before. A platform whose files cannot be read is left out of
//! the home scan, and the rows it had stay.

use std::path::Path;

use db_rs::connection::Db;
use db_rs::paths::{Env, posix_join};
use models_rs::resource::{ConflictPolicy, ListFilters, list_resources};
use models_rs::{SystemClock, UlidIds};
use serializers_rs::scan_persist::{
    PersistScanOptions, persist_scan_results, reconcile_local_snapshot_scan,
};
use serializers_rs::scanner::{ScanResult, scan_home_readable};

use crate::health::resolve_home_root_in;

const GLOBAL_DEFAULT_PROFILE_NAME: &str = "global default";
const LEGACY_DEFAULT_PROFILE_NAME: &str = "default";
const PROFILE_PLUGIN_TAG: &str = "profile";

/// `getDb` + `initializeSchema`.
pub fn open_library(env: &dyn Env) -> Result<Db, String> {
    let db = db_rs::connection::open(env)?;
    db_rs::schema::initialize_schema(&db.conn, Default::default()).map_err(|e| e.to_string())?;
    Ok(db)
}

/// The model context the ported services take.
pub fn model<'a>(db: &'a Db, env: &'a dyn Env) -> models_rs::Ctx<'a> {
    models_rs::Ctx {
        db,
        env,
        clock: &SystemClock,
        ids: &UlidIds,
    }
}

/// `readActiveEnvironmentName` and `getActiveProfileName`'s read: a non-empty string `name`.
/// `Err` where the file nests too deep to read.
fn read_name_file(path: &str) -> Result<Option<String>, String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Ok(None);
    };
    let parsed = js_json_rs::parse_bounded(&text)
        .ok_or_else(|| format!("{path} is JSON nested too deep to read"))?;
    Ok(match parsed.as_ref().ok().and_then(|v| v.get("name")) {
        Some(js_json_rs::JsonValue::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    })
}

/// `JSON.stringify({ name }, null, 2)` and a newline, after `mkdirSync(dir, { recursive })`.
fn write_name_file(dir: &str, file: &str, name: &str) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    std::fs::write(
        posix_join(&[dir, file]),
        emit_rs::json::to_file_string(&serde_json::json!({ "name": name })),
    )
    .map_err(|e| e.to_string())
}

/// `assertHomeWritable`.
fn assert_home_writable(dir: &str) -> Result<(), String> {
    let probe = posix_join(&[dir, ".write-probe"]);
    std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&probe, "ok"))
        .and_then(|()| std::fs::remove_file(&probe))
        .map_err(|_| format!("HarnessTap data folder is not writable: {dir}"))
}

/// `migrateLegacyDefaultProfile`: renames a `default` profile to `global default` when no plugin
/// has that name. Whether it did.
pub fn rename_legacy_default_profile(model: &models_rs::Ctx) -> Result<bool, String> {
    let (old, new) = (LEGACY_DEFAULT_PROFILE_NAME, GLOBAL_DEFAULT_PROFILE_NAME);
    let plugins = plugin_model_rs::list_plugins(model).map_err(|e| e.to_string())?;
    let legacy = plugins
        .iter()
        .find(|p| p.name == old && p.tags.iter().any(|t| t == PROFILE_PLUGIN_TAG));
    let Some(legacy) = legacy.filter(|_| plugins.iter().all(|p| p.name != new)) else {
        return Ok(false);
    };
    plugin_model_rs::update_plugin_name(model, &legacy.id, new).map_err(|e| e.to_string())?;
    models_rs::resource::rename_plugin_typed_resources(model, old, new)
        .map_err(|e| e.to_string())?;
    models_rs::global_apply_snapshot::rename_global_apply_snapshots_profile(model, old, new)
        .map_err(|e| e.to_string())?;
    Ok(true)
}

/// `seedDefaultProfileFromLibrary`: whether the active profile pointer is to be set to
/// `global default`. `active` is the profile it names.
fn seed_default_profile(model: &models_rs::Ctx, active: Option<&str>) -> Result<bool, String> {
    let renamed_active =
        rename_legacy_default_profile(model)? && active == Some(LEGACY_DEFAULT_PROFILE_NAME);
    let plugins = plugin_model_rs::list_plugins(model).map_err(|e| e.to_string())?;
    let is_profile = |p: &plugin_model_rs::Plugin| p.tags.iter().any(|t| t == PROFILE_PLUGIN_TAG);
    let named = |n: &str| plugins.iter().find(|p| p.name == n && is_profile(p));
    let (plugin, created) = match named(GLOBAL_DEFAULT_PROFILE_NAME) {
        Some(p) => (p.clone(), false),
        None if plugins.iter().any(is_profile) => return Ok(false),
        None => {
            // `version: "1.0.0"` is `createPlugin`'s default.
            let input = plugin_model_rs::CreatePluginInput {
                name: GLOBAL_DEFAULT_PROFILE_NAME.to_owned(),
                description: Some("Bootstrap profile from init".to_owned()),
                tags: Some(vec![PROFILE_PLUGIN_TAG.to_owned()]),
                ..Default::default()
            };
            let plugin =
                plugin_model_rs::create_plugin(model, &input).map_err(|e| e.to_string())?;
            (plugin, true)
        }
    };
    let attached =
        plugin_model_rs::get_plugin_resources(model, &plugin.id).map_err(|e| e.to_string())?;
    if !attached
        .iter()
        .any(|a| a.resource.resource_type != "plugin")
    {
        let resources =
            list_resources(model, &ListFilters::default()).map_err(|e| e.to_string())?;
        for resource in resources {
            if resource.resource_type == "plugin" {
                continue;
            }
            let value = serde_json::to_value(&resource).map_err(|e| e.to_string())?;
            let scope = harness_scope_rs::port::disk_capture_harness_scope(value)?;
            plugin_model_rs::add_resource_to_plugin(model, &plugin.id, &resource.id, Some(&scope))
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(created || renamed_active || active.is_none())
}

/// `bootAgentDatabase`: `Ok(first_run)`, the value `getAgentFirstRun` then returns. Folders
/// are listed in the file system's order, as the Bun sidecar lists them (see [`crate::handle`]).
pub fn boot(env: &dyn Env) -> Result<bool, String> {
    emit_rs::listing::with_order(emit_rs::listing::ListingOrder::Disk, || {
        boot_in_disk_order(env)
    })
}

fn boot_in_disk_order(env: &dyn Env) -> Result<bool, String> {
    let dir = db_rs::paths::harnesstap_dir(env);
    // Both pointers are read before anything is written; nothing below writes them until the
    // end.
    let environment_name = read_name_file(&posix_join(&[&dir, "active-environment.json"]))?;
    let profile_name = read_name_file(&posix_join(&[&dir, "active-profile.json"]))?;
    assert_home_writable(&dir)?;
    let first_run = !Path::new(&db_rs::paths::db_path(env)).exists();
    let home_root = resolve_home_root_in(env);
    let db = open_library(env)?;
    let model = model(&db, env);
    // Rolled back when dropped: on an error.
    let tx = db.conn.unchecked_transaction().map_err(|e| e.to_string())?;
    // ensureDefaultEnvironment
    let mut environment_pointer = false;
    if models_rs::environment::list_environments(&model)
        .map_err(|e| e.to_string())?
        .is_empty()
    {
        models_rs::environment::create_environment(&model, "default", Some("Default environment"))
            .map_err(|e| e.to_string())?;
        environment_pointer = environment_name.is_none();
    }
    // scanAndPersistHomeDefaults
    let (results, warnings, complete) = scan_home_readable(&model, &home_root)?;
    for warning in &warnings {
        eprintln!("[ht-agent] {warning}");
    }
    let scanned: Vec<ScanResult> = results
        .iter()
        .map(|r| ScanResult {
            platform_id: r.platform_id.clone(),
            resources: r.resources.clone(),
        })
        .collect();
    persist_scan_results(
        &model,
        &scanned,
        PersistScanOptions {
            conflict_policy: Some(ConflictPolicy::Skip),
            namespace: None,
            origin_ref: Some(&home_root),
        },
    )
    .map_err(|e| e.to_string())?;
    if complete {
        reconcile_local_snapshot_scan(&model, &home_root, &scanned, "")?;
    }
    // seedDefaultProfileFromLibrary
    let active = profile_name.filter(|n| emit_rs::js::trim(n) != "empty");
    let profile_pointer = seed_default_profile(&model, active.as_deref())?;
    if environment_pointer {
        write_name_file(&dir, "active-environment.json", "default")?;
    }
    if profile_pointer {
        write_name_file(&dir, "active-profile.json", GLOBAL_DEFAULT_PROFILE_NAME)?;
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(first_run)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_data_folder_that_cannot_be_written_fails_the_boot() {
        let file = std::env::temp_dir().join(format!("agent-rs-not-a-dir-{}", std::process::id()));
        std::fs::write(&file, "x").unwrap();
        let dir = file.to_string_lossy().into_owned();
        assert_eq!(
            assert_home_writable(&dir),
            Err(format!("HarnessTap data folder is not writable: {dir}"))
        );
        std::fs::remove_file(&file).unwrap();
        let ok = std::env::temp_dir().join(format!("agent-rs-writable-{}", std::process::id()));
        let ok_dir = ok.to_string_lossy().into_owned();
        assert_eq!(assert_home_writable(&ok_dir), Ok(()));
        assert!(!ok.join(".write-probe").exists());
        std::fs::remove_dir_all(&ok).unwrap();
    }
}
