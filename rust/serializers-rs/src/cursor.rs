//! `src/platforms/cursor.ts`: Cursor. Project: `.cursorrules` (or `AGENTS.md`), rules as
//! `.cursor/rules/*.mdc` (instructions are always-apply rules), skills in `.agents/skills/`
//! (or as rules, by `skillCursorMode`), agents in `.cursor/agents/`, `.cursor/hooks.json`
//! and `.cursor/mcp.json`. Home: rules, skills and agents under `~/.cursor/`,
//! `~/.cursor/mcp.json`, and the installed plugins.
//!
//! `mcp.json` is an overlay of the managed `mcpServers` over the live file, entries merged
//! key by key; a server's old `command` and `args` go only when they are still what
//! HarnessTap last wrote (question 2). `hooks.json` merges each event entry by entry.
//!
//! At home, host plugin pins are copied into `~/.cursor/plugins/local` (`emitHostPluginTrees`,
//! host-plugins-rs `emit_trees`); a plugin Cursor already runs from a marketplace install is
//! left in place. Held: the cases `emit_trees` holds.

use crate::base::{BaseSerializer, SerializeOptions, SerializerTarget};
use crate::js::{JsResult, join, js_from_json, js_string};
use crate::support::{
    COMMAND_AND_ARGS, file, hook_entries, push_hooks_config_file, push_shared_config_file, read,
    str_field, type_error, without_stale_server_fields,
};
use apm_rs::hook_serialization::{
    BuildHooksJsonOptions, HooksJsonShape, build_hooks_json, scan_hooks_file,
};
use config_edit_rs::managed_entries::ConfigFormat;
use config_edit_rs::{managed_key_shape, overlay_json_preserving_format};
use emit_rs::js::{to_number, trim, truthy};
use frontmatter_rs::JsValue;
use serde_json::{Map, Value, json};
use serializer_services_rs::agent_bridge::{AgentFlavor, AgentResource, serialized_agent_document};
use serializer_services_rs::instruction_target::filter_instructions_for_target_path;
use serializer_services_rs::mcp_config_bridge::{
    emit_cursor_mcp_server_entry, parse_mcp_servers_document,
};

/// JavaScript truthiness of a frontmatter value (a `Date` or `Buffer` is an object).
fn js_truthy(value: &JsValue) -> bool {
    match value {
        JsValue::Undefined | JsValue::Null => false,
        JsValue::Bool(b) => *b,
        JsValue::Number(n) => *n != 0.0 && !n.is_nan(),
        JsValue::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// `globs.length === 0` for whatever `data.globs` held (a string was split already; YAML
/// never yields an empty `!!binary` buffer).
fn has_no_globs(globs: &JsValue) -> bool {
    match globs {
        JsValue::Array(items) => items.is_empty(),
        JsValue::Object(_) => globs.get("length") == Some(&JsValue::Number(0.0)),
        _ => false,
    }
}

/// `isHostPluginPinResource(resource)`.
fn is_host_plugin_pin_resource(resource: &Value) -> JsResult<bool> {
    if resource.get("type").and_then(Value::as_str) != Some("plugin") {
        return Ok(false);
    }
    let kind = match resource.get("metadata") {
        Some(Value::Object(metadata)) => metadata.get("source_kind"),
        _ => None,
    };
    let kind = kind.and_then(Value::as_str);
    if kind == Some("catalog") {
        return Ok(false);
    }
    if matches!(kind, Some("marketplace" | "local")) {
        return Ok(true);
    }
    match resource.get("origin_ref") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::String(origin)) => Ok(origin.contains('@')),
        Some(Value::Array(items)) => Ok(items.iter().any(|v| v.as_str() == Some("@"))),
        Some(_) => Err(type_error("origin.includes is not a function")),
    }
}

/// `r.description || fallback`.
fn description_or(resource: &Value, fallback: JsValue) -> JsValue {
    match resource.get("description").filter(|d| truthy(d)) {
        Some(description) => js_from_json(description),
        None => fallback,
    }
}

/// `${value}` of a resource field.
fn template(resource: &Value, key: &str) -> String {
    resource
        .get(key)
        .map_or_else(|| "undefined".to_owned(), |v| js_string(&js_from_json(v)))
}

