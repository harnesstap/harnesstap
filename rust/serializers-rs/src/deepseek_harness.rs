//! `src/platforms/deepseek-harness.ts` and `deepseek-harness-home.ts`: DeepSeek Harness, with
//! the plugin pins of `listDshBundlePluginPinInputs` (`src/plugins/providers/deepseek-harness.ts`).
//! Project: `AGENTS.md` (and `CLAUDE.md`, `AGENTS.local.md`, `CLAUDE.local.md` when scanned),
//! skills under `.dsh/skills/` and `.agents/skills/`, and hooks in `.dsh/hooks/*.json`. Home:
//! `$DSH_HOME` (`~/.dsh` when unset or blank), which must sit inside the home root for apply.
//!
//! `cordis.patch.yml` keeps every operation of the user's: only the insert items whose `id`
//! starts with `harnesstap-` are replaced, and an insert operation left empty is dropped.
//! `settings.yaml` keeps every key and gets the default model and permission preset merged in.
//! Both keep the user's comments and layout where the editor can.
//!
//! A merge into a file that reads an alias keeps the original's shared objects: a collection
//! the merged value still reaches at two paths is written with an anchor, as the original's
//! `stringifyYaml` does.
//!
//! Held: a YAML source `yaml-rs` may not read as the original does (`.inf` or `.nan`, a shape
//! the original refuses, one `parse` does not support, or an alias inside the node it names,
//! whose value is circular) in a file this scans or merges; a merge into a file that does not
//! parse (the original's error quotes its own parser message); and a plugin `package.json`
//! that `serde_json` refuses where `JSON.parse` may not.

use crate::base::{BaseSerializer, SerializeOptions, SerializerTarget};
use crate::goose::readdir;
use crate::js::{JsResult, join, relative};
use crate::support::{
    HELD_PREFIX, file, hook_entries, hook_resource_json, key_count, str_field, type_error,
};
use apm_rs::hook_serialization::{BuildHooksJsonOptions, build_hooks_json, scan_hooks_file};
use emit_rs::js::{ordered_entries, to_string, trim, truthy};
use serde_json::{Map, Value, json};
use yaml_rs::YamlError;

const PROJECT_INSTRUCTION_CANDIDATES: [&str; 4] = [
    "AGENTS.md",
    "CLAUDE.md",
    "AGENTS.local.md",
    "CLAUDE.local.md",
];
const PERSONA_PLUGIN_NAME: &str = "@deepseek-ai/dsh-persona";
const LEGAL_PERMISSION_PRESETS: [&str; 2] = ["workspace-write", "danger-full-access"];
const HARNESSTAP_PATCH_PREFIX: &str = "harnesstap-";
const MCP_CLIENT_PLUGIN_NAME: &str = "@deepseek-ai/dsh-mcp-client";
const HOOKS_CLAUDE_CODE_PLUGIN_NAME: &str = "@deepseek-ai/dsh-hooks-claude-code";

fn held(message: String) -> String {
    format!("{HELD_PREFIX}deepseek-harness {message}")
}

fn held_yaml(path: &str, error: &YamlError) -> String {
    held(format!(
        "would read {path} where this port may not match the original ({error})"
    ))
}

/// `parse(content)` in a `try`: `Ok(None)` where the original's `parse` throws, held where
/// this port may read it differently.
fn parse_or_skip(path: &str, content: &str) -> JsResult<Option<Value>> {
    if let Some(e) = yaml_rs::unsupported_source(content) {
        return Err(held_yaml(path, &e));
    }
    match yaml_rs::parse(content) {
        Ok(value) => Ok(Some(value)),
        Err(YamlError::Parse { .. }) => Ok(None),
        Err(e @ YamlError::Unsupported(_)) => Err(held_yaml(path, &e)),
    }
}

/// `parseYamlDocument(existing, label)` for a merge: the value, held where the original throws
/// (its message quotes its own parser), with the paths at which it reaches one collection
/// more than once (an alias): one object in the original, written with an anchor where the
/// merged value still reaches it twice.
fn parse_for_merge(path: &str, content: &str) -> JsResult<(Value, yaml_rs::SharedGroups)> {
    let Some(value) = parse_or_skip(path, content)? else {
        return Err(held(format!(
            "would fail on {path} with the original parser's message"
        )));
    };
    let groups = if yaml_rs::has_alias(content) {
        yaml_rs::parse_shared(content)
            .map_err(|e| held_yaml(path, &e))?
            .1
    } else {
        Vec::new()
    };
    Ok((value, groups))
}

/// The groups with each path moved by `to` (`None`: the merge made that object, or one that
/// holds it, anew).
fn remap(
    groups: yaml_rs::SharedGroups,
    to: impl Fn(&[yaml_rs::PathStep]) -> Option<Vec<yaml_rs::PathStep>>,
) -> yaml_rs::SharedGroups {
    groups
        .into_iter()
        .map(|group| group.iter().filter_map(|p| to(p)).collect())
        .collect()
}

/// `stringifyYaml` of `deepseek-harness-home.ts`.
fn stringify_yaml(value: &Value) -> String {
    emit_rs::yaml::stringify_default_quoting_whitespace(value)
}

