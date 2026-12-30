//! `emitHostPluginTrees(resources, options)` of `src/services/host-plugin-serialize.ts`: copy
//! each host plugin pin's install tree into the harness's native plugin root (Claude Code's
//! `~/.claude/plugins/cache`, Cursor's `~/.cursor/plugins/local`) as serialized files, and for
//! Claude Code register it in `installed_plugins.json`, enable it in `settings.json` and
//! register its remote marketplace in `known_marketplaces.json`.
//!
//! Data safety, as in the original: a plugin Claude Code or Cursor already has installed
//! outside HarnessTap is left in place with a warning; from a folder HarnessTap created only
//! the files it recorded writing are copied; the shared files (`installed_plugins.json`,
//! `settings.json`, `known_marketplaces.json`) are merged key by key, and one that cannot be
//! read is left as it is, with the plugin not registered and a warning.
//!
//! Errors as `${name}: ${message}`, as the helpers throw them. Held (`Held:` error): a
//! marketplace name that is not a string on Claude Code whose `String()` names a well-known
//! marketplace (the original registers the value itself, keyed by identity), and an `installed_plugins.json` `serde_json` refuses where `JSON.parse`
//! may read it; the helpers hold their own cases.

use crate::claude_marketplaces::{ClaudeMarketplacePlugin, emit_claude_marketplace_registrations};
use crate::cursor_local::{
    CURSOR_LOCAL_PLUGIN_SIDECAR, CURSOR_LOCAL_PLUGINS_RELATIVE_ROOT,
    cursor_local_plugin_sidecar_content,
};
use crate::host_serialize::{
    foreign_claude_install, is_claude_read_plugin_file, is_mirrored_host_plugin_view,
    merge_enabled_plugin, only_harnesstap_written_files, read_live,
    shadowed_cursor_marketplace_names, upsert_serialized_file, user_claude_record_path,
};
use crate::host_tree::{
    assign_cursor_local_plugin_folders, collect_plugin_files, host_plugin_relative_root,
    is_host_plugin_pin_resource, marketplace_name, plugin_ref,
};
use crate::runtime_modules::{HELD_PREFIX, filter_host_plugin_runtime_files};
use crate::spec_emit::{HostPluginLayout, PluginDataDirs, translate_emitted_spec_tree};
use models_rs::Ctx;
use models_rs::resource::Resource;
use serde_json::{Map, Value, json};

const INSTALLED_PATH: &str = ".claude/plugins/installed_plugins.json";

