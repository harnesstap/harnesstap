//! The port of `generateFiles` (`src/services/applier.ts`): the files an apply would write for
//! each harness, computed without writing (it reads the library, the materialization rows, the
//! settings and the live files the serializers merge into).
//!
//! Held (an error with `HELD_PREFIX`; nothing here writes, so a hold changes nothing):
//! - the global Claude Code registration prune (`pruneLeavingClaudeRegistrations`), and what
//!   `claude_plugin_extensions` holds of a Claude Code `claudeConfig`;
//! - managed entry records the database cannot read (the original reads none there, but a
//!   rusqlite type error may also be a row it reads);
//! - native agent plugins turned on for Codex or Copilot CLI (`native-agent-plugins.ts`);
//! - what `installed_packages` holds, among them an MCP server of an installed plugin whose data
//!   folder is still to be made;
//!
//! A hook or MCP server whose metadata is `null` and an MCP `command` that is not a string
//! throw the original's `TypeError`.

use crate::HELD_PREFIX;
use crate::base::{SerializeOptions, SerializerTarget};
use crate::claude_plugin_extensions::apply_claude_plugin_extensions;
use crate::environment_cascade::merge_resolved_environment_into_resources;
use crate::installed_packages::{
    HostInstalls, existing_plugin_data_dir, installed_package_for_resource, resolve_mcp_metadata,
};
use crate::js::JsResult;
use crate::platform_serializers::{ResourcePaths, get_platform_serializer};
use crate::shared_emit_paths::{
    merge_shared_instruction_emits, pin_skill_emits_to_existing_live_paths,
};
use crate::support::type_error;
use apm_rs::hook_serialization::hook_requires_plugin_root;
use fs_layer_rs::capture::SerializedFile;
use fs_layer_rs::materialization_ownership::{OwnedFile, attach_resource_ownership};
use harness_scope_rs::port::resource_applies_to_harness;
use host_plugins_rs::claude_prune::prune_leaving_claude_registrations;
use models_rs::resource::Resource;
use models_rs::resource_materialization::managed_entry_records_at;
use models_rs::{Ctx, js_trim};
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

/// `ApplyResult`: one harness' files and the warnings its serialize raised.
#[derive(Debug, Clone, PartialEq)]
pub struct ApplyResult {
    pub platform_id: String,
    pub files: Vec<Value>,
    pub surface_warnings: Vec<Value>,
}

impl ApplyResult {
    /// The result as `JSON.stringify` prints it (`surface_warnings` only when there are some).
    pub fn to_value(&self) -> Value {
        let mut o = Map::new();
        o.insert("platformId".into(), self.platform_id.clone().into());
        o.insert("files".into(), Value::Array(self.files.clone()));
        if !self.surface_warnings.is_empty() {
            o.insert(
                "surface_warnings".into(),
                Value::Array(self.surface_warnings.clone()),
            );
        }
        Value::Object(o)
    }
}

/// The `GenerateFilesOptions` fields `generateFiles` reads; `None` is `undefined`.
#[derive(Debug, Default, Clone, Copy)]
pub struct GenerateFilesOptions<'a> {
    pub target: Option<SerializerTarget>,
    pub claude_config: Option<&'a Value>,
    pub resolved_environment: Option<&'a Value>,
    pub skill_cursor_mode: Option<&'a str>,
    pub skill_source_root: Option<&'a str>,
    pub merge_live_skill_markdown: Option<bool>,
    pub previous_managed_placements: Option<&'a HashMap<String, Vec<String>>>,
    pub pin_skill_emits: Option<bool>,
    pub replaces_harnesstap_registrations: Option<bool>,
    /// `process.cwd()`, which `installedPackageForResource` resolves relative paths against.
    /// `None` holds an MCP server whose plugin or library row has a relative origin.
    pub cwd: Option<&'a str>,
}

fn held(message: impl AsRef<str>) -> String {
    format!("{HELD_PREFIX}generateFiles {}", message.as_ref())
}

fn text<'v>(v: &'v Value, key: &str) -> &'v str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// JavaScript truthiness.
fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