/// `editYamlPreservingComments(existing, next, stringifyYaml, () => stringifyYaml(next))`, with
/// the collections `next` reaches at the paths of each group being one object, and the keys at
/// `undefined` holding `undefined` (a placeholder here, which `stringifyYaml` leaves out).
fn edit_preserving(
    path: &str,
    existing: &str,
    next: &Value,
    undefined: &[Vec<yaml_rs::PathStep>],
    groups: &yaml_rs::SharedGroups,
) -> JsResult<String> {
    let mut written = next.clone();
    for at in undefined {
        if let Some((yaml_rs::PathStep::Key(key), parent)) = at.split_last()
            && let Some(Value::Object(map)) = get_at_mut(&mut written, parent)
        {
            map.shift_remove(key);
        }
    }
    yaml_rs::edit_yaml_preserving_comments_with(
        existing,
        next,
        undefined,
        groups,
        &|v, g| emit_rs::yaml::stringify_default_quoting_whitespace_shared(v, g),
        &|| emit_rs::yaml::stringify_default_quoting_whitespace_shared(&written, groups),
    )
    .map_err(|e| held_yaml(path, &e))
}

fn get_at_mut<'a>(value: &'a mut Value, path: &[yaml_rs::PathStep]) -> Option<&'a mut Value> {
    path.iter().try_fold(value, |at, step| match (step, at) {
        (yaml_rs::PathStep::Key(k), Value::Object(map)) => map.get_mut(k),
        (yaml_rs::PathStep::Index(i), Value::Array(items)) => items.get_mut(*i),
        _ => None,
    })
}

/// `!existing || existing.trim().length === 0`.
fn blank(existing: Option<&str>) -> bool {
    existing.is_none_or(|e| trim(e).is_empty())
}

/// `sanitizePresetId`.
pub fn sanitize_preset_id(name: &str) -> String {
    let lower = name.to_lowercase();
    let mut slug = String::new();
    let mut in_run = false;
    for c in lower.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
            in_run = false;
        } else if !in_run {
            slug.push('-');
            in_run = true;
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        "agent".into()
    } else {
        slug.into()
    }
}

/// `MCP_SERVER_NAME_RE.test(name)`: `/^[A-Za-z0-9_-]{1,32}$/`.
fn valid_server_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `value.length > 0` for a property read: arrays and strings by length, an object by its
/// own `length` property compared as JavaScript does (`[5] > 0`, `"3" > 0`); any other value
/// has none.
fn length_positive(value: &Value) -> bool {
    match value {
        Value::Array(items) => !items.is_empty(),
        Value::String(s) => !s.is_empty(),
        Value::Object(map) => map
            .get("length")
            .is_some_and(|l| emit_rs::js::to_number(l) > 0.0),
        _ => false,
    }
}

/// `Cannot read properties of <null|undefined> (reading '<key>')` for a missing metadata.
fn missing_read(value: Option<&Value>, key: &str) -> Option<String> {
    let shown = match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(_) => return None,
    };
    Some(type_error(format!(
        "Cannot read properties of {shown} (reading '{key}')"
    )))
}

/// `mcpResourceToInsertItem(serverName, metadata)`.
fn mcp_resource_to_insert_item(
    server_name: Option<&Value>,
    metadata: Option<&Value>,
) -> JsResult<Option<Value>> {
    let shown = server_name.map_or_else(|| "undefined".to_owned(), to_string);
    if !valid_server_name(&shown) {
        return Ok(None);
    }
    if let Some(e) = missing_read(metadata, "transport") {
        return Err(e);
    }
    let meta = metadata.and_then(Value::as_object);
    let get = |key: &str| meta.and_then(|m| m.get(key));
    let mut config = Map::new();
    if let Some(name) = server_name {
        config.insert("serverName".into(), name.clone());
    }
    let url = get("url").filter(|u| truthy(u));
    if get("transport").and_then(Value::as_str) == Some("http") || url.is_some() {
        config.insert("transport".into(), "streamable-http".into());
        if let Some(url) = url {
            config.insert("url".into(), url.clone());
        }
        if let Some(headers) = get("headers").filter(|h| truthy(h) && key_count(h) > 0) {
            config.insert("headers".into(), headers.clone());
        }
    } else {
        config.insert("transport".into(), "stdio".into());
        if let Some(command) = get("command").filter(|c| truthy(c)) {
            config.insert("command".into(), command.clone());
        }
        if let Some(args) = get("args").filter(|a| truthy(a) && length_positive(a)) {
            config.insert("args".into(), args.clone());
        }
        if let Some(env) = get("env").filter(|e| truthy(e) && key_count(e) > 0) {
            config.insert("env".into(), env.clone());
        }
    }
    Ok(Some(json!({
        "id": format!("{HARNESSTAP_PATCH_PREFIX}mcp-{shown}"),
        "name": MCP_CLIENT_PLUGIN_NAME,
        "config": config,
    })))
}

/// `isHarnessTapInsert`.
fn is_harnesstap_insert(item: &Value) -> bool {
    item.get("id")
        .and_then(Value::as_str)
        .is_some_and(|id| item.is_object() && id.starts_with(HARNESSTAP_PATCH_PREFIX))
}