/// `String(value)`.
fn js_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => emit_rs::js::number_to_string(n),
        // `join(",")`: `null` items are empty.
        Value::Array(items) => items
            .iter()
            .map(|x| {
                if x.is_null() {
                    String::new()
                } else {
                    js_string(x)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

fn held(message: String) -> String {
    format!("{HELD_PREFIX}emit host plugin trees {message}")
}

fn layout_name(layout: HostPluginLayout) -> &'static str {
    match layout {
        HostPluginLayout::ClaudeCode => "claude-code",
        HostPluginLayout::Cursor => "cursor",
    }
}

fn warning(harness: &str, path: &str, category: &str, message: String, alias: &[&str]) -> Value {
    json!({
        "harness": harness,
        "path": path,
        "category": category,
        "message": message,
        "alias_harnesses": alias,
    })
}

/// `serde_json` refuses some text `JSON.parse` reads (lone surrogates, numbers out of range,
/// deep nesting); there the original's outcome is not known here.
fn serde_may_differ(raw: &str) -> bool {
    match serde_json::from_str::<Value>(raw) {
        Ok(_) => false,
        Err(e) => {
            let m = e.to_string();
            ["surrogate", "hex escape", "out of range", "recursion limit"]
                .iter()
                .any(|k| m.contains(k))
        }
    }
}

/// The inputs `emitHostPluginTrees` reads besides the resources.
pub struct EmitHostPluginTreesOptions<'a> {
    pub layout: HostPluginLayout,
    pub home_root: &'a str,
    /// `process.cwd()`, where a relative install path resolves.
    pub cwd: &'a str,
    /// `${PLUGIN_DATA}`: the folder the spec translation asks for.
    pub data_dirs: &'a dyn PluginDataDirs,
    /// The error the original's loop throws after `resources` (a later plugin whose pin check
    /// throws): returned after the copies, before any marketplace is registered.
    pub then_throw: Option<&'a str>,
}

/// `emitHostPluginTrees(resources, options)`: `files` with the plugin trees and registrations
/// added; warnings go to `surface_warnings`.
pub fn emit_host_plugin_trees(
    ctx: &Ctx,
    resources: &[Resource],
    options: &EmitHostPluginTreesOptions,
    mut files: Vec<Value>,
    surface_warnings: &mut Vec<Value>,
) -> Result<Vec<Value>, String> {
    let layout = options.layout;
    let home_root = options.home_root;
    let harness = layout_name(layout);
    let cursor = layout == HostPluginLayout::Cursor;
    let claude = layout == HostPluginLayout::ClaudeCode;
    let cursor_folders = if cursor {
        Some(assign_cursor_local_plugin_folders(resources)?)
    } else {
        None
    };
    let shadowed_names = if cursor {
        Some(shadowed_cursor_marketplace_names(home_root)?)
    } else {
        None
    };
    let mut claude_marketplaces: Vec<(String, Vec<ClaudeMarketplacePlugin>)> = Vec::new();

    for resource in resources {
        if !is_host_plugin_pin_resource(resource) {
            continue;
        }
        let origin_ref = plugin_ref(resource);
        let mut remote_marketplace: Option<String> = None;
        if claude {
            match marketplace_name(resource) {
                Value::String(name) => {
                    if crate::install_root::remote_marketplace_url(ctx.env, home_root, &name)?
                        .is_some_and(|url| !url.is_empty())
                    {
                        remote_marketplace = Some(name);
                    }
                }
                // Not registered and not built in (names compared with `===`): the original
                // looks up `String(v)` among the well-known marketplaces.
                other => {
                    let key = js_string(&other);
                    if crate::host_serialize::OBJECT_PROTOTYPE_KEYS.contains(&key.as_str()) {
                        return Err("TypeError: entry?.url?.trim is not a function".to_owned());
                    }
                    // A well-known one: the original carries the value itself on, keyed by
                    // identity, into the registrations.
                    if plugin_model_rs::resolve::well_known_marketplace_url(&key).is_some() {
                        return Err(held(format!(
                            "would register the marketplace named {other} (not a string) as the well-known {key}"
                        )));
                    }
                }
            }
            let foreign = if remote_marketplace.is_some() {
                let relative = host_plugin_relative_root(layout, resource, None)?;
                foreign_claude_install(ctx, home_root, &origin_ref, &relative)?
            } else {
                user_claude_record_path(home_root, &origin_ref)?
            };
            if let Some(foreign) = foreign.filter(|f| !f.is_empty()) {
                surface_warnings.push(warning(
                    "claude-code",
                    &foreign,
                    "claude-plugin-install",
                    format!(
                        "Claude Code already has {origin_ref} installed at {foreign}, outside HarnessTap. Left that install in place."
                    ),
                    &[],
                ));
                continue;
            }
        }
        if shadowed_names
            .as_ref()
            .is_some_and(|names| names.iter().any(|n| n.as_str() == Some(&resource.name)))
        {
            surface_warnings.push(warning(
                "cursor",
                &format!("{CURSOR_LOCAL_PLUGINS_RELATIVE_ROOT}/{}", resource.name),
                "cursor-local-plugin",
                format!(
                    "Cursor already runs {} from a marketplace install, which takes precedence over ~/.cursor/plugins/local. Left that install in place.",
                    resource.name
                ),
                &[],
            ));
            continue;
        }
        let metadata = match &resource.metadata {
            Value::Object(map) => Some(map),
            _ => None,
        };
        let resolved_version = metadata.and_then(|m| m.get("resolved_version"));
        let source_root = crate::install_root::host_plugin_source_root(
            ctx.env,
            resolved_version,
            &origin_ref,
            home_root,
            options.cwd,
        )?;
        let Some(source_root) = source_root.filter(|s| !s.is_empty()) else {
            continue;
        };
        if std::fs::metadata(&source_root).is_err() {
            continue;
        }

        let cursor_folder = cursor_folders.as_ref().and_then(|folders| {
            folders
                .iter()
                .find(|(reference, _)| *reference == origin_ref)
                .map(|(_, folder)| folder.as_str())
        });
        let relative_root = host_plugin_relative_root(layout, resource, cursor_folder)?;
        let collected =
            only_harnesstap_written_files(ctx, &source_root, collect_plugin_files(&source_root))?;
        let filtered = filter_host_plugin_runtime_files(&collected, claude)?;
        let (translated, messages) = translate_emitted_spec_tree(
            &filtered.files,
            layout,
            &resource.name,
            options.data_dirs,
        )?;
        for message in messages {
            surface_warnings.push(warning(harness, &relative_root, "plugin-var", message, &[]));
        }
        let source_content: Option<Vec<(&str, &str)>> = if remote_marketplace.is_some()
            && is_mirrored_host_plugin_view(ctx, &crate::js::join(&[home_root, &relative_root]))
        {
            Some(
                filtered
                    .files
                    .iter()
                    .map(|f| (f.relative_path.as_str(), f.content.as_str()))
                    .collect(),
            )
        } else {
            None
        };
        for file in &translated {
            if let Some(source) = &source_content
                && !is_claude_read_plugin_file(&file.relative_path, file.encoding.as_deref())
                // A Map keeps the last content set for a path.
                && source
                    .iter()
                    .rev()
                    .find(|(path, _)| *path == file.relative_path)
                    .is_some_and(|(_, content)| *content == file.content)
            {
                continue;
            }
            let mut entry = Map::new();
            entry.insert(
                "path".into(),
                Value::String(format!("{relative_root}/{}", file.relative_path)),
            );
            entry.insert("content".into(), Value::String(file.content.clone()));
            if file.encoding.as_deref() == Some("base64") {
                entry.insert("encoding".into(), Value::String("base64".into()));
            }
            files.push(Value::Object(entry));
        }
        if cursor {
            files.push(json!({
                "path": format!("{relative_root}/{CURSOR_LOCAL_PLUGIN_SIDECAR}"),
                "content": cursor_local_plugin_sidecar_content(&origin_ref),
            }));
        }
        if let Some(first) = filtered.skipped_modules.first() {
            surface_warnings.push(warning(
                "claude-code",
                first,
                "claude-mod",
                "Claude Code mods (in-process hooks.json + JS/TS) are not emitted to hosts without hostPluginRuntimeModules.".to_owned(),
                &[harness],
            ));
        }

        if claude {
            // `metadata.resolved_version ?? "unknown"`.
            let version = match resolved_version {
                None | Some(Value::Null) => Value::String("unknown".into()),
                Some(v) => v.clone(),
            };
            let mut record = Map::new();
            record.insert("scope".into(), Value::String("user".into()));
            record.insert(
                "installPath".into(),
                Value::String(crate::js::join(&[home_root, &relative_root])),
            );
            record.insert("version".into(), version.clone());
            let installed_on_disk = crate::js::join(&[home_root, INSTALLED_PATH]);
            let pending = files
                .iter()
                .find(|f| f["path"] == INSTALLED_PATH)
                .and_then(|f| f.get("content"));
            let existing: Result<Option<String>, String> = match pending {
                Some(Value::String(text)) => Ok(Some(text.clone())),
                Some(Value::Null) | None => read_live(&installed_on_disk)
                    .map_err(|e| e.strip_prefix("Error: ").unwrap_or(&e).to_owned()),
                Some(other) => {
                    return Err(held(format!(
                        "would read a pending {INSTALLED_PATH} whose content is {other}"
                    )));
                }
            };
            if let Ok(Some(raw)) = &existing
                && serde_may_differ(raw)
            {
                return Err(held(format!(
                    "would read {installed_on_disk}, which holds JSON HarnessTap cannot read"
                )));
            }
            let merged = existing.and_then(|raw| {
                crate::claude_installed_write::merge_installed_plugin_record_content(
                    raw.as_deref(),
                    &origin_ref,
                    &record,
                    &installed_on_disk,
                )
            });
            let merged = match merged {
                Ok(merged) => merged,
                Err(message) => {
                    // Never replace a registry HarnessTap cannot read: leave it, and the
                    // plugin's settings entry, as they are.
                    surface_warnings.push(warning(
                        "claude-code",
                        INSTALLED_PATH,
                        "claude-plugin-registry",
                        format!(
                            "{message}. {origin_ref} was not registered with Claude Code; fix or move the file and apply again."
                        ),
                        &[],
                    ));
                    continue;
                }
            };
            if let Some(marketplace) = &remote_marketplace {
                let plugin = ClaudeMarketplacePlugin {
                    name: resource.name.clone(),
                    version,
                    relative_root: relative_root.clone(),
                };
                match claude_marketplaces
                    .iter_mut()
                    .find(|(m, _)| m == marketplace)
                {
                    Some((_, plugins)) => plugins.push(plugin),
                    None => claude_marketplaces.push((marketplace.clone(), vec![plugin])),
                }
            }
            upsert_serialized_file(&mut files, INSTALLED_PATH, &merged);
            merge_enabled_plugin(&mut files, home_root, &origin_ref, surface_warnings)?;
        }
    }
    if let Some(error) = options.then_throw {
        return Err(error.to_owned());
    }

    emit_claude_marketplace_registrations(
        ctx.env,
        ctx.clock,
        &mut files,
        home_root,
        &claude_marketplaces,
        surface_warnings,
    )?;
    Ok(files)
}

/// A host plugin pin as a serializer holds it (`isHostPluginPinResource` already true), as a
/// `Resource`. Held where the type, the name or a present `origin_ref` is not a string.
fn pin_resource(value: &Value) -> Result<Resource, String> {
    let text = |key: &str| -> Result<String, String> {
        match value.get(key) {
            Some(Value::String(s)) => Ok(s.clone()),
            other => Err(held(format!(
                "would read the pin's {key}, which is {} (not a string)",
                other.map_or("missing".to_owned(), Value::to_string)
            ))),
        }
    };
    let optional = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    Ok(Resource {
        id: optional("id"),
        resource_type: text("type")?,
        name: text("name")?,
        description: optional("description"),
        content: optional("content"),
        metadata: value.get("metadata").cloned().unwrap_or(Value::Null),
        source: optional("source"),
        namespace: optional("namespace"),
        origin_kind: optional("origin_kind"),
        // `resource.origin_ref?.includes("@")`: a missing or null ref reads as one without `@`.
        origin_ref: match value.get("origin_ref") {
            None | Some(Value::Null) => String::new(),
            Some(_) => text("origin_ref")?,
        },
        content_hash: optional("content_hash"),
        content_blob_ref: optional("content_blob_ref"),
        created_at: optional("created_at"),
        updated_at: optional("updated_at"),
    })
}

/// `emitHostPluginTrees` as the Claude Code and Cursor serializers call it: `pins` are the
/// resources `isHostPluginPinResource` accepts, in order (the others add nothing). Reads the
/// process environment and clock, and the current directory for a relative install path.
/// The context's database is an empty in-memory one, which nothing reads.
/// `data_dirs`: where `${PLUGIN_DATA}` is recorded. Apply passes the connection it already
/// holds; serializer tests leave it unset and a second open of HarnessTap's database is used.
/// `then_throw`: see [`EmitHostPluginTreesOptions::then_throw`].
pub fn emit_host_plugin_trees_for_serializer(
    pins: &[Value],
    layout: HostPluginLayout,
    home_root: &str,
    files: Vec<Value>,
    surface_warnings: &mut Vec<Value>,
    then_throw: Option<&str>,
    data_dirs: Option<&dyn PluginDataDirs>,
) -> Result<Vec<Value>, String> {
    let resources = pins
        .iter()
        .map(pin_resource)
        .collect::<Result<Vec<_>, _>>()?;
    let conn = rusqlite::Connection::open_in_memory().map_err(|e| e.to_string())?;
    let db = db_rs::connection::Db::from_connection(conn, ":memory:");
    let ctx = Ctx {
        db: &db,
        env: &db_rs::paths::ProcessEnv,
        clock: &models_rs::SystemClock,
        ids: &models_rs::UlidIds,
    };
    // `${PLUGIN_DATA}`: the folder is made and recorded in HarnessTap's database, as the
    // original does while it serializes.
    let fallback = crate::plugin_data_dir::DbPluginDataDirs::new(
        &db_rs::paths::ProcessEnv,
        &models_rs::SystemClock,
    );
    let data_dirs = data_dirs.unwrap_or(&fallback);
    let cwd = os_rs::current_dir()
        .map(|d| d.to_string_lossy().into_owned())
        .unwrap_or_default();
    let options = EmitHostPluginTreesOptions {
        layout,
        home_root,
        cwd: &cwd,
        data_dirs,
        then_throw,
    };
    emit_host_plugin_trees(&ctx, &resources, &options, files, surface_warnings)
}