fn warning(harness: &str, path: &str, category: &str, message: String) -> Value {
    json!({ "harness": harness, "path": path, "category": category, "message": message, "alias_harnesses": [] })
}

/// `metadata`, whose `property` the original reads next: `null` or absent throws there.
fn metadata_object<'v>(resource: &'v Value, property: &str) -> JsResult<&'v Value> {
    let nullish = match resource.get("metadata") {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(m) => return Ok(m),
    };
    Err(type_error(format!(
        "Cannot read properties of {nullish} (reading '{property}')"
    )))
}

/// `omitHostPluginBundledSkills(resources, platformId, homeRoot, target)`.
fn omit_host_plugin_bundled_skills(
    installs: &HostInstalls,
    resources: Vec<Value>,
    platform_id: &str,
    target: SerializerTarget,
) -> JsResult<Vec<Value>> {
    if platform_id != "claude-code" && platform_id != "cursor" {
        return Ok(resources);
    }
    if platform_id == "cursor" && target != SerializerTarget::Global {
        return Ok(resources);
    }
    let mut pins: HashSet<String> = HashSet::new();
    let mut pin_names: HashSet<String> = HashSet::new();
    for r in &resources {
        if crate::claude_code::is_host_plugin_pin_resource(r)? {
            let origin = text(r, "origin_ref");
            pins.insert(
                if origin.is_empty() {
                    text(r, "name")
                } else {
                    origin
                }
                .to_owned(),
            );
            pin_names.insert(text(r, "name").to_owned());
        }
    }
    let mut kept = Vec::with_capacity(resources.len());
    for r in resources {
        if !is_bundled(installs, &r, &pins, &pin_names, platform_id)? {
            kept.push(r);
        }
    }
    Ok(kept)
}

/// `isHostPluginBundledMaterial`.
fn is_bundled(
    installs: &HostInstalls,
    r: &Value,
    pins: &HashSet<String>,
    pin_names: &HashSet<String>,
    platform_id: &str,
) -> JsResult<bool> {
    let kind = text(r, "type");
    let origin_ref = js_trim(text(r, "origin_ref"));
    if platform_id == "claude-code"
        && kind == "mcp_server"
        && !origin_ref.is_empty()
        && pins.contains(origin_ref)
    {
        return Ok(true);
    }
    if !matches!(kind, "skill" | "command" | "agent" | "hook") {
        return Ok(false);
    }
    if !origin_ref.is_empty() && pins.contains(origin_ref) {
        return Ok(true);
    }
    let plugin_name = r
        .get("metadata")
        .and_then(|m| m.get("imported_from"))
        .and_then(|i| i.get("plugin_name"))
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|n| !n.is_empty());
    if plugin_name.is_some_and(|n| pin_names.contains(n)) {
        return Ok(true);
    }
    let name = text(r, "name");
    let origin_kind = text(r, "origin_kind");
    if pins.contains(&format!("{name}@local")) || pins.contains(name) {
        return Ok(origin_kind == "marketplace_link" || origin_kind == "local_snapshot");
    }
    if origin_kind == "marketplace_link" && origin_ref.contains('@') {
        return installs.loads_plugin(origin_ref, platform_id == "cursor");
    }
    Ok(false)
}

/// `CWD_WRITTEN_FOR`: harnesses whose MCP config has a working-directory field.
const CWD_WRITTEN_FOR: [&str; 5] = [
    "claude-code",
    "codex",
    "copilot-cli",
    "github-copilot",
    "grok-build",
];

/// `mcpSerializationWarnings(serverName, metadata, platformId)`.
fn mcp_serialization_warnings(name: &str, metadata: &Value, platform_id: &str) -> Vec<String> {
    let mut warnings = Vec::new();
    if truthy(metadata.get("cwd")) && !CWD_WRITTEN_FOR.contains(&platform_id) {
        warnings.push(format!(
            "MCP server \"{name}\": cwd is not written for {platform_id}. The server may start in the wrong directory."
        ));
    }
    let sse = |key: &str| metadata.get(key).and_then(Value::as_str) == Some("sse");
    if sse("http_transport") || sse("connection_type") {
        warnings.push(format!(
            "MCP server \"{name}\": sse is written as the harness HTTP transport. Clients that need an explicit sse type should load the Agent Plugins package."
        ));
    }
    warnings
}

