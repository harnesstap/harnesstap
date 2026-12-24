//! The workspace archive (`exportMigrationState` and `importMigrationState` in
//! `src/services/migrate.ts`): every plugin, environment and harness preference, the settings
//! and the active profile, as a `.tar.gz` or, for an output ending in `.json`, one document.
//!
//! An export is built in memory and written in one step. An import reads and checks the whole
//! archive, copies the library to `backups/`, then writes everything in one transaction.

use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;

use apm_rs::tar_archive::{UNPACKED_LIMIT, read_tar_gz, write_tar_gz};
use config_edit_rs::parse_toml;
use db_rs::paths::posix_join;
use host_plugins_rs::spec_mcp::format_transport_toml;
use models_rs::Ctx;
use models_rs::environment::{
    Environment, add_secret_ref_to_environment, create_environment, get_environment_by_name,
    get_environment_resources, get_environment_secret_refs, list_environments,
    upsert_environment_env_var,
};
use models_rs::harness::{get_harness_preference, set_harness_preference};
use plugin_model_rs::name::slugify_ap_name;
use plugin_model_rs::{delete_plugin, get_plugin_resources, list_plugins, transaction};
use serde_json::{Map, Value, json};
use settings_rs::HarnesstapSettings;

use crate::ap_build::{BuildError, build_package, envelope_value};
use crate::ap_import::{CreatedFiles, ImportApPackageOptions, import_ap_package_files};
use crate::ap_package::{ParsedApPackage, parse_ap_package_files};
use crate::migrate_export::{mkdtemp, node_tmpdir};
use crate::package_export::{ExportError, write_file, write_private_file};
use crate::{ApPackageFiles, bytes_from_package_files, to_package_files};

const MANIFEST_VERSION: u32 = 2;
const PROVIDERS: [&str; 3] = ["keychain", "env", "file"];

fn failed(message: impl ToString) -> ExportError {
    ExportError::Failed(message.to_string())
}

fn pretty(value: &Value) -> Vec<u8> {
    emit_rs::json::stringify(value, "  ").into_bytes()
}

/// `name`, or `name-2`, `name-3`... when it is taken.
fn unique(name: String, taken: &mut HashSet<String>) -> String {
    let mut free = name.clone();
    let mut n = 2;
    while !taken.insert(free.to_lowercase()) {
        free = format!("{name}-{n}");
        n += 1;
    }
    free
}

/// `formatEnvironmentToml(toEnvironmentDocument(environment))`.
fn environment_toml(ctx: &Ctx, environment: &Environment) -> Result<String, String> {
    let refs = get_environment_secret_refs(ctx, &environment.id)?;
    let mut values = Map::new();
    for entry in get_environment_resources(ctx, &environment.id)? {
        let metadata = &entry.resource.metadata;
        if entry.resource.resource_type == "env_var"
            && let Some(key) = metadata["key"].as_str()
            && refs.iter().all(|r| r.key != key)
        {
            let value = metadata["value"].as_str().unwrap_or_default();
            values.insert(key.to_owned(), value.into());
        }
    }
    let mut document = Map::new();
    document.insert("name".into(), environment.name.as_str().into());
    document.insert("values".into(), values.into());
    if !refs.is_empty() {
        let refs: Map<String, Value> = refs
            .into_iter()
            .map(|r| (r.key, json!({ "provider": r.provider, "ref": r.reference })))
            .collect();
        document.insert("secret_refs".into(), refs.into());
    }
    format_transport_toml(&document)
}

/// What [`export`] wrote.
pub struct Exported {
    pub manifest: Value,
    pub warnings: Vec<String>,
}

