//! `src/platforms/codex.ts`: Codex. Project: `AGENTS.md` (rules appended), skills in
//! `.agents/skills/`, agents as `.codex/agents/*.toml`, prompts, `.codex/config.toml` (MCP
//! servers, permission profiles, `shell_environment_policy.set`, the model) and
//! `.codex/hooks.json`. Home: the same under `~/.codex/` and `~/.agents/skills/`.
//!
//! `config.toml` is an overlay of what HarnessTap manages over the live file: the edit never
//! removes a live key (`overlayTomlPreservingFormat`), so the user's own servers, profiles
//! and rules stay. A server's old `command` and `args` go only when they are still what
//! HarnessTap last wrote (question 2). `hooks.json` merges each event entry by entry.

use crate::base::{BaseSerializer, SerializeOptions, SerializerTarget};
use crate::js::{JsResult, join, js_from_json, js_string};
use crate::support::{
    COMMAND_AND_ARGS, file, hook_entries, hook_resource_json, key_count, push_hooks_config_file,
    push_shared_config_file, read, spread, str_field, type_error, without_stale_server_fields,
};
use apm_rs::hook_serialization::{BuildHooksJsonOptions, build_hooks_json, scan_hooks_file};
use config_edit_rs::managed_entries::ConfigFormat;
use config_edit_rs::{managed_key_shape, overlay_toml_preserving_format, parse_toml, toml_date};
use emit_rs::js::{ordered_entries, to_number, truthy};
use serde_json::{Map, Value, json};
use serializer_services_rs::agent_bridge::{AgentFlavor, AgentResource, serialized_agent_document};
use serializer_services_rs::instruction_target::filter_instructions_for_target_path;
use serializer_services_rs::mcp_config_bridge::parse_mcp_tool_filters;

const FILESYSTEM_PERMISSION_PREFIX: &str = "filesystem:";
const NETWORK_PERMISSION_PREFIX: &str = "network:";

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

/// A record in `Object.entries` order at every level, as the original's objects are.
fn js_ordered(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            ordered_entries(&map)
                .into_iter()
                .map(|(k, v)| (k.clone(), js_ordered(v.clone())))
                .collect(),
        ),
        other => other,
    }
}

/// `isRecord(value)`: an object that is not an array (a TOML date is one).
fn as_record(value: Option<&Value>) -> Option<&Map<String, Value>> {
    match value {
        Some(Value::Object(map)) => Some(map),
        _ => None,
    }
}

/// `stringRecord(value)`: the string values of a record, or `undefined` when there are none.
fn string_record(value: Option<&Value>) -> Option<Map<String, Value>> {
    // A TOML date is an object with no own entries in the original.
    if value.and_then(toml_date).is_some() {
        return None;
    }
    let map = as_record(value)?;
    let kept: Map<String, Value> = ordered_entries(map)
        .into_iter()
        .filter(|(_, v)| v.is_string())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    (!kept.is_empty()).then_some(kept)
}

/// `collectFilesystemRules(filesystem, profile, scopePrefix)`: `(path, mode)` pairs. A nested
/// table is scoped by its own key only, as in the original.
fn collect_filesystem_rules(
    filesystem: &Map<String, Value>,
    scope_prefix: &str,
) -> Vec<(String, String)> {
    let mut rules = Vec::new();
    for (key, value) in ordered_entries(filesystem) {
        if key == "glob_scan_max_depth" {
            continue;
        }
        if let Value::String(mode) = value {
            let path = if scope_prefix.is_empty() {
                key.clone()
            } else {
                format!("{scope_prefix}:{key}")
            };
            rules.push((path, mode.clone()));
            continue;
        }
        if let Some(nested) = as_record(Some(value)) {
            rules.extend(collect_filesystem_rules(nested, key));
        }
    }
    rules
}

/// `permissionActionFromMode(mode)`.
fn permission_action_from_mode(mode: &str) -> &'static str {
    if mode == "deny" { "deny" } else { "allow" }
}

