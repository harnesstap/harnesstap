//! `src/services/host-plugin-spec-emit.ts` (`translateEmittedSpecTree`,
//! `claudeEmitDerivedPaths`) with `translatePluginVars` of
//! `src/services/agent-plugins/plugin-vars.ts`: the host copy of an Agent Plugins package, as
//! `emitHostPluginTrees` writes it. Only the emitted copy changes; the package on disk does not.
//!
//! `ensurePluginDataDir` (which creates `~/.harnesstap/plugin-data/<name>` and records it in
//! the database) is reached through [`PluginDataDirs`].
//!
//! Held (`Err`): a `plugin.json` or `mcp.json` `serde_json` refuses where `JSON.parse` may read
//! it.

use crate::runtime_modules::{HELD_PREFIX, HostPluginTreeFile};
use crate::schema_registry::{ApSchemaLookup, lookup_ap_schema};
use emit_rs::js::ordered_entries;
use serde_json::{Map, Value};

const HT_COMMANDS: &str = "com.harnesstap/commands/";
const HT_AGENTS: &str = "com.harnesstap/agents/";
const HT_HOOKS: &str = "com.harnesstap/hooks/";
const MIRRORS: [(&str, &str); 3] = [
    (HT_COMMANDS, "commands/"),
    (HT_AGENTS, "agents/"),
    (HT_HOOKS, "hooks/"),
];

/// `PluginVarTarget`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginVarTarget {
    Cursor,
    ClaudeCode,
    Absolute,
}

/// `translatePluginVars(value, target, { root, dataDir })`: every exact `${PLUGIN_ROOT}` and
/// `${PLUGIN_DATA}` replaced once, the replacement not scanned again.
pub fn translate_plugin_vars(
    value: &str,
    target: PluginVarTarget,
    root: &str,
    data_dir: &str,
) -> String {
    let mut out = String::new();
    let mut rest = value;
    loop {
        let root_at = rest.find("${PLUGIN_ROOT}");
        let data_at = rest.find("${PLUGIN_DATA}");
        let (at, is_root) = match (root_at, data_at) {
            (Some(r), Some(d)) => (r.min(d), r < d),
            (Some(r), None) => (r, true),
            (None, Some(d)) => (d, false),
            (None, None) => break,
        };
        out.push_str(&rest[..at]);
        out.push_str(match (is_root, target) {
            (true, PluginVarTarget::Cursor) => "${CURSOR_PLUGIN_ROOT}",
            (true, PluginVarTarget::ClaudeCode) => "${CLAUDE_PLUGIN_ROOT}",
            (true, PluginVarTarget::Absolute) => root,
            (false, PluginVarTarget::ClaudeCode) => "${CLAUDE_PLUGIN_DATA}",
            (false, _) => data_dir,
        });
        rest = &rest[at + "${PLUGIN_ROOT}".len()..];
    }
    out.push_str(rest);
    out
}

/// `ensurePluginDataDir(pluginName)`: the folder's path and a warning, or the message it throws
/// (a `Held:` error holds the whole translation).
pub trait PluginDataDirs {
    fn ensure(&self, plugin_name: &str) -> Result<(String, Option<String>), String>;
}

/// `TranslateEmittedSpecTreeInput.layout`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostPluginLayout {
    Cursor,
    ClaudeCode,
}

fn held_json(path: &str, message: &str) -> String {
    format!(
        "{HELD_PREFIX}host plugin tree would read {path}, which JSON.parse may read where serde_json fails ({message})"
    )
}

/// `JSON.parse`: `Ok(None)` where it throws, held where `serde_json` may refuse what it reads.
fn parse_json(path: &str, content: &str) -> Result<Option<Value>, String> {
    match serde_json::from_str::<Value>(content) {
        Ok(v) => Ok(Some(v)),
        Err(e) => {
            let message = e.to_string();
            if ["surrogate", "hex escape", "out of range", "recursion limit"]
                .iter()
                .any(|m| message.contains(m))
            {
                Err(held_json(path, &message))
            } else {
                Ok(None)
            }
        }
    }
}