/// `meta.globs.join(",")`, guarded by `meta.globs.length > 0`, for a rule's metadata.
fn rule_globs(meta: Option<&Value>) -> JsResult<Option<String>> {
    let globs = read(meta, "globs")?;
    let longer = |length: Option<&Value>| length.is_some_and(|l| to_number(l) > 0.0);
    match globs {
        None => Err(type_error(
            "Cannot read properties of undefined (reading 'length')",
        )),
        Some(Value::Null) => Err(type_error(
            "Cannot read properties of null (reading 'length')",
        )),
        Some(Value::Array(items)) if items.is_empty() => Ok(None),
        Some(Value::Array(items)) => Ok(Some(
            items
                .iter()
                .map(|v| {
                    if v.is_null() {
                        String::new()
                    } else {
                        js_string(&js_from_json(v))
                    }
                })
                .collect::<Vec<_>>()
                .join(","),
        )),
        Some(Value::String(s)) if s.is_empty() => Ok(None),
        Some(Value::String(_)) => Err(type_error("meta.globs.join is not a function")),
        Some(Value::Object(m)) if longer(m.get("length")) => {
            Err(type_error("meta.globs.join is not a function"))
        }
        Some(_) => Ok(None),
    }
}

/// `emitCursorMcpServerEntry(resource.metadata)`.
fn cursor_mcp_entry(metadata: Option<&Value>) -> JsResult<Map<String, Value>> {
    match metadata {
        Some(Value::Object(map)) => emit_cursor_mcp_server_entry(map),
        None | Some(Value::Null) => read(metadata, "transport").map(|_| Map::new()),
        // Any other value has none of the fields.
        Some(_) => emit_cursor_mcp_server_entry(&Map::new()),
    }
}

pub struct CursorSerializer {
    pub base: BaseSerializer,
}

impl Default for CursorSerializer {
    fn default() -> Self {
        Self::new()
    }
}

impl CursorSerializer {
    pub fn new() -> Self {
        Self {
            base: BaseSerializer::for_platform("cursor").expect("cursor is a registered platform"),
        }
    }

    /// The rules in `rules_dir` (`.mdc` and `.md`), as instructions (always apply, no globs)
    /// or rules.
    fn scan_rules_at(&self, rules_dir: &str, source_prefix: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let mut resources = Vec::new();
        for name in b.list_dir(rules_dir) {
            if !name.ends_with(".mdc") && !name.ends_with(".md") {
                continue;
            }
            let Some(raw) = b
                .read_file(&join(&[rules_dir, &name]))
                .filter(|r| !r.is_empty())
            else {
                continue;
            };
            let Some((data, content)) = b.try_parse_frontmatter(&raw)? else {
                continue;
            };
            let stem = name
                .strip_suffix(".mdc")
                .or_else(|| name.strip_suffix(".md"))
                .unwrap_or(&name);
            let always_apply = data.get("alwaysApply") == Some(&JsValue::Bool(true));
            let globs = match data.get("globs") {
                Some(JsValue::String(s)) if !s.is_empty() => JsValue::Array(
                    s.split(',')
                        .map(|g| JsValue::String(trim(g).to_owned()))
                        .collect(),
                ),
                Some(other) if js_truthy(other) => other.clone(),
                _ => JsValue::Array(Vec::new()),
            };
            let description = match data.get("description") {
                Some(d) if js_truthy(d) => d.to_json(),
                _ => Value::String(String::new()),
            };
            let source = format!("{source_prefix}{name}");
            if always_apply && has_no_globs(&globs) {
                resources.push(b.make_resource(
                    "instruction",
                    stem.into(),
                    trim(&content),
                    &source,
                    json!({}),
                    description,
                ));
            } else {
                resources.push(b.make_resource(
                    "rule",
                    stem.into(),
                    trim(&content),
                    &source,
                    json!({ "globs": globs.to_json(), "always_apply": always_apply }),
                    description,
                ));
            }
        }
        Ok(resources)
    }

    /// `scanMcpConfig(configPath, displayPath)`.
    fn scan_mcp_config(&self, config_path: &str, display_path: &str) -> Vec<Value> {
        let Some(content) = self.base.read_file(config_path).filter(|c| !c.is_empty()) else {
            return Vec::new();
        };
        let Ok(document) = serde_json::from_str::<Value>(&content) else {
            return Vec::new();
        };
        parse_mcp_servers_document(&document)
            .into_iter()
            .map(|(name, metadata)| {
                self.base.make_resource(
                    "mcp_server",
                    name.into(),
                    "",
                    display_path,
                    metadata,
                    "".into(),
                )
            })
            .collect()
    }

