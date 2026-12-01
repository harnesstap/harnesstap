//! Port of `src/platforms/grok-build.ts`: the `.grok/` layout, `config.toml` (MCP servers,
//! permission rules, the default model) and the hooks file.
//!
//! Two paths are held (question 3 of #697): writing a `permission.<action>` list over a
//! live list with other rules, and writing a hooks event over a live event with other
//! hooks. The original replaces the live list whole there, dropping the user's entries.

use crate::base::{BaseSerializer, SerializeOptions, SerializerTarget};
use crate::js::{JsResult, join, js_from_json, js_string};
use crate::support::{
    HELD_PREFIX, file, hook_entries, hook_resource_json, key_count, push_shared_config_file, read,
    spread, str_field,
};
use apm_rs::hook_serialization::{BuildHooksJsonOptions, build_hooks_json, scan_hooks_file};
use config_edit_rs::{
    json_values_equal, managed_key_shape, overlay_json_preserving_format,
    overlay_toml_preserving_format, parse_json_object, parse_toml, toml_date,
};
use emit_rs::js::{ordered_entries, to_number, truthy};
use serde_json::{Map, Value, json};
use serializer_services_rs::agent_bridge::{AgentFlavor, AgentResource, serialized_agent_document};

const PERMISSION_ACTIONS: [&str; 3] = ["allow", "deny", "ask"];
/// The sections `mergeConfigDocuments` merges key by key.
const MERGED_SECTIONS: [&str; 3] = ["mcp_servers", "permission", "models"];

/// A parsed TOML value as `JSON.stringify` shows it: dates become their ISO text.
fn as_json(value: &Value) -> Value {
    if let Some(iso) = toml_date(value) {
        return Value::String(iso.to_owned());
    }
    match value {
        Value::Object(map) => {
            Value::Object(map.iter().map(|(k, v)| (k.clone(), as_json(v))).collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(as_json).collect()),
        other => other.clone(),
    }
}

/// `permissionName(action, pattern)`.
fn permission_name(action: &str, pattern: &str) -> String {
    let mut slug = String::new();
    let mut in_run = false;
    for c in pattern.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
            in_run = false;
        } else if !in_run {
            slug.push('-');
            in_run = true;
        }
    }
    let slug = slug.strip_prefix('-').unwrap_or(&slug);
    let slug = slug.strip_suffix('-').unwrap_or(slug);
    format!("{action}-{}", if slug.is_empty() { "rule" } else { slug })
}

/// `value.length > 0` for any value.
fn length_positive(value: &Value) -> bool {
    match value {
        Value::Array(items) => !items.is_empty(),
        Value::String(s) => !s.is_empty(),
        Value::Object(map) => map.get("length").is_some_and(|l| to_number(l) > 0.0),
        _ => false,
    }
}

/// `pattern.length === 0` for any value.
fn length_is_zero(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.is_empty(),
        Value::String(s) => s.is_empty(),
        Value::Object(map) => map.get("length").is_some_and(|l| l.as_f64() == Some(0.0)),
        _ => false,
    }
}

/// `buildMcpServers(mcps)`.
fn build_mcp_servers(mcps: &[&Value]) -> JsResult<Map<String, Value>> {
    let mut servers = Map::new();
    for resource in mcps {
        let metadata = resource.get("metadata");
        let transport = read(metadata, "transport")?;
        let field = |key: &str| metadata.and_then(|m| m.get(key)).filter(|v| truthy(v));
        let mut entry = Map::new();
        if transport.and_then(Value::as_str) == Some("http") || field("url").is_some() {
            if let Some(url) = field("url") {
                entry.insert("url".into(), url.clone());
            }
            if let Some(headers) = field("headers").filter(|h| key_count(h) > 0) {
                entry.insert("headers".into(), headers.clone());
            }
        } else {
            if let Some(command) = field("command") {
                entry.insert("command".into(), command.clone());
            }
            if let Some(args) = field("args").filter(|a| length_positive(a)) {
                entry.insert("args".into(), args.clone());
            }
            if let Some(env) = field("env").filter(|e| key_count(e) > 0) {
                entry.insert("env".into(), env.clone());
            }
            if let Some(cwd) = field("cwd") {
                entry.insert("cwd".into(), cwd.clone());
            }
        }
        let name = str_field(resource, "name");
        // Assigning `__proto__` sets the record's prototype in the original.
        if name != "__proto__" {
            servers.insert(name.to_owned(), Value::Object(entry));
        }
    }
    Ok(spread(&Value::Object(servers)))
}

