//! `src/platforms/minimax-code.ts`: MiniMax Code. Project: AGENTS.md (or the first
//! non-blank instruction candidate), skills from `.minimax/`, `.agents/` and `.claude/`,
//! MCP servers in `.mcp.json`. Home: skills and `~/.minimax/mcp.json` (the legacy
//! `~/.minimax/mcp/mcp.json` is read too).
//!
//! Both MCP files are an overlay of the managed `mcpServers`, key by key, over the live
//! file (`mergeMinimaxMcpContent`), entries merged key by key; a live MCP file that does
//! not parse as a JSON object is left alone, with an `unreadable-config` warning.

use crate::base::{BaseSerializer, SerializeOptions, SerializerTarget};
use crate::js::{JsResult, join};
use crate::support::{COMMAND_AND_ARGS, without_stale_server_fields};
use crate::support::{
    file, key_count, parse_user_json, push_shared_config_file, push_unseen_skills, read, str_field,
    type_error,
};
use config_edit_rs::managed_entries::ConfigFormat;
use config_edit_rs::{managed_key_shape, overlay_json_preserving_format};
use emit_rs::js::{ordered_entries, trim, truthy};
use serde_json::{Map, Value, json};
use serializer_services_rs::mcp_config_bridge::{
    parse_mcp_server_entry, parse_mcp_servers_document,
};

const PROJECT_INSTRUCTION_CANDIDATES: [&str; 3] = ["AGENTS.md", "CLAUDE.md", ".agents/AGENTS.md"];
const PROJECT_SKILL_DIRS: [&str; 3] = [".minimax/skills/", ".agents/skills/", ".claude/skills/"];
/// `GLOBAL_SKILL_DIRS`: (path under home, source).
const GLOBAL_SKILL_DIRS: [(&str, &str); 4] = [
    (".minimax/skills", "~/.minimax/skills"),
    (".agents/skills", "~/.agents/skills"),
    (".claude/skills", "~/.claude/skills"),
    (".codex/skills", "~/.codex/skills"),
];
const PROJECT_MCP_PATH: &str = ".mcp.json";
const MINIMAX_MCP_RELATIVE: &str = ".minimax/mcp.json";
const MINIMAX_MCP_DISPLAY: &str = "~/.minimax/mcp.json";
const MINIMAX_MCP_LEGACY_RELATIVE: &str = ".minimax/mcp/mcp.json";
const MINIMAX_MCP_LEGACY_DISPLAY: &str = "~/.minimax/mcp/mcp.json";

/// `minimaxMcpMetadata(entry)`: the bridge's reading plus `enabled` and `type`.
fn minimax_mcp_metadata(entry: Option<&Value>) -> Option<Map<String, Value>> {
    let entry = entry?;
    let mut metadata = parse_mcp_server_entry(entry)?;
    let entry = entry.as_object()?;
    if let Some(v) = entry.get("enabled").filter(|v| v.is_boolean()) {
        metadata.insert("enabled".into(), v.clone());
    }
    if let Some(v) = entry.get("type").filter(|v| v.is_string()) {
        metadata.insert("connection_type".into(), v.clone());
    }
    Some(metadata)
}

/// `remoteTransportType(meta)`.
fn remote_transport_type(connection_type: Option<&Value>) -> JsResult<&'static str> {
    let raw = match connection_type {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.to_lowercase()),
        Some(_) => {
            return Err(type_error(
                "meta.connection_type?.toLowerCase is not a function",
            ));
        }
    };
    Ok(match raw.as_deref() {
        Some("sse") => "sse",
        Some("http") => "http",
        _ => "streamable-http",
    })
}

/// `emitMinimaxMcpServer(meta)`.
fn emit_minimax_mcp_server(meta: Option<&Value>) -> JsResult<Map<String, Value>> {
    let enabled = read(meta, "enabled")?
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or(Value::Bool(true));
    let get = |key: &str| meta.and_then(Value::as_object).and_then(|m| m.get(key));
    let has_keys = |key: &str| get(key).is_some_and(|v| truthy(v) && key_count(v) > 0);
    let mut entry = Map::new();
    if get("transport").and_then(Value::as_str) == Some("http") || get("url").is_some_and(truthy) {
        entry.insert(
            "type".into(),
            remote_transport_type(get("connection_type"))?.into(),
        );
        entry.insert("enabled".into(), enabled);
        if let Some(url) = get("url").filter(|u| truthy(u)) {
            entry.insert("url".into(), url.clone());
        }
        if has_keys("headers") {
            entry.insert(
                "headers".into(),
                get("headers").cloned().unwrap_or_default(),
            );
        }
        return Ok(entry);
    }
    entry.insert("type".into(), "stdio".into());
    entry.insert("enabled".into(), enabled);
    if let Some(command) = get("command").filter(|c| truthy(c)) {
        entry.insert("command".into(), command.clone());
    }
    entry.insert(
        "args".into(),
        get("args")
            .filter(|v| !v.is_null())
            .cloned()
            .unwrap_or_else(|| json!([])),
    );
    if has_keys("env") {
        entry.insert("env".into(), get("env").cloned().unwrap_or_default());
    }
    Ok(entry)
}

/// `MiniMaxCodeSerializer`.
pub struct MiniMaxCodeSerializer {
    pub base: BaseSerializer,
}

impl Default for MiniMaxCodeSerializer {
    fn default() -> Self {
        Self::new()
    }
}

impl MiniMaxCodeSerializer {
    pub fn new() -> Self {
        Self {
            base: BaseSerializer::for_platform("minimax-code")
                .expect("minimax-code is a registered platform"),
        }
    }

