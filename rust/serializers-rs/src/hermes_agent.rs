//! Hermes Agent (Nous Research). Project: context files in Hermes priority
//! (`.hermes.md`, `HERMES.md`, `AGENTS.override.md`, `AGENTS.md`, `CLAUDE.md`),
//! skills under `.hermes/skills/` and `.agents/skills/` (nested category folders
//! included). Home: `$HERMES_HOME` when set, otherwise `~/.hermes` on macOS and
//! Linux and `~/AppData/Local/hermes` on Windows. MCP servers live in
//! `config.yaml` under `mcp_servers` and are merged key by key; every other key
//! stays. A live file that does not parse is left alone, with an
//! `unreadable-config` warning.
//!
//! Sources:
//! https://hermesagent.com/docs/user-guide/configuration
//! https://hermesagent.com/docs/user-guide/features/skills
//! https://hermesagent.com/docs/user-guide/features/mcp
//! https://hermesagent.com/docs/reference/mcp-config-reference
//! https://hermesagent.com/docs/user-guide/features/context-files
//! https://hermesagent.com/docs/reference/environment-variables
//! https://github.com/NousResearch/hermes-agent

use crate::base::{BaseSerializer, SerializeOptions, SerializerTarget};
use crate::js::{JsResult, join, js_truthy, relative};
use crate::support::{HELD_PREFIX, file, push_shared_config_file, push_unseen_skills, str_field};
use config_edit_rs::UNPARSEABLE_YAML;
use config_edit_rs::managed_key_shape;
use emit_rs::js::{ordered_entries, trim, truthy};
use serde_json::{Map, Value, json};
use serializer_services_rs::mcp_config_bridge::parse_mcp_server_entry;
use yaml_rs::YamlError;

const PROJECT_INSTRUCTION_CANDIDATES: [&str; 5] = [
    ".hermes.md",
    "HERMES.md",
    "AGENTS.override.md",
    "AGENTS.md",
    "CLAUDE.md",
];
const PROJECT_SKILL_DIRS: [&str; 2] = [".hermes/skills/", ".agents/skills/"];
const SKIP_SKILL_DIRS: [&str; 8] = [
    ".hub",
    ".git",
    "references",
    "templates",
    "scripts",
    "assets",
    "examples",
    "node_modules",
];
const SKILL_WALK_MAX_DEPTH: usize = 6;
const MCP_SERVERS_KEY: &str = "mcp_servers";

fn held_yaml(path: &str, error: &YamlError) -> String {
    format!("{HELD_PREFIX}hermes-agent cannot read {path} ({error})")
}

fn parse_hermes_yaml(source: &str) -> Option<Value> {
    if yaml_rs::unsupported_source(source).is_some() {
        return None;
    }
    yaml_rs::parse(source).ok()
}

/// Platform default Hermes home, relative to the user home folder.
pub fn default_hermes_home_relative() -> &'static str {
    if cfg!(windows) {
        "AppData/Local/hermes"
    } else {
        ".hermes"
    }
}

/// Resolve the Hermes data directory for `home_root`.
pub fn resolve_hermes_home(home_root: &str, hermes_home_env: Option<&str>) -> String {
    if let Some(from_env) = hermes_home_env.map(trim).filter(|s| !s.is_empty()) {
        return from_env.to_owned();
    }
    let posix = join(&[home_root, ".hermes"]);
    if std::path::Path::new(&posix).exists() {
        return posix;
    }
    let windows = join(&[home_root, "AppData/Local/hermes"]);
    if std::path::Path::new(&windows).exists() {
        return windows;
    }
    join(&[home_root, default_hermes_home_relative()])
}

fn display_under_home(home_root: &str, absolute: &str, fallback: &str) -> String {
    let rel = relative(home_root, absolute);
    if rel.is_empty() || rel.starts_with("..") {
        fallback.to_owned()
    } else {
        format!("~/{rel}")
    }
}