/// `specManifest`: the root `plugin.json` when it names the current Agent Plugins schema.
fn spec_manifest(files: &[HostPluginTreeFile]) -> Result<Option<Map<String, Value>>, String> {
    let Some(manifest) = files
        .iter()
        .find(|f| f.relative_path == "plugin.json" && f.encoding.as_deref() != Some("base64"))
    else {
        return Ok(None);
    };
    let Some(Value::Object(parsed)) = parse_json("plugin.json", &manifest.content)? else {
        return Ok(None);
    };
    match parsed.get("$schema") {
        Some(Value::String(schema)) if lookup_ap_schema(schema) == ApSchemaLookup::Current => {
            Ok(Some(parsed))
        }
        _ => Ok(None),
    }
}

/// `translateJson`.
fn translate_json(value: &Value, target: PluginVarTarget, data_dir: &str) -> Value {
    match value {
        Value::String(s) => translate_plugin_vars(s, target, "", data_dir).into(),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|v| translate_json(v, target, data_dir))
                .collect(),
        ),
        Value::Object(map) => {
            let mut next = Map::new();
            for (key, entry) in ordered_entries(map) {
                // `next["__proto__"] = ...` is never an own key.
                if key == "__proto__" {
                    continue;
                }
                let http = target == PluginVarTarget::ClaudeCode
                    && key == "type"
                    && matches!(entry.as_str(), Some("streamable-http" | "sse"));
                let translated = if http {
                    "http".into()
                } else {
                    translate_json(entry, target, data_dir)
                };
                next.insert(key.clone(), translated);
            }
            Value::Object(next)
        }
        other => other.clone(),
    }
}

/// `claudeManifest(spec)`.
fn claude_manifest(spec: &Map<String, Value>) -> String {
    let string = |key: &str| spec.get(key).filter(|v| v.is_string()).cloned();
    let mut manifest = Map::new();
    for key in ["name", "version", "description"] {
        if let Some(v) = string(key) {
            manifest.insert(key.into(), v);
        }
    }
    if let Some(Value::Object(author)) = spec.get("author") {
        let mut a = Map::new();
        for key in ["name", "email", "url"] {
            if let Some(v @ Value::String(_)) = author.get(key) {
                a.insert(key.into(), v.clone());
            }
        }
        if !a.is_empty() {
            manifest.insert("author".into(), Value::Object(a));
        }
    }
    for key in ["homepage", "repository", "license"] {
        if let Some(v) = string(key) {
            manifest.insert(key.into(), v);
        }
    }
    if let Some(Value::Array(keywords)) = spec.get("keywords") {
        let keywords: Vec<Value> = keywords.iter().filter(|k| k.is_string()).cloned().collect();
        if !keywords.is_empty() {
            manifest.insert("keywords".into(), Value::Array(keywords));
        }
    }
    format!(
        "{}\n",
        emit_rs::json::stringify(&Value::Object(manifest), "  ")
    )
}

/// `mirrorPrefix(files, fromPrefix, toPrefix)`.
fn mirror_prefix(files: &mut Vec<HostPluginTreeFile>, from_prefix: &str, to_prefix: &str) {
    let mut additions = Vec::new();
    for file in files.iter() {
        let Some(rest) = file.relative_path.strip_prefix(from_prefix) else {
            continue;
        };
        let target = format!("{to_prefix}{rest}");
        if files.iter().any(|f| f.relative_path == target) {
            continue;
        }
        additions.push(HostPluginTreeFile {
            relative_path: target,
            ..file.clone()
        });
    }
    files.extend(additions);
}

