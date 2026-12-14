//! `src/platforms/copilot.ts`: GitHub Copilot and Copilot CLI. Project: the
//! instructions file, skills, agents, `.github/instructions/*.instructions.md` rules
//! (GitHub Copilot) and the workspace `.mcp.json` (servers captured from
//! `.github/mcp.json` or the old project `.copilot/mcp-config.json` move there).
//! Home: skills, `~/.copilot/mcp-config.json`, and Copilot CLI's installed plugins.
//!
//! The workspace `.mcp.json` and the home `~/.copilot/mcp-config.json` are an overlay of
//! the managed `mcpServers`, key by key, over the live file, entries merged key by key; a
//! live file that does not parse is left alone, with an `unreadable-config` warning.

use crate::base::{BaseSerializer, SerializeOptions, SerializerTarget};
use crate::js::{JsResult, join, js_from_json};
use crate::support::{COMMAND_AND_ARGS, without_stale_server_fields};
use crate::support::{
    file, key_count, parse_user_json, push_shared_config_file, read, str_field, type_error,
};
use config_edit_rs::managed_entries::ConfigFormat;
use config_edit_rs::{managed_key_shape, overlay_json_preserving_format};
use emit_rs::js::{ordered_entries, trim, truthy};
use frontmatter_rs::JsValue;
use serde_json::{Map, Value, json};
use serializer_services_rs::agent_bridge::{AgentFlavor, AgentResource, serialized_agent_document};
use serializer_services_rs::mcp_config_bridge::parse_mcp_servers_document;
use serializer_services_rs::mcp_target::{
    is_claude_local_mcp_resource, source_matches_managed_path,
};

const INSTRUCTIONS_FILE_SUFFIX: &str = ".instructions.md";
const PROJECT_MCP_ALTERNATES: [&str; 2] = [".github/mcp.json", ".copilot/mcp-config.json"];

/// `parseApplyTo`: the non-empty trimmed globs of a list (strings only) or a comma list.
fn parse_apply_to(value: Option<&JsValue>) -> Vec<String> {
    let raw: Vec<String> = match value {
        Some(JsValue::Array(items)) => items
            .iter()
            .filter_map(|v| match v {
                JsValue::String(s) => Some(s.clone()),
                _ => None,
            })
            .collect(),
        Some(JsValue::String(s)) => s.split(',').map(str::to_owned).collect(),
        _ => Vec::new(),
    };
    raw.iter()
        .map(|g| trim(g).to_owned())
        .filter(|g| !g.is_empty())
        .collect()
}

/// `Object.keys(value).length > 0` for a truthy value.
fn has_keys(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Object(m)) => !m.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::String(s)) => !s.is_empty(),
        _ => false,
    }
}

/// `value.length > 0` for a truthy value (strings and lists have a length).
fn has_length(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::String(s)) => !s.is_empty(),
        _ => false,
    }
}

/// `emitWorkspaceMcpEntry(meta)`.
fn emit_workspace_mcp_entry(meta: Option<&Value>) -> JsResult<Map<String, Value>> {
    let transport = read(meta, "transport")?;
    let get = |key: &str| meta.and_then(Value::as_object).and_then(|m| m.get(key));
    let truthy_field = |key: &str| get(key).filter(|v| truthy(v)).cloned();
    let mut entry = Map::new();
    if transport.and_then(Value::as_str) == Some("http") || get("url").is_some_and(truthy) {
        let sse = get("http_transport").and_then(Value::as_str) == Some("sse")
            || get("connection_type").and_then(Value::as_str) == Some("sse");
        entry.insert("type".into(), if sse { "sse" } else { "http" }.into());
        if let Some(url) = truthy_field("url") {
            entry.insert("url".into(), url);
        }
        if has_keys(get("headers")) {
            entry.insert(
                "headers".into(),
                get("headers").cloned().unwrap_or_default(),
            );
        }
    } else {
        entry.insert("type".into(), "stdio".into());
        if let Some(command) = truthy_field("command") {
            entry.insert("command".into(), command);
        }
        if has_length(get("args")) {
            entry.insert("args".into(), get("args").cloned().unwrap_or_default());
        }
        if has_keys(get("env")) {
            entry.insert("env".into(), get("env").cloned().unwrap_or_default());
        }
    }
    if let Some(tools) = truthy_field("enabled_tools") {
        entry.insert("tools".into(), tools);
    }
    Ok(entry)
}