/// `mergeCordisPatch(existing, rows)`.
fn merge_cordis_patch(path: &str, existing: Option<&str>, rows: Vec<Value>) -> JsResult<String> {
    let existing = match existing {
        Some(e) if !blank(Some(e)) => e,
        _ => {
            let value = if rows.is_empty() {
                json!([])
            } else {
                json!([{ "insert": rows }])
            };
            return Ok(stringify_yaml(&value));
        }
    };
    let (Value::Array(parsed), groups) = parse_for_merge(path, existing)? else {
        return Err(
            "Error: Invalid cordis.patch.yml: expected a YAML list of patch operations".into(),
        );
    };
    // Where each live operation went: the same object at a new position, a new operation
    // (`{ ...op, insert: kept }`) whose kept items move to their new positions, or nowhere.
    enum Moved {
        Same(usize),
        Rebuilt(usize, Vec<Option<usize>>),
        Dropped,
    }
    let mut moved = Vec::new();
    let mut next_ops = Vec::new();
    for op in parsed {
        let insert = match &op {
            Value::Object(map) => match map.get("insert") {
                Some(Value::Array(items)) => items,
                _ => {
                    moved.push(Moved::Same(next_ops.len()));
                    next_ops.push(op);
                    continue;
                }
            },
            _ => {
                moved.push(Moved::Same(next_ops.len()));
                next_ops.push(op);
                continue;
            }
        };
        let mut positions = Vec::new();
        let mut kept = Vec::new();
        for item in insert {
            if is_harnesstap_insert(item) {
                positions.push(None);
            } else {
                positions.push(Some(kept.len()));
                kept.push(item.clone());
            }
        }
        if kept.is_empty() {
            moved.push(Moved::Dropped);
        } else {
            moved.push(Moved::Rebuilt(next_ops.len(), positions));
            let mut next = op.as_object().cloned().unwrap_or_default();
            next.insert("insert".into(), Value::Array(kept));
            next_ops.push(Value::Object(next));
        }
    }
    if !rows.is_empty() {
        next_ops.push(json!({ "insert": rows }));
    }
    use yaml_rs::PathStep::{Index, Key};
    let groups = remap(groups, |p| {
        let (Some(Index(i)), rest) = (p.first(), p.get(1..).unwrap_or_default()) else {
            return None;
        };
        let (at, rest) = match (&moved[*i], rest) {
            (Moved::Same(j), rest) => (vec![Index(*j)], rest),
            (Moved::Rebuilt(j, positions), [Key(k), Index(n), rest @ ..]) if k == "insert" => {
                (vec![Index(*j), Key(k.clone()), Index(positions[*n]?)], rest)
            }
            (Moved::Rebuilt(j, _), [Key(k), rest @ ..]) if k != "insert" => {
                (vec![Index(*j), Key(k.clone())], rest)
            }
            _ => return None,
        };
        Some([at, rest.to_vec()].concat())
    });
    edit_preserving(path, existing, &Value::Array(next_ops), &[], &groups)
}

/// The string entries of a mapping (`Object.fromEntries(Object.entries(v).filter(...))`).
fn string_entries(value: Option<&Value>) -> Option<Value> {
    let Some(Value::Object(map)) = value else {
        return None;
    };
    Some(Value::Object(
        ordered_entries(map)
            .into_iter()
            .filter(|(_, v)| v.is_string())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    ))
}

/// `mcpMetadataFromConfig(config)`, with `undefined` fields left out as `JSON.stringify` does.
fn mcp_metadata_from_config(config: &Map<String, Value>) -> Value {
    let mut m = Map::new();
    let transport = if config.get("transport").and_then(Value::as_str) == Some("streamable-http") {
        "http"
    } else {
        "stdio"
    };
    m.insert("transport".into(), transport.into());
    if let Some(command @ Value::String(_)) = config.get("command") {
        m.insert("command".into(), command.clone());
    }
    if let Some(Value::Array(args)) = config.get("args") {
        let args: Vec<Value> = args.iter().filter(|a| a.is_string()).cloned().collect();
        m.insert("args".into(), Value::Array(args));
    }
    if let Some(url @ Value::String(_)) = config.get("url") {
        m.insert("url".into(), url.clone());
    }
    if let Some(env) = string_entries(config.get("env")) {
        m.insert("env".into(), env);
    }
    if let Some(headers) = string_entries(config.get("headers")) {
        m.insert("headers".into(), headers);
    }
    Value::Object(m)
}

/// `collectMcpItems(node, acc, source)`.
fn collect_mcp_items(node: &Value, acc: &mut Vec<Value>, source: &str) {
    match node {
        Value::Array(items) => {
            for item in items {
                collect_mcp_items(item, acc, source);
            }
        }
        Value::Object(map) => {
            if let Some(insert @ Value::Array(_)) = map.get("insert") {
                collect_mcp_items(insert, acc, source);
                return;
            }
            if map.get("name").and_then(Value::as_str) != Some(MCP_CLIENT_PLUGIN_NAME) {
                return;
            }
            let Some(Value::Object(config)) = map.get("config") else {
                return;
            };
            let Some(server_name) = config
                .get("serverName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return;
            };
            acc.push(json!({
                "type": "mcp_server",
                "name": server_name,
                "description": "",
                "content": "",
                "metadata": mcp_metadata_from_config(config),
                "source": source,
            }));
        }
        _ => {}
    }
}