/// Exports the library and the settings of `harnesstap_dir` to `output`, an absolute path.
pub fn export(
    ctx: &Ctx,
    harnesstap_dir: &str,
    output: &str,
    include_plugins: bool,
) -> Result<Exported, ExportError> {
    let mut warnings = Vec::new();
    let mut taken = HashSet::new();
    let mut packages: Vec<(String, ApPackageFiles)> = Vec::new();
    let plugins = list_plugins(ctx).map_err(failed)?;
    for plugin in &plugins {
        match build_package(ctx, &plugin.id, false) {
            Ok(package) => {
                warnings.extend(package.warnings);
                packages.push((
                    unique(slugify_ap_name(&plugin.name), &mut taken),
                    package.files,
                ));
            }
            Err(BuildError::Invalid(_)) => warnings.push(format!(
                "Skipped plugin \"{}\". Its version is not valid semver.",
                plugin.name
            )),
            Err(e) => return Err(failed(format!("{}: {}", plugin.name, e.message()))),
        }
    }
    taken.clear();
    let mut environments = Vec::new();
    for environment in list_environments(ctx).map_err(failed)? {
        let toml = environment_toml(ctx, &environment).map_err(failed)?;
        let name = &environment.name;
        let file = if name.contains(['/', '\0']) || name.starts_with('.') || name.len() > 200 {
            slugify_ap_name(name)
        } else {
            name.clone()
        };
        environments.push((unique(file, &mut taken), toml));
    }
    let harness = get_harness_preference(ctx).map_err(failed)?.map(
        |h| json!({ "registered_harnesses": h.registered_harnesses, "updated_at": h.updated_at }),
    );
    let config = settings_rs::load_settings(harnesstap_dir).to_value();
    let profile = match fs::read(posix_join(&[harnesstap_dir, "active-profile.json"])) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(failed(format!("Could not read active-profile.json: {e}"))),
    };
    let slugs: Vec<&str> = packages.iter().map(|(slug, _)| slug.as_str()).collect();
    let manifest = json!({
        "version": MANIFEST_VERSION,
        "exported_at": ctx.clock.now_iso(),
        "plugin_count": plugins.len(),
        "environment_count": environments.len(),
        "plugins": slugs,
        "include_plugins": include_plugins,
        "includes_active_profile": profile.is_some(),
    });

    if output.ends_with(".json") && !output.ends_with(".ap.json") {
        let profile = match profile {
            Some(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| failed(format!("Could not read active-profile.json: {e}")))?,
            None => Value::Null,
        };
        let plugins: Vec<Value> = packages.iter().map(|(_, f)| envelope_value(f)).collect();
        let environments: Vec<String> = environments.into_iter().map(|(_, toml)| toml).collect();
        let state = json!({
            "manifest": manifest,
            "harness": harness,
            "config": config,
            "active_profile": profile,
            "plugins": plugins,
            "environments": environments,
        });
        write_file(output, &pretty(&state))?;
        return Ok(Exported { manifest, warnings });
    }

    let mut entries = vec![
        ("./".to_owned(), Vec::new()),
        ("./manifest.json".into(), pretty(&manifest)),
        ("./config.json".into(), pretty(&config)),
    ];
    if let Some(harness) = harness {
        entries.push(("./harness.json".into(), pretty(&harness)));
    }
    if let Some(profile) = profile {
        entries.push(("./active-profile.json".into(), profile));
    }
    entries.push(("./environments/".into(), Vec::new()));
    for (name, toml) in environments {
        entries.push((format!("./environments/{name}.toml"), toml.into_bytes()));
    }
    entries.push(("./plugins/".into(), Vec::new()));
    for (slug, files) in &packages {
        for (path, bytes) in bytes_from_package_files(files).map_err(|e| failed(e.message()))? {
            entries.push((format!("./plugins/{slug}/{path}"), bytes));
        }
    }
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let archive = write_tar_gz(&entries, seconds).map_err(failed)?;
    write_file(output, &archive)?;
    Ok(Exported { manifest, warnings })
}

struct EnvironmentDocument {
    name: String,
    values: Vec<(String, String)>,
    /// `(key, provider, ref)`.
    refs: Vec<(String, String, String)>,
}