/// `permissionName(action, profile, target)`.
fn permission_name(action: &str, profile: &str, target: &str) -> String {
    let mut slug = String::new();
    let mut in_run = false;
    for c in target.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
            in_run = false;
        } else if !in_run {
            slug.push('-');
            in_run = true;
        }
    }
    // `.replace(/^-|-$/g, "")`: one dash at each end.
    let slug = slug.strip_prefix('-').unwrap_or(&slug);
    let slug = slug.strip_suffix('-').unwrap_or(slug);
    format!("{action}-{profile}-{slug}")
}

/// `decodePermissionPattern(pattern, prefix)`: `(profile, mode, target)`.
fn decode_permission_pattern<'a>(
    pattern: &'a str,
    prefix: &str,
) -> Option<(&'a str, &'a str, &'a str)> {
    let body = pattern.strip_prefix(prefix)?;
    let first = body.find(':')?;
    let second = first + 1 + body[first + 1..].find(':')?;
    Some((
        &body[..first],
        &body[first + 1..second],
        &body[second + 1..],
    ))
}

/// `metadata.pattern` as `decodePermissionPattern` reads it (`pattern.startsWith`).
fn pattern_of(resource: &Value) -> JsResult<&str> {
    match read(resource.get("metadata"), "pattern")? {
        Some(Value::String(s)) => Ok(s),
        None => Err(type_error(
            "Cannot read properties of undefined (reading 'startsWith')",
        )),
        Some(Value::Null) => Err(type_error(
            "Cannot read properties of null (reading 'startsWith')",
        )),
        Some(_) => Err(type_error("pattern.startsWith is not a function")),
    }
}