/// `buildPermissionSection(permissions)`.
fn build_permission_section(permissions: &[&Value]) -> JsResult<Map<String, Value>> {
    let mut lists: [Vec<Value>; 3] = Default::default();
    for resource in permissions {
        let metadata = resource.get("metadata");
        let action = read(metadata, "action")?;
        let pattern = read(metadata, "pattern")?.cloned().unwrap_or(Value::Null);
        if let Some(i) = PERMISSION_ACTIONS
            .iter()
            .position(|a| action.and_then(Value::as_str) == Some(*a))
        {
            lists[i].push(pattern);
        }
    }
    let mut section = Map::new();
    for (action, list) in PERMISSION_ACTIONS.iter().zip(lists) {
        if !list.is_empty() {
            section.insert((*action).into(), Value::Array(list));
        }
    }
    Ok(section)
}

/// `mergeConfigDocuments(existing, overlay)`.
fn merge_config_documents(
    existing: &Map<String, Value>,
    overlay: &Map<String, Value>,
) -> Map<String, Value> {
    let mut merged = spread(&Value::Object(existing.clone()));
    for (key, value) in ordered_entries(overlay) {
        let current = merged.get(key.as_str());
        if MERGED_SECTIONS.contains(&key.as_str())
            && let (Some(Value::Object(live)), Value::Object(next)) = (current, value)
        {
            let mut section = spread(&Value::Object(live.clone()));
            section.extend(spread(&Value::Object(next.clone())));
            merged.insert(key.clone(), Value::Object(spread(&Value::Object(section))));
        } else {
            merged.insert(key.clone(), value.clone());
        }
    }
    spread(&Value::Object(merged))
}

/// The first key of `next` whose live value in `live[section]` it would replace with a
/// different value, dropping entries HarnessTap does not manage (question 3).
fn replaced_live_list<'a>(
    live: Option<&Map<String, Value>>,
    section: &str,
    next: &'a Map<String, Value>,
) -> Option<&'a str> {
    let Some(Value::Object(live)) = live?.get(section) else {
        return None;
    };
    ordered_entries(next)
        .into_iter()
        .find(|(key, value)| {
            live.get(key.as_str())
                .is_some_and(|old| !json_values_equal(Some(old), Some(value)))
        })
        .map(|(key, _)| key.as_str())
}

fn held_replacement(platform: &str, section: &str, key: &str, path: &str, what: &str) -> String {
    format!(
        "{HELD_PREFIX}{platform} would replace the {section}.{key} list of {path}, dropping {what} it does not manage; held for a decision"
    )
}

/// `hooksOutputPath(hooksPath)`.
fn hooks_output_path(hooks_path: &str) -> String {
    if hooks_path.ends_with('/') {
        format!("{hooks_path}harnesstap.json")
    } else {
        hooks_path.to_owned()
    }
}

/// `resolveGlobalPath(homeRoot, configuredPath)`.
fn resolve_global_path(home_root: &str, configured: &str) -> String {
    match configured.strip_prefix("~/") {
        Some(rest) => join(&[home_root, rest]),
        None => configured.to_owned(),
    }
}

pub struct GrokBuildSerializer {
    pub base: BaseSerializer,
}

impl Default for GrokBuildSerializer {
    fn default() -> Self {
        Self::new()
    }
}

impl GrokBuildSerializer {
    pub fn new() -> Self {
        Self {
            base: BaseSerializer::for_platform("grok-build")
                .expect("grok-build is a registered platform"),
        }
    }

    /// `scanHooksDir(fullPath, displayPath)`.
    fn scan_hooks_dir(&self, full_path: &str, display_path: &str) -> Vec<Value> {
        let prefix = if display_path.ends_with('/') {
            display_path.to_owned()
        } else {
            format!("{display_path}/")
        };
        let mut resources = Vec::new();
        for name in self.base.list_dir(full_path) {
            if !name.ends_with(".json") {
                continue;
            }
            resources.extend(
                scan_hooks_file(
                    std::path::Path::new(&join(&[full_path, &name])),
                    &format!("{prefix}{name}"),
                )
                .into_iter()
                .map(hook_resource_json),
            );
        }
        resources
    }

