//! How a resource is named in lists (`src/ui/resource-display.ts`, `src/ui/hook-display.ts`):
//! `resourceHumanName`, `formatResourceDisplayName` and `duplicatePluginNames`. Shared by
//! `ht resource list` and `show` and the sidecar's `GET /v1/library/inventory`.

use std::collections::{HashMap, HashSet};

use emit_rs::js::trim;
use models_rs::resource::Resource;
use regex::Regex;
use serde_json::Value;

/// `duplicatePluginNames`: trimmed plugin names listed twice or more.
pub fn duplicate_plugin_names(resources: &[Resource]) -> HashSet<String> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for r in resources.iter().filter(|r| r.resource_type == "plugin") {
        let name = trim(&r.name);
        if !name.is_empty() {
            *counts.entry(name).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .filter(|(_, n)| *n >= 2)
        .map(|(name, _)| name.to_owned())
        .collect()
}

/// `formatResourceDisplayName` with `disambiguatePlugin`.
pub fn display_name(resource: &Resource, human: &str, disambiguate: bool) -> String {
    if resource.resource_type == "instruction" || is_agents_md(resource) {
        return human.to_owned();
    }
    let ns = trim(&resource.namespace);
    if resource.resource_type == "plugin" {
        if !disambiguate {
            return human.to_owned();
        }
        let origin = trim(&resource.origin_ref);
        if origin.contains('@') {
            return origin.to_owned();
        }
    }
    if ns.is_empty() {
        human.to_owned()
    } else {
        format!("{human}@{ns}")
    }
}

/// `isAgentsMdResource`.
fn is_agents_md(resource: &Resource) -> bool {
    if resource.name == "agents-instructions" {
        return true;
    }
    let source = resource.source.replace('\\', "/");
    let source = source.trim_end_matches('/');
    !source.is_empty() && (source == "AGENTS.md" || source.ends_with("/AGENTS.md"))
}

/// `resourceHumanName`. `None` for a hook whose text is not ASCII, where JavaScript's
/// regular expressions and case mapping are not ported.
pub fn human_name(resource: &Resource) -> Option<String> {
    if resource.resource_type == "instruction" || is_agents_md(resource) {
        return Some(instruction_label(resource));
    }
    if resource.resource_type == "hook" {
        return hook_label(resource);
    }
    Some(resource.name.clone())
}

/// `formatInstructionInventoryLabel`.
fn instruction_label(resource: &Resource) -> String {
    let source = resource.source.replace('\\', "/");
    let file = source
        .split('/')
        .rfind(|p| !p.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            let name = resource.name.as_str();
            if is_agents_md(resource) {
                Some("AGENTS.md".into())
            } else if name == "claude-instructions" {
                Some("CLAUDE.md".into())
            } else if name.ends_with("-instructions") {
                Some("AGENTS.md".into())
            } else {
                None
            }
        });
    let Some(file) = file else {
        return resource.name.clone();
    };
    let ns = trim(&resource.namespace);
    let qualifier = if !ns.is_empty() && ns != "global" {
        ns
    } else {
        instruction_platform(&resource.name).unwrap_or("shared")
    };
    format!("{file} ({qualifier})")
}

/// `platformForInstructionResource`: the harness name.
fn instruction_platform(name: &str) -> Option<&'static str> {
    let prefix = name.strip_suffix("-instructions")?;
    if name == "agents-instructions" {
        return None;
    }
    let platforms = platforms_rs::get_all_platforms();
    let cli = format!("{prefix}-cli");
    let code = format!("{prefix}-code");
    let dashed = format!("{prefix}-");
    platforms
        .iter()
        .find(|p| p.id == prefix)
        .or_else(|| platforms.iter().find(|p| p.id == cli))
        .or_else(|| {
            platforms
                .iter()
                .find(|p| p.id == code || p.id.starts_with(&dashed))
        })
        .map(|p| p.name)
}

const KNOWN_HOOK_EVENTS: [&str; 11] = [
    "SessionStart",
    "SessionEnd",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "Notification",
    "PermissionRequest",
    "PreCompact",
    "Stop",
    "SubagentStop",
    "Setup",
];

const LAUNCHERS: [&str; 26] = [
    "node",
    "nodejs",
    "bun",
    "deno",
    "python",
    "python3",
    "python2",
    "bash",
    "sh",
    "zsh",
    "fish",
    "cmd",
    "cmd.exe",
    "powershell",
    "powershell.exe",
    "pwsh",
    "npx",
    "pnpm",
    "yarn",
    "bunx",
    "ts-node",
    "tsx",
    "env",
    "uvx",
    // LAUNCHER_FOLLOWERS
    "dlx",
    "exec",
];

/// A metadata string field, trimmed (`stringField`).
fn string_field<'a>(metadata: &'a Value, key: &str) -> &'a str {
    metadata.get(key).and_then(Value::as_str).map_or("", trim)
}

