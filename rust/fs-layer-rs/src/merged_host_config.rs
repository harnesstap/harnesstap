//! The port of `src/services/merged-host-config.ts`: which host configs an
//! apply merges instead of replacing or deleting, and the key-by-key merges
//! of the shared JSON configs.

use apm_rs::hook_serialization::strip_plugin_root_commands_from_hooks_object;
use config_edit_rs::{overlay_json_preserving_format, parse_json_object};
use platforms_rs::{PlatformPaths, get_all_platforms};
use serde_json::{Map, Value, json};
use serializer_services_rs::managed_entries::{live_json_section, merge_managed_lists};
use std::collections::HashSet;
use std::sync::OnceLock;

pub const CLAUDE_SETTINGS_RELATIVE: &str = ".claude/settings.json";
pub const CLAUDE_USER_JSON_RELATIVE: &str = ".claude.json";
pub const MUSE_SETTINGS_RELATIVE: &str = ".config/muse/settings.json";
pub const MINIMAX_MCP_RELATIVE: &str = ".minimax/mcp.json";

const INSTRUCTION_BASENAMES: &[&str] = &[
    "claude.md",
    "agents.md",
    "agent.md",
    "gemini.md",
    "amazonq.md",
    "conventions.md",
    "jules.md",
    ".windsurfrules",
    ".cursorrules",
    ".goosehints",
    ".rules",
    "copilot-instructions.md",
];

/// The names `MERGEABLE_FILE_RE` matches after `(^|/)`, lowercased.
const MERGEABLE_NAMES: &[&str] = &[
    "mcp.json",
    ".mcp.json",
    "mcp-config.json",
    ".mcp-config.json",
    "mcp_config.json",
    "hooks.json",
    "config.toml",
    "opencode.json",
    "settings.json",
];

/// `normalizeHostConfigPath`.
pub fn normalize_host_config_path(path: &str) -> String {
    let p = path.replace('\\', "/");
    let p = p.strip_prefix("./").unwrap_or(&p);
    p.strip_prefix("~/").unwrap_or(p).to_owned()
}

fn is_at(path: &str, relative: &str) -> bool {
    let n = normalize_host_config_path(path);
    n == relative || n.ends_with(&format!("/{relative}"))
}

/// `isClaudeSettingsPath`.
pub fn is_claude_settings_path(path: &str) -> bool {
    is_at(path, CLAUDE_SETTINGS_RELATIVE)
}

/// `isClaudeUserJsonPath`.
pub fn is_claude_user_json_path(path: &str) -> bool {
    is_at(path, CLAUDE_USER_JSON_RELATIVE)
}

/// `isMuseSettingsPath`.
pub fn is_muse_settings_path(path: &str) -> bool {
    is_at(path, MUSE_SETTINGS_RELATIVE)
}

/// `isMinimaxMcpPath`.
pub fn is_minimax_mcp_path(path: &str) -> bool {
    is_at(path, MINIMAX_MCP_RELATIVE)
}

fn add_path(paths: &mut HashSet<String>, raw: Option<&str>) {
    let Some(raw) = raw.filter(|r| !r.is_empty()) else {
        return;
    };
    let n = normalize_host_config_path(raw);
    if !n.is_empty() && !n.ends_with('/') {
        paths.insert(n);
    }
}

fn collect_group(paths: &mut HashSet<String>, group: &PlatformPaths) {
    add_path(paths, group.settings);
    add_path(paths, group.mcp);
    add_path(paths, group.hooks);
    add_path(paths, group.permissions);
    add_path(paths, group.instructions);
    add_path(paths, group.legacy_instructions);
    if let Some(alt) = &group.path_alternates {
        for p in alt.settings.unwrap_or_default() {
            add_path(paths, Some(p));
        }
        for p in alt.instructions.unwrap_or_default() {
            add_path(paths, Some(p));
        }
    }
}

fn registry_host_config_paths() -> &'static HashSet<String> {
    static PATHS: OnceLock<HashSet<String>> = OnceLock::new();
    PATHS.get_or_init(|| {
        let mut paths = HashSet::new();
        for platform in get_all_platforms() {
            collect_group(&mut paths, &platform.project_paths);
            collect_group(&mut paths, &platform.global_paths);
        }
        paths
    })
}

/// `isMergeableHostConfigPath`: shared host configs and instruction files an
/// apply merges instead of replacing or deleting.
pub fn is_mergeable_host_config_path(path: &str) -> bool {
    let normalized = normalize_host_config_path(path);
    if is_claude_settings_path(path)
        || is_claude_user_json_path(path)
        || is_muse_settings_path(path)
        || is_minimax_mcp_path(path)
    {
        return true;
    }
    let base = normalized.rsplit('/').next().unwrap_or("");
    // `MERGEABLE_FILE_RE` is `/i` without `u`: only ASCII letters fold.
    if MERGEABLE_NAMES.contains(&base.to_ascii_lowercase().as_str()) {
        return true;
    }
    // `basename.toLowerCase()`.
    if INSTRUCTION_BASENAMES.contains(&base.to_lowercase().as_str()) {
        return true;
    }
    let registry = registry_host_config_paths();
    registry.contains(&normalized)
        || registry
            .iter()
            .any(|known| normalized.ends_with(&format!("/{known}")))
}