/// `parseSettingsResources(parsed, source)` once parsed.
fn settings_resources(parsed: Option<&Value>, source: &str) -> Vec<Value> {
    let Some(Value::Object(parsed)) = parsed else {
        return Vec::new();
    };
    let mut resources = Vec::new();
    if let Some(Value::Object(section)) = parsed.get("agent-default-model")
        && let Some(model @ Value::String(_)) = section.get("model")
    {
        let mut metadata = Map::new();
        metadata.insert("model".into(), model.clone());
        if let Some(provider @ Value::String(_)) = section.get("provider") {
            metadata.insert("provider".into(), provider.clone());
        }
        resources.push(json!({
            "type": "model_config",
            "name": "default",
            "description": "",
            "content": "",
            "metadata": metadata,
            "source": source,
        }));
    }
    if let Some(Value::Object(permission)) = parsed.get("permission")
        && let Some(preset @ Value::String(_)) = permission.get("defaultPreset")
    {
        resources.push(json!({
            "type": "permission",
            "name": "default",
            "description": "",
            "content": "",
            "metadata": { "action": "allow", "pattern": preset },
            "source": source,
        }));
    }
    resources
}

/// `SettingsOverlay`: the model (`model` and `provider` as read, `None` for `undefined`) and
/// the permission preset.
struct SettingsOverlay<'a> {
    model: Option<(Option<&'a Value>, Option<&'a Value>)>,
    permission_preset: Option<&'a str>,
}

/// `mergeSettingsYaml(existing, overlay)`.
fn merge_settings_yaml(
    path: &str,
    existing: Option<&str>,
    overlay: &SettingsOverlay<'_>,
) -> JsResult<String> {
    let live = existing.filter(|e| !blank(Some(e)));
    let (mut doc, mut groups) = match live {
        Some(existing) => match parse_for_merge(path, existing)? {
            (Value::Object(map), groups) => (map, groups),
            _ => return Err("Error: Invalid settings.yaml: expected a YAML mapping".into()),
        },
        None => (Map::new(), Vec::new()),
    };
    // `{ ...previous, key: value }` at `name`: a new mapping. The values it keeps from a live
    // mapping are the same objects; the keys it sets are new values. (Below a live value that
    // is not a mapping, the paths step into a sequence and never reach the new mapping.)
    let mut spread_at = |name: &str, keys: &[&str]| {
        use yaml_rs::PathStep::Key;
        let at = [Key(name.to_owned())];
        let set: Vec<[yaml_rs::PathStep; 2]> = keys
            .iter()
            .map(|k| [Key(name.to_owned()), Key((*k).to_owned())])
            .collect();
        groups = remap(std::mem::take(&mut groups), |p| {
            (p != at && !set.iter().any(|k| p.starts_with(k))).then(|| p.to_vec())
        });
    };
    let mut undefined = Vec::new();
    if let Some((model, provider)) = overlay.model {
        spread_at("agent-default-model", &["provider", "model"]);
        let mut next = match doc.get("agent-default-model") {
            Some(Value::Object(previous)) => previous.clone(),
            _ => Map::new(),
        };
        let provider = provider
            .filter(|p| !p.is_null())
            .cloned()
            .unwrap_or_else(|| "deepseek".into());
        next.insert("provider".into(), provider);
        // `model: undefined` is an own key in the original, in the live key's place or last:
        // its editor counts it, and `stringifyYaml` leaves it out.
        next.insert("model".into(), model.cloned().unwrap_or(Value::Null));
        if model.is_none() {
            undefined.push(vec![
                yaml_rs::PathStep::Key("agent-default-model".into()),
                yaml_rs::PathStep::Key("model".into()),
            ]);
        }
        doc.insert("agent-default-model".into(), Value::Object(next));
    }
    if let Some(preset) = overlay.permission_preset {
        spread_at("permission", &["defaultPreset"]);
        let mut next = match doc.get("permission") {
            Some(Value::Object(previous)) => previous.clone(),
            _ => Map::new(),
        };
        next.insert("defaultPreset".into(), preset.into());
        doc.insert("permission".into(), Value::Object(next));
    }
    let doc = Value::Object(doc);
    match live {
        Some(existing) => edit_preserving(path, existing, &doc, &undefined, &groups),
        None => {
            let mut doc = doc;
            if !undefined.is_empty()
                && let Some(Value::Object(model)) = doc.get_mut("agent-default-model")
            {
                model.shift_remove("model");
            }
            Ok(stringify_yaml(&doc))
        }
    }
}