/// The home `mcp-config.json` entry: only the fields the server has, so a live value
/// HarnessTap does not set stays.
fn home_mcp_entry(meta: Option<&Value>) -> JsResult<Map<String, Value>> {
    let transport = read(meta, "transport")?;
    let get = |key: &str| meta.and_then(Value::as_object).and_then(|m| m.get(key));
    // `meta.enabled_tools ?? ["*"]`.
    let tools = get("enabled_tools")
        .filter(|t| !t.is_null())
        .cloned()
        .unwrap_or_else(|| json!(["*"]));
    let mut entry = Map::new();
    if transport.and_then(Value::as_str) == Some("http") || get("url").is_some_and(truthy) {
        entry.insert("type".into(), "http".into());
        if let Some(url) = get("url") {
            entry.insert("url".into(), url.clone());
        }
        entry.insert("tools".into(), tools);
        if let Some(headers) = get("headers").filter(|h| truthy(h) && key_count(h) > 0) {
            entry.insert("headers".into(), headers.clone());
        }
    } else {
        entry.insert("type".into(), "local".into());
        for key in ["command", "args", "env"] {
            if let Some(value) = get(key) {
                entry.insert(key.into(), value.clone());
            }
        }
        entry.insert("tools".into(), tools);
        if let Some(cwd) = get("cwd").filter(|c| truthy(c)) {
            entry.insert("cwd".into(), cwd.clone());
        }
    }
    Ok(entry)
}

/// `CopilotSerializer`.
pub struct CopilotSerializer {
    pub base: BaseSerializer,
}

impl CopilotSerializer {
    /// `new CopilotSerializer(platformId)` for `github-copilot` or `copilot-cli`.
    pub fn new(platform_id: &'static str) -> JsResult<Self> {
        BaseSerializer::for_platform(platform_id)
            .map(|base| Self { base })
            .ok_or_else(|| format!("Error: {platform_id} platform not found in registry"))
    }