/// `parseEnvironmentToml`.
fn parse_environment(raw: &str) -> Result<EnvironmentDocument, String> {
    let document = parse_toml(raw)?;
    let mut name = document.get("name").and_then(Value::as_str);
    let mut table = &document;
    if let Some(named) = document.get("environments").and_then(Value::as_object) {
        name = name.or_else(|| named.keys().next().map(String::as_str));
        table = name
            .and_then(|name| named.get(name)?.as_object())
            .ok_or("Environment import payload must include a named environment")?;
    }
    let name = name
        .filter(|name| !name.is_empty())
        .ok_or("Environment import payload must include a non-empty name")?;
    let text = |key: &str, value: &Value| match value {
        Value::String(text) => Ok(text.clone()),
        Value::Number(_) | Value::Bool(_) => Ok(value.to_string()),
        _ => Err(format!(
            "Environment {name}: the value of {key} is not text"
        )),
    };
    let values = match table.get("values") {
        Some(Value::Object(values)) => values
            .iter()
            .map(|(key, value)| Ok((key.clone(), text(key, value)?)))
            .collect::<Result<_, String>>()?,
        _ => return Err("Environment import payload must include values table".into()),
    };
    let mut refs = Vec::new();
    for (key, entry) in table
        .get("secret_refs")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        match (entry["provider"].as_str(), entry["ref"].as_str()) {
            (Some(provider), Some(reference)) if PROVIDERS.contains(&provider) => {
                refs.push((key.clone(), provider.to_owned(), reference.to_owned()));
            }
            _ => {
                return Err(format!(
                    "Environment {name}: the secret reference {key} is not valid"
                ));
            }
        }
    }
    Ok(EnvironmentDocument {
        name: name.to_owned(),
        values,
        refs,
    })
}

/// An archive that is read and checked.
pub struct Workspace {
    pub manifest: Value,
    plugins: Vec<(ApPackageFiles, ParsedApPackage)>,
    environments: Vec<EnvironmentDocument>,
    harnesses: Option<Vec<String>>,
    settings: Option<HarnesstapSettings>,
    profile: Option<Value>,
}