fn merge_keys(keys: &[&str]) -> Vec<String> {
    keys.iter().map(|k| (*k).to_owned()).collect()
}

/// `mergeClaudeSettingsContent(existingRaw, generatedRaw, record, recorded)`: overlay the
/// generated Claude settings keys onto the live file; `env` and `enabledPlugins` merge key by
/// key, other live keys stay. `permissions` keeps extra live keys such as `defaultMode`, and
/// its allow/deny/ask lists are merged entry by entry; `hooks` are merged event by event, and
/// each event's list entry by entry. In a list, the user's entries are kept; an entry is
/// removed only when `record` says HarnessTap added it and HarnessTap no longer writes it.
/// What HarnessTap added this time is put in `recorded`.
pub fn merge_claude_settings_content(
    existing_raw: Option<&str>,
    generated_raw: &str,
    record: Option<&Map<String, Value>>,
    recorded: Option<&mut Map<String, Value>>,
) -> Result<String, String> {
    let Some(mut generated) = parse_json_object(generated_raw) else {
        return Ok(generated_raw.to_owned());
    };
    if let Some(Value::Object(hooks)) = generated.get("hooks") {
        let stripped = strip_plugin_root_commands_from_hooks_object(hooks);
        if stripped.is_empty() {
            generated.shift_remove("hooks");
        } else {
            generated.insert("hooks".into(), Value::Object(stripped));
        }
    }
    let permissions = match generated.get("permissions") {
        Some(Value::Object(p)) => Some(p.clone()),
        _ => None,
    };
    let mut lists = Map::new();
    for action in ["allow", "deny", "ask"] {
        if let Some(list @ Value::Array(_)) = permissions.as_ref().and_then(|p| p.get(action)) {
            lists.insert(action.to_owned(), list.clone());
        }
    }
    let (permission_section, mut permission_recorded) = merge_managed_lists(
        live_json_section(existing_raw, "permissions").as_ref(),
        &lists,
        record,
        "permissions",
        None,
    );
    if !permission_section.is_empty() {
        // `{ ...(permissions ?? {}), ...permissionLists.section }`.
        let mut next = Map::new();
        for (k, v) in permissions.iter().flat_map(emit_rs::js::ordered_entries) {
            next.insert(k.clone(), v.clone());
        }
        for (k, v) in emit_rs::js::ordered_entries(&permission_section) {
            next.insert(k.clone(), v.clone());
        }
        generated.insert("permissions".into(), Value::Object(next));
    }
    let no_events = Map::new();
    let events = match generated.get("hooks") {
        Some(Value::Object(hooks)) => hooks,
        _ => &no_events,
    };
    let (hook_section, mut hook_recorded) = merge_managed_lists(
        live_json_section(existing_raw, "hooks").as_ref(),
        events,
        record,
        "hooks",
        None,
    );
    if !hook_section.is_empty() {
        generated.insert("hooks".into(), Value::Object(hook_section));
    }
    if let Some(recorded) = recorded {
        recorded.append(&mut permission_recorded);
        recorded.append(&mut hook_recorded);
    }
    overlay_json_preserving_format(
        existing_raw,
        &generated,
        &merge_keys(&["env", "permissions", "enabledPlugins", "hooks"]),
    )
}

/// `mergeClaudeUserJsonContent`: overlay `mcpServers` onto `~/.claude.json`,
/// keeping every other key; a live file that does not parse is refused.
pub fn merge_claude_user_json_content(
    existing_raw: Option<&str>,
    generated_raw: &str,
) -> Result<String, String> {
    let Some(generated) = parse_json_object(generated_raw) else {
        return Ok(existing_raw.unwrap_or(generated_raw).to_owned());
    };
    overlay_json_preserving_format(existing_raw, &generated, &merge_keys(&["mcpServers"]))
}

/// `mergeMuseSettingsContent`: `schema_version: 1` first, `mcp_servers` key by key.
pub fn merge_muse_settings_content(
    existing_raw: Option<&str>,
    generated_raw: &str,
) -> Result<String, String> {
    let Some(generated) = parse_json_object(generated_raw) else {
        return Ok(generated_raw.to_owned());
    };
    let mut overlay = Map::new();
    overlay.insert("schema_version".into(), json!(1));
    // Spread defines own keys, `__proto__` included.
    for (k, v) in emit_rs::js::ordered_entries(&generated) {
        overlay.insert(k.clone(), v.clone());
    }
    overlay_json_preserving_format(existing_raw, &overlay, &merge_keys(&["mcp_servers"]))
}

/// `mergeMinimaxMcpContent`: `mcpServers` key by key.
pub fn merge_minimax_mcp_content(
    existing_raw: Option<&str>,
    generated_raw: &str,
) -> Result<String, String> {
    let Some(generated) = parse_json_object(generated_raw) else {
        return Ok(generated_raw.to_owned());
    };
    overlay_json_preserving_format(existing_raw, &generated, &merge_keys(&["mcpServers"]))
}