/// `profiles[profile] ?? {}`, then `profileConfig[key] ??= {}`.
fn profile_section<'a>(
    profiles: &'a mut Map<String, Value>,
    profile: &str,
    key: &str,
) -> &'a mut Map<String, Value> {
    let config = profiles
        .entry(profile.to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let config = config.as_object_mut().expect("a profile is an object");
    let section = config
        .entry(key.to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    section
        .as_object_mut()
        .expect("a profile section is an object")
}

/// `setNestedFilesystemRule(target, path, mode)`.
fn set_nested_filesystem_rule(target: &mut Map<String, Value>, path: &str, mode: &str) {
    let segments: Vec<&str> = path.split(':').collect();
    let mut current = target;
    for segment in &segments[..segments.len() - 1] {
        if !matches!(current.get(*segment), Some(Value::Object(_))) {
            current.insert((*segment).to_owned(), Value::Object(Map::new()));
        }
        current = current
            .get_mut(*segment)
            .and_then(Value::as_object_mut)
            .expect("just set to an object");
    }
    current.insert(
        segments[segments.len() - 1].to_owned(),
        Value::String(mode.to_owned()),
    );
}

/// `buildPermissionProfiles(permissions)`.
fn build_permission_profiles(permissions: &[&Value]) -> JsResult<Map<String, Value>> {
    let mut profiles = Map::new();
    for resource in permissions {
        let pattern = pattern_of(resource)?;
        if let Some((profile, mode, target)) =
            decode_permission_pattern(pattern, FILESYSTEM_PERMISSION_PREFIX)
        {
            let filesystem = profile_section(&mut profiles, profile, "filesystem");
            set_nested_filesystem_rule(filesystem, target, mode);
            continue;
        }
        if let Some((profile, mode, target)) =
            decode_permission_pattern(pattern, NETWORK_PERMISSION_PREFIX)
        {
            let network = profile_section(&mut profiles, profile, "network");
            let domains = network
                .entry("domains".to_owned())
                .or_insert_with(|| Value::Object(Map::new()))
                .as_object_mut()
                .expect("domains is an object");
            domains.insert(target.to_owned(), Value::String(mode.to_owned()));
        }
    }
    match js_ordered(Value::Object(profiles)) {
        Value::Object(map) => Ok(map),
        _ => unreachable!(),
    }
}

/// `metadata.args.length > 0` for any value.
fn length_positive(value: &Value) -> bool {
    match value {
        Value::Array(items) => !items.is_empty(),
        Value::String(s) => !s.is_empty(),
        Value::Object(map) => map.get("length").is_some_and(|l| to_number(l) > 0.0),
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
            // Codex names static request headers `http_headers`.
            if let Some(headers) = field("headers").filter(|h| key_count(h) > 0) {
                entry.insert("http_headers".into(), headers.clone());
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
        if let Some(tools) = field("enabled_tools") {
            entry.insert("enabled_tools".into(), tools.clone());
        }
        if let Some(tools) = field("disabled_tools") {
            entry.insert("disabled_tools".into(), tools.clone());
        }
        let name = str_field(resource, "name");
        // Assigning `__proto__` sets the record's prototype in the original.
        if name != "__proto__" {
            servers.insert(name.to_owned(), Value::Object(entry));
        }
    }
    Ok(spread(&Value::Object(servers)))
}

/// `mergeConfigDocuments(existing, overlay)`.
fn merge_config_documents(
    existing: &Map<String, Value>,
    overlay: &Map<String, Value>,
) -> Map<String, Value> {
    let mut merged = spread(&Value::Object(existing.clone()));
    for (key, value) in ordered_entries(overlay) {
        let current = as_record(merged.get(key.as_str())).cloned();
        let next = as_record(Some(value));
        match (key.as_str(), current, next) {
            ("permissions", Some(live), Some(next)) => {
                let mut section = spread(&Value::Object(live));
                section.extend(spread(&Value::Object(next.clone())));
                merged.insert(key.clone(), Value::Object(spread(&Value::Object(section))));
            }
            ("shell_environment_policy", Some(live), Some(next)) => {
                let empty = Map::new();
                let live_set = as_record(live.get("set")).unwrap_or(&empty).clone();
                let next_set = as_record(next.get("set")).unwrap_or(&empty).clone();
                let mut set = spread(&Value::Object(live_set));
                set.extend(spread(&Value::Object(next_set)));
                let mut policy = spread(&Value::Object(live));
                policy.extend(spread(&Value::Object(next.clone())));
                policy.insert("set".into(), Value::Object(spread(&Value::Object(set))));
                merged.insert(key.clone(), Value::Object(spread(&Value::Object(policy))));
            }
            _ => {
                merged.insert(key.clone(), value.clone());
            }
        }
    }
    spread(&Value::Object(merged))
}

/// The property key JavaScript makes of `metadata.key`.
fn property_key(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(v) => js_string(&js_from_json(v)),
    }
}

pub struct CodexSerializer {
    pub base: BaseSerializer,
}

impl Default for CodexSerializer {
    fn default() -> Self {
        Self::new()
    }
}

impl CodexSerializer {
    pub fn new() -> Self {
        Self {
            base: BaseSerializer::for_platform("codex").expect("codex is a registered platform"),
        }
    }

    /// `scanConfigResources(config, source)`.
    fn scan_config_resources(&self, config: &Map<String, Value>, source: &str) -> Vec<Value> {
        let b = &self.base;
        let mut resources = Vec::new();
        if let Some(servers) = as_record(config.get("mcp_servers")) {
            for (name, entry_value) in ordered_entries(servers) {
                let Some(entry) = as_record(Some(entry_value)) else {
                    continue;
                };
                let mut metadata = Map::new();
                let transport = if entry.get("url").is_some_and(truthy) {
                    "http"
                } else {
                    "stdio"
                };
                metadata.insert("transport".into(), transport.into());
                for key in ["command", "args", "url", "env"] {
                    if let Some(value) = entry.get(key) {
                        metadata.insert(key.into(), value.clone());
                    }
                }
                if let Some(headers) = string_record(entry.get("http_headers")) {
                    metadata.insert("headers".into(), Value::Object(headers));
                }
                if let Some(cwd @ Value::String(_)) = entry.get("cwd") {
                    metadata.insert("cwd".into(), cwd.clone());
                }
                for (k, v) in parse_mcp_tool_filters(entry) {
                    metadata.insert(k, v);
                }
                resources.push(b.make_resource(
                    "mcp_server",
                    name.as_str().into(),
                    "",
                    source,
                    as_json(&Value::Object(metadata)),
                    "".into(),
                ));
            }
        }
        if let Some(permissions) = as_record(config.get("permissions")) {
            for (profile, profile_value) in ordered_entries(permissions) {
                let Some(profile_config) = as_record(Some(profile_value)) else {
                    continue;
                };
                if let Some(filesystem) = as_record(profile_config.get("filesystem")) {
                    for (path, mode) in collect_filesystem_rules(filesystem, "") {
                        let action = permission_action_from_mode(&mode);
                        let pattern =
                            format!("{FILESYSTEM_PERMISSION_PREFIX}{profile}:{mode}:{path}");
                        resources.push(
                            self.permission_resource(action, profile, &path, &pattern, source),
                        );
                    }
                }
                let domains = as_record(profile_config.get("network"))
                    .and_then(|network| as_record(network.get("domains")));
                if let Some(domains) = domains {
                    for (domain, mode) in ordered_entries(domains) {
                        let Value::String(mode) = mode else {
                            continue;
                        };
                        let action = permission_action_from_mode(mode);
                        let pattern =
                            format!("{NETWORK_PERMISSION_PREFIX}{profile}:{mode}:{domain}");
                        resources.push(
                            self.permission_resource(action, profile, domain, &pattern, source),
                        );
                    }
                }
            }
        }
        if let Some(policy) = as_record(config.get("shell_environment_policy"))
            && let Some(set) = as_record(policy.get("set"))
        {
            for (key, value) in ordered_entries(set) {
                let Value::String(value) = value else {
                    continue;
                };
                resources.push(b.make_resource(
                    "env_var",
                    key.as_str().into(),
                    "",
                    source,
                    json!({ "key": key, "value": value }),
                    "".into(),
                ));
            }
        }
        if let Some(Value::String(model)) = config.get("model")
            && !model.is_empty()
        {
            let mut metadata = Map::new();
            metadata.insert("model".into(), model.as_str().into());
            if let Some(provider @ Value::String(_)) = config.get("model_provider") {
                metadata.insert("provider".into(), provider.clone());
            }
            resources.push(b.make_resource(
                "model_config",
                "default".into(),
                "",
                source,
                Value::Object(metadata),
                "".into(),
            ));
        }
        resources
    }

    fn permission_resource(
        &self,
        action: &str,
        profile: &str,
        target: &str,
        pattern: &str,
        source: &str,
    ) -> Value {
        self.base.make_resource(
            "permission",
            permission_name(action, profile, target).into(),
            "",
            source,
            json!({ "action": action, "pattern": pattern }),
            "".into(),
        )
    }

    /// `scanMarkdownCommandsAt(dirPath, sourcePrefix)`.
    fn scan_markdown_commands_at(&self, dir_path: &str, source_prefix: &str) -> Vec<Value> {
        let b = &self.base;
        let prefix = if source_prefix.ends_with('/') {
            source_prefix.to_owned()
        } else {
            format!("{source_prefix}/")
        };
        let mut resources = Vec::new();
        for name in b.list_dir(dir_path) {
            let Some(stem) = name.strip_suffix(".md") else {
                continue;
            };
            let Some(content) = b
                .read_file(&join(&[dir_path, &name]))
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

    /// `scanConfigAt(configPath, source)`.
    fn scan_config_at(&self, config_path: &str, source: &str) -> Vec<Value> {
        let Some(content) = self.base.read_file(config_path).filter(|c| !c.is_empty()) else {
            return Vec::new();
        };
        match parse_toml(&content) {
            Ok(config) => self.scan_config_resources(&config, source),
            Err(_) => Vec::new(),
        }
    }

    /// `scan`.
    pub fn scan(&self, project_root: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let mut resources = Vec::new();
        if let Some(content) = b
            .read_file(&join(&[project_root, "AGENTS.md"]))
            .filter(|c| !c.is_empty())
        {
            resources.push(b.make_resource(
                "instruction",
                "codex-instructions".into(),
                &content,
                "AGENTS.md",
                json!({}),
                "".into(),
            ));
        }
        resources.extend(b.scan_skills_dir(project_root, ".agents/skills")?);
        resources.extend(b.scan_agent_files_at(
            &join(&[project_root, ".codex", "agents"]),
            ".codex/agents/",
            &[".toml"],
        )?);
        resources.extend(self.scan_config_at(
            &join(&[project_root, ".codex", "config.toml"]),
            ".codex/config.toml",
        ));
        resources.extend(
            scan_hooks_file(
                std::path::Path::new(&join(&[project_root, ".codex", "hooks.json"])),
                ".codex/hooks.json",
            )
            .into_iter()
            .map(hook_resource_json),
        );
        resources.extend(self.scan_markdown_commands_at(
            &join(&[project_root, ".codex", "prompts"]),
            ".codex/prompts/",
        ));
        Ok(resources)
    }

    /// `scanGlobal`.
    pub fn scan_global(&self, home_root: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let mut resources = Vec::new();
        if let Some(content) = b
            .read_file(&join(&[home_root, ".codex", "AGENTS.md"]))
            .filter(|c| !c.is_empty())
        {
            resources.push(b.make_resource(
                "instruction",
                "codex-instructions".into(),
                &content,
                "~/.codex/AGENTS.md",
                json!({}),
                "".into(),
            ));
        }
        resources.extend(
            b.scan_skills_dir_at(&join(&[home_root, ".agents", "skills"]), "~/.agents/skills")?,
        );
        resources.extend(b.scan_agent_files_at(
            &join(&[home_root, ".codex", "agents"]),
            "~/.codex/agents/",
            &[".toml"],
        )?);
        resources.extend(self.scan_config_at(
            &join(&[home_root, ".codex", "config.toml"]),
            "~/.codex/config.toml",
        ));
        resources.extend(self.scan_markdown_commands_at(
            &join(&[home_root, ".codex", "prompts"]),
            "~/.codex/prompts/",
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
        let mut files: Vec<Value> = Vec::new();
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
            .or_else(|| project.then(|| ".agents/skills/".to_owned()));
        let agents_path = b.to_target_relative_path(paths.agents, target);
        let config_path = b.to_target_relative_path(paths.settings.or(paths.mcp), target);
        let hooks_path = b.to_target_relative_path(paths.hooks, target);
        let commands_path = b.to_target_relative_path(paths.commands, target);

        let allowed: Vec<&str> = match instructions_path.as_deref() {
            Some(path) => vec![path, "AGENTS.md"],
            None => vec!["AGENTS.md"],
        };
        let instructions = filter_instructions_for_target_path(resources, &allowed);
        let mcps = b.mcp_servers_for_target(resources, config_path.as_deref())?;
        let permissions = of_type("permission");
        let env_vars = of_type("env_var");
        let model_configs = of_type("model_config");
        let instructions_path = instructions_path.filter(|p| !p.is_empty());

        if let (false, Some(path)) = (instructions.is_empty(), &instructions_path) {
            let parts: Vec<&str> = instructions
                .iter()
                .map(|r| str_field(r, "content"))
                .collect();
            files.push(file(path, parts.join("\n\n")));
        }
        for r in of_type("skill") {
            let Some(skills_path) = skills_path.as_deref().filter(|p| !p.is_empty()) else {
                continue;
            };
            let skill_md = format!("{skills_path}{}/SKILL.md", str_field(r, "name"));
            files.extend(b.emit_skill_with_auxiliary(r, &skill_md, options)?);
        }
        for r in of_type("agent") {
            let Some(agents_path) = agents_path.as_deref().filter(|p| !p.is_empty()) else {
                continue;
            };
            let resource = AgentResource {
                name: str_field(r, "name"),
                description: str_field(r, "description"),
                content: str_field(r, "content"),
                metadata: r.get("metadata").unwrap_or(&Value::Null),
            };
            files.push(file(
                &format!("{agents_path}{}.toml", str_field(r, "name")),
                serialized_agent_document(&resource, AgentFlavor::CodexToml)
                    .map_err(|e| format!("{}: {}", e.name, e.message))?,
            ));
        }

        // Rules are appended to AGENTS.md (Codex has no rules of its own).
        let rules = of_type("rule");
        let section =
            |r: &&Value| format!("## {}\n\n{}", str_field(r, "name"), str_field(r, "content"));
        if let (false, false, Some(path)) = (
            rules.is_empty(),
            instructions.is_empty(),
            &instructions_path,
        ) {
            let sections: Vec<String> = rules.iter().map(section).collect();
            if let Some(existing) = files
                .iter_mut()
                .find(|f| f.get("path").and_then(Value::as_str) == Some(path.as_str()))
            {
                let content = format!(
                    "{}\n\n{}",
                    str_field(existing, "content"),
                    sections.join("\n\n")
                );
                existing["content"] = Value::String(content);
            }
        } else if let (false, Some(path)) = (rules.is_empty(), &instructions_path) {
            let sections: Vec<String> = rules.iter().map(section).collect();
            files.push(file(path, sections.join("\n\n")));
        }

        let managed_count = mcps.len() + permissions.len() + env_vars.len() + model_configs.len();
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
                overlay.insert(
                    "permissions".into(),
                    Value::Object(build_permission_profiles(&permissions)?),
                );
            }
            if !env_vars.is_empty() {
                let mut set = Map::new();
                for r in &env_vars {
                    let metadata = r.get("metadata");
                    let key = property_key(read(metadata, "key")?);
                    let value = read(metadata, "value")?
                        .cloned()
                        .unwrap_or_else(config_edit_rs::undefined);
                    // Assigning `__proto__` sets the record's prototype in the original.
                    if key != "__proto__" {
                        set.insert(key, value);
                    }
                }
                overlay.insert(
                    "shell_environment_policy".into(),
                    json!({ "set": spread(&Value::Object(set)) }),
                );
            }
            if let Some(first) = model_configs.first() {
                let metadata = first.get("metadata");
                let model = read(metadata, "model")?
                    .cloned()
                    .unwrap_or_else(config_edit_rs::undefined);
                overlay.insert("model".into(), model);
                if let Some(provider) = metadata
                    .and_then(|m| m.get("provider"))
                    .filter(|p| truthy(p))
                {
                    overlay.insert("model_provider".into(), provider.clone());
                }
            }
            let no_servers = Map::new();
            let (existing, recorded) = without_stale_server_fields(
                config_path,
                existing.as_deref(),
                ConfigFormat::Toml,
                "mcp_servers",
                overlay
                    .get("mcp_servers")
                    .and_then(Value::as_object)
                    .unwrap_or(&no_servers),
                options,
                COMMAND_AND_ARGS,
            )?;
            let merge_keys = [
                "mcp_servers".to_owned(),
                "permissions".to_owned(),
                "shell_environment_policy".to_owned(),
            ];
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
                Some(recorded),
            )?;
        }

        if let Some(commands_path) = commands_path.as_deref().filter(|p| !p.is_empty()) {
            for r in of_type("command") {
                files.push(file(
                    &format!("{commands_path}{}.md", str_field(r, "name")),
                    str_field(r, "content").to_owned(),
                ));
            }
        }

        let hooks = of_type("hook");
        if let Some(hooks_path) = hooks_path.as_deref().filter(|p| !p.is_empty())
            && !hooks.is_empty()
        {
            let entries: Vec<Value> = hook_entries(&hooks)
                .into_iter()
                .map(Value::Object)
                .collect();
            let generated = build_hooks_json(&entries, &BuildHooksJsonOptions::default())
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
        Ok(files)
    }
}
