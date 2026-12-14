//! `src/platforms/generic-agents.ts`: the serializer for every harness without a
//! dedicated one (AGENTS.md, skills, rules, agents, commands, Kiro hooks, MCP).
//!
//! Writing goes through the files it returns. Every MCP file (the shared formats of Zed,
//! Kiro, Droid, Devin and Windsurf, and `mcpServers` for the rest) is an overlay of the
//! managed servers, key by key, over the live file, managed entries merged key by key;
//! a `hooks.json` outside Kiro is merged event by event. A live file that does not parse
//! is left alone, with an `unreadable-config` warning. A harness without MCP support
//! (Aider) gets no MCP file.

use crate::base::{BaseSerializer, SerializeOptions, SerializerTarget};
use crate::js::{JsResult, join, js_from_json, js_string};
use crate::kiro_hooks::{KIRO_HOOKS_PLATFORM_ID, emit_kiro_hook_files, scan_kiro_hooks_dir};
use crate::support::{
    COMMAND_AND_ARGS, parse_user_json, push_hooks_config_file, scan_user_hooks_file,
    without_stale_server_fields,
};
use crate::support::{
    file, hook_entries, key_count, push_shared_config_file, str_field, type_error,
};
use apm_rs::hook_serialization::{BuildHooksJsonOptions, build_hooks_json};
use config_edit_rs::managed_entries::ConfigFormat;
use config_edit_rs::{managed_key_shape, overlay_json_preserving_format, parse_json_object};
use emit_rs::js::{ordered_entries, trim, truthy};
use frontmatter_rs::JsValue;
use serde_json::{Map, Value, json};
use serializer_services_rs::agent_bridge::{AgentFlavor, AgentResource, serialized_agent_document};
use serializer_services_rs::mcp_config_bridge::{
    emit_plain_mcp_server_entry, parse_mcp_servers_document,
};
use serializer_services_rs::mcp_target::{
    is_claude_local_mcp_resource, source_matches_managed_path,
};

/// `SHARED_MCP_FORMATS`: the wrapper key and the entry emitter of each harness whose
/// MCP file is a shared config.
fn shared_mcp_wrapper(platform_id: &str) -> Option<&'static str> {
    match platform_id {
        "zed" => Some("context_servers"),
        "kiro" | "droid" | "devin" | "windsurf" => Some("mcpServers"),
        _ => None,
    }
}

fn shared_mcp_entry(
    platform_id: &str,
    metadata: &Map<String, Value>,
) -> JsResult<Map<String, Value>> {
    match platform_id {
        "zed" => emit_plain_mcp_server_entry(metadata, false, None),
        "kiro" => emit_plain_mcp_server_entry(metadata, false, Some("disabledTools")),
        "droid" => emit_plain_mcp_server_entry(metadata, true, Some("disabledTools")),
        // `devinMcpEntry`: only SSE servers name a `transport`.
        _ => {
            let mut entry = emit_plain_mcp_server_entry(metadata, false, Some("disabledTools"))?;
            let remote = metadata.get("transport").and_then(Value::as_str) == Some("http")
                || metadata.get("url").is_some_and(truthy);
            if remote && metadata.get("http_transport").and_then(Value::as_str) == Some("sse") {
                entry.insert("transport".into(), "sse".into());
            }
            Ok(entry)
        }
    }
}

/// The `mcpServers` entry of a harness without a shared format: only the fields the
/// server has, so a live value HarnessTap does not set stays.
fn plain_mcp_entry(platform_id: &str, metadata: &Map<String, Value>) -> Map<String, Value> {
    let mut entry = Map::new();
    if metadata.get("transport").and_then(Value::as_str) == Some("http") {
        // `remoteTypeField`: Cline names the remote transport.
        if platform_id == "cline" {
            let sse = metadata.get("http_transport").and_then(Value::as_str) == Some("sse")
                || metadata.get("connection_type").and_then(Value::as_str) == Some("sse");
            entry.insert(
                "type".into(),
                if sse { "sse" } else { "streamableHttp" }.into(),
            );
        }
        if let Some(url) = metadata.get("url") {
            entry.insert("url".into(), url.clone());
        }
        if let Some(headers) = metadata
            .get("headers")
            .filter(|h| truthy(h) && key_count(h) > 0)
        {
            entry.insert("headers".into(), headers.clone());
        }
    } else {
        for key in ["command", "args", "env"] {
            if let Some(value) = metadata.get(key) {
                entry.insert(key.into(), value.clone());
            }
        }
    }
    entry
}