    /// `scan`.
    pub fn scan(&self, project_root: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let mut resources = Vec::new();
        let legacy = b
            .read_file(&join(&[project_root, ".cursorrules"]))
            .filter(|c| !c.is_empty());
        if let Some(content) = &legacy {
            resources.push(b.make_resource(
                "instruction",
                "cursorrules".into(),
                content,
                ".cursorrules",
                json!({}),
                "".into(),
            ));
        }
        if let Some(content) = b
            .read_file(&join(&[project_root, "AGENTS.md"]))
            .filter(|c| !c.is_empty())
            && legacy.is_none()
        {
            resources.push(b.make_resource(
                "instruction",
                "agents-instructions".into(),
                &content,
                "AGENTS.md",
                json!({}),
                "".into(),
            ));
        }
        resources.extend(
            self.scan_rules_at(&join(&[project_root, ".cursor", "rules"]), ".cursor/rules/")?,
        );
        resources.extend(b.scan_skills_dir(project_root, ".agents/skills")?);
        resources.extend(b.scan_agent_files_at(
            &join(&[project_root, ".cursor", "agents"]),
            ".cursor/agents/",
            &[".md"],
        )?);
        resources.extend(
            scan_hooks_file(
                std::path::Path::new(&join(&[project_root, ".cursor", "hooks.json"])),
                ".cursor/hooks.json",
            )
            .into_iter()
            .map(crate::support::hook_resource_json),
        );
        resources.extend(self.scan_mcp_config(
            &join(&[project_root, ".cursor", "mcp.json"]),
            ".cursor/mcp.json",
        ));
        Ok(resources)
    }

    /// `scanGlobal`.
    pub fn scan_global(&self, home_root: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let mut resources =
            self.scan_rules_at(&join(&[home_root, ".cursor", "rules"]), "~/.cursor/rules/")?;
        resources.extend(
            b.scan_skills_dir_at(&join(&[home_root, ".cursor", "skills"]), "~/.cursor/skills")?,
        );
        resources.extend(b.scan_agent_files_at(
            &join(&[home_root, ".cursor", "agents"]),
            "~/.cursor/agents/",
            &[".md"],
        )?);
        if let Some(settings) = b.platform.global_paths.settings.filter(|s| !s.is_empty()) {
            resources
                .extend(self.scan_mcp_config(&b.resolve_home_path(home_root, settings), settings));
        }
        resources.extend(
            host_plugins_rs::cursor_installed::list_cursor_plugin_pin_create_inputs(home_root)
                .map_err(|e| format!("{}: {}", e.name, e.message))?,
        );
        Ok(resources)
    }

    /// `serialize`: the files for `resources`.
    pub fn serialize(
        &self,
        resources: &[Value],
        project_root: &str,
        options: &SerializeOptions,
    ) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let target = options.target.unwrap_or_default();
        let global = target == SerializerTarget::Global;
        let skill_mode = options.skill_cursor_mode.unwrap_or("agents-skills");
        let paths = b.get_target_paths(target);
        let non_empty = |p: Option<String>| p.filter(|p| !p.is_empty());
        let rules_path = non_empty(b.to_target_relative_path(paths.rules, target));
        let skills_path = non_empty(b.to_target_relative_path(paths.skills, target));
        let agents_path = non_empty(b.to_target_relative_path(paths.agents, target));
        let hooks_path = non_empty(b.to_target_relative_path(paths.hooks, target));
        let mcp_path = non_empty(
            b.to_target_relative_path(if global { paths.settings } else { paths.mcp }, target),
        );
        let mut files: Vec<Value> = Vec::new();
        let rule_file = |rules: &str, r: &Value, fm: &[(String, JsValue)]| -> JsResult<Value> {
            Ok(file(
                &join(&[rules, &format!("{}.mdc", template(r, "name"))]),
                b.emit_frontmatter(fm, str_field(r, "content"))?,
            ))
        };

        for r in resources {
            match r.get("type").and_then(Value::as_str) {
                Some("instruction") => {
                    let Some(rules) = &rules_path else { continue };
                    let allowed = ["AGENTS.md", ".cursorrules"];
                    if filter_instructions_for_target_path(std::slice::from_ref(r), &allowed)
                        .is_empty()
                    {
                        continue;
                    }
                    let name = r.get("name").map_or(JsValue::Undefined, js_from_json);
                    let fm = [
                        ("description".to_owned(), description_or(r, name)),
                        ("alwaysApply".to_owned(), JsValue::Bool(true)),
                    ];
                    files.push(rule_file(rules, r, &fm)?);
                }
                Some("rule") => {
                    let Some(rules) = &rules_path else { continue };
                    let meta = r.get("metadata");
                    let always_apply = read(meta, "always_apply")?;
                    let name = r.get("name").map_or(JsValue::Undefined, js_from_json);
                    let mut fm = vec![
                        ("description".to_owned(), description_or(r, name)),
                        (
                            "alwaysApply".to_owned(),
                            always_apply.map_or(JsValue::Undefined, js_from_json),
                        ),
                    ];
                    if let Some(globs) = rule_globs(meta)? {
                        fm.push(("globs".to_owned(), JsValue::String(globs)));
                    }
                    files.push(rule_file(rules, r, &fm)?);
                }
                Some("skill") => {
                    if let (true, Some(skills)) =
                        (global || skill_mode == "agents-skills", &skills_path)
                    {
                        let skill_md = join(&[skills, &template(r, "name"), "SKILL.md"]);
                        files.extend(b.emit_skill_with_auxiliary(r, &skill_md, options)?);
                        continue;
                    }
                    let Some(rules) = &rules_path else { continue };
                    let fallback = JsValue::String(format!("Skill: {}", template(r, "name")));
                    let fm = [
                        ("description".to_owned(), description_or(r, fallback)),
                        (
                            "alwaysApply".to_owned(),
                            JsValue::Bool(skill_mode == "always-on"),
                        ),
                    ];
                    files.push(rule_file(rules, r, &fm)?);
                }
                Some("agent") => {
                    let Some(agents) = &agents_path else { continue };
                    let resource = AgentResource {
                        name: str_field(r, "name"),
                        description: str_field(r, "description"),
                        content: str_field(r, "content"),
                        metadata: r.get("metadata").unwrap_or(&Value::Null),
                    };
                    files.push(file(
                        &join(&[agents, &format!("{}.md", template(r, "name"))]),
                        serialized_agent_document(&resource, AgentFlavor::Cursor)
                            .map_err(|e| format!("{}: {}", e.name, e.message))?,
                    ));
                }
                _ => {}
            }
        }

