//! `src/platforms/claude-code.ts`: Claude Code. Project: `CLAUDE.md` (or `.claude/CLAUDE.md`),
//! `.claude/rules/*.md`, skills, `.mcp.json` (and this project's local-scope servers in
//! `~/.claude.json`, read only), `.claude/settings.json` (permissions, env, hooks, model),
//! agents and commands. Home: the same under `~/.claude/`, user-scope servers in
//! `~/.claude.json`, and the installed plugins.
//!
//! `.mcp.json` and `~/.claude.json` are an overlay of `mcpServers`, entries merged key by key,
//! every other key kept; a server's old `command` and `args` go only when they are still what
//! HarnessTap last wrote (question 2). `settings.json` merges `env` key by key and the
//! permission lists and hook events entry by entry with the record (question 3): the user's
//! entries stay, and an entry goes only when HarnessTap added it and no longer writes it.
//!
//! Host plugin pins are copied into `~/.claude/plugins/cache` and registered
//! (`emitHostPluginTrees`, host-plugins-rs `emit_trees`): `installed_plugins.json`,
//! `settings.json` and `known_marketplaces.json` merged key by key, and an install Claude Code
//! has outside HarnessTap left in place. Held: the cases `emit_trees` holds.

use crate::base::{BaseSerializer, SerializeOptions, SerializerTarget};
use crate::js::{JsResult, join, js_from_json, js_string, resolve};
use crate::support::{
    COMMAND_AND_ARGS, file, hook_entries, hook_resource_json, key_count, parse_user_json,
    push_shared_config_file, read, str_field, type_error, without_stale_server_fields,
};
use apm_rs::hook_serialization::{BuildHooksJsonOptions, build_hooks_json, scan_hooks_file};
use config_edit_rs::managed_entries::ConfigFormat;
use config_edit_rs::managed_key_shape;
use emit_rs::js::{ordered_entries, to_number, trim, truthy};
use frontmatter_rs::JsValue;
use fs_layer_rs::merged_host_config::{
    CLAUDE_USER_JSON_RELATIVE, merge_claude_settings_content, merge_claude_user_json_content,
};
use serde_json::{Map, Value, json};
use serializer_services_rs::agent_bridge::{AgentFlavor, AgentResource, serialized_agent_document};
use serializer_services_rs::instruction_target::filter_instructions_for_target_path;
use serializer_services_rs::mcp_config_bridge::parse_mcp_servers_document;

const CLAUDE_PERMISSION_ACTIONS: [&str; 3] = ["allow", "deny", "ask"];
const CLAUDE_LOCAL_MCP_SOURCE_PREFIX: &str = "~/.claude.json#local:";

/// `resolveHomeRoot()`: `HOME`, else `USERPROFILE`, else the OS home directory.
fn resolve_home_root() -> String {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok()
        .or_else(|| std::env::home_dir().map(|p| os_rs::slash(&p.to_string_lossy()).into_owned()))
        .unwrap_or_default()
}