/// `PREVIOUS_MCP_PATHS`: (project, global).
fn previous_mcp_paths(
    platform_id: &str,
) -> Option<(&'static [&'static str], &'static [&'static str])> {
    match platform_id {
        "windsurf" => Some((&[], &["~/.codeium/windsurf/mcp_config.json"])),
        "devin" => Some((&[".devin/config.json"], &["~/.config/devin/config.json"])),
        _ => None,
    }
}

/// `COMMANDS_AS_SKILLS`.
fn commands_as_skills(platform_id: &str) -> bool {
    platform_id == "antigravity"
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RuleFileFormat {
    Paths,
    Plain,
    Antigravity,
}

/// `RULE_FILE_FORMATS[platformId] ?? "paths"`.
fn rule_file_format(platform_id: &str) -> RuleFileFormat {
    match platform_id {
        "roo" => RuleFileFormat::Plain,
        "antigravity" | "windsurf" | "devin" => RuleFileFormat::Antigravity,
        _ => RuleFileFormat::Paths,
    }
}

/// `value?.key` on a JSON value (`undefined` for anything but an object's own key).
fn opt_get<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    value.and_then(Value::as_object).and_then(|m| m.get(key))
}

/// An element as `Array.prototype.join` prints it.
fn join_element(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        other => js_string(&js_from_json(other)),
    }
}

/// `globs.join(", ")` where `globs.length > 0`; `None` when the length is not positive.
fn join_globs(globs: &Value) -> JsResult<Option<String>> {
    match globs {
        Value::Array(items) if !items.is_empty() => Ok(Some(
            items
                .iter()
                .map(join_element)
                .collect::<Vec<_>>()
                .join(", "),
        )),
        Value::String(s) if !s.is_empty() => Err(type_error("globs.join is not a function")),
        _ => Ok(None),
    }
}

/// `antigravityRuleFrontmatter(description, metadata)`.
fn antigravity_rule_frontmatter(
    description: &Value,
    metadata: Option<&Value>,
) -> JsResult<Vec<(String, JsValue)>> {
    let globs = opt_get(metadata, "globs").filter(|g| !g.is_null());
    let description = truthy(description).then(|| js_from_json(description));
    let mut fm = Vec::new();
    if let Some(joined) = globs.map(join_globs).transpose()?.flatten() {
        fm.push(("trigger".to_owned(), JsValue::String("glob".into())));
        if let Some(d) = description {
            fm.push(("description".to_owned(), d));
        }
        fm.push(("globs".to_owned(), JsValue::String(joined)));
        return Ok(fm);
    }
    if opt_get(metadata, "always_apply") == Some(&Value::Bool(false)) {
        match description {
            Some(d) => {
                fm.push((
                    "trigger".to_owned(),
                    JsValue::String("model_decision".into()),
                ));
                fm.push(("description".to_owned(), d));
            }
            None => fm.push(("trigger".to_owned(), JsValue::String("manual".into()))),
        }
        return Ok(fm);
    }
    fm.push(("trigger".to_owned(), JsValue::String("always_on".into())));
    if let Some(d) = description {
        fm.push(("description".to_owned(), d));
    }
    Ok(fm)
}

/// `ruleMetadataFromFrontmatter(data)`.
fn rule_metadata_from_frontmatter(data: &JsValue) -> Value {
    if let Some(JsValue::String(trigger)) = data.get("trigger")
        && !trigger.is_empty()
    {
        let raw = match data.get("globs") {
            None | Some(JsValue::Undefined) | Some(JsValue::Null) => data.get("glob"),
            some => some,
        };
        let globs: Vec<Value> = match raw {
            Some(JsValue::Array(items)) => {
                items.iter().map(|v| Value::String(js_string(v))).collect()
            }
            Some(JsValue::String(s)) => s
                .split(',')
                .map(trim)
                .filter(|g| !g.is_empty())
                .map(|g| Value::String(g.to_owned()))
                .collect(),
            _ => Vec::new(),
        };
        return json!({ "globs": globs, "always_apply": trigger == "always_on" });
    }
    let paths = match data.get("paths") {
        Some(paths @ JsValue::Array(items)) => (paths.to_json(), items.is_empty()),
        _ => (json!([]), true),
    };
    json!({ "globs": paths.0, "always_apply": paths.1 })
}