fn emit_hermes_mcp_server(metadata: Option<&Value>) -> Map<String, Value> {
    let mut entry = Map::new();
    let get = |key: &str| metadata.and_then(Value::as_object).and_then(|m| m.get(key));
    let remote =
        get("transport").and_then(Value::as_str) == Some("http") || get("url").is_some_and(truthy);
    if remote {
        if let Some(url) = get("url").filter(|u| truthy(u)) {
            entry.insert("url".into(), url.clone());
        }
        if let Some(headers) = get("headers").filter(|h| truthy(h)) {
            entry.insert("headers".into(), headers.clone());
        }
        let sse = get("http_transport").and_then(Value::as_str) == Some("sse")
            || get("connection_type").and_then(Value::as_str) == Some("sse");
        if sse {
            entry.insert("transport".into(), "sse".into());
        }
    } else {
        if let Some(command) = get("command").filter(|c| truthy(c)) {
            entry.insert("command".into(), command.clone());
        }
        if let Some(args) = get("args").filter(|v| !v.is_null()) {
            entry.insert("args".into(), args.clone());
        }
        if let Some(env) = get("env").filter(|e| truthy(e)) {
            entry.insert("env".into(), env.clone());
        }
    }
    if let Some(enabled) = get("enabled").filter(|v| v.is_boolean()) {
        entry.insert("enabled".into(), enabled.clone());
    }
    entry
}

fn merge_mcp_servers(live: Option<&Value>, managed: &Map<String, Value>) -> Map<String, Value> {
    let mut merged = match live.and_then(Value::as_object) {
        Some(existing) => existing.clone(),
        None => Map::new(),
    };
    for (name, overlay) in ordered_entries(managed) {
        if name == "__proto__" {
            continue;
        }
        let next = match (
            merged.get(name).and_then(Value::as_object),
            overlay.as_object(),
        ) {
            (Some(live_entry), Some(overlay_entry)) => {
                let mut entry = live_entry.clone();
                for (key, value) in overlay_entry {
                    entry.insert(key.clone(), value.clone());
                }
                Value::Object(entry)
            }
            _ => overlay.clone(),
        };
        merged.insert(name.clone(), next);
    }
    merged
}

fn merge_hermes_config(
    path: &str,
    existing_content: Option<&str>,
    servers: &Map<String, Value>,
) -> JsResult<String> {
    let existing_content = existing_content.filter(|c| !c.is_empty());
    let mut existing = Map::new();
    if let Some(content) = existing_content {
        match parse_hermes_yaml(content) {
            None => return Err(UNPARSEABLE_YAML.to_owned()),
            Some(Value::Object(map)) => existing = map,
            Some(Value::Null) => {}
            Some(_) => return Err(UNPARSEABLE_YAML.to_owned()),
        }
        if existing
            .get(MCP_SERVERS_KEY)
            .is_some_and(|v| !v.is_null() && !v.is_object())
        {
            return Err(UNPARSEABLE_YAML.to_owned());
        }
    }
    let merged_servers = merge_mcp_servers(existing.get(MCP_SERVERS_KEY), servers);
    let mut next = existing;
    next.insert(MCP_SERVERS_KEY.into(), Value::Object(merged_servers));
    let next_value = Value::Object(next);
    let whole = || format!("{}\n", emit_rs::yaml::stringify_default(&next_value));
    match existing_content {
        Some(content) => yaml_rs::edit_yaml_preserving_comments(
            content,
            &next_value,
            &|v| emit_rs::yaml::stringify_default(v),
            &whole,
        )
        .map_err(|e| held_yaml(path, &e)),
        None => Ok(whole()),
    }
}

/// `HermesAgentSerializer`.
pub struct HermesAgentSerializer {
    pub base: BaseSerializer,
    hermes_home_env: Option<String>,
}

impl Default for HermesAgentSerializer {
    fn default() -> Self {
        Self::new()
    }
}

impl HermesAgentSerializer {
    pub fn new() -> Self {
        Self::with_hermes_home_env(std::env::var("HERMES_HOME").ok())
    }

    pub fn with_hermes_home_env(hermes_home_env: Option<String>) -> Self {
        Self {
            base: BaseSerializer::for_platform("hermes-agent")
                .expect("hermes-agent is a registered platform"),
            hermes_home_env,
        }
    }

    fn hermes_home(&self, home_root: &str) -> String {
        resolve_hermes_home(home_root, self.hermes_home_env.as_deref())
    }