/// `Object.entries(value)` for a JSON value.
fn js_entries(value: &Value) -> Vec<(String, Value)> {
    match value {
        Value::Object(map) => ordered_entries(map)
            .into_iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v.clone()))
            .collect(),
        Value::String(s) => s
            .encode_utf16()
            .enumerate()
            .map(|(i, unit)| {
                (
                    i.to_string(),
                    Value::String(String::from_utf16_lossy(&[unit])),
                )
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// `for (const x of value)`: arrays by element, strings by code point.
fn js_iterate(value: &Value) -> JsResult<Vec<Value>> {
    match value {
        Value::Array(items) => Ok(items.clone()),
        Value::String(s) => Ok(s.chars().map(|c| Value::String(c.to_string())).collect()),
        Value::Object(_) => Err(type_error("settings.permissions?.[action] is not iterable")),
        other => Err(type_error(format!(
            "{} is not iterable",
            js_string(&js_from_json(other))
        ))),
    }
}

/// `value?.[key]`: `None` when `value` is nullish or has no such property.
fn optional(value: Option<&Value>, key: &str) -> Option<Value> {
    match value {
        Some(Value::Object(map)) => map.get(key).cloned(),
        // No caller reads an index or `length`: on anything else the property is undefined.
        _ => None,
    }
}

/// `claudePermissionInputs(settings, source)`.
fn claude_permission_inputs(settings: &Value, source: &str) -> JsResult<Vec<Value>> {
    let permissions = match settings {
        Value::Null => {
            return Err(type_error(
                "Cannot read properties of null (reading 'permissions')",
            ));
        }
        other => optional(Some(other), "permissions"),
    };
    let mut resources = Vec::new();
    for action in CLAUDE_PERMISSION_ACTIONS {
        let list = match optional(permissions.as_ref(), action) {
            None | Some(Value::Null) => continue,
            Some(list) => list,
        };
        for pattern in js_iterate(&list)? {
            let mut resource = Map::new();
            resource.insert("type".into(), "permission".into());
            resource.insert(
                "name".into(),
                format!("{action}-{}", js_string(&js_from_json(&pattern))).into(),
            );
            resource.insert("description".into(), "".into());
            resource.insert("content".into(), "".into());
            resource.insert("source".into(), source.into());
            resource.insert(
                "metadata".into(),
                json!({ "action": action, "pattern": pattern }),
            );
            resources.push(Value::Object(resource));
        }
    }
    Ok(resources)
}

/// `claudeModelConfigInput(settings, source)`.
fn claude_model_config_input(settings: &Value, source: &str) -> Vec<Value> {
    match optional(Some(settings), "model") {
        Some(Value::String(model)) if !trim(&model).is_empty() => vec![json!({
            "type": "model_config",
            "name": "default",
            "description": "",
            "content": "",
            "source": source,
            "metadata": { "model": model },
        })],
        _ => Vec::new(),
    }
}

/// `emitClaudeMcpServerEntry(meta)`.
fn emit_claude_mcp_server_entry(meta: Option<&Value>) -> JsResult<Map<String, Value>> {
    let transport = read(meta, "transport")?;
    let field = |key: &str| optional(meta, key).filter(truthy);
    let mut entry = Map::new();
    if transport.and_then(Value::as_str) == Some("http")
        && let Some(url) = field("url")
    {
        entry.insert("type".into(), "http".into());
        entry.insert("url".into(), url);
        if let Some(headers) = field("headers").filter(|h| key_count(h) > 0) {
            entry.insert("headers".into(), headers);
        }
    } else {
        for key in ["command", "args", "cwd"] {
            if let Some(value) = field(key) {
                entry.insert(key.into(), value);
            }
        }
    }
    if let Some(env) = field("env").filter(|e| key_count(e) > 0) {
        entry.insert("env".into(), env);
    }
    Ok(entry)
}

/// `localMcpCreateInputsFromDocument(document, projectRoot, takenNames)` (`claude-local-mcp.ts`):
/// the local-scope servers of `projects[<absPath>].mcpServers`, only `project_root`'s when set,
/// renamed `name@local`, `name@local2`... past the names already taken.
fn local_mcp_create_inputs_from_document(
    document: &Value,
    project_root: Option<&str>,
    taken: &[Value],
) -> Vec<Value> {
    let Some(projects) = document.get("projects").and_then(Value::as_object) else {
        return Vec::new();
    };
    let wanted = project_root.map(|root| resolve(&[root]));
    let mut taken: Vec<String> = taken.iter().map(|n| js_string(&js_from_json(n))).collect();
    let mut resources = Vec::new();
    for (project_path, entry) in ordered_entries(projects) {
        let resolved = resolve(&[project_path]);
        if wanted.as_ref().is_some_and(|w| *w != resolved) {
            continue;
        }
        let Some(entry) = entry.as_object() else {
            continue;
        };
        let mut document = Map::new();
        if let Some(servers) = entry.get("mcpServers") {
            document.insert("mcpServers".into(), servers.clone());
        }
        for (server_name, metadata) in parse_mcp_servers_document(&Value::Object(document)) {
            let mut name = server_name.clone();
            if taken.contains(&name) {
                name = format!("{server_name}@local");
                let mut suffix = 2;
                while taken.contains(&name) {
                    name = format!("{server_name}@local{suffix}");
                    suffix += 1;
                }
            }
            taken.push(name.clone());
            let mut metadata = match metadata {
                Value::Object(m) => m,
                _ => Map::new(),
            };
            metadata.insert("claude_mcp_scope".into(), "local".into());
            metadata.insert("claude_project_path".into(), resolved.clone().into());
            resources.push(json!({
                "type": "mcp_server",
                "name": name,
                "description": "",
                "content": "",
                "metadata": metadata,
                "source": format!("{CLAUDE_LOCAL_MCP_SOURCE_PREFIX}{resolved}"),
            }));
        }
    }
    resources
}

/// `isHostPluginPinResource(resource)`.
pub(crate) fn is_host_plugin_pin_resource(resource: &Value) -> JsResult<bool> {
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

/// `meta.globs.length > 0`.
fn has_globs(globs: &Value) -> bool {
    match globs {
        Value::Array(items) => !items.is_empty(),
        Value::String(s) => !s.is_empty(),
        Value::Object(m) => m.get("length").is_some_and(|l| to_number(l) > 0.0),
        _ => false,
    }
}

pub struct ClaudeCodeSerializer {
    pub base: BaseSerializer,
}

impl Default for ClaudeCodeSerializer {
    fn default() -> Self {
        Self::new()
    }
}

impl ClaudeCodeSerializer {
    pub fn new() -> Self {
        Self {
            base: BaseSerializer::for_platform("claude-code")
                .expect("claude-code is a registered platform"),
        }
    }

    /// The `.md` rules in `rules_dir`.
    fn scan_rules_at(&self, rules_dir: &str, source_prefix: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let mut resources = Vec::new();
        for name in b.list_dir(rules_dir) {
            let Some(stem) = name.strip_suffix(".md") else {
                continue;
            };
            let Some(raw) = b
                .read_file(&join(&[rules_dir, &name]))
                .filter(|r| !r.is_empty())
            else {
                continue;
            };
            let Some((data, content)) = b.try_parse_frontmatter(&raw)? else {
                continue;
            };
            let paths = data.get("paths");
            let globs = match paths {
                Some(list @ JsValue::Array(_)) => list.to_json(),
                _ => json!([]),
            };
            // `!data.paths || data.paths.length === 0`.
            let always_apply = match paths {
                None | Some(JsValue::Undefined | JsValue::Null) => true,
                Some(JsValue::Bool(b)) => !b,
                Some(JsValue::Number(n)) => *n == 0.0 || n.is_nan(),
                Some(JsValue::String(s)) => s.is_empty(),
                Some(JsValue::Array(items)) => items.is_empty(),
                Some(JsValue::Buffer(bytes)) => bytes.is_empty(),
                Some(object @ JsValue::Object(_)) => {
                    object.get("length") == Some(&JsValue::Number(0.0))
                }
                Some(JsValue::Date(_)) => false,
            };
            resources.push(b.make_resource(
                "rule",
                stem.into(),
                trim(&content),
                &format!("{source_prefix}{name}"),
                json!({ "globs": globs, "always_apply": always_apply }),
                "".into(),
            ));
        }
        Ok(resources)
    }

    /// `scanMcpServersAt(configPath, displayPath)`.
    fn scan_mcp_servers_at(&self, config_path: &str, display_path: &str) -> JsResult<Vec<Value>> {
        let Some(content) = self.base.read_file(config_path).filter(|c| !c.is_empty()) else {
            return Ok(Vec::new());
        };
        let Some(document) = parse_user_json(&content, config_path)? else {
            return Ok(Vec::new());
        };
        Ok(parse_mcp_servers_document(&document)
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
            .collect())
    }

    /// The local-scope servers of `~/.claude.json` at `user_json` (invalid JSON: none).
    fn local_mcp(
        &self,
        user_json: Option<String>,
        project_root: Option<&str>,
        taken: &[Value],
    ) -> JsResult<Vec<Value>> {
        let Some(content) = user_json.filter(|c| !c.is_empty()) else {
            return Ok(Vec::new());
        };
        Ok(
            match parse_user_json(&content, CLAUDE_USER_JSON_RELATIVE)? {
                Some(document) => {
                    local_mcp_create_inputs_from_document(&document, project_root, taken)
                }
                None => Vec::new(),
            },
        )
    }

    /// Permissions, the model, env vars and hooks of a `settings.json` (invalid JSON or a
    /// failure in between: none).
    fn scan_settings_at(&self, settings_path: &str, source: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let Some(content) = b.read_file(settings_path).filter(|c| !c.is_empty()) else {
            return Ok(Vec::new());
        };
        let Some(settings) = parse_user_json(&content, settings_path)? else {
            return Ok(Vec::new());
        };
        let Ok(mut resources) = claude_permission_inputs(&settings, source) else {
            return Ok(Vec::new());
        };
        resources.extend(claude_model_config_input(&settings, source));
        let env = match optional(Some(&settings), "env") {
            None | Some(Value::Null) => Value::Object(Map::new()),
            Some(env) => env,
        };
        for (key, value) in js_entries(&env) {
            resources.push(b.make_resource(
                "env_var",
                key.as_str().into(),
                "",
                source,
                json!({ "key": key, "value": value }),
                "".into(),
            ));
        }
        resources.extend(
            scan_hooks_file(std::path::Path::new(settings_path), source)
                .into_iter()
                .map(hook_resource_json),
        );
        Ok(resources)
    }

    /// The `.md` commands in `commands_dir`.
    fn scan_commands_at(&self, commands_dir: &str, source_prefix: &str) -> Vec<Value> {
        let b = &self.base;
        let mut resources = Vec::new();
        for name in b.list_dir(commands_dir) {
            let Some(stem) = name.strip_suffix(".md") else {
                continue;
            };
            let Some(content) = b
                .read_file(&join(&[commands_dir, &name]))
                .filter(|c| !c.is_empty())
            else {
                continue;
            };
            resources.push(b.make_resource(
                "command",
                stem.into(),
                &content,
                &format!("{source_prefix}{name}"),
                json!({}),
                "".into(),
            ));
        }
        resources
    }

    /// `scan`.
    pub fn scan(&self, project_root: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let mut resources = Vec::new();
        for path in ["CLAUDE.md", ".claude/CLAUDE.md"] {
            if let Some(content) = b
                .read_file(&join(&[project_root, path]))
                .filter(|c| !c.is_empty())
            {
                resources.push(b.make_resource(
                    "instruction",
                    "claude-instructions".into(),
                    &content,
                    path,
                    json!({}),
                    "".into(),
                ));
                break;
            }
        }
        resources.extend(
            self.scan_rules_at(&join(&[project_root, ".claude", "rules"]), ".claude/rules/")?,
        );
        resources.extend(b.scan_skills_dir(project_root, ".claude/skills")?);
        let project_mcp =
            self.scan_mcp_servers_at(&join(&[project_root, ".mcp.json"]), ".mcp.json")?;
        let taken: Vec<Value> = project_mcp.iter().map(|r| r["name"].clone()).collect();
        resources.extend(project_mcp);
        resources.extend(self.local_mcp(
            b.read_file(&join(&[&resolve_home_root(), CLAUDE_USER_JSON_RELATIVE])),
            Some(project_root),
            &taken,
        )?);
        resources.extend(self.scan_settings_at(
            &join(&[project_root, ".claude", "settings.json"]),
            ".claude/settings.json",
        )?);
        resources.extend(b.scan_agent_files_at(
            &join(&[project_root, ".claude", "agents"]),
            ".claude/agents/",
            &[".md"],
        )?);
        resources.extend(self.scan_commands_at(
            &join(&[project_root, ".claude", "commands"]),
            ".claude/commands/",
        ));
        Ok(resources)
    }

    /// `scanGlobal`.
    pub fn scan_global(&self, home_root: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let mut resources = Vec::new();
        if let Some(content) = b
            .read_file(&join(&[home_root, ".claude", "CLAUDE.md"]))
            .filter(|c| !c.is_empty())
        {
            resources.push(b.make_resource(
                "instruction",
                "claude-instructions".into(),
                &content,
                "~/.claude/CLAUDE.md",
                json!({}),
                "".into(),
            ));
        }
        resources.extend(
            self.scan_rules_at(&join(&[home_root, ".claude", "rules"]), "~/.claude/rules/")?,
        );
        resources.extend(
            b.scan_skills_dir_at(&join(&[home_root, ".claude", "skills"]), "~/.claude/skills")?,
        );
        let user_json = join(&[home_root, CLAUDE_USER_JSON_RELATIVE]);
        let user_mcp = self.scan_mcp_servers_at(&user_json, "~/.claude.json")?;
        let taken: Vec<Value> = user_mcp.iter().map(|r| r["name"].clone()).collect();
        resources.extend(user_mcp);
        resources.extend(self.local_mcp(b.read_file(&user_json), None, &taken)?);
        resources.extend(self.scan_settings_at(
            &join(&[home_root, ".claude", "settings.json"]),
            "~/.claude/settings.json",
        )?);
        resources.extend(b.scan_agent_files_at(
            &join(&[home_root, ".claude", "agents"]),
            "~/.claude/agents/",
            &[".md"],
        )?);
        resources.extend(self.scan_commands_at(
            &join(&[home_root, ".claude", "commands"]),
            "~/.claude/commands/",
        ));
        resources.extend(
            host_plugins_rs::claude_installed::list_installed_plugin_pin_create_inputs(home_root)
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
        let project = target == SerializerTarget::Project;
        let serialize_options = SerializeOptions {
            project_root: Some(project_root),
            ..*options
        };
        let paths = b.get_target_paths(target);
        let instructions_path = b
            .to_target_relative_path(paths.instructions, target)
            .or_else(|| project.then(|| "CLAUDE.md".to_owned()));
        let non_empty = |p: Option<String>| p.filter(|p| !p.is_empty());
        let rules_path = non_empty(b.to_target_relative_path(paths.rules, target));
        let skills_path = non_empty(b.to_target_relative_path(paths.skills, target));
        let mcp_path = non_empty(b.to_target_relative_path(paths.mcp, target));
        let settings_path = non_empty(b.to_target_relative_path(paths.settings, target));
        let agents_path = non_empty(b.to_target_relative_path(paths.agents, target));
        let commands_path = non_empty(b.to_target_relative_path(paths.commands, target));
        let of_type = |t: &str| -> Vec<&Value> {
            resources
                .iter()
                .filter(|r| r.get("type").and_then(Value::as_str) == Some(t))
                .collect()
        };
        let mut files: Vec<Value> = Vec::new();

        let allowed: Vec<&str> = match instructions_path.as_deref().filter(|p| !p.is_empty()) {
            Some(path) => vec![path, "CLAUDE.md"],
            None => vec!["CLAUDE.md"],
        };
        let instructions = filter_instructions_for_target_path(resources, &allowed);
        if let (false, Some(path)) = (
            instructions.is_empty(),
            instructions_path.as_deref().filter(|p| !p.is_empty()),
        ) {
            let parts: Vec<&str> = instructions
                .iter()
                .map(|r| str_field(r, "content"))
                .collect();
            files.push(file(path, parts.join("\n\n")));
        }

        for r in of_type("rule") {
            let Some(rules) = &rules_path else { continue };
            let globs = read(r.get("metadata"), "globs")?;
            let mut fm = Vec::new();
            match globs {
                None => {
                    return Err(type_error(
                        "Cannot read properties of undefined (reading 'length')",
                    ));
                }
                Some(Value::Null) => {
                    return Err(type_error(
                        "Cannot read properties of null (reading 'length')",
                    ));
                }
                Some(globs) if has_globs(globs) => {
                    fm.push(("paths".to_owned(), js_from_json(globs)))
                }
                Some(_) => {}
            }
            files.push(file(
                &format!("{rules}{}.md", str_field(r, "name")),
                b.emit_frontmatter(&fm, str_field(r, "content"))?,
            ));
        }

        for r in of_type("skill") {
            let Some(skills) = &skills_path else { continue };
            let skill_md = format!("{skills}{}/SKILL.md", str_field(r, "name"));
            files.extend(b.emit_skill_with_auxiliary(r, &skill_md, &serialize_options)?);
        }

        let mcps = b
            .mcp_servers_for_target(
                &of_type("mcp_server")
                    .into_iter()
                    .cloned()
                    .collect::<Vec<_>>(),
                mcp_path.as_deref(),
            )?
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        if let (false, Some(mcp_path)) = (mcps.is_empty(), &mcp_path) {
            let mut servers = Map::new();
            for r in &mcps {
                let entry = emit_claude_mcp_server_entry(r.get("metadata"))?;
                let name = str_field(r, "name");
                // Assigning `__proto__` sets the record's prototype in the original.
                if name != "__proto__" {
                    servers.insert(name.to_owned(), Value::Object(entry));
                }
            }
            let mut generated_doc = Map::new();
            generated_doc.insert("mcpServers".into(), Value::Object(servers.clone()));
            let generated = emit_rs::json::stringify(&Value::Object(generated_doc.clone()), "  ");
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
            push_shared_config_file(
                &mut files,
                b.platform_id,
                mcp_path,
                merge_claude_user_json_content(live.as_deref(), &generated),
                options,
                Some(managed_key_shape(
                    &generated_doc,
                    &["mcpServers".to_owned()],
                )),
                Some(recorded),
            )?;
        }

        let permissions = of_type("permission");
        let env_vars = of_type("env_var");
        let hooks = of_type("hook");
        let model_configs = of_type("model_config");
        let any = !(permissions.is_empty()
            && env_vars.is_empty()
            && hooks.is_empty()
            && model_configs.is_empty());
        if let (true, Some(settings_path)) = (any, &settings_path) {
            let mut settings = Map::new();
            // `Object.keys(settings).length` counts a `hooks` key that is `undefined`.
            let mut key_total = 0;
            if !permissions.is_empty() {
                let mut lists: [Vec<Value>; 3] = Default::default();
                for r in &permissions {
                    let meta = r.get("metadata");
                    let action = read(meta, "action")?;
                    let pattern = optional(meta, "pattern").unwrap_or(Value::Null);
                    match action.and_then(Value::as_str) {
                        Some("allow") => lists[0].push(pattern),
                        Some("deny") => lists[1].push(pattern),
                        Some("ask") => lists[2].push(pattern),
                        _ => {
                            let shown = action
                                .map_or("undefined".to_owned(), |a| js_string(&js_from_json(a)));
                            return Err(format!("Error: Unsupported permission action: {shown}"));
                        }
                    }
                }
                if lists.iter().any(|l| !l.is_empty()) {
                    let mut section = Map::new();
                    for (action, list) in CLAUDE_PERMISSION_ACTIONS.iter().zip(lists) {
                        if !list.is_empty() {
                            section.insert((*action).to_owned(), Value::Array(list));
                        }
                    }
                    settings.insert("permissions".into(), Value::Object(section));
                    key_total += 1;
                }
            }
            if !env_vars.is_empty() {
                let mut env = Map::new();
                for r in &env_vars {
                    let meta = r.get("metadata");
                    let key = match read(meta, "key")? {
                        None => "undefined".to_owned(),
                        Some(k) => js_string(&js_from_json(k)),
                    };
                    let value = optional(meta, "value");
                    // `JSON.stringify` drops an `undefined` value; `__proto__` is no own key.
                    if key == "__proto__" {
                        continue;
                    }
                    match value {
                        Some(v) => {
                            env.insert(key, v);
                        }
                        None => {
                            env.shift_remove(&key);
                        }
                    }
                }
                settings.insert("env".into(), Value::Object(env));
                key_total += 1;
            }
            if !hooks.is_empty() {
                let entries: Vec<Value> = hook_entries(&hooks)
                    .into_iter()
                    .map(Value::Object)
                    .collect();
                let built = build_hooks_json(&entries, &BuildHooksJsonOptions::default());
                if let Some(events) = built.get("hooks") {
                    settings.insert("hooks".into(), events.clone());
                }
                key_total += 1;
            }
            if let Some(first) = model_configs.first()
                && let Some(model) = optional(first.get("metadata"), "model").filter(truthy)
            {
                settings.insert("model".into(), model);
                key_total += 1;
            }
            if key_total > 0 {
                let generated = emit_rs::json::stringify(&Value::Object(settings), "  ");
                let generated_doc: Map<String, Value> =
                    serde_json::from_str(&generated).unwrap_or_default();
                let existing = b.read_file(&join(&[project_root, settings_path]));
                let mut recorded = Map::new();
                let merged = merge_claude_settings_content(
                    existing.as_deref(),
                    &generated,
                    options.managed_entry_record(settings_path),
                    Some(&mut recorded),
                );
                let keys = ["env", "permissions", "enabledPlugins"].map(str::to_owned);
                push_shared_config_file(
                    &mut files,
                    b.platform_id,
                    settings_path,
                    merged,
                    options,
                    Some(managed_key_shape(&generated_doc, &keys)),
                    Some(recorded),
                )?;
            }
        }

        for r in of_type("agent") {
            let Some(agents) = &agents_path else { continue };
            let resource = AgentResource {
                name: str_field(r, "name"),
                description: str_field(r, "description"),
                content: str_field(r, "content"),
                metadata: r.get("metadata").unwrap_or(&Value::Null),
            };
            files.push(file(
                &format!("{agents}{}.md", str_field(r, "name")),
                serialized_agent_document(&resource, AgentFlavor::Claude)
                    .map_err(|e| format!("{}: {}", e.name, e.message))?,
            ));
        }
        for r in of_type("command") {
            let Some(commands) = &commands_path else {
                continue;
            };
            files.push(file(
                &format!("{commands}{}.md", str_field(r, "name")),
                str_field(r, "content").to_owned(),
            ));
        }

        // `emitHostPluginTrees(byType.get("plugin") ?? [], ...)`: each plugin in order, a pin
        // processed before the next is checked; one that is not a pin adds nothing.
        // A plugin whose pin check throws ends the loop: the pins before it are copied (into
        // files the throw then drops), and their own throw or warnings come first.
        let mut pins: Vec<Value> = Vec::new();
        let mut then_throw = None;
        for r in of_type("plugin") {
            match is_host_plugin_pin_resource(r) {
                Ok(true) => pins.push(r.clone()),
                Ok(false) => {}
                Err(e) => {
                    then_throw = Some(e);
                    break;
                }
            }
        }
        let mut warnings = Vec::new();
        let emitted = host_plugins_rs::emit_trees::emit_host_plugin_trees_for_serializer(
            &pins,
            host_plugins_rs::spec_emit::HostPluginLayout::ClaudeCode,
            options.project_root.unwrap_or(project_root),
            files,
            &mut warnings,
            then_throw.as_deref(),
            options.plugin_data_dirs,
        );
        // The original pushes each warning as it goes, so those before a throw stay.
        if let Some(surface) = options.surface_warnings {
            surface.borrow_mut().extend(warnings);
        }
        emitted
    }
}