    fn id(&self) -> &'static str {
        self.base.platform_id
    }

    /// `mcpServersForTarget`: servers captured from `.github/mcp.json` or the old
    /// project `.copilot/mcp-config.json` belong in the workspace `.mcp.json`.
    pub fn mcp_servers_for_target<'a>(
        &self,
        resources: &'a [Value],
        target_mcp_path: Option<&str>,
    ) -> JsResult<Vec<&'a Value>> {
        let selected = self
            .base
            .mcp_servers_for_target(resources, target_mcp_path)?;
        if target_mcp_path.is_none() || target_mcp_path != self.base.platform.project_paths.mcp {
            return Ok(selected);
        }
        let mut kept = Vec::new();
        for resource in resources {
            let keep = selected.iter().any(|s| std::ptr::eq(*s, resource))
                || (resource.get("type").and_then(Value::as_str) == Some("mcp_server")
                    && !is_claude_local_mcp_resource(resource)
                    && harness_scope_rs::port::resource_harness_scope(resource.clone())?
                        .get("kind")
                        .and_then(Value::as_str)
                        != Some("subset")
                    && PROJECT_MCP_ALTERNATES.iter().any(|path| {
                        source_matches_managed_path(
                            resource.get("source").and_then(Value::as_str),
                            path,
                            "",
                        )
                    }));
            if keep {
                kept.push(resource);
            }
        }
        Ok(kept)
    }

    fn mcp_from(
        &self,
        content: &str,
        display_path: &str,
        seen: Option<&mut Vec<String>>,
        resources: &mut Vec<Value>,
    ) -> JsResult<()> {
        let Some(document) = parse_user_json(content, display_path)? else {
            return Ok(());
        };
        let mut seen = seen;
        for (name, metadata) in parse_mcp_servers_document(&document) {
            if let Some(seen) = seen.as_deref_mut() {
                if seen.contains(&name) {
                    continue;
                }
                seen.push(name.clone());
            }
            resources.push(self.base.make_resource(
                "mcp_server",
                name.into(),
                "",
                display_path,
                metadata,
                "".into(),
            ));
        }
        Ok(())
    }

    /// `scan`.
    pub fn scan(&self, project_root: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let paths = &b.platform.project_paths;
        let mut resources = Vec::new();
        if let Some(instructions) = paths.instructions.filter(|p| !p.is_empty())
            && let Some(content) = b
                .read_file(&join(&[project_root, instructions]))
                .filter(|c| !c.is_empty())
        {
            resources.push(b.make_resource(
                "instruction",
                format!("{}-instructions", self.id()).into(),
                &content,
                instructions,
                json!({}),
                "".into(),
            ));
        }
        if let Some(skills) = paths.skills.filter(|p| !p.is_empty()) {
            resources.extend(b.scan_skills_dir(project_root, skills)?);
        }
        if let Some(agents) = paths.agents.filter(|p| !p.is_empty()) {
            let display = if agents.ends_with('/') {
                agents.to_owned()
            } else {
                format!("{agents}/")
            };
            resources.extend(b.scan_agent_files_at(
                &join(&[project_root, agents]),
                &display,
                &[".md"],
            )?);
        }
        if let Some(rules) = paths.rules.filter(|p| !p.is_empty()) {
            let prefix = if rules.ends_with('/') {
                rules.to_owned()
            } else {
                format!("{rules}/")
            };
            for f in b.list_dir(&join(&[project_root, rules])) {
                let Some(name) = f.strip_suffix(INSTRUCTIONS_FILE_SUFFIX) else {
                    continue;
                };
                let Some(raw) = b
                    .read_file(&join(&[project_root, rules, &f]))
                    .filter(|r| !r.is_empty())
                else {
                    continue;
                };
                let Some((data, content)) = b.try_parse_frontmatter(&raw)? else {
                    continue;
                };
                let apply_to = parse_apply_to(data.get("applyTo"));
                let every_file = apply_to.is_empty() || apply_to.iter().all(|g| g == "**");
                let description = match data.get("description") {
                    Some(JsValue::String(s)) => s.clone(),
                    _ => String::new(),
                };
                resources.push(b.make_resource(
                    "rule",
                    name.into(),
                    trim(&content),
                    &format!("{prefix}{f}"),
                    json!({ "globs": if every_file { Vec::new() } else { apply_to }, "always_apply": every_file }),
                    description.into(),
                ));
            }
        }
        if let Some(mcp) = paths.mcp.filter(|p| !p.is_empty()) {
            let mut seen = Vec::new();
            for config in std::iter::once(mcp).chain(PROJECT_MCP_ALTERNATES) {
                if let Some(content) = b
                    .read_file(&join(&[project_root, config]))
                    .filter(|c| !c.is_empty())
                {
                    self.mcp_from(&content, config, Some(&mut seen), &mut resources)?;
                }
            }
        }
        Ok(resources)
    }

    /// `scanGlobal`.
    pub fn scan_global(&self, home_root: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let paths = &b.platform.global_paths;
        let mut resources = Vec::new();
        if let Some(skills) = paths.skills.filter(|p| !p.is_empty()) {
            resources
                .extend(b.scan_skills_dir_at(&b.resolve_home_path(home_root, skills), skills)?);
        }
        if let Some(settings) = paths.settings.filter(|p| !p.is_empty())
            && let Some(content) = b
                .read_file(&b.resolve_home_path(home_root, settings))
                .filter(|c| !c.is_empty())
        {
            self.mcp_from(&content, settings, None, &mut resources)?;
        }
        if paths.plugins.is_some_and(|p| !p.is_empty()) {
            resources.extend(
                host_plugins_rs::copilot_installed::list_installed_copilot_plugin_pin_create_inputs(home_root)
                    .map_err(|e| format!("{}: {}", e.name, e.message))?,
            );
        }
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
        let paths = b.get_target_paths(target);
        let rel = |p: Option<&str>| b.to_target_relative_path(p, target);
        let instructions_path = rel(paths.instructions);
        let skills_path = rel(paths.skills);
        let agents_path = rel(paths.agents);
        let rules_path = rel(paths.rules);
        let mcp_path = rel(if project { paths.mcp } else { paths.settings });
        let of_type = |t: &str| -> Vec<&Value> {
            resources
                .iter()
                .filter(|r| r.get("type").and_then(Value::as_str) == Some(t))
                .collect()
        };
        let section =
            |r: &Value| format!("## {}\n\n{}", str_field(r, "name"), str_field(r, "content"));
        let mut files = Vec::new();

        let instructions = of_type("instruction");
        let skills = of_type("skill");
        let instruction_only_skills = b.platform.skill_emission == Some("instruction-only");
        if let (false, Some(path)) = (instructions.is_empty(), &instructions_path) {
            let mut parts: Vec<String> = instructions
                .iter()
                .map(|r| str_field(r, "content").to_owned())
                .collect();
            if instruction_only_skills {
                parts.extend(skills.iter().map(|r| section(r)));
            }
            files.push(file(path, parts.join("\n\n")));
        } else if let (true, false, Some(path)) = (
            instruction_only_skills,
            skills.is_empty(),
            &instructions_path,
        ) {
            let parts: Vec<String> = skills.iter().map(|r| section(r)).collect();
            files.push(file(path, parts.join("\n\n")));
        }

        if let Some(skills_path) = &skills_path
            && (!instruction_only_skills || instructions_path.is_none())
        {
            for r in &skills {
                let skill_md = join(&[skills_path, str_field(r, "name"), "SKILL.md"]);
                files.extend(b.emit_skill_with_auxiliary(r, &skill_md, options)?);
            }
        }

        if let Some(agents_path) = &agents_path {
            let agents_dir = if agents_path.ends_with('/') {
                agents_path.clone()
            } else {
                format!("{agents_path}/")
            };
            for r in of_type("agent") {
                let resource = AgentResource {
                    name: str_field(r, "name"),
                    description: str_field(r, "description"),
                    content: str_field(r, "content"),
                    metadata: r.get("metadata").unwrap_or(&Value::Null),
                };
                files.push(file(
                    &join(&[&agents_dir, &format!("{}.md", str_field(r, "name"))]),
                    serialized_agent_document(&resource, AgentFlavor::Generic)
                        .map_err(|e| format!("{}: {}", e.name, e.message))?,
                ));
            }
        }

        let mcps = self.mcp_servers_for_target(resources, mcp_path.as_deref())?;
        if let (false, Some(mcp_path)) = (mcps.is_empty(), &mcp_path) {
            let mut servers = Map::new();
            for r in mcps {
                let entry = if project {
                    emit_workspace_mcp_entry(r.get("metadata"))?
                } else {
                    home_mcp_entry(r.get("metadata"))?
                };
                let name = str_field(r, "name");
                // Assigning `__proto__` sets the record's prototype in the original.
                if name != "__proto__" {
                    servers.insert(name.to_owned(), Value::Object(entry));
                }
            }
            let servers: Map<String, Value> = ordered_entries(&servers)
                .into_iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let mut overlay = Map::new();
            overlay.insert("mcpServers".into(), Value::Object(servers));
            let live = b.read_file(&join(&[project_root, mcp_path]));
            let (live, recorded) = without_stale_server_fields(
                mcp_path,
                live.as_deref(),
                ConfigFormat::Json,
                "mcpServers",
                overlay["mcpServers"].as_object().unwrap(),
                options,
                COMMAND_AND_ARGS,
            )?;
            let merge_keys = ["mcpServers".to_owned()];
            push_shared_config_file(
                &mut files,
                self.id(),
                mcp_path,
                overlay_json_preserving_format(live.as_deref(), &overlay, &merge_keys),
                options,
                Some(managed_key_shape(&overlay, &merge_keys)),
                Some(recorded),
            )?;
        }

        if let Some(rules_path) = &rules_path {
            let prefix = if rules_path.ends_with('/') {
                rules_path.clone()
            } else {
                format!("{rules_path}/")
            };
            for r in of_type("rule") {
                let meta = r.get("metadata").filter(|m| !m.is_null());
                let globs: Vec<String> = match meta.and_then(|m| m.get("globs")) {
                    Some(Value::Array(items)) => {
                        let mut kept = Vec::new();
                        for glob in items {
                            match glob {
                                Value::Null => {
                                    return Err(type_error(
                                        "Cannot read properties of null (reading 'length')",
                                    ));
                                }
                                Value::String(s) if !s.is_empty() => kept.push(s.clone()),
                                _ => {}
                            }
                        }
                        kept
                    }
                    _ => Vec::new(),
                };
                let mut fm = vec![(
                    "applyTo".to_owned(),
                    JsValue::String(if globs.is_empty() {
                        "**".to_owned()
                    } else {
                        globs.join(",")
                    }),
                )];
                if let Some(description) = r.get("description").filter(|d| truthy(d)) {
                    fm.push(("description".to_owned(), js_from_json(description)));
                }
                files.push(file(
                    &format!("{prefix}{}{INSTRUCTIONS_FILE_SUFFIX}", str_field(r, "name")),
                    b.emit_frontmatter(&fm, str_field(r, "content"))?,
                ));
            }
        }
        Ok(files)
    }
}