    /// `scanCommandsAt(fullPath, displayPath)`.
    fn scan_commands_at(&self, full_path: &str, display_path: &str) -> Vec<Value> {
        let b = &self.base;
        let prefix = if display_path.ends_with('/') {
            display_path.to_owned()
        } else {
            format!("{display_path}/")
        };
        let mut resources = Vec::new();
        for name in b.list_dir(full_path) {
            let Some(stem) = name.strip_suffix(".md") else {
                continue;
            };
            let Some(content) = b
                .read_file(&join(&[full_path, &name]))
                .filter(|c| !c.is_empty())
            else {
                continue;
            };
            resources.push(b.make_resource(
                "command",
                stem.into(),
                &content,
                &format!("{prefix}{name}"),
                json!({}),
                "".into(),
            ));
        }
        resources
    }

    /// `scanConfigAt(fullPath, displayPath, { includeModels })`.
    fn scan_config_at(
        &self,
        full_path: &str,
        display_path: &str,
        include_models: bool,
    ) -> Vec<Value> {
        let b = &self.base;
        let Some(content) = b.read_file(full_path).filter(|c| !c.is_empty()) else {
            return Vec::new();
        };
        let Ok(config) = parse_toml(&content) else {
            return Vec::new();
        };
        let mut resources = Vec::new();
        if let Some(Value::Object(servers)) = config.get("mcp_servers") {
            for (name, entry) in ordered_entries(servers) {
                let Value::Object(entry) = entry else {
                    continue;
                };
                let mut metadata = Map::new();
                let transport = if entry.get("url").is_some_and(truthy) {
                    "http"
                } else {
                    "stdio"
                };
                metadata.insert("transport".into(), transport.into());
                for key in ["command", "args", "url", "env", "headers"] {
                    if let Some(value) = entry.get(key) {
                        metadata.insert(key.into(), as_json(value));
                    }
                }
                if let Some(cwd @ Value::String(_)) = entry.get("cwd") {
                    metadata.insert("cwd".into(), cwd.clone());
                }
                resources.push(b.make_resource(
                    "mcp_server",
                    name.as_str().into(),
                    "",
                    display_path,
                    Value::Object(metadata),
                    "".into(),
                ));
            }
        }
        if let Some(Value::Object(permission)) = config.get("permission") {
            for action in PERMISSION_ACTIONS {
                let Some(Value::Array(patterns)) = permission.get(action) else {
                    continue;
                };
                for pattern in patterns {
                    let Some(pattern) = pattern.as_str().filter(|p| !p.is_empty()) else {
                        continue;
                    };
                    resources.push(self.permission_resource(action, pattern, display_path));
                }
            }
            if let Some(Value::Array(rules)) = permission.get("rules") {
                for rule in rules {
                    let Value::Object(rule) = rule else {
                        continue;
                    };
                    let Some(action) = rule
                        .get("action")
                        .and_then(Value::as_str)
                        .filter(|a| PERMISSION_ACTIONS.contains(a))
                    else {
                        continue;
                    };
                    let Some(tool) = rule
                        .get("tool")
                        .and_then(Value::as_str)
                        .filter(|t| !t.is_empty())
                    else {
                        continue;
                    };
                    let pattern = match rule.get("pattern") {
                        Some(p) if truthy(p) && !length_is_zero(p) => {
                            format!("{tool}({})", js_string(&js_from_json(&as_json(p))))
                        }
                        _ => tool.to_owned(),
                    };
                    resources.push(self.permission_resource(action, &pattern, display_path));
                }
            }
        }
        if include_models
            && let Some(Value::Object(models)) = config.get("models")
            && let Some(model) = models
                .get("default")
                .and_then(Value::as_str)
                .filter(|m| !m.is_empty())
        {
            resources.push(b.make_resource(
                "model_config",
                "default".into(),
                "",
                display_path,
                json!({ "model": model }),
                "".into(),
            ));
        }
        resources
    }

    fn permission_resource(&self, action: &str, pattern: &str, display_path: &str) -> Value {
        self.base.make_resource(
            "permission",
            permission_name(action, pattern).into(),
            "",
            display_path,
            json!({ "action": action, "pattern": pattern }),
            "".into(),
        )
    }