/// `mcpServerCommandMatchesPlatform(metadata)` on this platform.
fn mcp_command_matches_platform(metadata: &Value) -> JsResult<bool> {
    let command = match metadata.get("command") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.replace('\\', "/"),
        Some(_) => return Err(type_error("metadata.command?.replaceAll is not a function")),
    };
    if command.is_empty() {
        return Ok(true);
    }
    let windows = command.ends_with(".cmd") || command.contains("/bin/windows/");
    let posix = command.ends_with(".sh") || command.contains("/bin/posix/");
    Ok(if cfg!(windows) {
        !posix || windows
    } else {
        !windows || posix
    })
}

/// `resolveInstalledMcpResources(resources)`: drops servers for the other platform and points
/// those of an installed plugin at its folder. The second list is the warnings.
fn resolve_installed_mcp_resources(
    ctx: &Ctx,
    resources: Vec<Value>,
    cwd: Option<&str>,
) -> JsResult<(Vec<Value>, Vec<String>)> {
    let mut out = Vec::with_capacity(resources.len());
    let mut warnings = Vec::new();
    let mut warned: HashSet<String> = HashSet::new();
    for mut r in resources {
        if text(&r, "type") != "mcp_server" {
            out.push(r);
            continue;
        }
        let metadata = metadata_object(&r, "command")?;
        if !mcp_command_matches_platform(metadata)? {
            continue;
        }
        if let Some(package) = installed_package_for_resource(ctx, text(&r, "id"), cwd)? {
            let (data_dir, warning) = existing_plugin_data_dir(ctx, &package.name)?;
            if let Some(warning) = warning
                && warned.insert(package.name)
            {
                warnings.push(warning);
            }
            // Only a relative package path needs `cwd`, and none is found without one.
            let absolute = db_rs::paths::posix_resolve(cwd.unwrap_or("/"), &package.path);
            r["metadata"] = resolve_mcp_metadata(metadata, &package.path, &absolute, &data_dir)?;
        }
        out.push(r);
    }
    Ok((out, warnings))
}

fn native_agent_plugins_enabled(ctx: &Ctx) -> bool {
    settings_rs::load_settings(&db_rs::paths::harnesstap_dir(ctx.env)).native_agent_plugins
}

/// The file as `attach_resource_ownership` reads it: only its path counts.
fn owned_file(v: &Value) -> OwnedFile {
    OwnedFile {
        file: SerializedFile {
            path: text(v, "path").to_owned(),
            content: String::new(),
            encoding: None,
            managed_keys: None,
            managed_entries: None,
        },
        ownership: None,
    }
}

/// `attachResourceOwnership(files, resources, { platformId, rootPath, target, serializeOptions })`:
/// `{ ...file, ownership }` for each file a resource writes.
fn attach_ownership(
    files: Vec<Value>,
    resources: &[Value],
    serializer: &crate::platform_serializers::PlatformSerializer,
    root_path: &str,
    options: &SerializeOptions,
) -> JsResult<Vec<Value>> {
    let typed: Vec<Resource> = resources
        .iter()
        .map(|r| serde_json::from_value(r.clone()))
        .collect::<Result<_, _>>()
        .map_err(|e| held(format!("a resource the library would not hold ({e})")))?;
    let owned = files.iter().map(owned_file).collect();
    let lookup = ResourcePaths {
        serializer,
        root_path,
        options,
    };
    let owned = attach_resource_ownership(owned, &typed, &lookup)?;
    Ok(files
        .into_iter()
        .zip(owned)
        .map(|(mut file, owned)| {
            if let (Some(list), Value::Object(map)) = (owned.ownership, &mut file) {
                let list = list
                    .into_iter()
                    .map(|o| {
                        json!({
                            "resource_id": o.resource_id,
                            "action": o.action,
                            "ownership_key": o.ownership_key,
                            "managed_container": o.managed_container,
                        })
                    })
                    .collect();
                map.insert("ownership".into(), Value::Array(list));
            }
            file
        })
        .collect())
}

