//! `src/platforms/gemini-cli.ts`: Gemini CLI's extension layout (`gemini-extension.json`
//! and its context file), skills, Markdown and TOML commands, and MCP servers in the
//! shared `settings.json`.
//!
//! Writing goes through the files it returns. The only shared config, `settings.json`,
//! is an overlay of the `mcpServers` HarnessTap manages, key by key, over the live file;
//! a live file that does not parse is returned unchanged (`onUnparseable: "keep"`).

use crate::base::{BaseSerializer, SerializeOptions, SerializerTarget};
use crate::js::{JsResult, join};
use config_edit_rs::{OnUnparseable, overlay_json_preserving_format, parse_json_object};
use emit_rs::js::{ordered_entries, truthy};
use serde_json::{Map, Value, json};
use serializer_services_rs::mcp_config_bridge::{
    emit_gemini_mcp_server_entry, parse_mcp_servers_document,
};

/// `GeminiCliSerializer`.
pub struct GeminiCliSerializer {
    pub base: BaseSerializer,
}

fn type_error(message: impl AsRef<str>) -> String {
    format!("TypeError: {}", message.as_ref())
}

/// The `Received ...` tail of Node's `ERR_INVALID_ARG_TYPE`.
fn received(value: &Value) -> String {
    match value {
        Value::Null => "Received null".to_owned(),
        Value::Object(_) => "Received an instance of Object".to_owned(),
        Value::Array(_) => "Received an instance of Array".to_owned(),
        Value::Bool(b) => format!("Received type boolean ({b})"),
        Value::Number(n) => {
            let shown = if emit_rs::js::is_negative_zero(n) {
                "-0".to_owned()
            } else {
                emit_rs::js::number_to_string(n)
            };
            format!("Received type number ({shown})")
        }
        Value::String(s) => format!("Received type string ('{s}')"),
    }
}

/// A `path.join` argument: anything but a string throws as Node does.
fn path_arg(value: &Value) -> JsResult<&str> {
    value.as_str().ok_or_else(|| {
        type_error(format!(
            "The \"path\" argument must be of type string. {}",
            received(value)
        ))
    })
}

/// `value.key` where reading a property of `null` or `undefined` throws.
fn read<'a>(value: Option<&'a Value>, key: &str) -> JsResult<Option<&'a Value>> {
    match value {
        None => Err(type_error(format!(
            "Cannot read properties of undefined (reading '{key}')"
        ))),
        Some(Value::Null) => Err(type_error(format!(
            "Cannot read properties of null (reading '{key}')"
        ))),
        Some(Value::Object(map)) => Ok(map.get(key)),
        Some(_) => Ok(None),
    }
}

/// `{ ...value }`.
fn spread(value: &Value) -> Map<String, Value> {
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
            .chars()
            .enumerate()
            .map(|(i, c)| (i.to_string(), Value::String(c.to_string())))
            .collect(),
        _ => Map::new(),
    }
}

fn str_field<'a>(resource: &'a Value, key: &str) -> &'a str {
    resource
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn file(path: &str, content: String) -> Value {
    json!({ "path": path, "content": content })
}

fn strip_command_extension(file: &str) -> Option<&str> {
    file.strip_suffix(".md")
        .or_else(|| file.strip_suffix(".toml"))
}

impl GeminiCliSerializer {
    pub fn new() -> Self {
        Self {
            base: BaseSerializer::for_platform("gemini-cli")
                .expect("gemini-cli is a registered platform"),
        }
    }

    /// `scanCommandsAt`: `.md` commands as written, `.toml` commands' `prompt`
    /// (the whole text when there is none) and `description`.
    fn scan_commands_at(&self, project_root: &str, relative_dir: &str) -> Vec<Value> {
        let b = &self.base;
        let commands_dir = join(&[project_root, relative_dir]);
        let source_prefix = if relative_dir.ends_with('/') {
            relative_dir.to_owned()
        } else {
            format!("{relative_dir}/")
        };
        let mut resources = Vec::new();
        for file in b.list_dir(&commands_dir) {
            let Some(name) = strip_command_extension(&file) else {
                continue;
            };
            let source = format!("{source_prefix}{file}");
            let Some(raw) = b
                .read_file(&join(&[&commands_dir, &file]))
                .filter(|r| !r.is_empty())
            else {
                continue;
            };
            if file.ends_with(".md") {
                resources.push(b.make_resource(
                    "command",
                    name.into(),
                    emit_rs::js::trim(&raw),
                    &source,
                    json!({ "format": "md" }),
                    "".into(),
                ));
                continue;
            }
            let Ok(parsed) = config_edit_rs::parse_toml(&raw) else {
                continue;
            };
            let description = parsed
                .get("description")
                .filter(|v| v.is_string())
                .cloned()
                .unwrap_or_else(|| "".into());
            let content = match parsed.get("prompt") {
                Some(Value::String(prompt)) => prompt.clone(),
                _ => emit_rs::js::trim(&raw).to_owned(),
            };
            resources.push(b.make_resource(
                "command",
                name.into(),
                &content,
                &source,
                json!({ "format": "toml" }),
                description,
            ));
        }
        resources
    }

