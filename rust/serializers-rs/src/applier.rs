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
//! - a Claude Code or Cursor global resource that may be bundled in an installed host plugin
//!   (`hostPluginPinIsInstalled` reads host plugin installs, not ported);
//! - an MCP server whose plugin package is installed (`installedPackageForResource`, which
//!   rewrites its paths and creates the plugin's data folder), or, with no `cwd` option, may be;
//!
//! A hook or MCP server whose metadata is `null` and an MCP `command` that is not a string
//! throw the original's `TypeError`.

use crate::HELD_PREFIX;
use crate::base::{SerializeOptions, SerializerTarget};
use crate::claude_plugin_extensions::apply_claude_plugin_extensions;
use crate::environment_cascade::merge_resolved_environment_into_resources;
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
use models_rs::resource::{ResolveMode, Resource, get_resource};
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
    /// `process.cwd()`, which turns on the ported `installedPackageForResource` lookup (it
    /// resolves relative paths against it). `None` holds every MCP server a plugin links or
    /// whose library row has an origin.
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

/// `omitHostPluginBundledSkills(resources, platformId, homeRoot, target)`, up to the check of
/// installed host plugins, which is held.
fn omit_host_plugin_bundled_skills(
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
        if !is_bundled(&r, &pins, &pin_names, platform_id)? {
            kept.push(r);
        }
    }
    Ok(kept)
}

/// `isHostPluginBundledMaterial`.
fn is_bundled(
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
        return Err(held(format!(
            "would check whether the host plugin {origin_ref} is installed for {platform_id}"
        )));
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

/// `resolveInstalledMcpResources(resources)`: drops servers for the other platform; a server
/// whose plugin package may be installed is held (`installedPackageForResource`).
fn resolve_installed_mcp_resources(
    ctx: &Ctx,
    resources: Vec<Value>,
    cwd: Option<&str>,
) -> JsResult<Vec<Value>> {
    let mut out = Vec::with_capacity(resources.len());
    for r in resources {
        if text(&r, "type") != "mcp_server" {
            out.push(r);
            continue;
        }
        if !mcp_command_matches_platform(metadata_object(&r, "command")?)? {
            continue;
        }
        let id = text(&r, "id");
        if !id.is_empty() && may_have_installed_package(ctx, id, cwd)? {
            return Err(held(format!(
                "MCP server {} may come from an installed plugin package",
                text(&r, "name")
            )));
        }
        out.push(r);
    }
    Ok(out)
}

/// Whether `installedPackageForResource(id)` could find a package: `false` only where the lookup
/// is ported and finds none. Plugins linking the resource: a recorded install (rows in
/// `plugin_install_files`), an origin locator other than a catalog one, a path origin locator
/// holding a plugin or an install root for the plugin's name. Then the resource's own origin: a
/// path holding a plugin or an install root.
fn may_have_installed_package(ctx: &Ctx, id: &str, cwd: Option<&str>) -> JsResult<bool> {
    let Some(cwd) = cwd else {
        return may_be_linked_or_from_origin(ctx, id);
    };
    let lookup = |e: String| held(format!("plugin lookup failed ({e})"));
    let mut statement = ctx
        .db
        .conn
        .prepare("SELECT p.id FROM plugins p JOIN plugin_resources pr ON pr.plugin_id = p.id WHERE pr.resource_id = ?")
        .map_err(|e| lookup(e.to_string()))?;
    let plugin_ids = statement
        .query_map([id], |row| row.get::<_, String>(0))
        .and_then(Iterator::collect::<Result<Vec<_>, _>>)
        .map_err(|e| lookup(e.to_string()))?;
    let home_root = plugin_model_rs::claude_pins::resolve_home_root(ctx.env);
    for plugin_id in plugin_ids {
        let Some(plugin) = plugin_model_rs::get_plugin_by_id(ctx, &plugin_id).map_err(lookup)?
        else {
            continue;
        };
        let recorded: bool = ctx
            .db
            .conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM plugin_install_files WHERE plugin_name = ? AND plugin_version = ?)",
                [&plugin.name, &plugin.version],
                |row| row.get(0),
            )
            .map_err(|e| lookup(e.to_string()))?;
        if recorded {
            return Ok(true);
        }
        match plugin_model_rs::origin_locator::recover_origin_locator(ctx, &plugin)
            .map_err(lookup)?
        {
            Some(plugin_model_rs::origin_locator::OriginLocator::Catalog { .. }) => continue,
            Some(_) => return Ok(true),
            None => {}
        }
        if path_install_root(plugin.origin_locator.as_deref().unwrap_or(""), cwd)?
            || install_root(ctx, &plugin.name, &home_root, cwd)?
        {
            return Ok(true);
        }
    }
    let origin = resource_origin(ctx, id)?;
    if origin.is_empty() {
        return Ok(false);
    }
    Ok(path_install_root(&origin, cwd)? || install_root(ctx, &origin, &home_root, cwd)?)
}