/// `generateFiles(resources, platforms, projectRoot, options)`.
pub fn generate_files(
    ctx: &Ctx,
    resources: &[Value],
    platforms: &[String],
    project_root: &str,
    options: &GenerateFilesOptions,
) -> JsResult<Vec<ApplyResult>> {
    let target = options.target.unwrap_or_default();
    let serialized = match options.resolved_environment {
        Some(cascade) if truthy(Some(cascade)) => {
            merge_resolved_environment_into_resources(ctx, resources, cascade)?
        }
        _ => resources.to_vec(),
    };
    let skill_source_root = options.skill_source_root.or_else(|| {
        resources
            .iter()
            .find(|r| text(r, "type") == "skill" && !text(r, "origin_ref").is_empty())
            .map(|r| text(r, "origin_ref"))
    });
    let installs = HostInstalls::new(ctx);
    let mut results = Vec::with_capacity(platforms.len());
    for pid in platforms {
        let mut applies = Vec::new();
        for r in &serialized {
            if resource_applies_to_harness(r.clone(), pid.clone())? {
                applies.push(r.clone());
            }
        }
        let platform_resources = omit_host_plugin_bundled_skills(&installs, applies, pid, target)?;
        let serializer = get_platform_serializer(pid)?;
        let mut warnings: Vec<Value> = Vec::new();
        let skill_names: HashSet<&str> = platform_resources
            .iter()
            .filter(|r| text(r, "type") == "skill")
            .map(|r| text(r, "name"))
            .collect();
        let mut emit = Vec::with_capacity(platform_resources.len());
        for r in &platform_resources {
            let (kind, name) = (text(r, "type"), text(r, "name"));
            if kind == "command" && skill_names.contains(name) {
                warnings.push(warning(
                    pid,
                    "",
                    "duplicate-command",
                    format!("Skipped command \"{name}\". A skill already uses that name."),
                ));
                continue;
            }
            if kind == "hook"
                && hook_requires_plugin_root(metadata_object(r, "requires_plugin_root")?)
            {
                warnings.push(warning(pid, ".claude/settings.json", "plugin-root-hook", format!(
                    "Skipped hook {name}. It only works when the plugin is installed as a host plugin."
                )));
                continue;
            }
            emit.push(r.clone());
        }
        if matches!(pid.as_str(), "codex" | "copilot-cli") && native_agent_plugins_enabled(ctx) {
            return Err(held(format!("with native agent plugins on for {pid}")));
        }
        for r in emit.iter().filter(|r| text(r, "type") == "mcp_server") {
            for message in
                mcp_serialization_warnings(text(r, "name"), metadata_object(r, "cwd")?, pid)
            {
                warnings.push(warning(pid, "", "mcp-spec-field", message));
            }
        }
        let (emit, data_dir_warnings) = resolve_installed_mcp_resources(ctx, emit, options.cwd)?;
        for message in data_dir_warnings {
            warnings.push(warning(pid, "", "plugin-data-dir", message));
        }
        // The original passes the records only when there are some; the serializers look a
        // path up in them, so an empty map reads the same.
        let records = managed_entry_records_at(ctx, project_root, pid)
            .map_err(|e| held(format!("reading the managed entry records failed ({e})")))?;
        let surface = RefCell::new(warnings);
        let data_dirs = host_plugins_rs::plugin_data_dir::CtxPluginDataDirs::new(ctx);
        let files = serializer.serialize(
            &emit,
            project_root,
            &SerializeOptions {
                target: Some(target),
                skill_source_root,
                project_root: Some(project_root),
                merge_live_skill_markdown: options.merge_live_skill_markdown,
                surface_warnings: Some(&surface),
                managed_entry_records: Some(&records),
                skill_cursor_mode: options.skill_cursor_mode,
                plugin_data_dirs: Some(&data_dirs),
            },
        )?;
        let files = match options.claude_config {
            Some(config) if pid == "claude-code" && truthy(Some(config)) => {
                apply_claude_plugin_extensions(ctx.env, files, config, project_root)?
            }
            _ => files,
        };
        let files = if pid == "claude-code"
            && target == SerializerTarget::Global
            && options.replaces_harnesstap_registrations == Some(true)
        {
            prune_leaving_claude_registrations(ctx, files, project_root, options.claude_config)?
        } else {
            files
        };
        let files = if platform_resources.is_empty() || files.is_empty() {
            files
        } else {
            let ownership_options = SerializeOptions {
                target: Some(target),
                skill_source_root,
                merge_live_skill_markdown: options.merge_live_skill_markdown,
                skill_cursor_mode: options.skill_cursor_mode,
                plugin_data_dirs: Some(&data_dirs),
                ..Default::default()
            };
            attach_ownership(
                files,
                &platform_resources,
                &serializer,
                project_root,
                &ownership_options,
            )?
        };
        results.push(ApplyResult {
            platform_id: pid.clone(),
            files,
            surface_warnings: surface.into_inner(),
        });
    }
    if options.pin_skill_emits == Some(false) {
        return merge_shared_instruction_emits(results);
    }
    merge_shared_instruction_emits(pin_skill_emits_to_existing_live_paths(
        ctx,
        project_root,
        results,
        platforms,
        target,
        options.previous_managed_placements,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truthiness_is_javascript_s() {
        for (v, t) in [
            (json!(0), false),
            (json!(-0.0), false),
            (json!(2), true),
            (json!(""), false),
            (json!("0"), true),
            (json!([]), true),
            (json!({}), true),
            (json!(false), false),
        ] {
            assert_eq!(truthy(Some(&v)), t, "{v}");
        }
        assert!(!truthy(None));
    }

    #[test]
    #[cfg(not(windows))]
    fn posix_keeps_posix_and_neutral_mcp_commands() {
        let keeps = |c: &str| mcp_command_matches_platform(&json!({ "command": c })).unwrap();
        assert!(keeps("npx"));
        assert!(keeps("./run.sh"));
        assert!(keeps("x/bin/posix/run"));
        assert!(!keeps("run.cmd"));
        assert!(!keeps("x\\bin\\windows\\run"));
        assert!(keeps("x/bin/windows/run.sh"));
        assert!(keeps("x/bin/posix/run.cmd"));
        assert!(mcp_command_matches_platform(&json!({ "command": null })).unwrap());
    }

    #[test]
    fn a_name_pin_bundles_only_snapshots_and_marketplace_links() {
        let pins: HashSet<String> = ["review@local".to_owned()].into();
        let none = HashSet::new();
        let db = db_rs::connection::Db::from_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
            ":memory:",
        );
        let ctx = Ctx {
            db: &db,
            env: &|_: &str| Some("/nonexistent-ht".to_owned()),
            clock: &models_rs::SystemClock,
            ids: &models_rs::UlidIds,
        };
        let installs = HostInstalls::new(&ctx);
        let skill = |kind: &str| json!({ "type": "skill", "name": "review", "origin_kind": kind, "origin_ref": "", "metadata": {} });
        assert!(
            is_bundled(
                &installs,
                &skill("marketplace_link"),
                &pins,
                &none,
                "cursor"
            )
            .unwrap()
        );
        assert!(is_bundled(&installs, &skill("local_snapshot"), &pins, &none, "cursor").unwrap());
        assert!(!is_bundled(&installs, &skill("manual"), &pins, &none, "cursor").unwrap());
        let by_name: HashSet<String> = ["review".to_owned()].into();
        assert!(
            is_bundled(
                &installs,
                &skill("local_snapshot"),
                &by_name,
                &none,
                "cursor"
            )
            .unwrap()
        );
        assert!(!is_bundled(&installs, &skill("manual"), &by_name, &none, "claude-code").unwrap());
    }
}