/// `formatHookInventoryLabel(hookDisplayInputFromResource(resource))` for a stored hook.
fn hook_label(resource: &Resource) -> Option<String> {
    // asHookMetadata: only a plain object.
    let empty = Value::Null;
    let metadata = if resource.metadata.is_object() {
        &resource.metadata
    } else {
        &empty
    };
    let event = string_field(metadata, "event");
    let script = string_field(metadata, "script");
    if ![resource.name.as_str(), &resource.content, event, script]
        .iter()
        .all(|s| s.is_ascii())
    {
        return None;
    }
    let command = if script.is_empty() {
        trim(&resource.content)
    } else {
        script
    };
    let short = command_short_token(command);
    let raw = if event.is_empty() {
        event_from_name(&resource.name)
    } else {
        Some(event.to_owned())
    };
    let event = raw
        .filter(|e| !e.is_empty())
        .map(|e| normalize_event(&e))
        .unwrap_or_default();
    Some(if short.is_empty() {
        let name = trim(&resource.name);
        if name.is_empty() {
            event
        } else {
            name.to_owned()
        }
    } else if event.is_empty() {
        short
    } else {
        format!("{event}: {short}")
    })
}

fn compact_event_key(value: &str) -> String {
    value
        .chars()
        .filter(|c| !(*c == '_' || *c == '-' || c.is_ascii_whitespace() || *c == '\x0b'))
        .collect::<String>()
        .to_ascii_lowercase()
}

fn capitalize_first(value: &str) -> String {
    let mut chars = value.chars();
    chars.next().map_or(String::new(), |c| {
        format!("{}{}", c.to_ascii_uppercase(), chars.as_str())
    })
}

/// `/[_\-\s]/` on ASCII.
fn is_separator(c: char) -> bool {
    c == '_' || c == '-' || c.is_ascii_whitespace() || c == '\x0b'
}

/// `normalizeHookEventName`.
fn normalize_event(event: &str) -> String {
    let trimmed = trim(event);
    if trimmed.is_empty() {
        return String::new();
    }
    let compact = compact_event_key(trimmed);
    if let Some(known) = KNOWN_HOOK_EVENTS
        .iter()
        .find(|e| e.to_ascii_lowercase() == compact)
    {
        return (*known).to_owned();
    }
    let mut chars = trimmed.chars();
    if chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric())
    {
        return capitalize_first(trimmed);
    }
    trimmed
        .split(is_separator)
        .filter(|p| !p.is_empty())
        .map(capitalize_first)
        .collect()
}

/// `eventFromHookResourceName`.
fn event_from_name(name: &str) -> Option<String> {
    let trimmed = trim(name);
    if trimmed.is_empty() {
        return None;
    }
    let compact = compact_event_key(trimmed);
    let mut known = KNOWN_HOOK_EVENTS;
    known.sort_by_key(|e| std::cmp::Reverse(e.len()));
    if let Some(event) = known
        .iter()
        .find(|e| compact.starts_with(&e.to_ascii_lowercase()))
    {
        return Some((*event).to_owned());
    }
    match trimmed.find(is_separator) {
        Some(dash) if dash > 0 => Some(normalize_event(&trimmed[..dash])),
        _ => Some(normalize_event(trimmed)),
    }
}

/// `stripWrappingQuotes`.
fn strip_wrapping_quotes(token: &str) -> &str {
    let quoted = |q: char| token.starts_with(q) && token.ends_with(q);
    if quoted('"') || quoted('\'') {
        token.get(1..token.len() - 1).unwrap_or("")
    } else {
        token
    }
}

/// `pathBasename`.
fn path_basename(path: &str) -> String {
    let trimmed = strip_wrapping_quotes(trim(path)).trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed
        .split(['/', '\\'])
        .rfind(|p| !p.is_empty())
        .unwrap_or(trimmed)
        .to_owned()
}

/// `hookCommandShortToken`.
fn command_short_token(command: &str) -> String {
    let trimmed = trim(command);
    if trimmed.is_empty() {
        return String::new();
    }
    // INFALLIBLE: literal patterns.
    let token_re = Regex::new(r#""([^"]*)"|'([^']*)'|(\S+)"#).expect("pattern");
    let assign_re = Regex::new(r"^\w+=").expect("pattern");
    let tokens: Vec<&str> = token_re
        .captures_iter(trimmed)
        .filter_map(|c| c.get(1).or_else(|| c.get(2)).or_else(|| c.get(3)))
        .map(|m| m.as_str())
        .filter(|t| !t.is_empty() && !assign_re.is_match(t))
        .collect();
    let Some(first) = tokens.first() else {
        return path_basename(trimmed);
    };
    tokens
        .iter()
        .find(|t| {
            !t.starts_with('-') && !LAUNCHERS.contains(&path_basename(t).to_lowercase().as_str())
        })
        .map_or_else(|| path_basename(first), |t| path_basename(t))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_short_tokens() {
        assert_eq!(
            command_short_token("FOO=1 node ./scripts/check.js --x"),
            "check.js"
        );
        assert_eq!(
            command_short_token("\"/usr/bin/python3\" -u 'a b/run.py'"),
            "run.py"
        );
        assert_eq!(command_short_token("npx -y"), "npx");
        assert_eq!(
            event_from_name("pre_tool_use-lint").as_deref(),
            Some("PreToolUse")
        );
        assert_eq!(event_from_name("on-save").as_deref(), Some("On"));
        assert_eq!(normalize_event("before_build step"), "BeforeBuildStep");
    }
}
