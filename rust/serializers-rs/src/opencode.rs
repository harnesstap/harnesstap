//! `src/platforms/opencode.ts`: OpenCode. Project: `AGENTS.md`, skills (`.opencode/skills/`,
//! `.agents/skills/`, `.claude/skills/`), agents (`.opencode/agents/`, `.opencode/agent/`),
//! commands (`.opencode/commands/`, `.opencode/command/`) and the `mcp` key of
//! `opencode.json`. Home: the same under `~/.config/opencode/`, the related skill folders
//! and `~/.agents/AGENTS.md`.
//!
//! `opencode.json` (project and home) is an overlay of `$schema` and the managed `mcp`
//! servers over the live file, each server merged key by key, so `headers`, `enabled` and
//! keys HarnessTap does not write stay. A live `opencode.json` that does not parse is left
//! alone, with an `unreadable-config` warning.

use crate::base::{BaseSerializer, SerializeOptions, SerializerTarget, same_value_zero};
use crate::js::{JsResult, join};
use crate::support::without_stale_server_fields;
use crate::support::{
    file, key_count, parse_user_json, push_shared_config_file, read, str_field, type_error,
};
use config_edit_rs::managed_entries::ConfigFormat;
use config_edit_rs::{managed_key_shape, overlay_json_preserving_format};
use emit_rs::js::{ordered_entries, truthy};
use serde_json::{Map, Value, json};
use serializer_services_rs::agent_bridge::{AgentFlavor, AgentResource, serialized_agent_document};
use serializer_services_rs::instruction_target::filter_instructions_for_target_path;

/// Claude-compat project tree; kept off `pathAlternates` so Claude Code detection stays unique.
const PROJECT_SKILL_COMPAT: [&str; 1] = [".claude/skills/"];
const OPENCODE_SCHEMA: &str = "https://opencode.ai/config.json";

fn with_slash(dir: &str) -> String {
    if dir.ends_with('/') {
        dir.to_owned()
    } else {
        format!("{dir}/")
    }
}

/// `Object.entries(value)` for a parsed JSON value.
fn entries(value: &Value) -> Vec<(String, &Value)> {
    match value {
        Value::Object(map) => ordered_entries(map)
            .into_iter()
            .map(|(k, v)| (k.clone(), v))
            .collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v))
            .collect(),
        _ => Vec::new(),
    }
}

/// The servers of a parsed `opencode.json` (`config.mcp`), as `scan` reads them. The
/// original's `try` swallows a throw part way and keeps the servers read before it.
fn push_config_servers(
    b: &BaseSerializer,
    content: &str,
    source: &str,
    out: &mut Vec<Value>,
) -> JsResult<()> {
    if let Some(config) = parse_user_json(content, source)? {
        push_parsed_servers(b, &config, source, out);
    }
    Ok(())
}

fn push_parsed_servers(b: &BaseSerializer, config: &Value, source: &str, out: &mut Vec<Value>) {
    let Ok(Some(mcp)) = read(Some(config), "mcp") else {
        return;
    };
    if !truthy(mcp) {
        return;
    }
    // `Object.entries` of a string lists its characters.
    let chars: Vec<Value>;
    let listed = match mcp {
        Value::String(s) => {
            chars = s
                .encode_utf16()
                .map(|u| Value::from(String::from_utf16_lossy(&[u])))
                .collect();
            chars
                .iter()
                .enumerate()
                .map(|(i, v)| (i.to_string(), v))
                .collect()
        }
        other => entries(other),
    };
    for (name, entry) in listed {
        if entry.is_null() {
            return; // `mcp.type` throws on null.
        }
        let get = |key: &str| entry.as_object().and_then(|m| m.get(key));
        let mut metadata = Map::new();
        let remote = get("type").and_then(Value::as_str) == Some("remote");
        metadata.insert(
            "transport".into(),
            (if remote { "http" } else { "stdio" }).into(),
        );
        match get("command") {
            Some(Value::Array(items)) => {
                if let Some(first) = items.first() {
                    metadata.insert("command".into(), first.clone());
                }
                metadata.insert(
                    "args".into(),
                    Value::from(items[items.len().min(1)..].to_vec()),
                );
            }
            Some(command) => {
                metadata.insert("command".into(), command.clone());
            }
            None => {}
        }
        if let Some(url) = get("url") {
            metadata.insert("url".into(), url.clone());
        }
        let env = get("environment")
            .filter(|v| truthy(v))
            .or_else(|| get("env"));
        if let Some(env) = env {
            metadata.insert("env".into(), env.clone());
        }
        if let Some(headers) = get("headers") {
            metadata.insert("headers".into(), headers.clone());
        }
        if let Some(enabled) = get("enabled").filter(|v| v.is_boolean()) {
            metadata.insert("enabled".into(), enabled.clone());
        }
        out.push(b.make_resource(
            "mcp_server",
            name.into(),
            "",
            source,
            Value::Object(metadata),
            "".into(),
        ));
    }
}