    fn scan_instruction(&self, root: &str, candidates: &[&str], resources: &mut Vec<Value>) {
        for candidate in candidates {
            let Some(content) = self.base.read_file(&join(&[root, candidate])) else {
                continue;
            };
            if trim(&content).is_empty() {
                continue;
            }
            resources.push(self.base.make_resource(
                "instruction",
                "hermes-agent-instructions".into(),
                &content,
                candidate,
                json!({}),
                "".into(),
            ));
            break;
        }
    }

    fn scan_skill_tree(
        &self,
        full_path: &str,
        source_prefix: &str,
        resources: &mut Vec<Value>,
        seen: &mut Vec<Value>,
    ) -> JsResult<()> {
        let mut found = Vec::new();
        self.walk_skills(full_path, source_prefix, 0, &mut found)?;
        push_unseen_skills(resources, seen, found);
        Ok(())
    }

    fn walk_skills(
        &self,
        dir: &str,
        source_prefix: &str,
        depth: usize,
        found: &mut Vec<Value>,
    ) -> JsResult<()> {
        if depth > SKILL_WALK_MAX_DEPTH || !self.base.is_directory(dir) {
            return Ok(());
        }
        let skill_md = join(&[dir, "SKILL.md"]);
        if let Some(raw) = self.base.read_file(&skill_md).filter(|r| !r.is_empty()) {
            if let Some((data, _)) = self.base.try_parse_frontmatter(&raw)? {
                let folder = dir.rsplit('/').next().unwrap_or(dir);
                let name = match data.get("name") {
                    Some(value) if js_truthy(value) => value.to_json(),
                    _ => Value::from(folder),
                };
                let description = match data.get("description") {
                    Some(value) if js_truthy(value) => value.to_json(),
                    _ => Value::from(""),
                };
                let source = if source_prefix.ends_with('/') {
                    format!("{source_prefix}SKILL.md")
                } else {
                    format!("{source_prefix}/SKILL.md")
                };
                found.push(self.base.make_resource(
                    "skill",
                    name,
                    &raw,
                    &source,
                    json!({}),
                    description,
                ));
            }
            return Ok(());
        }
        for entry in self.base.list_dir(dir) {
            if entry.starts_with('.') || SKIP_SKILL_DIRS.contains(&entry.as_str()) {
                continue;
            }
            let child = join(&[dir, &entry]);
            if !self.base.is_directory(&child) {
                continue;
            }
            let child_prefix = if source_prefix.ends_with('/') {
                format!("{source_prefix}{entry}")
            } else {
                format!("{source_prefix}/{entry}")
            };
            self.walk_skills(&child, &child_prefix, depth + 1, found)?;
        }
        Ok(())
    }

    fn scan_mcp_config(
        &self,
        full_path: &str,
        display_path: &str,
        resources: &mut Vec<Value>,
    ) -> JsResult<()> {
        let Some(content) = self.base.read_file(full_path).filter(|c| !c.is_empty()) else {
            return Ok(());
        };
        let Some(parsed) = parse_hermes_yaml(&content) else {
            return Ok(());
        };
        let Some(servers) = parsed.get(MCP_SERVERS_KEY).and_then(Value::as_object) else {
            return Ok(());
        };
        for (name, entry) in servers {
            let Some(metadata) = parse_mcp_server_entry(entry) else {
                continue;
            };
            resources.push(self.base.make_resource(
                "mcp_server",
                name.clone().into(),
                "",
                display_path,
                Value::Object(metadata),
                "".into(),
            ));
        }
        Ok(())
    }

    /// `scan`.
    pub fn scan(&self, project_root: &str) -> JsResult<Vec<Value>> {
        let mut resources = Vec::new();
        self.scan_instruction(
            project_root,
            &PROJECT_INSTRUCTION_CANDIDATES,
            &mut resources,
        );
        let mut seen = Vec::new();
        for dir in PROJECT_SKILL_DIRS {
            self.scan_skill_tree(
                &join(&[project_root, dir]),
                dir.trim_end_matches('/'),
                &mut resources,
                &mut seen,
            )?;
        }
        Ok(resources)
    }