/// `translateEmittedSpecTree(collected, { layout, pluginName })`: the files and the warnings.
pub fn translate_emitted_spec_tree(
    collected: &[HostPluginTreeFile],
    layout: HostPluginLayout,
    plugin_name: &str,
    data_dirs: &dyn PluginDataDirs,
) -> Result<(Vec<HostPluginTreeFile>, Vec<String>), String> {
    let Some(spec) = spec_manifest(collected)? else {
        return Ok((collected.to_vec(), Vec::new()));
    };
    let mut warnings = Vec::new();
    let needs_data = collected
        .iter()
        .any(|f| f.encoding.as_deref() != Some("base64") && f.content.contains("${PLUGIN_DATA}"));
    let manifest_name = match spec.get("name") {
        Some(Value::String(name)) => name.as_str(),
        _ => plugin_name,
    };
    let data_dir = if needs_data {
        match data_dirs.ensure(manifest_name) {
            Ok((path, warning)) => {
                warnings.extend(warning);
                path
            }
            // A stand-in that cannot make the folder holds the whole copy.
            Err(message) if message.starts_with(HELD_PREFIX) => return Err(message),
            Err(message) => {
                warnings.push(message);
                String::new()
            }
        }
    } else {
        String::new()
    };
    let target = match layout {
        HostPluginLayout::Cursor => PluginVarTarget::Cursor,
        HostPluginLayout::ClaudeCode => PluginVarTarget::ClaudeCode,
    };
    let mut files = collected.to_vec();

    if let Some(mcp_index) = files
        .iter()
        .position(|f| f.relative_path == "mcp.json" && f.encoding.as_deref() != Some("base64"))
    {
        match parse_json("mcp.json", &files[mcp_index].content)? {
            None => warnings.push(
                "mcp.json could not be translated for this harness and was copied as-is.".into(),
            ),
            Some(parsed) => {
                let translated = translate_json(&parsed, target, &data_dir);
                let content = format!("{}\n", emit_rs::json::stringify(&translated, "  "));
                if layout == HostPluginLayout::ClaudeCode {
                    files.remove(mcp_index);
                    let next = HostPluginTreeFile {
                        relative_path: ".mcp.json".into(),
                        content,
                        encoding: None,
                    };
                    match files.iter().position(|f| f.relative_path == ".mcp.json") {
                        Some(existing) => files[existing] = next,
                        None => files.push(next),
                    }
                    if emit_rs::json::stringify(&parsed, "").contains("\"sse\"") {
                        warnings.push(
                            "sse MCP servers are written as Claude HTTP in the emitted .mcp.json."
                                .into(),
                        );
                    }
                } else {
                    files[mcp_index].content = content;
                }
            }
        }
    }

    if layout == HostPluginLayout::ClaudeCode {
        let synthesized = HostPluginTreeFile {
            relative_path: ".claude-plugin/plugin.json".into(),
            content: claude_manifest(&spec),
            encoding: None,
        };
        match files
            .iter()
            .position(|f| f.relative_path == synthesized.relative_path)
        {
            Some(overlay) => files[overlay] = synthesized,
            None => files.push(synthesized),
        }
        for (from, to) in MIRRORS {
            mirror_prefix(&mut files, from, to);
        }
    }
    Ok((files, warnings))
}

/// `claudeEmitDerivedPaths(packageDir, packageFiles)`: the paths a Claude Code emit writes with
/// bytes of its own in the original `Set`'s order, empty when the package has no current Agent
/// Plugins manifest.
pub fn claude_emit_derived_paths(
    package_dir: &str,
    package_files: &[String],
) -> Result<Vec<String>, String> {
    let mut paths: Vec<String> = Vec::new();
    let add = |paths: &mut Vec<String>, p: String| {
        if !paths.contains(&p) {
            paths.push(p);
        }
    };
    let Ok(bytes) = std::fs::read(crate::js::join(&[package_dir, "plugin.json"])) else {
        return Ok(paths);
    };
    let content = String::from_utf8_lossy(&bytes).into_owned();
    let manifest = [HostPluginTreeFile {
        relative_path: "plugin.json".into(),
        content,
        encoding: None,
    }];
    if spec_manifest(&manifest)?.is_none() {
        return Ok(paths);
    }
    add(&mut paths, ".claude-plugin/plugin.json".into());
    if package_files.iter().any(|p| p == "mcp.json") {
        add(&mut paths, ".mcp.json".into());
    }
    for (from, to) in MIRRORS {
        for path in package_files {
            if let Some(rest) = path.strip_prefix(from) {
                add(&mut paths, format!("{to}{rest}"));
            }
        }
    }
    Ok(paths)
}