/// `selectionFromArchive`.
fn harnesses(raw: &Value) -> Vec<String> {
    let list = |key: &str| {
        let items = raw[key].as_array().into_iter().flatten();
        items
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    if raw["registered_harnesses"].is_array() {
        return list("registered_harnesses");
    }
    let main = raw["main_harness"].as_str().map(str::to_owned);
    main.into_iter().chain(list("alias_harnesses")).collect()
}

/// The settings a `config.json` stands for, unknown and invalid values left out.
fn read_settings(ctx: &Ctx, config: &[u8]) -> Result<HarnesstapSettings, String> {
    let tmp = node_tmpdir(&|key| ctx.env.var(key));
    let folder = mkdtemp(&posix_join(&[&tmp, "harnesstap-migrate-"])).map_err(|e| e.to_string())?;
    let written = write_file(&posix_join(&[&folder, "config.json"]), config);
    let settings = settings_rs::load_settings(&folder);
    let _ = fs::remove_dir_all(&folder);
    written.map_err(|e| e.message().to_owned())?;
    Ok(settings)
}

/// Reads the `.tar.gz` at `path`. Writes nothing to the library.
pub fn read(ctx: &Ctx, path: &str) -> Result<Workspace, String> {
    let unreadable = |e: std::io::Error| format!("Could not read {path}: {e}");
    let size = fs::metadata(path).map_err(unreadable)?.len();
    if size > UNPACKED_LIMIT {
        return Err("The archive is too large to import.".into());
    }
    let files = read_tar_gz(&fs::read(path).map_err(unreadable)?)?;
    let file = |name: &str| {
        files
            .iter()
            .find(|(p, _)| p == name)
            .map(|(_, bytes)| bytes)
    };
    let document = |name: &str| -> Result<Option<Value>, String> {
        file(name)
            .map(|bytes| serde_json::from_slice(bytes))
            .transpose()
            .map_err(|e| format!("The archive's {name} is not valid JSON: {e}"))
    };
    let manifest =
        document("manifest.json")?.ok_or("The archive has no manifest.json, which is required.")?;
    match &manifest["version"] {
        version if version.as_u64() == Some(u64::from(MANIFEST_VERSION)) => {}
        version if version.as_u64() == Some(1) => {
            return Err(
                "This archive uses manifest version 1, which stored plugins as TOML. \
                        Version 1 archives were never released and are not supported."
                    .into(),
            );
        }
        version => return Err(format!("Unsupported migration manifest version: {version}")),
    }

    let mut folders: Vec<(&str, Vec<(String, Vec<u8>)>)> = Vec::new();
    let mut environments = Vec::new();
    for (path, bytes) in &files {
        if let Some(rest) = path.strip_prefix("plugins/") {
            match rest.split_once('/') {
                Some((folder, inner)) => {
                    let inner = (inner.to_owned(), bytes.clone());
                    match folders.iter_mut().find(|(name, _)| *name == folder) {
                        Some((_, files)) => files.push(inner),
                        None => folders.push((folder, vec![inner])),
                    }
                }
                None if rest.to_lowercase().ends_with(".toml") => {
                    return Err(
                        "This archive stores plugins as TOML, which is no longer supported. \
                                Re-export with a current CLI to produce Agent Plugins packages."
                            .into(),
                    );
                }
                None => {}
            }
        } else if let Some(name) = path.strip_prefix("environments/")
            && name.ends_with(".toml")
            && !name.contains('/')
        {
            let raw = std::str::from_utf8(bytes).map_err(|e| format!("{path}: {e}"))?;
            environments.push(parse_environment(raw).map_err(|e| format!("{path}: {e}"))?);
        }
    }
    let mut plugins = Vec::new();
    for (folder, files) in folders {
        if files.iter().all(|(path, _)| path != "plugin.json") {
            return Err(format!(
                "Archive plugin directory {folder} is missing plugin.json"
            ));
        }
        let read = to_package_files(&files)
            .and_then(|files| parse_ap_package_files(&files).map(|parsed| (files, parsed)));
        plugins.push(read.map_err(|e| format!("{folder}: {}", e.message()))?);
    }
    let profile = document("active-profile.json")?.filter(|p| p["name"].is_string());
    Ok(Workspace {
        harnesses: document("harness.json")?
            .filter(Value::is_object)
            .map(|h| harnesses(&h)),
        settings: match document("config.json")? {
            Some(Value::Object(_)) => file("config.json")
                .map(|c| read_settings(ctx, c))
                .transpose()?,
            _ => None,
        },
        manifest,
        plugins,
        environments,
        profile,
    })
}

/// What [`import`] stored.
#[derive(Debug, Default)]
pub struct Imported {
    pub plugins: usize,
    pub environments: usize,
    /// The plugins the library had at the same version: they are as they were.
    pub kept: Vec<String>,
}

/// Copies the library to `backups/` and answers the copy's path. Not inside a transaction
/// (`VACUUM`).
fn back_up_library(ctx: &Ctx) -> Result<String, String> {
    let dir = posix_join(&[&db_rs::paths::harnesstap_dir(ctx.env), "backups"]);
    fs::create_dir_all(&dir).map_err(|e| format!("Couldn't create {dir}: {e}"))?;
    let stamp = ctx.clock.now_iso().replace(['-', ':'], "");
    let stamp = stamp.split('.').next().unwrap_or("");
    let id = ctx.ids.ulid();
    let file = format!("{dir}/harnesstap-{stamp}Z-{id}-before-workspace-import.db");
    ctx.db
        .conn
        .execute("VACUUM INTO ?", [&file])
        .map_err(|e| e.to_string())?;
    Ok(file)
}

/// Stores `workspace`. The copy of the library in `backups/` is made first; a failure leaves the
/// library, the settings and the active profile as they were.
pub fn import(ctx: &Ctx, harnesstap_dir: &str, workspace: &Workspace) -> Result<Imported, String> {
    let backup = back_up_library(ctx)?;
    let config = settings_rs::settings_path(harnesstap_dir);
    let pointer = posix_join(&[harnesstap_dir, "active-profile.json"]);
    let mut before = Vec::new();
    for path in [&config, &pointer] {
        let bytes = match fs::read(path) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(format!("Could not read {path}: {e}")),
        };
        before.push((path, bytes));
    }
    if let (_, Some(bytes)) = &before[0] {
        let copy = format!("{}-settings.json", backup.trim_end_matches(".db"));
        write_private_file(&copy, bytes).map_err(|e| e.message().to_owned())?;
    }
    let mut created = Vec::new();
    let mut touched = false;
    let result = transaction(ctx, || {
        let imported = store(ctx, workspace, &mut created)?;
        touched = true;
        if let Some(settings) = &workspace.settings {
            settings_rs::save_settings(harnesstap_dir, settings)?;
        }
        if let Some(profile) = &workspace.profile
            && list_plugins(ctx)?.iter().any(|p| {
                Some(p.name.as_str()) == profile["name"].as_str()
                    && p.tags.iter().any(|tag| tag == "profile")
            })
        {
            write_file(&pointer, &pretty(profile)).map_err(|e| e.message().to_owned())?;
        }
        Ok(imported)
    });
    if result.is_err() {
        created.into_iter().for_each(CreatedFiles::undo);
        for (path, bytes) in before.into_iter().filter(|_| touched) {
            let _ = match bytes {
                Some(bytes) => fs::write(path, bytes),
                None => fs::remove_file(path),
            };
        }
    }
    result
}