/// `personaTextFromCordis(content)`.
fn persona_text_from_cordis(path: &str, content: &str) -> JsResult<Option<Value>> {
    let Some(Value::Array(items)) = parse_or_skip(path, content)? else {
        return Ok(None);
    };
    for item in items {
        if item.get("name").and_then(Value::as_str) != Some(PERSONA_PLUGIN_NAME) {
            continue;
        }
        let Some(Value::Object(config)) = item.get("config") else {
            continue;
        };
        if let Some(text @ Value::String(_)) = config.get("text") {
            return Ok(Some(text.clone()));
        }
    }
    Ok(None)
}

/// `presetDescription(content)`.
fn preset_description(path: &str, content: Option<&str>) -> JsResult<String> {
    let Some(content) = content.filter(|c| !c.is_empty()) else {
        return Ok(String::new());
    };
    Ok(match parse_or_skip(path, content)? {
        Some(Value::Object(parsed)) => match parsed.get("description") {
            Some(Value::String(d)) => d.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    })
}

/// `instructionResourceName(path)`.
fn instruction_resource_name(path: &str) -> String {
    if path == "AGENTS.md" {
        return "deepseek-harness-instructions".into();
    }
    format!("{}-instructions", path.strip_suffix(".md").unwrap_or(path))
}

/// `hooksOutputPath(hooksPath)`.
fn hooks_output_path(hooks_path: &str) -> String {
    if hooks_path.ends_with('/') {
        format!("{hooks_path}harnesstap.json")
    } else {
        hooks_path.to_owned()
    }
}

/// `instructions.map((r) => r.content).join("\n\n")`.
fn joined_contents(instructions: &[&Value]) -> String {
    instructions
        .iter()
        .map(|r| match r.get("content") {
            None | Some(Value::Null) => String::new(),
            Some(content) => to_string(content),
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// `JSON.stringify(buildHooksJson(hooks...), null, 2)`.
fn hooks_json(hooks: &[&Value]) -> String {
    let entries: Vec<Value> = hook_entries(hooks).into_iter().map(Value::Object).collect();
    emit_rs::json::stringify(
        &build_hooks_json(&entries, &BuildHooksJsonOptions::default()),
        "  ",
    )
}

/// `JSON.parse` of a plugin `package.json` (`readJson`): `None` where it throws, held where
/// `serde_json` refuses a text `JSON.parse` may read (a lone surrogate escape, a number out of
/// the double range, deep nesting).
fn read_package_json(path: &str, content: &str) -> JsResult<Option<Value>> {
    match serde_json::from_str::<Value>(content) {
        Ok(value) => Ok(Some(value)),
        Err(e) => {
            let message = e.to_string();
            if ["surrogate", "hex escape", "out of range", "recursion limit"]
                .iter()
                .any(|m| message.contains(m))
            {
                Err(held(format!(
                    "would read {path}, which JSON.parse may read where serde_json fails ({message})"
                )))
            } else {
                Ok(None)
            }
        }
    }
}

/// The native serializer for DeepSeek Harness.
pub struct DeepSeekHarnessSerializer {
    pub base: BaseSerializer,
    /// `process.env.DSH_HOME` as the original reads it at each call.
    dsh_home_env: Option<String>,
}

impl Default for DeepSeekHarnessSerializer {
    fn default() -> Self {
        Self::new()
    }
}

impl DeepSeekHarnessSerializer {
    /// A serializer that reads `DSH_HOME` from the environment.
    pub fn new() -> Self {
        Self::with_dsh_home_env(std::env::var("DSH_HOME").ok())
    }

    /// A serializer that reads `dsh_home_env` as `process.env.DSH_HOME`.
    pub fn with_dsh_home_env(dsh_home_env: Option<String>) -> Self {
        Self {
            base: BaseSerializer::for_platform("deepseek-harness")
                .expect("deepseek-harness is a registered platform"),
            dsh_home_env,
        }
    }

    /// `resolveDshHome(homeRoot)`.
    pub fn resolve_dsh_home(&self, home_root: &str) -> String {
        match self.dsh_home_env.as_deref().map(trim) {
            Some(from_env) if !from_env.is_empty() => from_env.to_owned(),
            _ => join(&[home_root, ".dsh"]),
        }
    }

    /// `scanHooksDir(fullPath, displayPath)`.
    fn scan_hooks_dir(&self, full_path: &str, display_path: &str) -> Vec<Value> {
        let prefix = if display_path.ends_with('/') {
            display_path.to_owned()
        } else {
            format!("{display_path}/")
        };
        let mut resources = Vec::new();
        for name in self.base.list_dir(full_path) {
            if !name.ends_with(".json") {
                continue;
            }
            resources.extend(
                scan_hooks_file(
                    std::path::Path::new(&join(&[full_path, &name])),
                    &format!("{prefix}{name}"),
                )
                .into_iter()
                .map(hook_resource_json),
            );
        }
        resources
    }

    /// `scan`.
    pub fn scan(&self, project_root: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let mut resources = Vec::new();
        let mut seen_skill_names = Vec::new();
        let mut seen_instruction_content: Vec<String> = Vec::new();
        for candidate in PROJECT_INSTRUCTION_CANDIDATES {
            let Some(content) = b
                .read_file(&join(&[project_root, candidate]))
                .filter(|c| !c.is_empty())
            else {
                continue;
            };
            let trimmed = trim(&content);
            if trimmed.is_empty() || seen_instruction_content.iter().any(|s| s == trimmed) {
                continue;
            }
            seen_instruction_content.push(trimmed.to_owned());
            resources.push(b.make_resource(
                "instruction",
                instruction_resource_name(candidate).into(),
                &content,
                candidate,
                json!({}),
                "".into(),
            ));
        }
        let paths = &b.platform.project_paths;
        let skills_path = paths.skills.unwrap_or(".dsh/skills/");
        let found = b.scan_skills_dir(project_root, skills_path)?;
        b.append_unique_skills(&mut resources, &mut seen_skill_names, found);
        for alternate in paths
            .path_alternates
            .as_ref()
            .and_then(|a| a.skills)
            .unwrap_or_default()
        {
            let found = b.scan_skills_dir(project_root, alternate)?;
            b.append_unique_skills(&mut resources, &mut seen_skill_names, found);
        }
        let hooks_path = paths.hooks.unwrap_or(".dsh/hooks/");
        resources.extend(self.scan_hooks_dir(&join(&[project_root, hooks_path]), hooks_path));
        Ok(resources)
    }

    /// `scanGlobal`.
    pub fn scan_global(&self, home_root: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let dsh_home = self.resolve_dsh_home(home_root);
        let mut resources = Vec::new();

        if let Some(instructions) = b.read_file(&join(&[&dsh_home, "AGENTS.md"]))
            && !trim(&instructions).is_empty()
        {
            resources.push(b.make_resource(
                "instruction",
                "deepseek-harness-instructions".into(),
                &instructions,
                "~/.dsh/AGENTS.md",
                json!({}),
                "".into(),
            ));
        }

        resources.extend(
            b.scan_skills_dir_at(&join(&[&dsh_home, "skills"]), "~/.dsh/skills")?
                .into_iter()
                .filter(|r| r.get("type").and_then(Value::as_str) == Some("skill")),
        );

        let patch_path = join(&[&dsh_home, "cordis.patch.yml"]);
        if let Some(content) = b.read_file(&patch_path).filter(|c| !c.is_empty())
            && let Some(parsed) = parse_or_skip(&patch_path, &content)?
        {
            collect_mcp_items(&parsed, &mut resources, "~/.dsh/cordis.patch.yml");
        }

        resources.extend(self.scan_hooks_dir(&join(&[&dsh_home, "hooks"]), "~/.dsh/hooks/"));

        let settings_path = join(&[&dsh_home, "settings.yaml"]);
        if let Some(content) = b.read_file(&settings_path).filter(|c| !c.is_empty()) {
            let parsed = parse_or_skip(&settings_path, &content)?;
            resources.extend(settings_resources(parsed.as_ref(), "~/.dsh/settings.yaml"));
        }

        let presets_root = join(&[&dsh_home, ".agent-presets"]);
        for entry in b.list_dir(&presets_root) {
            let preset_dir = join(&[&presets_root, &entry]);
            if !b.is_directory(&preset_dir) {
                continue;
            }
            let preset_path = join(&[&preset_dir, "preset.yml"]);
            let description =
                preset_description(&preset_path, b.read_file(&preset_path).as_deref())?;
            let cordis_path = join(&[&preset_dir, "agent.cordis.yml"]);
            let persona = match b.read_file(&cordis_path).filter(|c| !c.is_empty()) {
                Some(content) => persona_text_from_cordis(&cordis_path, &content)?,
                None => None,
            };
            let content = match &persona {
                Some(Value::String(text)) => text.clone(),
                _ => description.clone(),
            };
            resources.push(b.make_resource(
                "agent",
                entry.clone().into(),
                &content,
                &format!("~/.dsh/.agent-presets/{entry}"),
                json!({}),
                description.into(),
            ));
        }

        resources.extend(self.plugin_pin_inputs(&dsh_home)?);
        Ok(resources)
    }

    /// `listDshBundlePluginPinInputs(homeRoot)`, from the resolved `$DSH_HOME`.
    fn plugin_pin_inputs(&self, dsh_home: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let node_modules = join(&[dsh_home, "profiles", "web", "node_modules"]);
        if !b.is_directory(&node_modules) {
            return Ok(Vec::new());
        }
        let mut dirs = Vec::new();
        for entry in readdir(&node_modules)? {
            if entry.starts_with('.') {
                continue;
            }
            let entry_path = join(&[&node_modules, &entry]);
            if !b.is_directory(&entry_path) {
                continue;
            }
            if entry.starts_with('@') {
                for nested in readdir(&entry_path)? {
                    if nested.starts_with('.') {
                        continue;
                    }
                    let nested_path = join(&[&entry_path, &nested]);
                    if b.is_directory(&nested_path) {
                        dirs.push(nested_path);
                    }
                }
                continue;
            }
            dirs.push(entry_path);
        }
        let mut pins = Vec::new();
        for install_path in dirs {
            let package_path = join(&[&install_path, "package.json"]);
            let Some(content) = b.read_file(&package_path) else {
                continue;
            };
            let Some(Value::Object(pkg)) = read_package_json(&package_path, &content)? else {
                continue;
            };
            let patch = pkg
                .get("dsh")
                .and_then(|d| d.get("bundle"))
                .and_then(|bundle| bundle.get("patch"));
            if !matches!(patch, Some(Value::String(_))) {
                continue;
            }
            let Some(name) = pkg
                .get("name")
                .and_then(Value::as_str)
                .filter(|n| !n.is_empty())
            else {
                continue;
            };
            let description = pkg
                .get("description")
                .filter(|d| !d.is_null())
                .cloned()
                .unwrap_or_else(|| "".into());
            pins.push(json!({
                "type": "plugin",
                "name": name,
                "description": description,
                "content": "{}",
                "metadata": {
                    "source_kind": "local",
                    "sync_status": "never_synced",
                    "portable": "reference",
                },
                "source": "~/.dsh/profiles/web/",
                "origin_kind": "manual",
                "origin_ref": name,
            }));
        }
        Ok(pins)
    }

    /// `serialize`.
    pub fn serialize(
        &self,
        resources: &[Value],
        project_root: &str,
        options: &SerializeOptions,
    ) -> JsResult<Vec<Value>> {
        let target = options.target.unwrap_or(SerializerTarget::Project);
        if target == SerializerTarget::Global {
            return self.serialize_global(resources, project_root, options);
        }
        let b = &self.base;
        let paths = b.get_target_paths(target);
        let instructions_path = b
            .to_target_relative_path(paths.instructions, target)
            .unwrap_or_else(|| "AGENTS.md".into());
        let skills_path = b
            .to_target_relative_path(paths.skills, target)
            .unwrap_or_else(|| ".dsh/skills/".into());
        let hooks_path = b
            .to_target_relative_path(paths.hooks, target)
            .unwrap_or_else(|| ".dsh/hooks/".into());
        let of_type = |t: &str| -> Vec<&Value> {
            resources
                .iter()
                .filter(|r| r.get("type").and_then(Value::as_str) == Some(t))
                .collect()
        };
        let mut files = Vec::new();
        let instructions = of_type("instruction");
        if !instructions.is_empty() {
            files.push(file(&instructions_path, joined_contents(&instructions)));
        }
        for skill in of_type("skill") {
            let path = format!("{skills_path}{}/SKILL.md", str_field(skill, "name"));
            files.extend(b.emit_skill_with_auxiliary(skill, &path, options)?);
        }
        let hooks = of_type("hook");
        if !hooks.is_empty() {
            files.push(file(&hooks_output_path(&hooks_path), hooks_json(&hooks)));
        }
        Ok(files)
    }

    /// `serializeGlobal`.
    fn serialize_global(
        &self,
        resources: &[Value],
        project_root: &str,
        options: &SerializeOptions,
    ) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let dsh_home = self.resolve_dsh_home(project_root);
        // `dshRelative`: `$DSH_HOME` must sit inside the home root.
        let rel = |subpath: &str| -> JsResult<String> {
            let rel = relative(project_root, &join(&[&dsh_home, subpath]));
            if rel.starts_with('/') || rel.starts_with("..") {
                return Err("Error: $DSH_HOME must be inside the home directory for apply".into());
            }
            Ok(rel)
        };
        let of_type = |t: &str| -> Vec<&Value> {
            resources
                .iter()
                .filter(|r| r.get("type").and_then(Value::as_str) == Some(t))
                .collect()
        };

        let servers = b.mcp_servers_for_target(resources, b.platform.global_paths.mcp)?;
        let hooks = of_type("hook");
        let mut rows = Vec::new();
        for server in servers {
            match mcp_resource_to_insert_item(server.get("name"), server.get("metadata"))? {
                Some(item) => rows.push(item),
                None => eprintln!(
                    "Skipping MCP server \"{}\": serverName must match [A-Za-z0-9_-]{{1,32}}",
                    server
                        .get("name")
                        .map_or_else(|| "undefined".to_owned(), to_string)
                ),
            }
        }
        if !hooks.is_empty() {
            rows.push(json!({
                "id": format!("{HARNESSTAP_PATCH_PREFIX}hooks-claude-code"),
                "name": HOOKS_CLAUDE_CODE_PLUGIN_NAME,
                "config": { "configPath": join(&[&dsh_home, "hooks/harnesstap.json"]) },
            }));
        }

        let patch_path = join(&[&dsh_home, "cordis.patch.yml"]);
        let existing_patch = b.read_file(&patch_path);
        let patch_yaml = if !rows.is_empty() || b.file_exists(&patch_path) {
            Some(merge_cordis_patch(
                &patch_path,
                existing_patch.as_deref(),
                rows,
            )?)
        } else {
            None
        };

        let model_config = of_type("model_config").into_iter().next();
        let mut patterns = Vec::new();
        for permission in of_type("permission") {
            let metadata = permission.get("metadata");
            if let Some(e) = missing_read(metadata, "pattern") {
                return Err(e);
            }
            patterns.push(metadata.and_then(|m| m.get("pattern")));
        }
        let permission_preset = patterns
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .find(|p| LEGAL_PERMISSION_PRESETS.contains(p));

        let settings_path = join(&[&dsh_home, "settings.yaml"]);
        let existing_settings = b.read_file(&settings_path);
        let settings_yaml = if model_config.is_some() || permission_preset.is_some() {
            let model = match model_config {
                Some(config) => {
                    let meta = config.get("metadata");
                    if let Some(e) = missing_read(meta, "model") {
                        return Err(e);
                    }
                    let field =
                        |key: &str| meta.and_then(Value::as_object).and_then(|m| m.get(key));
                    Some((field("model"), field("provider")))
                }
                None => None,
            };
            let overlay = SettingsOverlay {
                model,
                permission_preset,
            };
            Some(merge_settings_yaml(
                &settings_path,
                existing_settings.as_deref(),
                &overlay,
            )?)
        } else if b.file_exists(&settings_path) {
            Some(existing_settings.unwrap_or_default())
        } else {
            None
        };

        let mut files = Vec::new();
        let instructions = of_type("instruction");
        if !instructions.is_empty() {
            files.push(file(&rel("AGENTS.md")?, joined_contents(&instructions)));
        }
        for skill in of_type("skill") {
            let path = rel(&format!("skills/{}/SKILL.md", str_field(skill, "name")))?;
            files.extend(b.emit_skill_with_auxiliary(skill, &path, options)?);
        }
        if let Some(patch_yaml) = patch_yaml {
            files.push(file(&rel("cordis.patch.yml")?, patch_yaml));
        }
        if !hooks.is_empty() {
            files.push(file(&rel("hooks/harnesstap.json")?, hooks_json(&hooks)));
        }
        if let Some(settings_yaml) = settings_yaml {
            files.push(file(&rel("settings.yaml")?, settings_yaml));
        }

        let mut agents_by_id: Vec<(String, &Value)> = Vec::new();
        for agent in of_type("agent") {
            let id = match agent.get("name") {
                Some(Value::String(name)) => sanitize_preset_id(name),
                None => {
                    return Err(type_error(
                        "Cannot read properties of undefined (reading 'toLowerCase')",
                    ));
                }
                Some(Value::Null) => {
                    return Err(type_error(
                        "Cannot read properties of null (reading 'toLowerCase')",
                    ));
                }
                Some(_) => return Err(type_error("name.toLowerCase is not a function")),
            };
            match agents_by_id.iter_mut().find(|(seen, _)| *seen == id) {
                Some(slot) => slot.1 = agent,
                None => agents_by_id.push((id, agent)),
            }
        }
        for (id, agent) in agents_by_id {
            let preset_path = rel(&format!(".agent-presets/{id}/preset.yml"))?;
            let description = agent.get("description").filter(|d| !d.is_null());
            // A collection description (always truthy) is the preset's name too: one object,
            // written once with an anchor and then as an alias.
            let shared_description = description.is_some_and(|d| d.is_array() || d.is_object());
            let name = match description.filter(|d| truthy(d)) {
                Some(d) => d.clone(),
                None => agent.get("name").cloned().unwrap_or(Value::Null),
            };
            let preset = json!({
                "name": name,
                "description": description.cloned().unwrap_or_else(|| "".into()),
            });
            let preset_text = if shared_description {
                use emit_rs::yaml::PathStep;
                let at = |key: &str| vec![PathStep::Key(key.to_owned())];
                emit_rs::yaml::stringify_default_shared(
                    &preset,
                    &[vec![at("name"), at("description")]],
                )
            } else {
                emit_rs::yaml::stringify_default(&preset)
            };
            files.push(file(&preset_path, preset_text));
            let mut config = Map::new();
            if let Some(content) = agent.get("content") {
                config.insert("text".into(), content.clone());
            }
            config.insert("complete".into(), false.into());
            let persona =
                json!([{ "id": "persona", "name": PERSONA_PLUGIN_NAME, "config": config }]);
            files.push(file(
                &rel(&format!(".agent-presets/{id}/agent.cordis.yml"))?,
                emit_rs::yaml::stringify_default(&persona),
            ));
        }
        Ok(files)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `metadata.args.length > 0` for an object reads its own `length` property and compares it
    /// as JavaScript does (checked against Node: `[5] > 0`, `"3" > 0` and `true > 0` hold).
    #[test]
    fn length_positive_reads_an_object_length_as_javascript_does() {
        assert!(length_positive(&json!({ "length": 2 })));
        assert!(length_positive(&json!({ "length": "3" })));
        assert!(length_positive(&json!({ "length": true })));
        assert!(!length_positive(&json!({ "length": 0 })));
        assert!(length_positive(&json!({ "length": [5] })));
        assert!(!length_positive(&json!({ "length": [1, 2] })));
        assert!(!length_positive(&json!({ "length": {} })));
        assert!(length_positive(&json!({ "length": " 7 " })));
        assert!(!length_positive(&json!({ "length": null })));
        assert!(!length_positive(&json!({})));
        assert!(length_positive(&json!(["a"])) && !length_positive(&json!([])));
        assert!(length_positive(&json!("s")) && !length_positive(&json!("")));
        assert!(!length_positive(&json!(5)));
    }
}