fn resource_origin(ctx: &Ctx, id: &str) -> JsResult<String> {
    match get_resource(ctx, id, ResolveMode::default()) {
        Ok(found) => Ok(found.map(|r| r.origin_ref).unwrap_or_default()),
        Err(e) => Err(held(format!("resource lookup failed ({e})"))),
    }
}

/// With no `cwd`: whether a plugin links the resource or its library row has an origin.
fn may_be_linked_or_from_origin(ctx: &Ctx, id: &str) -> JsResult<bool> {
    let linked: bool = ctx
        .db
        .conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM plugins p JOIN plugin_resources pr ON pr.plugin_id = p.id WHERE pr.resource_id = ?)",
            [id],
            |row| row.get(0),
        )
        .map_err(|e| held(format!("plugin lookup failed ({e})")))?;
    Ok(linked || !resource_origin(ctx, id)?.is_empty())
}

/// Whether `pathInstallRoot(value)` finds a plugin: a trimmed absolute path, or a relative one
/// against `cwd`, that holds one. A Windows drive path and a relative one with a `.` or `..`
/// past its leading ones are held.
fn path_install_root(value: &str, cwd: &str) -> JsResult<bool> {
    let trimmed = js_trim(value);
    let relative = trimmed.starts_with("./") || trimmed.starts_with("../");
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
    {
        return Err(held(format!("would resolve the install path {trimmed}")));
    }
    if !trimmed.starts_with('/') && !relative {
        return Ok(false);
    }
    // The original tries `isPluginInstallRoot(trimmed)` against the process folder before
    // `resolve(trimmed)`. They differ only where the file system and `resolve` read a `.` or
    // `..` past the leading ones differently (a link before `..`): held.
    if relative
        && trimmed
            .split('/')
            .skip_while(|s| matches!(*s, "." | ".."))
            .any(|s| matches!(s, "." | ".."))
    {
        return Err(held(format!("would resolve the install path {trimmed}")));
    }
    let path = if relative {
        db_rs::paths::posix_resolve(cwd, trimmed)
    } else {
        trimmed.to_owned()
    };
    host_plugins_rs::install_root::is_plugin_install_root(&path)
        .map_err(|e| held(format!("install root check failed ({e})")))
}

/// Whether `resolveInstallRoot(originRef, homeRoot)` finds an install root.
fn install_root(ctx: &Ctx, origin_ref: &str, home_root: &str, cwd: &str) -> JsResult<bool> {
    host_plugins_rs::install_root::resolve_install_root(ctx, origin_ref, home_root, cwd)
        .map(|root| root.is_some())
        .map_err(|e| held(format!("install root lookup failed ({e})")))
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
    let mut results = Vec::with_capacity(platforms.len());
    for pid in platforms {
        let mut applies = Vec::new();
        for r in &serialized {
            if resource_applies_to_harness(r.clone(), pid.clone())? {
                applies.push(r.clone());
            }
        }
        let platform_resources = omit_host_plugin_bundled_skills(applies, pid, target)?;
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
        let emit = resolve_installed_mcp_resources(ctx, emit, options.cwd)?;
        // The original passes the records only when there are some; the serializers look a
        // path up in them, so an empty map reads the same.
        let records = managed_entry_records_at(ctx, project_root, pid)
            .map_err(|e| held(format!("reading the managed entry records failed ({e})")))?;
        let surface = RefCell::new(warnings);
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
    fn relative_install_paths_with_inner_dots_hold() {
        for held in ["./plugins/cache/../p/1.0.0", "../a/./b", "./a/.."] {
            let got = path_install_root(held, "/nonexistent-ht-cwd");
            assert!(got.is_err_and(|e| e.starts_with(HELD_PREFIX)), "{held}");
        }
        for plain in [
            "./a/b",
            "../../a",
            " ./missing ",
            "/nonexistent-ht/p",
            "name@mkt",
        ] {
            assert_eq!(
                path_install_root(plain, "/nonexistent-ht-cwd"),
                Ok(false),
                "{plain}"
            );
        }
    }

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
        let skill = |kind: &str| json!({ "type": "skill", "name": "review", "origin_kind": kind, "origin_ref": "", "metadata": {} });
        assert!(is_bundled(&skill("marketplace_link"), &pins, &none, "cursor").unwrap());
        assert!(is_bundled(&skill("local_snapshot"), &pins, &none, "cursor").unwrap());
        assert!(!is_bundled(&skill("manual"), &pins, &none, "cursor").unwrap());
        let by_name: HashSet<String> = ["review".to_owned()].into();
        assert!(is_bundled(&skill("local_snapshot"), &by_name, &none, "cursor").unwrap());
        assert!(!is_bundled(&skill("manual"), &by_name, &none, "claude-code").unwrap());
    }
}