    /// `scan`.
    pub fn scan(&self, project_root: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let paths = &b.platform.project_paths;
        let mut resources = Vec::new();
        let instruction_path = paths.instructions.unwrap_or("AGENTS.md");
        let candidates = std::iter::once(instruction_path).chain(
            paths
                .path_alternates
                .and_then(|a| a.instructions)
                .unwrap_or(&[])
                .iter()
                .copied(),
        );
        for candidate in candidates {
            let Some(content) = b
                .read_file(&join(&[project_root, candidate]))
                .filter(|c| !c.is_empty())
            else {
                continue;
            };
            resources.push(b.make_resource(
                "instruction",
                "grok-build-instructions".into(),
                &content,
                candidate,
                json!({}),
                "".into(),
            ));
            break;
        }
        let mut seen = Vec::new();
        let skills_path = paths.skills.unwrap_or(".grok/skills/");
        let skill_dirs = std::iter::once(skills_path)
            .chain(
                paths
                    .path_alternates
                    .and_then(|a| a.skills)
                    .unwrap_or(&[])
                    .iter()
                    .copied(),
            )
            .chain(std::iter::once(".claude/skills/"));
        for dir in skill_dirs {
            let found = b.scan_skills_dir(project_root, dir)?;
            b.append_unique_skills(&mut resources, &mut seen, found);
        }
        let agents_path = paths.agents.unwrap_or(".grok/agents/");
        resources.extend(b.scan_agent_files_at(
            &join(&[project_root, agents_path]),
            agents_path,
            &[".md"],
        )?);
        let hooks_path = paths.hooks.unwrap_or(".grok/hooks/");
        resources.extend(self.scan_hooks_dir(&join(&[project_root, hooks_path]), hooks_path));
        if let Some(commands_path) = paths.commands {
            resources.extend(
                self.scan_commands_at(&join(&[project_root, commands_path]), commands_path),
            );
        }
        let config_path = paths.settings.or(paths.mcp).unwrap_or(".grok/config.toml");
        resources.extend(self.scan_config_at(
            &join(&[project_root, config_path]),
            config_path,
            false,
        ));
        Ok(resources)
    }