    /// `scanMcpFile`: servers whose name was not seen yet, with MiniMax's extras.
    fn scan_mcp_file(
        &self,
        full_path: &str,
        display_path: &str,
        resources: &mut Vec<Value>,
        seen: &mut Vec<String>,
    ) -> JsResult<()> {
        let b = &self.base;
        let Some(content) = b.read_file(full_path).filter(|c| !c.is_empty()) else {
            return Ok(());
        };
        let Some(parsed) = parse_user_json(&content, full_path)? else {
            return Ok(());
        };
        let raw_servers = parsed.get("mcpServers").and_then(Value::as_object);
        for (name, metadata) in parse_mcp_servers_document(&parsed) {
            if seen.contains(&name) {
                continue;
            }
            seen.push(name.clone());
            let extras = minimax_mcp_metadata(raw_servers.and_then(|m| m.get(&name)));
            resources.push(b.make_resource(
                "mcp_server",
                name.into(),
                "",
                display_path,
                extras.map(Value::Object).unwrap_or(metadata),
                "".into(),
            ));
        }
        Ok(())
    }

    /// `scan`.
    pub fn scan(&self, project_root: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let mut resources = Vec::new();
        for candidate in PROJECT_INSTRUCTION_CANDIDATES {
            let Some(content) = b.read_file(&join(&[project_root, candidate])) else {
                continue;
            };
            if trim(&content).is_empty() {
                continue;
            }
            resources.push(b.make_resource(
                "instruction",
                "minimax-code-instructions".into(),
                &content,
                candidate,
                json!({}),
                "".into(),
            ));
            break;
        }
        let mut seen = Vec::new();
        for dir in PROJECT_SKILL_DIRS {
            let found = b.scan_skills_dir(project_root, dir)?;
            push_unseen_skills(&mut resources, &mut seen, found);
        }
        self.scan_mcp_file(
            &join(&[project_root, PROJECT_MCP_PATH]),
            PROJECT_MCP_PATH,
            &mut resources,
            &mut Vec::new(),
        )?;
        Ok(resources)
    }

    /// `scanGlobal`.
    pub fn scan_global(&self, home_root: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let mut resources = Vec::new();
        let mut seen = Vec::new();
        for (dir, source) in GLOBAL_SKILL_DIRS {
            let found = b.scan_skills_dir_at(&join(&[home_root, dir]), source)?;
            push_unseen_skills(&mut resources, &mut seen, found);
        }
        let mut seen_mcp = Vec::new();
        for (relative, display) in [
            (MINIMAX_MCP_RELATIVE, MINIMAX_MCP_DISPLAY),
            (MINIMAX_MCP_LEGACY_RELATIVE, MINIMAX_MCP_LEGACY_DISPLAY),
        ] {
            self.scan_mcp_file(
                &join(&[home_root, relative]),
                display,
                &mut resources,
                &mut seen_mcp,
            )?;
        }
        Ok(resources)
    }

    /// `pushSharedConfigFile` of the `mcpServers` overlay merged into the live file at
    /// `relative`.
    fn push_merged_mcp_file(
        &self,
        files: &mut Vec<Value>,
        mcps: &[&Value],
        root: &str,
        relative: &str,
        options: &SerializeOptions,
    ) -> JsResult<()> {
        let mut servers = Map::new();
        for server in mcps {
            let entry = emit_minimax_mcp_server(server.get("metadata"))?;
            let name = str_field(server, "name");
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
        let existing = self.base.read_file(&join(&[root, relative]));
        let (existing, recorded) = without_stale_server_fields(
            relative,
            existing.as_deref(),
            ConfigFormat::Json,
            "mcpServers",
            overlay["mcpServers"].as_object().unwrap(),
            options,
            COMMAND_AND_ARGS,
        )?;
        let merge_keys = ["mcpServers".to_owned()];
        // `mergeMinimaxMcpContent(existing, JSON.stringify({ mcpServers }))`.
        push_shared_config_file(
            files,
            self.base.platform_id,
            relative,
            overlay_json_preserving_format(existing.as_deref(), &overlay, &merge_keys),
            options,
            Some(managed_key_shape(&overlay, &merge_keys)),
            Some(recorded),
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
        let paths = b.get_target_paths(target);
        if !global {
            let instructions_path = b
                .to_target_relative_path(paths.instructions, target)
                .unwrap_or_else(|| "AGENTS.md".to_owned());
            let instructions = of_type("instruction");
            if !instructions.is_empty() {
                let parts: Vec<&str> = instructions
                    .iter()
                    .map(|r| str_field(r, "content"))
                    .collect();
                files.push(file(&instructions_path, parts.join("\n\n")));
            }
        }
        let skills_path = b
            .to_target_relative_path(paths.skills, target)
            .unwrap_or_else(|| ".minimax/skills/".to_owned());
        for r in of_type("skill") {
            let skill_md = format!("{skills_path}{}/SKILL.md", str_field(r, "name"));
            files.extend(b.emit_skill_with_auxiliary(r, &skill_md, options)?);
        }
        let (mcp_path, relative) = if global {
            (
                b.platform.global_paths.mcp.unwrap_or(MINIMAX_MCP_DISPLAY),
                MINIMAX_MCP_RELATIVE,
            )
        } else {
            (PROJECT_MCP_PATH, PROJECT_MCP_PATH)
        };
        let mcps = b.mcp_servers_for_target(resources, Some(mcp_path))?;
        if !mcps.is_empty() {
            self.push_merged_mcp_file(&mut files, &mcps, project_root, relative, options)?;
        }
        Ok(files)
    }
}