fn store(
    ctx: &Ctx,
    workspace: &Workspace,
    created: &mut Vec<CreatedFiles>,
) -> Result<Imported, String> {
    let mut imported = Imported::default();
    for document in &workspace.environments {
        let name = &document.name;
        let environment = match get_environment_by_name(ctx, name)? {
            Some(environment) => environment,
            None => create_environment(ctx, name, Some(&format!("imported environment {name}")))?,
        };
        for (key, value) in &document.values {
            if document.refs.iter().all(|(secret, ..)| secret != key) {
                upsert_environment_env_var(ctx, &environment.id, key, value)?;
            }
        }
        for (key, provider, reference) in &document.refs {
            add_secret_ref_to_environment(ctx, &environment.id, key, provider, reference)?;
        }
        imported.environments += 1;
    }
    let had = list_plugins(ctx)?;
    for (files, parsed) in &workspace.plugins {
        let same = |p: &&plugin_model_rs::Plugin| {
            p.name == parsed.source_name && p.version == parsed.version
        };
        if let Some(plugin) = had.iter().find(same) {
            // A new library starts with an empty profile, which the archive's one replaces.
            let holds = !parsed.resources.is_empty() || !parsed.dependencies.is_empty();
            if !holds || !get_plugin_resources(ctx, &plugin.id)?.is_empty() {
                imported.kept.push(plugin.name.clone());
                continue;
            }
            delete_plugin(ctx, &plugin.id)?;
        } else if list_plugins(ctx)?.iter().any(|p| same(&p)) {
            // It came embedded in a package before it.
            imported.plugins += 1;
            continue;
        }
        let options = ImportApPackageOptions {
            keep_existing: true,
            ..Default::default()
        };
        let package = import_ap_package_files(ctx, files, &options)
            .map_err(|e| format!("{}: {}", parsed.source_name, e.message()))?;
        created.push(package.created);
        imported.plugins += 1;
    }
    if let Some(harnesses) = &workspace.harnesses {
        set_harness_preference(ctx, harnesses)?;
    }
    Ok(imported)
}