    /// `commandOutputPath`: `commands/` at the root for a command read from a
    /// `commands/` folder, else under the harness's commands path.
    fn command_output_path(
        &self,
        resource: &Value,
        default_commands_path: &str,
    ) -> JsResult<String> {
        let toml =
            read(resource.get("metadata"), "format")?.and_then(Value::as_str) == Some("toml");
        let extension = if toml { "toml" } else { "md" };
        let name = str_field(resource, "name");
        Ok(if str_field(resource, "source").contains("commands/") {
            format!("commands/{name}.{extension}")
        } else {
            format!("{default_commands_path}{name}.{extension}")
        })
    }

    fn emit_command_content(&self, resource: &Value) -> JsResult<String> {
        let content = str_field(resource, "content");
        if read(resource.get("metadata"), "format")?.and_then(Value::as_str) != Some("toml") {
            return Ok(content.to_owned());
        }
        let mut payload = Map::new();
        payload.insert("prompt".into(), content.into());
        if let Some(description) = resource.get("description").filter(|d| truthy(d)) {
            payload.insert("description".into(), description.clone());
        }
        Ok(format!("{}\n", config_edit_rs::toml_stringify(&payload)?))
    }

    /// `scan`: the extension's context file (or `AGENTS.md`), skills, commands and
    /// project MCP servers.
    pub fn scan(&self, project_root: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let mut resources = Vec::new();
        let manifest: Option<Value> = b
            .read_file(&join(&[project_root, "gemini-extension.json"]))
            .filter(|c| !c.is_empty())
            .and_then(|c| serde_json::from_str(&c).ok());
        let mut imported = false;
        let context_file = manifest
            .as_ref()
            .and_then(|m| m.as_object())
            .and_then(|m| m.get("contextFileName"))
            .filter(|v| truthy(v));
        if let (Some(manifest), Some(context_file)) = (&manifest, context_file) {
            let context = path_arg(context_file)?;
            if let Some(content) = b
                .read_file(&join(&[project_root, context]))
                .filter(|c| !c.is_empty())
            {
                resources.push(b.make_resource(
                    "instruction",
                    "gemini-instructions".into(),
                    &content,
                    context,
                    json!({ "contextFileName": context, "extension": manifest }),
                    "".into(),
                ));
                imported = true;
            }
        }
        if !imported
            && let Some(agents_md) = b
                .read_file(&join(&[project_root, "AGENTS.md"]))
                .filter(|c| !c.is_empty())
        {
            let metadata = match &manifest {
                Some(m) if truthy(m) => json!({ "contextFileName": "AGENTS.md", "extension": m }),
                _ => json!({}),
            };
            resources.push(b.make_resource(
                "instruction",
                "gemini-instructions".into(),
                &agents_md,
                "AGENTS.md",
                metadata,
                "".into(),
            ));
        }
        resources.extend(b.scan_skills_dir(project_root, ".agents/skills")?);
        resources.extend(b.scan_skills_dir(project_root, "skills")?);
        resources.extend(self.scan_commands_at(project_root, "commands"));
        if let Some(mcp) = b.platform.project_paths.mcp {
            resources.extend(self.scan_gemini_mcp(&join(&[project_root, mcp]), mcp));
        }
        Ok(resources)
    }

    /// `scanGeminiMcp`: `mcpServers` in a Gemini CLI `settings.json`.
    fn scan_gemini_mcp(&self, file_path: &str, display_path: &str) -> Vec<Value> {
        let b = &self.base;
        let Some(document) = b
            .read_file(file_path)
            .filter(|r| !r.is_empty())
            .and_then(|raw| parse_json_object(&raw))
        else {
            return Vec::new();
        };
        let mut wrapped = Map::new();
        if let Some(servers) = document.get("mcpServers") {
            wrapped.insert("mcpServers".into(), servers.clone());
        }
        parse_mcp_servers_document(&Value::Object(wrapped))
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
            .collect()
    }

    /// `scanGlobal`: global skills and the MCP servers in `~/.gemini/settings.json`.
    pub fn scan_global(&self, home_root: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let mut resources = Vec::new();
        if let Some(skills) = b.platform.global_paths.skills.filter(|s| !s.is_empty()) {
            let prefix = skills.strip_suffix('/').unwrap_or(skills);
            resources
                .extend(b.scan_skills_dir_at(&b.resolve_home_path(home_root, skills), prefix)?);
        }
        if let Some(settings) = b.platform.global_paths.settings.filter(|s| !s.is_empty()) {
            resources
                .extend(self.scan_gemini_mcp(&b.resolve_home_path(home_root, settings), settings));
        }
        Ok(resources)
    }