/// `projectOpenCodePath(path, target)`: home-relative OpenCode paths stay out of a project.
fn project_opencode_path(path: String, target: SerializerTarget) -> String {
    match path.strip_prefix(".config/opencode/") {
        Some(rest) if target == SerializerTarget::Project => format!(".opencode/{rest}"),
        _ => path,
    }
}

/// `resource.source` for `.includes`: reading it from `undefined` or `null` throws.
fn source_of(resource: &Value) -> JsResult<&str> {
    match resource.get("source") {
        None => Err(type_error(
            "Cannot read properties of undefined (reading 'includes')",
        )),
        Some(Value::Null) => Err(type_error(
            "Cannot read properties of null (reading 'includes')",
        )),
        Some(Value::String(s)) => Ok(s),
        Some(_) => Err(type_error("resource.source.includes is not a function")),
    }
}

/// `commandOutputPath` / `agentOutputPath`: `kind` is `command` or `agent`.
fn output_path(
    resource: &Value,
    kind: &str,
    default_path: &str,
    target: SerializerTarget,
) -> JsResult<String> {
    let source = source_of(resource)?;
    let name = str_field(resource, "name");
    Ok(if source.contains(&format!(".opencode/{kind}/")) {
        format!(".opencode/{kind}/{name}.md")
    } else if source.contains(&format!(".opencode/{kind}s/")) {
        format!(".opencode/{kind}s/{name}.md")
    } else if source.contains(&format!("/opencode/{kind}/")) {
        project_opencode_path(format!(".config/opencode/{kind}/{name}.md"), target)
    } else {
        format!("{default_path}{name}.md")
    })
}

fn agent_error(e: serializer_services_rs::agent_bridge::AgentError) -> String {
    format!("{}: {}", e.name, e.message)
}

/// `OpenCodeSerializer`.
pub struct OpenCodeSerializer {
    pub base: BaseSerializer,
}

impl Default for OpenCodeSerializer {
    fn default() -> Self {
        Self::new()
    }
}

impl OpenCodeSerializer {
    pub fn new() -> Self {
        Self {
            base: BaseSerializer::for_platform("opencode")
                .expect("opencode is a registered platform"),
        }
    }

    /// Agents from each folder in turn, skipping a name seen in an earlier one.
    fn push_agents(&self, dirs: &[(String, String)], out: &mut Vec<Value>) -> JsResult<()> {
        let mut seen: Vec<Value> = Vec::new();
        for (full, prefix) in dirs {
            for resource in self.base.scan_agent_files_at(full, prefix, &[".md"])? {
                let name = resource.get("name").cloned().unwrap_or(Value::Null);
                if seen.iter().any(|s| same_value_zero(s, &name)) {
                    continue;
                }
                seen.push(name);
                out.push(resource);
            }
        }
        Ok(())
    }

    /// `.md` command files of a folder shown as `prefix`; with `seen`, a name seen
    /// before is skipped.
    fn push_commands(
        &self,
        full: &str,
        prefix: &str,
        seen: Option<&mut Vec<String>>,
        out: &mut Vec<Value>,
    ) {
        let b = &self.base;
        let mut seen = seen;
        for file_name in b.list_dir(full) {
            let Some(name) = file_name.strip_suffix(".md") else {
                continue;
            };
            let Some(content) = b
                .read_file(&join(&[full, &file_name]))
                .filter(|c| !c.is_empty())
            else {
                continue;
            };
            if let Some(seen) = seen.as_deref_mut() {
                if seen.iter().any(|s| s == name) {
                    continue;
                }
                seen.push(name.to_owned());
            }
            out.push(b.make_resource(
                "command",
                name.into(),
                &content,
                &format!("{prefix}{file_name}"),
                json!({}),
                "".into(),
            ));
        }
    }

