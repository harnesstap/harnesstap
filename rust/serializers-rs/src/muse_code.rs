//! `src/platforms/muse-code.ts`: Muse Code (Meta). Project: AGENTS.md (or the first
//! non-blank instruction candidate), skills from `.agents/`, `.claude/` and `.codex/`,
//! `.muse/hooks.json`, merged event by event. Home: skills and the shared
//! `~/.config/muse/settings.json` (`schema_version`, `mcp_servers` merged entry by entry
//! and key by key, `hooks` merged event by event). A live file that does not parse is left
//! alone, with an `unreadable-config` warning.

use crate::base::{BaseSerializer, SerializeOptions, SerializerTarget};
use crate::js::{JsResult, join};
use crate::support::{COMMAND_AND_ARGS, push_hooks_config_file, without_stale_server_fields};
use crate::support::{
    file, hook_entries, hook_resource_json, key_count, push_shared_config_file, push_unseen_skills,
    read, str_field,
};
use apm_rs::hook_serialization::{
    BuildHooksJsonOptions, build_hooks_json, parse_hooks_json_content, scan_hooks_file,
};
use config_edit_rs::{managed_key_shape, overlay_json_preserving_format};
use emit_rs::js::{ordered_entries, trim, truthy};
use serde_json::{Map, Value, json};
use serializer_services_rs::managed_entries::{
    ConfigFormat, live_json_section, merge_managed_lists,
};
use serializer_services_rs::mcp_config_bridge::{
    parse_mcp_server_entry, parse_mcp_servers_document,
};

const PROJECT_INSTRUCTION_CANDIDATES: [&str; 4] = [
    "AGENTS.md",
    "CLAUDE.md",
    ".agents/AGENTS.md",
    ".claude/CLAUDE.md",
];
const PROJECT_SKILL_DIRS: [&str; 3] = [".agents/skills/", ".claude/skills/", ".codex/skills/"];
/// `GLOBAL_SKILL_DIRS`: (path under home, source).
const GLOBAL_SKILL_DIRS: [(&str, &str); 4] = [
    (".config/muse/skills", "~/.config/muse/skills"),
    (".agents/skills", "~/.agents/skills"),
    (".claude/skills", "~/.claude/skills"),
    (".codex/skills", "~/.codex/skills"),
];
const MUSE_SETTINGS_RELATIVE: &str = ".config/muse/settings.json";
const MUSE_SETTINGS_DISPLAY: &str = "~/.config/muse/settings.json";

/// `museMcpMetadata(entry)`: the bridge's reading plus `enabled`, `mode` and `framing`.
fn muse_mcp_metadata(entry: Option<&Value>) -> Option<Map<String, Value>> {
    let entry = entry?;
    let mut metadata = parse_mcp_server_entry(entry)?;
    let entry = entry.as_object()?;
    if let Some(v) = entry.get("enabled").filter(|v| v.is_boolean()) {
        metadata.insert("enabled".into(), v.clone());
    }
    for key in ["mode", "framing"] {
        if let Some(v) = entry.get(key).filter(|v| v.is_string()) {
            metadata.insert(key.into(), v.clone());
        }
    }
    Some(metadata)
}

/// `a ?? fallback` for a property read.
fn or_default(value: Option<&Value>, fallback: Value) -> Value {
    value.filter(|v| !v.is_null()).cloned().unwrap_or(fallback)
}