    /// `scanGlobal`.
    pub fn scan_global(&self, home_root: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let paths = &b.platform.global_paths;
        let mut resources = Vec::new();
        let mut seen = Vec::new();
        let skills_path = paths.skills.unwrap_or("~/.grok/skills/");
        let related = b
            .platform
            .related_locations
            .unwrap_or(&[])
            .iter()
            .filter(|l| l.surfaces.contains(&"skills"))
            .map(|l| l.path);
        let skill_dirs = std::iter::once(skills_path)
            .chain(
                paths
                    .path_alternates
                    .and_then(|a| a.skills)
                    .unwrap_or(&[])
                    .iter()
                    .copied(),
            )
            .chain(related);
        for dir in skill_dirs {
            let found = b.scan_skills_dir_at(
                &resolve_global_path(home_root, dir),
                dir.strip_suffix('/').unwrap_or(dir),
            )?;
            b.append_unique_skills(&mut resources, &mut seen, found);
        }
        let agents_path = paths.agents.unwrap_or("~/.grok/agents/");
        resources.extend(b.scan_agent_files_at(
            &resolve_global_path(home_root, agents_path),
            agents_path,
            &[".md"],
        )?);
        let hooks_path = paths.hooks.unwrap_or("~/.grok/hooks/");
        resources
            .extend(self.scan_hooks_dir(&resolve_global_path(home_root, hooks_path), hooks_path));
        if let Some(commands_path) = paths.commands {
            resources.extend(self.scan_commands_at(
                &resolve_global_path(home_root, commands_path),
                commands_path,
            ));
        }
        let config_path = paths.settings.unwrap_or("~/.grok/config.toml");
        resources.extend(self.scan_config_at(
            &resolve_global_path(home_root, config_path),
            config_path,
            true,
        ));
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
        let project = target == SerializerTarget::Project;
        let mut files = Vec::new();
        let of_type = |t: &str| -> Vec<&Value> {
            resources
                .iter()
                .filter(|r| r.get("type").and_then(Value::as_str) == Some(t))
                .collect()
        };
        let paths = b.get_target_paths(target);
        let instructions_path = b
            .to_target_relative_path(paths.instructions, target)
            .or_else(|| project.then(|| "AGENTS.md".to_owned()));
        let skills_path = b
            .to_target_relative_path(paths.skills, target)
            .or_else(|| project.then(|| ".grok/skills/".to_owned()));
        let agents_path = b.to_target_relative_path(paths.agents, target);
        let hooks_path = b.to_target_relative_path(paths.hooks, target);
        let commands_path = b.to_target_relative_path(paths.commands, target);
        let config_path = b.to_target_relative_path(paths.settings.or(paths.mcp), target);

        let instructions = of_type("instruction");
        if let Some(path) = instructions_path.as_deref().filter(|p| !p.is_empty())
            && !instructions.is_empty()
        {
            let parts: Vec<&str> = instructions
                .iter()
                .map(|r| str_field(r, "content"))
                .collect();
            files.push(file(path, parts.join("\n\n")));
        }
        if let Some(skills_path) = skills_path.as_deref().filter(|p| !p.is_empty()) {
            for r in of_type("skill") {
                let skill_md = format!("{skills_path}{}/SKILL.md", str_field(r, "name"));
                files.extend(b.emit_skill_with_auxiliary(r, &skill_md, options)?);
            }
        }
        if let Some(agents_path) = agents_path.as_deref().filter(|p| !p.is_empty()) {
            for r in of_type("agent") {
                let resource = AgentResource {
                    name: str_field(r, "name"),
                    description: str_field(r, "description"),
                    content: str_field(r, "content"),
                    metadata: r.get("metadata").unwrap_or(&Value::Null),
                };
                files.push(file(
                    &format!("{agents_path}{}.md", str_field(r, "name")),
                    serialized_agent_document(&resource, AgentFlavor::Generic)
                        .map_err(|e| format!("{}: {}", e.name, e.message))?,
                ));
            }
        }
        let commands = of_type("command");
        if let Some(commands_path) = commands_path.as_deref().filter(|p| !p.is_empty())
            && !commands.is_empty()
        {
            let prefix = if commands_path.ends_with('/') {
                commands_path.to_owned()
            } else {
                format!("{commands_path}/")
            };
            for r in commands {
                files.push(file(
                    &format!("{prefix}{}.md", str_field(r, "name")),
                    str_field(r, "content").to_owned(),
                ));
            }
        }

        let mcps = b.mcp_servers_for_target(resources, config_path.as_deref())?;
        let permissions = of_type("permission");
        let model_configs = if project {
            Vec::new()
        } else {
            of_type("model_config")
        };
        let managed_count = mcps.len() + permissions.len() + model_configs.len();
        if let Some(config_path) = config_path.as_deref().filter(|p| !p.is_empty())
            && managed_count > 0
        {
            let existing = b.read_file(&join(&[project_root, config_path]));
            let mut overlay = Map::new();
            if !mcps.is_empty() {
                overlay.insert(
                    "mcp_servers".into(),
                    Value::Object(build_mcp_servers(&mcps)?),
                );
            }
            if !permissions.is_empty() {
                let section = build_permission_section(&permissions)?;
                overlay.insert("permission".into(), Value::Object(section));
            }
            if let Some(first) = model_configs.first() {
                let model = read(first.get("metadata"), "model")?;
                let mut models = Map::new();
                models.insert("default".into(), model.cloned().unwrap_or(Value::Null));
                overlay.insert("models".into(), Value::Object(models));
            }
            if let Some(Value::Object(section)) = overlay.get("permission") {
                let live = existing.as_deref().and_then(|raw| parse_toml(raw).ok());
                if let Some(key) = replaced_live_list(live.as_ref(), "permission", section) {
                    return Err(held_replacement(
                        b.platform_id,
                        "permission",
                        key,
                        config_path,
                        "rules",
                    ));
                }
            }
            let merge_keys = ["mcp_servers".to_owned(), "permission".to_owned()];
            let shape = managed_key_shape(&overlay, &merge_keys);
            push_shared_config_file(
                &mut files,
                b.platform_id,
                config_path,
                overlay_toml_preserving_format(
                    existing.as_deref(),
                    &overlay,
                    merge_config_documents,
                ),
                options,
                Some(shape),
            )?;
        }

        let hooks = of_type("hook");
        if let Some(hooks_path) = hooks_path.as_deref().filter(|p| !p.is_empty())
            && !hooks.is_empty()
        {
            let relative = hooks_output_path(hooks_path);
            let entries: Vec<Value> = hook_entries(&hooks)
                .into_iter()
                .map(Value::Object)
                .collect();
            let generated = build_hooks_json(&entries, &BuildHooksJsonOptions::default())
                .as_object()
                .cloned()
                .unwrap_or_default();
            let live = b.read_file(&join(&[project_root, &relative]));
            if let Some(Value::Object(events)) = generated.get("hooks") {
                let live_doc = live.as_deref().and_then(parse_json_object);
                if let Some(event) = replaced_live_list(live_doc.as_ref(), "hooks", events) {
                    return Err(held_replacement(
                        b.platform_id,
                        "hooks",
                        event,
                        &relative,
                        "hooks",
                    ));
                }
            }
            let merge_keys = ["hooks".to_owned()];
            push_shared_config_file(
                &mut files,
                b.platform_id,
                &relative,
                overlay_json_preserving_format(live.as_deref(), &generated, &merge_keys),
                options,
                Some(managed_key_shape(&generated, &merge_keys)),
            )?;
        }
        Ok(files)
    }
}
