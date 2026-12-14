//! `src/services/kiro-hooks.ts`: Kiro hooks, one JSON file per hook under
//! `.kiro/hooks/` (or `~/.kiro/hooks/`). Each file HarnessTap writes is its own
//! owned path, so nothing here merges into or rewrites a file the user wrote.

use crate::js::{JsResult, join};
use crate::support::{file, parse_user_json, type_error};
use serde_json::{Map, Value, json};

/// `KIRO_HOOKS_PLATFORM_ID`.
pub const KIRO_HOOKS_PLATFORM_ID: &str = "kiro";

/// `KIRO_TRIGGERS`: HarnessTap events with a direct Kiro trigger (the same names).
const KIRO_TRIGGERS: [&str; 5] = [
    "PreToolUse",
    "PostToolUse",
    "Stop",
    "SessionStart",
    "SessionEnd",
];

fn is_tool_event(event: &str) -> bool {
    event == "PreToolUse" || event == "PostToolUse"
}

/// `kiroTriggerFor(hook)`: only "every tool" matchers translate for tool events.
pub fn kiro_trigger_for(hook: &Map<String, Value>) -> JsResult<Option<&'static str>> {
    let Some(trigger) = hook
        .get("event")
        .and_then(Value::as_str)
        .and_then(|event| KIRO_TRIGGERS.iter().copied().find(|t| *t == event))
    else {
        return Ok(None);
    };
    if is_tool_event(trigger) {
        let matcher = match hook.get("matcher") {
            None | Some(Value::Null) => None,
            Some(Value::String(m)) => Some(emit_rs::js::trim(m)),
            Some(_) => return Err(type_error("hook.matcher?.trim is not a function")),
        };
        if let Some(m) = matcher
            && !m.is_empty()
            && m != "*"
            && m != ".*"
        {
            return Ok(None);
        }
    }
    Ok(Some(trigger))
}

/// `safeFileName`.
fn safe_file_name(name: &str) -> String {
    let mut out = String::new();
    let mut in_run = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            out.push(c);
            in_run = false;
        } else if !in_run {
            out.push('-');
            in_run = true;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "hook".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// `emitKiroHookFiles(hooks, hooksDir)`: `hooks` are `{ ...metadata, name }` objects.
pub fn emit_kiro_hook_files(hooks: &[Map<String, Value>], hooks_dir: &str) -> JsResult<Vec<Value>> {
    let prefix = if hooks_dir.ends_with('/') {
        hooks_dir.to_owned()
    } else {
        format!("{hooks_dir}/")
    };
    let mut files = Vec::new();
    for hook in hooks {
        if hook
            .get("requires_plugin_root")
            .is_some_and(emit_rs::js::truthy)
        {
            continue;
        }
        let trigger = kiro_trigger_for(hook)?;
        let script = hook.get("script").filter(|s| emit_rs::js::truthy(s));
        let (Some(trigger), Some(script)) = (trigger, script) else {
            continue;
        };
        let name = hook.get("name").cloned().unwrap_or(Value::Null);
        let mut entry = Map::new();
        entry.insert("name".into(), name.clone());
        entry.insert("trigger".into(), trigger.into());
        if is_tool_event(trigger) {
            entry.insert("matcher".into(), "*".into());
        }
        entry.insert(
            "action".into(),
            json!({ "type": "command", "command": script }),
        );
        if let Some(timeout) = hook.get("timeout").filter(|t| t.is_number()) {
            entry.insert("timeout".into(), timeout.clone());
        }
        let Value::String(name) = name else {
            return Err(type_error("name.replace is not a function"));
        };
        let document = json!({ "version": "v1", "hooks": [entry] });
        files.push(file(
            &format!("{prefix}{}.json", safe_file_name(&name)),
            format!("{}\n", emit_rs::json::stringify(&document, "  ")),
        ));
    }
    Ok(files)
}

/// `KIRO_EVENTS_BY_TRIGGER`.
fn event_for_trigger(trigger: &str) -> Option<&'static str> {
    if trigger == "AgentSpawn" {
        return Some("SessionStart");
    }
    KIRO_TRIGGERS.iter().copied().find(|t| *t == trigger)
}

/// `scanKiroHooksDir(dirPath, displayPath)`: hook resources from the `.json` files
/// of a folder, in name order; unreadable files and entries are skipped.
pub fn scan_kiro_hooks_dir(dir_path: &str, display_path: &str) -> JsResult<Vec<Value>> {
    let Ok(entries) = std::fs::read_dir(dir_path) else {
        return Ok(Vec::new());
    };
    let mut files: Vec<String> = entries
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|f| f.ends_with(".json"))
        .collect();
    files.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    let prefix = if display_path.ends_with('/') {
        display_path.to_owned()
    } else {
        format!("{display_path}/")
    };
    let mut resources = Vec::new();
    for f in files {
        let Ok(bytes) = std::fs::read(join(&[dir_path, &f])) else {
            continue;
        };
        let path = join(&[dir_path, &f]);
        let Some(document) = parse_user_json(&String::from_utf8_lossy(&bytes), &path)? else {
            continue;
        };
        let Some(hooks) = document.get("hooks").and_then(Value::as_array) else {
            continue;
        };
        for raw in hooks {
            let (Some(raw), Some(action)) = (
                raw.as_object(),
                raw.get("action").and_then(Value::as_object),
            ) else {
                continue;
            };
            let event = raw
                .get("trigger")
                .and_then(Value::as_str)
                .and_then(event_for_trigger);
            let command = match action.get("type") {
                Some(Value::String(t)) if t == "command" => action.get("command"),
                _ => None,
            };
            let (Some(event), Some(Value::String(command))) = (event, command) else {
                continue;
            };
            let name = match raw.get("name") {
                Some(Value::String(n)) if !n.is_empty() => n.clone(),
                _ => f.strip_suffix(".json").unwrap_or(&f).to_owned(),
            };
            let mut metadata = Map::new();
            metadata.insert("event".into(), event.into());
            metadata.insert("script".into(), command.clone().into());
            if let Some(t) = raw.get("timeout").filter(|t| t.is_number()) {
                metadata.insert("timeout".into(), t.clone());
            }
            if let Some(m) = raw.get("matcher").filter(|m| m.is_string()) {
                metadata.insert("matcher".into(), m.clone());
            }
            let description = raw
                .get("description")
                .filter(|d| d.is_string())
                .cloned()
                .unwrap_or_else(|| "".into());
            resources.push(json!({
                "type": "hook",
                "name": name,
                "description": description,
                "content": command,
                "metadata": metadata,
                "source": format!("{prefix}{f}"),
            }));
        }
    }
    Ok(resources)
}