/// `emitMuseMcpServer(meta)`.
fn emit_muse_mcp_server(meta: Option<&Value>) -> JsResult<Map<String, Value>> {
    let enabled = or_default(read(meta, "enabled")?, Value::Bool(true));
    let mode = or_default(read(meta, "mode")?, "required".into());
    let get = |key: &str| meta.and_then(Value::as_object).and_then(|m| m.get(key));
    let has_keys = |key: &str| get(key).is_some_and(|v| truthy(v) && key_count(v) > 0);
    let mut entry = Map::new();
    if get("transport").and_then(Value::as_str) == Some("http") || get("url").is_some_and(truthy) {
        entry.insert("transport".into(), "streamable_http".into());
        entry.insert("enabled".into(), enabled);
        entry.insert("mode".into(), mode);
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
    entry.insert("transport".into(), "stdio".into());
    entry.insert("enabled".into(), enabled);
    entry.insert("mode".into(), mode);
    if let Some(command) = get("command").filter(|c| truthy(c)) {
        entry.insert("command".into(), command.clone());
    }
    entry.insert("args".into(), or_default(get("args"), json!([])));
    if has_keys("env") {
        entry.insert("env".into(), get("env").cloned().unwrap_or_default());
    }
    if let Some(Value::String(framing)) = get("framing")
        && !framing.is_empty()
    {
        entry.insert("framing".into(), framing.clone().into());
    }
    Ok(entry)
}

/// `MuseCodeSerializer`.
pub struct MuseCodeSerializer {
    pub base: BaseSerializer,
}

impl Default for MuseCodeSerializer {
    fn default() -> Self {
        Self::new()
    }
}

impl MuseCodeSerializer {
    pub fn new() -> Self {
        Self {
            base: BaseSerializer::for_platform("muse-code")
                .expect("muse-code is a registered platform"),
        }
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
                "muse-code-instructions".into(),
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
        let hooks_path = b.platform.project_paths.hooks.unwrap_or(".muse/hooks.json");
        resources.extend(
            scan_hooks_file(
                std::path::Path::new(&join(&[project_root, hooks_path])),
                hooks_path,
            )
            .into_iter()
            .map(hook_resource_json),
        );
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
        let Some(content) = b
            .read_file(&join(&[home_root, MUSE_SETTINGS_RELATIVE]))
            .filter(|c| !c.is_empty())
        else {
            return Ok(resources);
        };
        let parsed = serde_json::from_str::<Value>(&content).unwrap_or(Value::Null);
        let raw_servers = parsed.get("mcp_servers").and_then(Value::as_object);
        for (name, metadata) in parse_mcp_servers_document(&parsed) {
            let extras = muse_mcp_metadata(raw_servers.and_then(|m| m.get(&name)));
            resources.push(b.make_resource(
                "mcp_server",
                name.into(),
                "",
                MUSE_SETTINGS_DISPLAY,
                Value::Object(extras.unwrap_or(metadata.as_object().cloned().unwrap_or_default())),
                "".into(),
            ));
        }
        resources.extend(
            parse_hooks_json_content(&content, MUSE_SETTINGS_DISPLAY)
                .into_iter()
                .map(hook_resource_json),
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
        let target = options.target.unwrap_or_default();
        if target == SerializerTarget::Global {
            return self.serialize_global(resources, project_root, options);
        }
        let b = &self.base;
        let paths = b.get_target_paths(target);
        let rel = |p: Option<&str>, fallback: &str| {
            b.to_target_relative_path(p, target)
                .unwrap_or_else(|| fallback.to_owned())
        };
        let instructions_path = rel(paths.instructions, "AGENTS.md");
        let skills_path = rel(paths.skills, ".agents/skills/");
        let hooks_path = rel(paths.hooks, ".muse/hooks.json");
        let of_type = |t: &str| -> Vec<&Value> {
            resources
                .iter()
                .filter(|r| r.get("type").and_then(Value::as_str) == Some(t))
                .collect()
        };
        let mut files = Vec::new();
        let instructions = of_type("instruction");
        if !instructions.is_empty() {
            let parts: Vec<&str> = instructions
                .iter()
                .map(|r| str_field(r, "content"))
                .collect();
            files.push(file(&instructions_path, parts.join("\n\n")));
        }
        for r in of_type("skill") {
            let skill_md = format!("{skills_path}{}/SKILL.md", str_field(r, "name"));
            files.extend(b.emit_skill_with_auxiliary(r, &skill_md, options)?);
        }
        let hooks = of_type("hook");
        if !hooks.is_empty() {
            // `.muse/hooks.json` may hold the user's own hooks: merge event by event.
            let entries: Vec<Value> = hook_entries(&hooks)
                .into_iter()
                .map(Value::Object)
                .collect();
            let built = build_hooks_json(&entries, &BuildHooksJsonOptions::default())
                .as_object()
                .cloned()
                .unwrap_or_default();
            let live = b.read_file(&join(&[project_root, &hooks_path]));
            push_hooks_config_file(
                &mut files,
                b.platform_id,
                &hooks_path,
                live.as_deref(),
                &built,
                options,
            )?;
        }
        Ok(files)
    }

    fn serialize_global(
        &self,
        resources: &[Value],
        home_root: &str,
        options: &SerializeOptions,
    ) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let mut files = Vec::new();
        let skills_path = b
            .to_target_relative_path(b.platform.global_paths.skills, SerializerTarget::Global)
            .unwrap_or_else(|| ".config/muse/skills/".to_owned());
        for r in resources
            .iter()
            .filter(|r| r.get("type").and_then(Value::as_str) == Some("skill"))
        {
            let skill_md = format!("{skills_path}{}/SKILL.md", str_field(r, "name"));
            files.extend(b.emit_skill_with_auxiliary(r, &skill_md, options)?);
        }
        let mcp_path = b.platform.global_paths.mcp.unwrap_or(MUSE_SETTINGS_DISPLAY);
        let mcps = b.mcp_servers_for_target(resources, Some(mcp_path))?;
        let hooks: Vec<&Value> = resources
            .iter()
            .filter(|r| r.get("type").and_then(Value::as_str) == Some("hook"))
            .collect();
        if mcps.is_empty() && hooks.is_empty() {
            return Ok(files);
        }
        let mut overlay = Map::new();
        overlay.insert("schema_version".into(), json!(1));
        if !mcps.is_empty() {
            let mut servers = Map::new();
            for server in mcps {
                let entry = emit_muse_mcp_server(server.get("metadata"))?;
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
            overlay.insert("mcp_servers".into(), Value::Object(servers));
        }
        if !hooks.is_empty() {
            let entries: Vec<Value> = hook_entries(&hooks)
                .into_iter()
                .map(Value::Object)
                .collect();
            let document = build_hooks_json(&entries, &BuildHooksJsonOptions::default());
            overlay.insert(
                "hooks".into(),
                document.get("hooks").cloned().unwrap_or(Value::Null),
            );
        }
        let existing = b.read_file(&join(&[home_root, MUSE_SETTINGS_RELATIVE]));
        let no_servers = Map::new();
        let (existing, mut recorded) = without_stale_server_fields(
            MUSE_SETTINGS_RELATIVE,
            existing.as_deref(),
            ConfigFormat::Json,
            "mcp_servers",
            overlay
                .get("mcp_servers")
                .and_then(Value::as_object)
                .unwrap_or(&no_servers),
            options,
            COMMAND_AND_ARGS,
        )?;
        let merge_keys = ["mcp_servers".to_owned(), "hooks".to_owned()];
        let shape = managed_key_shape(&overlay, &merge_keys);
        // Each event's list is merged entry by entry. An emptied event is written as []
        // because the overlay goes through JSON.
        let no_events = Map::new();
        let (events, mut events_recorded) = merge_managed_lists(
            live_json_section(existing.as_deref(), "hooks").as_ref(),
            overlay
                .get("hooks")
                .and_then(Value::as_object)
                .unwrap_or(&no_events),
            options.managed_entry_record(MUSE_SETTINGS_RELATIVE),
            "hooks",
            Some(Value::Array(Vec::new())),
        );
        if !events.is_empty() {
            overlay.insert("hooks".into(), Value::Object(events));
        }
        recorded.append(&mut events_recorded);
        // `mergeMuseSettingsContent(existing, JSON.stringify(overlay))`: the overlay goes
        // through JSON text, which keeps every key here (no `undefined` values).
        push_shared_config_file(
            &mut files,
            b.platform_id,
            MUSE_SETTINGS_RELATIVE,
            overlay_json_preserving_format(existing.as_deref(), &overlay, &merge_keys),
            options,
            Some(shape),
            Some(recorded),
        )?;
        Ok(files)
    }
}