        let hooks: Vec<&Value> = resources
            .iter()
            .filter(|r| r.get("type").and_then(Value::as_str) == Some("hook"))
            .collect();
        if let (Some(hooks_path), false) = (&hooks_path, hooks.is_empty()) {
            let entries: Vec<Value> = hook_entries(&hooks)
                .into_iter()
                .map(Value::Object)
                .collect();
            let hooks_options = BuildHooksJsonOptions {
                version: Some(json!(1)),
                shape: HooksJsonShape::Flat,
                ..Default::default()
            };
            let generated = build_hooks_json(&entries, &hooks_options)
                .as_object()
                .cloned()
                .unwrap_or_default();
            let live = b.read_file(&join(&[project_root, hooks_path]));
            push_hooks_config_file(
                &mut files,
                b.platform_id,
                hooks_path,
                live.as_deref(),
                &generated,
                options,
            )?;
        }

        let mcps = b.mcp_servers_for_target(resources, mcp_path.as_deref())?;
        if let (false, Some(mcp_path)) = (mcps.is_empty(), &mcp_path) {
            let mut servers = Map::new();
            for r in mcps {
                let entry = cursor_mcp_entry(r.get("metadata"))?;
                let name = str_field(r, "name");
                // Assigning `__proto__` sets the record's prototype in the original.
                if name != "__proto__" {
                    servers.insert(name.to_owned(), Value::Object(entry));
                }
            }
            let live = b.read_file(&join(&[project_root, mcp_path]));
            let (live, recorded) = without_stale_server_fields(
                mcp_path,
                live.as_deref(),
                ConfigFormat::Json,
                "mcpServers",
                &servers,
                options,
                COMMAND_AND_ARGS,
            )?;
            let mut overlay = Map::new();
            overlay.insert("mcpServers".into(), Value::Object(servers));
            let merge_keys = ["mcpServers".to_owned()];
            push_shared_config_file(
                &mut files,
                b.platform_id,
                mcp_path,
                overlay_json_preserving_format(live.as_deref(), &overlay, &merge_keys),
                options,
                Some(managed_key_shape(&overlay, &merge_keys)),
                Some(recorded),
            )?;
        }

        if global {
            // `emitHostPluginTrees(resources, ...)`: `assignCursorLocalPluginFolders` checks
            // every resource first; only the pins add anything.
            let mut pins: Vec<Value> = Vec::new();
            for r in resources {
                if is_host_plugin_pin_resource(r)? {
                    pins.push(r.clone());
                }
            }
            let mut warnings = Vec::new();
            let emitted = host_plugins_rs::emit_trees::emit_host_plugin_trees_for_serializer(
                &pins,
                host_plugins_rs::spec_emit::HostPluginLayout::Cursor,
                options.project_root.unwrap_or(project_root),
                files,
                &mut warnings,
                None,
            );
            // The original pushes each warning as it goes, so those before a throw stay.
            if let Some(surface) = options.surface_warnings {
                surface.borrow_mut().extend(warnings);
            }
            return emitted;
        }
        // `resources.some(isHostPluginPinResource)` stops at the first pin.
        let mut has_pin = false;
        for r in resources {
            if is_host_plugin_pin_resource(r)? {
                has_pin = true;
                break;
            }
        }
        if has_pin && let Some(warnings) = options.surface_warnings {
            warnings.borrow_mut().push(json!({
                "harness": "cursor",
                "path": ".cursor/plugins/local",
                "category": "cursor-local-plugin",
                "message": "Cursor local plugins are user-wide. Project apply does not copy them into ~/.cursor/plugins/local.",
                "alias_harnesses": [],
            }));
        }
        Ok(files)
    }
}