    /// `scan`.
    pub fn scan(&self, project_root: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let paths = &b.platform.project_paths;
        let alternates = paths.path_alternates.unwrap_or_default();
        let mut resources = Vec::new();
        if let Some(content) = b
            .read_file(&join(&[project_root, "AGENTS.md"]))
            .filter(|c| !c.is_empty())
        {
            resources.push(b.make_resource(
                "instruction",
                "opencode-instructions".into(),
                &content,
                "AGENTS.md",
                json!({}),
                "".into(),
            ));
        }
        let mut seen = Vec::new();
        let skill_dirs = std::iter::once(paths.skills.unwrap_or(".opencode/skills/"))
            .chain(alternates.skills.unwrap_or_default().iter().copied())
            .chain(PROJECT_SKILL_COMPAT);
        for dir in skill_dirs {
            let found = b.scan_skills_dir(project_root, dir)?;
            b.append_unique_skills(&mut resources, &mut seen, found);
        }
        let agent_dirs: Vec<(String, String)> =
            std::iter::once(paths.agents.unwrap_or(".opencode/agents/"))
                .chain(alternates.agents.unwrap_or_default().iter().copied())
                .map(|dir| (join(&[project_root, dir]), with_slash(dir)))
                .collect();
        self.push_agents(&agent_dirs, &mut resources)?;
        for dir in [".opencode/commands", ".opencode/command"] {
            self.push_commands(
                &join(&[project_root, dir]),
                &with_slash(dir),
                None,
                &mut resources,
            );
        }
        if let Some(content) = b
            .read_file(&join(&[project_root, "opencode.json"]))
            .filter(|c| !c.is_empty())
        {
            push_config_servers(b, &content, "opencode.json", &mut resources)?;
        }
        Ok(resources)
    }

    /// `scanGlobal`.
    pub fn scan_global(&self, home_root: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let paths = &b.platform.global_paths;
        let alternates = paths.path_alternates.unwrap_or_default();
        let related = b.platform.related_locations.unwrap_or_default();
        let mut resources = Vec::new();
        let mut seen = Vec::new();
        let skill_dirs = std::iter::once(paths.skills.unwrap_or("~/.config/opencode/skills/"))
            .chain(alternates.skills.unwrap_or_default().iter().copied())
            .chain(
                related
                    .iter()
                    .filter(|r| r.surfaces.contains(&"skills"))
                    .map(|r| r.path),
            );
        for dir in skill_dirs {
            let found = b.scan_skills_dir_at(
                &b.resolve_home_path(home_root, dir),
                dir.strip_suffix('/').unwrap_or(dir),
            )?;
            b.append_unique_skills(&mut resources, &mut seen, found);
        }
        let agent_dirs: Vec<(String, String)> =
            std::iter::once(paths.agents.unwrap_or("~/.config/opencode/agents/"))
                .chain(alternates.agents.unwrap_or_default().iter().copied())
                .map(|dir| (b.resolve_home_path(home_root, dir), with_slash(dir)))
                .collect();
        self.push_agents(&agent_dirs, &mut resources)?;
        let mut seen_commands = Vec::new();
        for dir in std::iter::once(paths.commands.unwrap_or("~/.config/opencode/commands/"))
            .chain(alternates.commands.unwrap_or_default().iter().copied())
        {
            self.push_commands(
                &b.resolve_home_path(home_root, dir),
                &with_slash(dir),
                Some(&mut seen_commands),
                &mut resources,
            );
        }
        for location in related
            .iter()
            .filter(|r| r.surfaces.contains(&"instructions"))
        {
            if let Some(content) = b
                .read_file(&b.resolve_home_path(home_root, location.path))
                .filter(|c| !c.is_empty())
            {
                resources.push(b.make_resource(
                    "instruction",
                    "agents-instructions".into(),
                    &content,
                    location.path,
                    json!({}),
                    "".into(),
                ));
            }
        }
        if let Some(content) = b
            .read_file(&join(&[home_root, ".config", "opencode", "opencode.json"]))
            .filter(|c| !c.is_empty())
        {
            push_config_servers(
                b,
                &content,
                "~/.config/opencode/opencode.json",
                &mut resources,
            )?;
        }
        Ok(resources)
    }