/// `resolveGlobalPath`: only a `~/` path is joined under the home root.
fn resolve_global_path(home_root: &str, configured: &str) -> String {
    match configured.strip_prefix("~/") {
        Some(rest) => join(&[home_root, rest]),
        None => configured.to_owned(),
    }
}

fn with_slash(path: &str) -> String {
    if path.ends_with('/') {
        path.to_owned()
    } else {
        format!("{path}/")
    }
}

/// `r.description || fallback`.
fn description_or(resource: &Value, fallback: String) -> Value {
    resource
        .get("description")
        .filter(|d| truthy(d))
        .cloned()
        .unwrap_or(Value::String(fallback))
}

fn agent_error(e: serializer_services_rs::agent_bridge::AgentError) -> String {
    format!("{}: {}", e.name, e.message)
}

/// `GenericAgentsSerializer`.
pub struct GenericAgentsSerializer {
    pub base: BaseSerializer,
}

impl GenericAgentsSerializer {
    /// `new GenericAgentsSerializer(platformId)`.
    pub fn new(platform_id: &str) -> JsResult<Self> {
        platforms_rs::get_platform(platform_id)
            .and_then(|p| BaseSerializer::for_platform(p.id))
            .map(|base| Self { base })
            .ok_or_else(|| format!("Error: {platform_id} platform not found in registry"))
    }