    /// `serialize`: the files for `resources`, as `SerializedFile` JSON objects.
    pub fn serialize(
        &self,
        resources: &[Value],
        project_root: &str,
        options: &SerializeOptions,
    ) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let mut files = Vec::new();
        let target = options.target.unwrap_or_default();
        let paths = b.get_target_paths(target);
        let project = target == SerializerTarget::Project;
        let instructions_path = b
            .to_target_relative_path(paths.instructions, target)
            .or_else(|| project.then(|| "AGENTS.md".to_owned()));
        let skills_path = b
            .to_target_relative_path(paths.skills, target)
            .or_else(|| project.then(|| ".agents/skills/".to_owned()));
        let commands_path = b.to_target_relative_path(paths.commands, target);
        let mcp_path =
            b.to_target_relative_path(if project { paths.mcp } else { paths.settings }, target);
        let of_type = |t: &str| -> Vec<&Value> {
            resources
                .iter()
                .filter(|r| r.get("type").and_then(Value::as_str) == Some(t))
                .collect()
        };
        let instructions = of_type("instruction");
        let skills = of_type("skill");
        let commands = of_type("command");
        let instruction_only_skills = b.platform.skill_emission == Some("instruction-only");
        let skill_sections = || -> Vec<String> {
            skills
                .iter()
                .map(|r| format!("## {}\n\n{}", str_field(r, "name"), str_field(r, "content")))
                .collect()
        };

        if let (false, Some(path)) = (instructions.is_empty(), &instructions_path) {
            let mut parts: Vec<String> = instructions
                .iter()
                .map(|r| str_field(r, "content").to_owned())
                .collect();
            if instruction_only_skills {
                parts.extend(skill_sections());
            }
            files.push(file(path, parts.join("\n\n")));
            if project {
                let first_meta = instructions[0].get("metadata");
                let extension = read(first_meta, "extension")?
                    .filter(|v| !v.is_null())
                    .map(spread)
                    .unwrap_or_default();
                let context_file_name = read(first_meta, "contextFileName")?
                    .filter(|v| !v.is_null())
                    .cloned()
                    .unwrap_or_else(|| Value::String(path.clone()));
                let mut manifest = extension;
                manifest.insert("contextFileName".into(), context_file_name);
                files.push(file(
                    "gemini-extension.json",
                    format!(
                        "{}\n",
                        emit_rs::json::stringify(&Value::Object(manifest), "  ")
                    ),
                ));
            }
        } else if let (true, false, Some(path)) = (
            instruction_only_skills,
            skills.is_empty(),
            &instructions_path,
        ) {
            files.push(file(path, skill_sections().join("\n\n")));
            if project {
                files.push(file(
                    "gemini-extension.json",
                    format!(
                        "{}\n",
                        emit_rs::json::stringify(&json!({ "contextFileName": path }), "  ")
                    ),
                ));
            }
        }

        if let Some(skills_path) = &skills_path
            && (!instruction_only_skills || instructions_path.is_none())
        {
            for r in &skills {
                let skill_md = format!("{skills_path}{}/SKILL.md", str_field(r, "name"));
                files.extend(b.emit_skill_with_auxiliary(r, &skill_md, options)?);
            }
        }

        if let Some(commands_path) = &commands_path {
            for r in &commands {
                files.push(file(
                    &self.command_output_path(r, commands_path)?,
                    self.emit_command_content(r)?,
                ));
            }
        }

        // MCP lives in the shared settings.json: only the owned server keys are merged.
        let mcps = b.mcp_servers_for_target(resources, mcp_path.as_deref())?;
        if let (Some(mcp_path), false) = (&mcp_path, mcps.is_empty()) {
            let mut servers = Map::new();
            for r in mcps {
                let metadata = r
                    .get("metadata")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let name = str_field(r, "name");
                // Assigning `__proto__` sets the record's prototype in the original.
                if name != "__proto__" {
                    servers.insert(
                        name.to_owned(),
                        Value::Object(emit_gemini_mcp_server_entry(&metadata)?),
                    );
                }
            }
            let servers: Map<String, Value> = ordered_entries(&servers)
                .into_iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let mut overlay = Map::new();
            overlay.insert("mcpServers".into(), Value::Object(servers));
            let live = b.read_file(&join(&[project_root, mcp_path]));
            files.push(file(
                mcp_path,
                overlay_json_preserving_format(
                    live.as_deref(),
                    &overlay,
                    &["mcpServers".to_owned()],
                    OnUnparseable::Keep,
                )?,
            ));
        }
        Ok(files)
    }
}

impl Default for GeminiCliSerializer {
    fn default() -> Self {
        Self::new()
    }
}