    /// The `mcp` entry for one server (`serialize`). `url`, `command` and `environment` are
    /// set only when the resource has them, so the live value of a field the resource does
    /// not set stays.
    fn mcp_entry(meta: Option<&Value>) -> JsResult<Map<String, Value>> {
        // A server the user turned off stays off.
        let enabled = read(meta, "enabled")?
            .filter(|v| v.is_boolean())
            .cloned()
            .unwrap_or(Value::Bool(true));
        let transport = read(meta, "transport")?;
        let get = |key: &str| meta.and_then(Value::as_object).and_then(|m| m.get(key));
        let mut entry = Map::new();
        if transport.and_then(Value::as_str) == Some("http") || get("url").is_some_and(truthy) {
            entry.insert("type".into(), "remote".into());
            if let Some(url) = get("url") {
                entry.insert("url".into(), url.clone());
            }
            if let Some(headers) = get("headers").filter(|h| truthy(h) && key_count(h) > 0) {
                entry.insert("headers".into(), headers.clone());
            }
            entry.insert("enabled".into(), enabled);
            return Ok(entry);
        }
        let mut command: Vec<Value> = get("command")
            .filter(|c| truthy(c))
            .cloned()
            .into_iter()
            .collect();
        if let Some(args) = get("args").filter(|a| truthy(a)) {
            match args {
                Value::Array(items) => command.extend(items.iter().cloned()),
                Value::String(s) => command.extend(
                    s.encode_utf16()
                        .map(|u| Value::from(String::from_utf16_lossy(&[u]))),
                ),
                _ => {
                    return Err(type_error(
                        "Spread syntax requires ...iterable[Symbol.iterator] to be a function",
                    ));
                }
            }
        }
        entry.insert("type".into(), "local".into());
        match command.len() {
            0 => {}
            1 => {
                entry.insert("command".into(), command.remove(0));
            }
            _ => {
                entry.insert("command".into(), Value::from(command));
            }
        }
        if let Some(env) = get("env") {
            entry.insert("environment".into(), env.clone());
        }
        entry.insert("enabled".into(), enabled);
        Ok(entry)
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
        let instructions_path = b
            .to_target_relative_path(paths.instructions, target)
            .or_else(|| project.then(|| "AGENTS.md".to_owned()));
        let skills_path = b.to_target_relative_path(paths.skills, target);
        let mcp_path =
            b.to_target_relative_path(if project { paths.mcp } else { paths.settings }, target);
        let agents_path = b.to_target_relative_path(paths.agents, target);
        let commands_path = b.to_target_relative_path(paths.commands, target);

        let allowed: Vec<&str> = match &instructions_path {
            Some(path) => vec![path, "AGENTS.md"],
            None => vec!["AGENTS.md"],
        };
        let instructions = filter_instructions_for_target_path(resources, &allowed);
        let of_type = |t: &str| -> Vec<&Value> {
            resources
                .iter()
                .filter(|r| r.get("type").and_then(Value::as_str) == Some(t))
                .collect()
        };
        let skills = of_type("skill");
        let mcps = b.mcp_servers_for_target(resources, mcp_path.as_deref())?;
        let agents = of_type("agent");
        let commands = of_type("command");

        let mut files = Vec::new();
        if let (Some(path), false) = (&instructions_path, instructions.is_empty()) {
            let parts: Vec<&str> = instructions
                .iter()
                .map(|r| str_field(r, "content"))
                .collect();
            files.push(file(path, parts.join("\n\n")));
        }
        if let Some(skills_path) = &skills_path {
            for r in &skills {
                let skill_md = format!("{skills_path}{}/SKILL.md", str_field(r, "name"));
                files.extend(b.emit_skill_with_auxiliary(r, &skill_md, options)?);
            }
        }
        if let Some(agents_path) = &agents_path {
            for r in &agents {
                let path = output_path(r, "agent", agents_path, target)?;
                let resource = AgentResource {
                    name: str_field(r, "name"),
                    description: str_field(r, "description"),
                    content: str_field(r, "content"),
                    metadata: r.get("metadata").unwrap_or(&Value::Null),
                };
                files.push(file(
                    &path,
                    serialized_agent_document(&resource, AgentFlavor::Generic)
                        .map_err(agent_error)?,
                ));
            }
        }
        if let Some(commands_path) = &commands_path {
            for r in &commands {
                let path = output_path(r, "command", commands_path, target)?;
                files.push(file(&path, str_field(r, "content").to_owned()));
            }
        }
        if let (Some(mcp_path), false) = (&mcp_path, mcps.is_empty()) {
            let mut servers = Map::new();
            for r in &mcps {
                let entry = Self::mcp_entry(r.get("metadata"))?;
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
            let mcp_key = ["mcp".to_owned()];
            let mut overlay = Map::new();
            overlay.insert("$schema".into(), OPENCODE_SCHEMA.into());
            overlay.insert("mcp".into(), Value::Object(servers));
            let managed_keys = managed_key_shape(&overlay, &mcp_key);
            let existing = b.read_file(&join(&[project_root, mcp_path]));
            let (existing, recorded) = without_stale_server_fields(
                mcp_path,
                existing.as_deref(),
                ConfigFormat::Json,
                "mcp",
                overlay["mcp"].as_object().unwrap(),
                options,
                &["command"],
            )?;
            push_shared_config_file(
                &mut files,
                b.platform_id,
                mcp_path,
                overlay_json_preserving_format(existing.as_deref(), &overlay, &mcp_key),
                options,
                Some(managed_keys),
                Some(recorded),
            )?;
        }
        Ok(files)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn agent_errors_print_as_name_and_message() {
        let error = serializer_services_rs::agent_bridge::AgentError {
            name: "YAMLException".into(),
            message: "bad".into(),
        };
        assert_eq!(super::agent_error(error), "YAMLException: bad");
    }
}