    fn id(&self) -> &'static str {
        self.base.platform_id
    }

    /// `mcpServersForTarget`: servers captured from a previous MCP file of this
    /// harness move to its current one.
    pub fn mcp_servers_for_target<'a>(
        &self,
        resources: &'a [Value],
        target_mcp_path: Option<&str>,
    ) -> JsResult<Vec<&'a Value>> {
        let selected = self
            .base
            .mcp_servers_for_target(resources, target_mcp_path)?;
        let (Some(_), Some((project, global))) = (target_mcp_path, previous_mcp_paths(self.id()))
        else {
            return Ok(selected);
        };
        let mut kept = Vec::new();
        for resource in resources {
            let keep = selected.iter().any(|s| std::ptr::eq(*s, resource))
                || (resource.get("type").and_then(Value::as_str) == Some("mcp_server")
                    && !is_claude_local_mcp_resource(resource)
                    && harness_scope_rs::port::resource_harness_scope(resource.clone())?
                        .get("kind")
                        .and_then(Value::as_str)
                        != Some("subset")
                    && project.iter().chain(global.iter()).any(|path| {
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

    fn scan_rules_at(&self, full_path: &str, display_path: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let mut resources = Vec::new();
        if display_path.ends_with('/') {
            for f in b.list_dir(full_path) {
                let Some(name) = f.strip_suffix(".mdc").or_else(|| f.strip_suffix(".md")) else {
                    continue;
                };
                let Some(raw) = b
                    .read_file(&join(&[full_path, &f]))
                    .filter(|r| !r.is_empty())
                else {
                    continue;
                };
                let Some((data, content)) = b.try_parse_frontmatter(&raw)? else {
                    continue;
                };
                resources.push(b.make_resource(
                    "rule",
                    name.into(),
                    trim(&content),
                    &format!("{display_path}{f}"),
                    rule_metadata_from_frontmatter(&data),
                    "".into(),
                ));
            }
        } else if let Some(content) = b.read_file(full_path).filter(|c| !c.is_empty()) {
            resources.push(b.make_resource(
                "rule",
                "rule".into(),
                trim(&content),
                display_path,
                json!({ "globs": [], "always_apply": true }),
                "".into(),
            ));
        }
        Ok(resources)
    }

    /// `scanHooksAt` (`scanHooksFile`). No harness without a dedicated serializer has
    /// a hooks path other than Kiro's today, so the registry never reaches it.
    fn scan_hooks_at(&self, full_path: &str, display_path: &str) -> JsResult<Vec<Value>> {
        scan_user_hooks_file(full_path, display_path)
    }

    fn scan_mcp_at(&self, full_path: &str, display_path: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let Some(content) = b.read_file(full_path).filter(|c| !c.is_empty()) else {
            return Ok(Vec::new());
        };
        // Plain JSON first, so a file only `JSON.parse` reads holds: the JSONC parser
        // would read it with `\ud800` as U+FFFD and `1e400` as null. Valid JSON reads
        // the same through either parser, so the original's JSONC-first order is kept.
        let document = match parse_user_json(&content, full_path)? {
            Some(v) => v,
            None => match parse_json_object(&content)? {
                Some(map) => Value::Object(map),
                None => return Ok(Vec::new()),
            },
        };
        Ok(parse_mcp_servers_document(&document)
            .into_iter()
            .map(|(name, metadata)| {
                b.make_resource(
                    "mcp_server",
                    name.into(),
                    "",
                    display_path,
                    metadata,
                    "".into(),
                )
            })
            .collect())
    }

    fn scan_command_files(&self, dir: &str, display_prefix: &str) -> Vec<Value> {
        let b = &self.base;
        let mut resources = Vec::new();
        for f in b.list_dir(dir) {
            let Some(name) = f.strip_suffix(".md") else {
                continue;
            };
            let Some(content) = b.read_file(&join(&[dir, &f])).filter(|c| !c.is_empty()) else {
                continue;
            };
            resources.push(b.make_resource(
                "command",
                name.into(),
                &content,
                &format!("{display_prefix}{f}"),
                json!({}),
                "".into(),
            ));
        }
        resources
    }

    fn scan_hooks(&self, full_path: &str, display_path: &str) -> JsResult<Vec<Value>> {
        if self.id() == KIRO_HOOKS_PLATFORM_ID {
            scan_kiro_hooks_dir(full_path, display_path)
        } else {
            self.scan_hooks_at(full_path, display_path)
        }
    }

    fn push_unknown_names(resources: &mut Vec<Value>, kind: &str, more: Vec<Value>) {
        let known: Vec<Value> = resources
            .iter()
            .filter(|r| r.get("type").and_then(Value::as_str) == Some(kind))
            .map(|r| r.get("name").cloned().unwrap_or(Value::Null))
            .collect();
        resources.extend(
            more.into_iter()
                .filter(|r| !known.contains(&r.get("name").cloned().unwrap_or(Value::Null))),
        );
    }

    /// `scan`.
    pub fn scan(&self, project_root: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let paths = &b.platform.project_paths;
        let alternates = paths.path_alternates.as_ref();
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
        for alternate in alternates.and_then(|a| a.skills).unwrap_or_default() {
            let more = b.scan_skills_dir(project_root, alternate)?;
            Self::push_unknown_names(&mut resources, "skill", more);
        }
        for rules in [paths.rules, paths.legacy_rules]
            .into_iter()
            .flatten()
            .filter(|p| !p.is_empty())
        {
            resources.extend(self.scan_rules_at(&join(&[project_root, rules]), rules)?);
        }
        if let Some(agents) = paths.agents.filter(|p| !p.is_empty()) {
            resources.extend(b.scan_agent_files_at(
                &join(&[project_root, agents]),
                agents,
                &[".md"],
            )?);
        }
        if let Some(commands) = paths.commands.filter(|p| !p.is_empty())
            && !commands_as_skills(self.id())
        {
            resources.extend(
                self.scan_command_files(&join(&[project_root, commands]), &with_slash(commands)),
            );
        }
        for alternate in alternates.and_then(|a| a.commands).unwrap_or_default() {
            resources.extend(
                self.scan_command_files(&join(&[project_root, alternate]), &with_slash(alternate)),
            );
        }
        if let Some(hooks) = paths.hooks.filter(|p| !p.is_empty()) {
            resources.extend(self.scan_hooks(&join(&[project_root, hooks]), hooks)?);
        }
        if let Some(mcp) = paths.mcp.filter(|p| !p.is_empty()) {
            resources.extend(self.scan_mcp_at(&join(&[project_root, mcp]), mcp)?);
        }
        for previous in previous_mcp_paths(self.id())
            .map(|p| p.0)
            .unwrap_or_default()
        {
            let more = self.scan_mcp_at(&join(&[project_root, previous]), previous)?;
            Self::push_unknown_names(&mut resources, "mcp_server", more);
        }
        Ok(resources)
    }

    /// `scanGlobal`.
    pub fn scan_global(&self, home_root: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let paths = &b.platform.global_paths;
        let alternates = paths.path_alternates.as_ref();
        let mut resources = Vec::new();

        if let Some(instructions) = paths.instructions.filter(|p| !p.is_empty())
            && let Some(content) = b
                .read_file(&resolve_global_path(home_root, instructions))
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
        let skill_dir = |path: &str| -> JsResult<Vec<Value>> {
            b.scan_skills_dir_at(
                &resolve_global_path(home_root, path),
                path.strip_suffix('/').unwrap_or(path),
            )
        };
        if let Some(skills) = paths.skills.filter(|p| !p.is_empty()) {
            resources.extend(skill_dir(skills)?);
        }
        for alternate in alternates.and_then(|a| a.skills).unwrap_or_default() {
            let more = skill_dir(alternate)?;
            Self::push_unknown_names(&mut resources, "skill", more);
        }
        if let Some(rules) = paths.rules.filter(|p| !p.is_empty()) {
            resources.extend(self.scan_rules_at(&resolve_global_path(home_root, rules), rules)?);
        }
        if let Some(agents) = paths.agents.filter(|p| !p.is_empty()) {
            resources.extend(b.scan_agent_files_at(
                &resolve_global_path(home_root, agents),
                agents,
                &[".md"],
            )?);
        }
        let own_commands = if commands_as_skills(self.id()) {
            None
        } else {
            paths.commands
        };
        let alternate_commands = alternates.and_then(|a| a.commands).unwrap_or_default();
        for commands in own_commands
            .into_iter()
            .chain(alternate_commands.iter().copied())
        {
            if commands.is_empty() {
                continue;
            }
            resources.extend(self.scan_command_files(
                &resolve_global_path(home_root, commands),
                &with_slash(commands),
            ));
        }
        if let Some(hooks) = paths.hooks.filter(|p| !p.is_empty()) {
            resources.extend(self.scan_hooks(&resolve_global_path(home_root, hooks), hooks)?);
        }
        if let Some(mcp) = paths.mcp.or(paths.settings).filter(|p| !p.is_empty()) {
            resources.extend(self.scan_mcp_at(&resolve_global_path(home_root, mcp), mcp)?);
        }
        for previous in previous_mcp_paths(self.id())
            .map(|p| p.1)
            .unwrap_or_default()
        {
            let more = self.scan_mcp_at(&resolve_global_path(home_root, previous), previous)?;
            Self::push_unknown_names(&mut resources, "mcp_server", more);
        }
        Ok(resources)
    }

    /// `ruleFileContent(format, r, md)`.
    fn rule_file_content(&self, format: RuleFileFormat, r: &Value) -> JsResult<String> {
        let b = &self.base;
        let md = r.get("metadata");
        let content = str_field(r, "content");
        let name = str_field(r, "name");
        match format {
            RuleFileFormat::Plain => {
                let globs = opt_get(md, "globs").filter(|g| !g.is_null());
                let scope = match globs.map(join_globs).transpose()?.flatten() {
                    Some(joined) => format!("Applies to files matching: {joined}\n\n"),
                    None => String::new(),
                };
                Ok(format!("{scope}{content}"))
            }
            RuleFileFormat::Antigravity => {
                let fm =
                    antigravity_rule_frontmatter(&description_or(r, format!("Rule {name}")), md)?;
                b.emit_frontmatter(&fm, content)
            }
            RuleFileFormat::Paths => {
                let mut fm = vec![(
                    "description".to_owned(),
                    js_from_json(&description_or(r, format!("Rule {name}"))),
                )];
                if let Some(globs) = opt_get(md, "globs").filter(|g| truthy(g))
                    && match globs {
                        Value::Array(items) => !items.is_empty(),
                        Value::String(s) => !s.is_empty(),
                        _ => false,
                    }
                {
                    fm.push(("paths".to_owned(), js_from_json(globs)));
                }
                b.emit_frontmatter(&fm, content)
            }
        }
    }

    /// `commandSkillContent(r)`.
    fn command_skill_content(&self, r: &Value) -> JsResult<String> {
        let b = &self.base;
        let content = str_field(r, "content");
        let parsed = b.try_parse_frontmatter(content)?;
        let body = parsed.as_ref().map_or(content, |(_, c)| c.as_str());
        let from_frontmatter = match parsed.as_ref().and_then(|(d, _)| d.get("description")) {
            Some(JsValue::String(s)) if !s.is_empty() => Some(Value::String(s.clone())),
            _ => None,
        };
        let description = r
            .get("description")
            .filter(|d| truthy(d))
            .cloned()
            .or(from_frontmatter)
            .unwrap_or_else(|| Value::String(format!("Command {}", str_field(r, "name"))));
        let fm = vec![
            (
                "name".to_owned(),
                r.get("name").map_or(JsValue::Undefined, js_from_json),
            ),
            ("description".to_owned(), js_from_json(&description)),
        ];
        b.emit_frontmatter(&fm, body.trim_start_matches('\n'))
    }

    /// `serialize`: the files for `resources`, as `SerializedFile` JSON objects.
    pub fn serialize(
        &self,
        resources: &[Value],
        project_root: &str,
        options: &SerializeOptions,
    ) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let id = self.id();
        let mut files = Vec::new();
        let target = options.target.unwrap_or_default();
        let project = target == SerializerTarget::Project;
        let paths = b.get_target_paths(target);
        let rel = |p: Option<&str>| b.to_target_relative_path(p, target);
        let skills_path =
            rel(paths.skills).or_else(|| project.then(|| ".agents/skills/".to_owned()));
        let rules_path = rel(paths.rules);
        let mcp_path = rel(if project {
            paths.mcp
        } else {
            paths.mcp.or(paths.settings)
        });
        let agents_path = rel(paths.agents);
        let hooks_path = rel(paths.hooks);
        let commands_path = rel(paths.commands);
        let instruction_path =
            rel(paths.instructions).or_else(|| project.then(|| "AGENTS.md".to_owned()));
        let of_type = |t: &str| -> Vec<&Value> {
            resources
                .iter()
                .filter(|r| r.get("type").and_then(Value::as_str) == Some(t))
                .collect()
        };
        let section =
            |r: &Value| format!("## {}\n\n{}", str_field(r, "name"), str_field(r, "content"));

        let instructions = of_type("instruction");
        let rules = of_type("rule");
        if let Some(path) = &instruction_path
            && (!instructions.is_empty() || (rules_path.is_none() && !rules.is_empty()))
        {
            let mut parts: Vec<String> = instructions
                .iter()
                .map(|r| str_field(r, "content").to_owned())
                .collect();
            if rules_path.is_none() {
                parts.extend(rules.iter().map(|r| section(r)));
            }
            files.push(file(path, parts.join("\n\n")));
        }

        if let (Some(rules_path), false) = (&rules_path, rules.is_empty()) {
            if rules_path.ends_with('/') {
                let format = rule_file_format(id);
                for r in &rules {
                    files.push(file(
                        &format!("{rules_path}{}.md", str_field(r, "name")),
                        self.rule_file_content(format, r)?,
                    ));
                }
            } else {
                let parts: Vec<String> = rules.iter().map(|r| section(r)).collect();
                files.push(file(rules_path, parts.join("\n\n")));
            }
        }

        let agents = of_type("agent");
        if let Some(agents_path) = agents_path.as_ref().filter(|p| p.ends_with('/')) {
            for r in &agents {
                let resource = AgentResource {
                    name: str_field(r, "name"),
                    description: str_field(r, "description"),
                    content: str_field(r, "content"),
                    metadata: r.get("metadata").unwrap_or(&Value::Null),
                };
                files.push(file(
                    &format!("{agents_path}{}.md", str_field(r, "name")),
                    serialized_agent_document(&resource, AgentFlavor::Generic)
                        .map_err(agent_error)?,
                ));
            }
        }

        let commands = of_type("command");
        let skills = of_type("skill");
        if let (Some(commands_path), false) = (&commands_path, commands.is_empty()) {
            let prefix = with_slash(commands_path);
            for r in &commands {
                let name = str_field(r, "name");
                if commands_as_skills(id) {
                    // A real skill of the same name owns the folder.
                    if skills.iter().any(|s| s.get("name") == r.get("name")) {
                        continue;
                    }
                    files.push(file(
                        &format!("{prefix}{name}/SKILL.md"),
                        self.command_skill_content(r)?,
                    ));
                    continue;
                }
                files.push(file(
                    &format!("{prefix}{name}.md"),
                    str_field(r, "content").to_owned(),
                ));
            }
        }

        let hooks = of_type("hook");
        if let (Some(hooks_path), false) = (&hooks_path, hooks.is_empty()) {
            if id == KIRO_HOOKS_PLATFORM_ID {
                let entries = hook_entries(&hooks);
                files.extend(emit_kiro_hook_files(&entries, hooks_path)?);
            } else {
                // `hooks.json` may hold the user's own hooks: merge event by event.
                let entries: Vec<Value> = hook_entries(&hooks)
                    .into_iter()
                    .map(Value::Object)
                    .collect();
                let options_v1 = BuildHooksJsonOptions {
                    version: Some(json!(1)),
                    ..Default::default()
                };
                let built = build_hooks_json(&entries, &options_v1)
                    .as_object()
                    .cloned()
                    .unwrap_or_default();
                let live = b.read_file(&join(&[project_root, hooks_path]));
                push_hooks_config_file(
                    &mut files,
                    id,
                    hooks_path,
                    live.as_deref(),
                    &built,
                    options,
                )?;
            }
        }

        let instruction_only_skills = b.platform.skill_emission == Some("instruction-only");
        let instruction_only_sink = rules_path.is_some() || instruction_path.is_some();
        if let (true, true, Some(rules_path), false) = (
            instruction_only_skills,
            instruction_only_sink,
            &rules_path,
            skills.is_empty(),
        ) {
            if rules_path.ends_with('/') {
                for r in &skills {
                    let name = str_field(r, "name");
                    let fm = vec![(
                        "description".to_owned(),
                        js_from_json(&description_or(r, format!("Skill {name}"))),
                    )];
                    files.push(file(
                        &format!("{rules_path}{name}.md"),
                        b.emit_frontmatter(&fm, str_field(r, "content"))?,
                    ));
                }
            } else {
                let parts: Vec<String> = skills.iter().map(|r| section(r)).collect();
                files.push(file(rules_path, parts.join("\n\n")));
            }
        } else if let Some(skills_path) = &skills_path
            && (!instruction_only_skills || !instruction_only_sink)
        {
            for r in &skills {
                let skill_md = format!("{skills_path}{}/SKILL.md", str_field(r, "name"));
                files.extend(b.emit_skill_with_auxiliary(r, &skill_md, options)?);
            }
        }

        // A harness without MCP support (Aider) has no MCP file: its settings path is
        // its own config.
        let mcps = if b.platform.supports.contains(&"mcp") {
            self.mcp_servers_for_target(resources, mcp_path.as_deref())?
        } else {
            Vec::new()
        };
        if let (Some(mcp_path), false) = (&mcp_path, mcps.is_empty()) {
            let shared = shared_mcp_wrapper(id);
            let wrapper = shared.unwrap_or("mcpServers");
            let mut servers = Map::new();
            for r in mcps {
                let Some(metadata) = r.get("metadata").filter(|m| truthy(m)) else {
                    continue;
                };
                let metadata = metadata.as_object().cloned().unwrap_or_default();
                let name = str_field(r, "name");
                // The entry is built first (it can throw); assigning `__proto__` then sets
                // the record's prototype in the original.
                let entry = if shared.is_some() {
                    shared_mcp_entry(id, &metadata)?
                } else {
                    plain_mcp_entry(id, &metadata)
                };
                if name != "__proto__" {
                    servers.insert(name.to_owned(), Value::Object(entry));
                }
            }
            let servers: Map<String, Value> = ordered_entries(&servers)
                .into_iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let mut overlay = Map::new();
            overlay.insert(wrapper.into(), Value::Object(servers));
            let live = b.read_file(&join(&[project_root, mcp_path]));
            let (live, recorded) = without_stale_server_fields(
                mcp_path,
                live.as_deref(),
                ConfigFormat::Json,
                wrapper,
                overlay[wrapper].as_object().unwrap(),
                options,
                COMMAND_AND_ARGS,
            )?;
            let merge_keys = [wrapper.to_owned()];
            push_shared_config_file(
                &mut files,
                id,
                mcp_path,
                overlay_json_preserving_format(live.as_deref(), &overlay, &merge_keys),
                options,
                Some(managed_key_shape(&overlay, &merge_keys)),
                Some(recorded),
            )?;
        }
        Ok(files)
    }
}