    /// `scanGlobal`.
    pub fn scan_global(&self, home_root: &str) -> JsResult<Vec<Value>> {
        let hermes_home = self.hermes_home(home_root);
        let mut resources = Vec::new();
        let mut seen = Vec::new();
        let skills_dir = join(&[&hermes_home, "skills"]);
        let skills_display = display_under_home(home_root, &skills_dir, "~/.hermes/skills");
        self.scan_skill_tree(&skills_dir, &skills_display, &mut resources, &mut seen)?;
        let config_path = join(&[&hermes_home, "config.yaml"]);
        let config_display = display_under_home(home_root, &config_path, "~/.hermes/config.yaml");
        self.scan_mcp_config(&config_path, &config_display, &mut resources)?;
        Ok(resources)
    }

    fn skill_emit_path(skills_path: &str, resource: &Value) -> String {
        let source = str_field(resource, "source").replace('\\', "/");
        let marker = skills_path.trim_end_matches('/');
        if let Some(rest) = source.strip_prefix(&format!("{marker}/"))
            && rest.ends_with("SKILL.md")
        {
            return format!("{marker}/{rest}");
        }
        if let Some(rest) = source.strip_prefix("~/")
            && rest.contains("/skills/")
            && rest.ends_with("SKILL.md")
        {
            let after = rest.split_once("/skills/").map(|(_, r)| r).unwrap_or(rest);
            return format!("{marker}/{after}");
        }
        format!("{}/{}/SKILL.md", marker, str_field(resource, "name"))
    }

    fn push_merged_mcp(
        &self,
        files: &mut Vec<Value>,
        mcps: &[&Value],
        hermes_home: &str,
        relative_config: &str,
        options: &SerializeOptions,
    ) -> JsResult<()> {
        let mut servers = Map::new();
        for server in mcps {
            let entry = emit_hermes_mcp_server(server.get("metadata"));
            let name = str_field(server, "name");
            if name != "__proto__" {
                servers.insert(name.to_owned(), Value::Object(entry));
            }
        }
        let servers: Map<String, Value> = ordered_entries(&servers)
            .into_iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let mut overlay = Map::new();
        overlay.insert(MCP_SERVERS_KEY.into(), Value::Object(servers.clone()));
        let existing = self.base.read_file(&join(&[hermes_home, "config.yaml"]));
        let merge_keys = [MCP_SERVERS_KEY.to_owned()];
        push_shared_config_file(
            files,
            self.base.platform_id,
            relative_config,
            merge_hermes_config(relative_config, existing.as_deref(), &servers),
            options,
            Some(managed_key_shape(&overlay, &merge_keys)),
            None,
        )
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
        let mut files = Vec::new();
        let of_type = |t: &str| -> Vec<&Value> {
            resources
                .iter()
                .filter(|r| r.get("type").and_then(Value::as_str) == Some(t))
                .collect()
        };
        if !global {
            let instructions = of_type("instruction");
            if !instructions.is_empty() {
                let parts: Vec<&str> = instructions
                    .iter()
                    .map(|r| str_field(r, "content"))
                    .collect();
                files.push(file("AGENTS.md", parts.join("\n\n")));
            }
            let skills_path = ".hermes/skills";
            for r in of_type("skill") {
                let skill_md = Self::skill_emit_path(skills_path, r);
                files.extend(b.emit_skill_with_auxiliary(r, &skill_md, options)?);
            }
            return Ok(files);
        }

        let hermes_home = self.hermes_home(project_root);
        let skills_rel = relative(project_root, &join(&[&hermes_home, "skills"]));
        let skills_path = if skills_rel.is_empty() || skills_rel.starts_with("..") {
            format!("{}/skills", default_hermes_home_relative())
        } else {
            skills_rel
        };
        for r in of_type("skill") {
            let skill_md = Self::skill_emit_path(&skills_path, r);
            files.extend(b.emit_skill_with_auxiliary(r, &skill_md, options)?);
        }
        let mcp_display = b
            .platform
            .global_paths
            .mcp
            .unwrap_or("~/.hermes/config.yaml");
        let mcps = b.mcp_servers_for_target(resources, Some(mcp_display))?;
        if !mcps.is_empty() {
            let config_rel = relative(project_root, &join(&[&hermes_home, "config.yaml"]));
            let relative_config = if config_rel.is_empty() || config_rel.starts_with("..") {
                format!("{}/config.yaml", default_hermes_home_relative())
            } else {
                config_rel
            };
            self.push_merged_mcp(&mut files, &mcps, &hermes_home, &relative_config, options)?;
        }
        Ok(files)
    }
}
