//! `src/platforms/goose.ts`: Goose. Project: `AGENTS.md`, `.goosehints` files through the
//! tree, skills (`.agents/skills/`, `.goose/skills/`), recipes (`recipes/*.yaml|yml`) as
//! commands, plugin packages under `.agents/plugins/` and the `extensions` of
//! `.config/goose/config.yaml` and `profiles.yaml`. Home: `~/.config/goose/.goosehints`,
//! `~/.agents/skills/`, `~/.agents/plugins/` and `~/.config/goose/`.
//!
//! `config.yaml` is the live file with HarnessTap's extensions merged in key by key: every
//! other key and extension stays, comments are kept where the editor can, and a server that
//! moved to http loses the live `cmd` and `args` only when they are still what HarnessTap
//! last wrote. A live file that does not parse, or is not a mapping, is left alone with an
//! `unreadable-config` warning.
//!
//! Held: a YAML source `yaml-rs` may not read as the original does (`.inf` or `.nan`, a shape
//! the original refuses, or one `parse` does not support), in a config Goose scans or
//! merges. Plugin packages are read through [`PluginSourceScanner`], since
//! `scanPluginSource` is not ported; [`GooseSerializer::new`] holds when one is present.

use crate::base::{BaseSerializer, SerializeOptions, SerializerTarget};
use crate::js::{JsResult, join, relative};
use crate::support::{
    HELD_PREFIX, file, hook_entries, hook_resource_json, push_shared_config_file, spread,
    str_field, type_error,
};
use apm_rs::hook_serialization::{BuildHooksJsonOptions, build_hooks_json, scan_hooks_file};
use config_edit_rs::UNPARSEABLE_YAML;
use config_edit_rs::managed_entries::entry_hash;
use emit_rs::js::{ordered_entries, truthy};
use serde_json::{Map, Value, json};
use yaml_rs::YamlError;

const GOOSE_CONFIG_FILES: [&str; 2] = ["config.yaml", "profiles.yaml"];
const GOOSE_PLUGIN_PLUGIN_NAME: &str = "harnesstap-plugin";
const SKIP_WALK_DIRS: [&str; 6] = [".git", "node_modules", "dist", "build", ".next", "target"];
/// The live fields of a stdio extension HarnessTap may remove once it moves to http.
const GOOSE_COMMAND_FIELDS: [&str; 2] = ["cmd", "args"];

/// Why reading one plugin package failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginScanError {
    /// `scanPluginSource` threw: Goose falls back to the package's `hooks/hooks.json`.
    Thrown,
    /// The scanner cannot read the package as the original does: the scan is held.
    Held(String),
}

/// `scanPluginSource(pluginRoot)`: the `PluginSourceScanResult[]` of a plugin package, as JSON.
pub trait PluginSourceScanner {
    fn scan(&self, plugin_root: &str) -> Result<Value, PluginScanError>;
}

/// The scanner [`GooseSerializer::new`] uses: `scanPluginSource` is not ported, so a scan that
/// meets a plugin package is held.
pub struct UnportedPluginSources;

impl PluginSourceScanner for UnportedPluginSources {
    fn scan(&self, plugin_root: &str) -> Result<Value, PluginScanError> {
        Err(PluginScanError::Held(format!(
            "{HELD_PREFIX}goose would import the plugin package at {plugin_root} with scanPluginSource, which is not ported"
        )))
    }
}

fn held_yaml(path: &str, error: &YamlError) -> String {
    format!(
        "{HELD_PREFIX}goose would read {path} where this port may not match the original ({error})"
    )
}

/// `a ?? b` over property reads: `null` and a missing key both fall through.
fn nullish(value: Option<&Value>) -> Option<&Value> {
    value.filter(|v| !v.is_null())
}

/// A property of `value` when it is an object (`undefined` for every other value here).
fn prop<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    value?.as_object()?.get(key)
}

/// `Object.keys(value)` for a JSON value.
fn object_keys(value: &Value) -> Vec<Value> {
    match value {
        Value::Object(map) => ordered_entries(map)
            .into_iter()
            .map(|(k, _)| Value::String(k.clone()))
            .collect(),
        Value::Array(items) => (0..items.len())
            .map(|i| Value::String(i.to_string()))
            .collect(),
        Value::String(s) => (0..s.encode_utf16().count())
            .map(|i| Value::String(i.to_string()))
            .collect(),
        _ => Vec::new(),
    }
}

/// `parse(source)` for a config Goose reads: `Ok(None)` when the original's `parse` throws,
/// held when this port may read it differently.
fn parse_goose_yaml(path: &str, source: &str) -> JsResult<Option<Value>> {
    if let Some(e) = yaml_rs::unsupported_source(source) {
        return Err(held_yaml(path, &e));
    }
    match yaml_rs::parse(source) {
        Ok(value) => Ok(Some(value)),
        Err(YamlError::Parse { .. }) => Ok(None),
        Err(e @ YamlError::Unsupported(_)) => Err(held_yaml(path, &e)),
    }
}

/// `extensionToMcpMetadata(name, entry)`.
fn extension_to_mcp_metadata(entry: &Map<String, Value>) -> Option<Value> {
    let stdio = || {
        let mut m = Map::new();
        m.insert("transport".into(), "stdio".into());
        if let Some(cmd) = entry.get("cmd") {
            m.insert("command".into(), cmd.clone());
        }
        if let Some(args @ Value::Array(_)) = entry.get("args") {
            m.insert("args".into(), args.clone());
        }
        if let Some(envs @ Value::Object(_)) = entry.get("envs") {
            m.insert("env".into(), envs.clone());
        }
        Value::Object(m)
    };
    let stdio_type = Value::from("stdio");
    let kind = nullish(entry.get("type")).unwrap_or(&stdio_type);
    match kind.as_str() {
        Some("builtin" | "platform") => return None,
        Some("stdio") => return Some(stdio()),
        Some("sse" | "streamable_http") => {
            let mut m = Map::new();
            m.insert("transport".into(), "http".into());
            if let Some(uri @ Value::String(_)) = entry.get("uri") {
                m.insert("url".into(), uri.clone());
            }
            return Some(Value::Object(m));
        }
        _ => {}
    }
    if entry.get("cmd").is_some_and(truthy) {
        return Some(stdio());
    }
    if let Some(uri) = entry.get("uri").filter(|u| truthy(u)) {
        return Some(json!({ "transport": "http", "url": uri }));
    }
    None
}

/// `mcpToExtension(name, meta, live)`: a field the server does not set keeps the live
/// entry's value, and falls back to Goose's empty default only when there is none. A field
/// left `undefined` is not written.
/// The second value says whether `uri` is `undefined` (`live_uri_undefined`: the live
/// entry's own `uri` is); it then holds `null` in its place.
fn mcp_to_extension(
    name: &str,
    meta: &Value,
    live: Option<&Value>,
    live_uri_undefined: bool,
) -> (Map<String, Value>, bool, Vec<&'static str>) {
    let mut e = Map::new();
    // The keys whose value is the live entry's own (the same object in the original).
    let mut from_live: Vec<&'static str> = Vec::new();
    e.insert("name".into(), name.into());
    if prop(Some(meta), "transport").and_then(Value::as_str) == Some("http") {
        e.insert("type".into(), "streamable_http".into());
        let live_uri = prop(live, "uri").filter(|_| !live_uri_undefined);
        let meta_url = nullish(prop(Some(meta), "url"));
        if meta_url.is_none() && live_uri.is_some() {
            from_live.push("uri");
        }
        let uri = meta_url.or(live_uri);
        e.insert("uri".into(), uri.cloned().unwrap_or(Value::Null));
        e.insert("enabled".into(), true.into());
        e.insert("description".into(), "".into());
        e.insert("timeout".into(), 300.into());
        return (e, uri.is_none(), from_live);
    }
    let live_envs = prop(live, "envs").filter(|v| v.is_object());
    let empty = Value::Object(Map::new());
    let meta_env = nullish(prop(Some(meta), "env"));
    let env = meta_env.or(live_envs).unwrap_or(&empty);
    e.insert("type".into(), "stdio".into());
    let field = |meta_key: &str, live_key: &'static str, from_live: &mut Vec<&'static str>| {
        let own = nullish(prop(Some(meta), meta_key));
        let kept = own
            .is_none()
            .then(|| nullish(prop(live, live_key)))
            .flatten();
        if kept.is_some() {
            from_live.push(live_key);
        }
        own.or(kept).cloned()
    };
    let cmd = field("command", "cmd", &mut from_live).unwrap_or_else(|| "".into());
    e.insert("cmd".into(), cmd);
    let args = field("args", "args", &mut from_live).unwrap_or_else(|| Value::Array(Vec::new()));
    e.insert("args".into(), args);
    if meta_env.is_none() && live_envs.is_some() {
        from_live.push("envs");
    }
    e.insert("envs".into(), env.clone());
    let env_keys = match (meta_env, prop(live, "env_keys")) {
        (None, Some(live_keys)) => {
            from_live.push("env_keys");
            live_keys.clone()
        }
        _ => Value::Array(object_keys(env)),
    };
    e.insert("env_keys".into(), env_keys);
    e.insert("enabled".into(), true.into());
    e.insert("description".into(), "".into());
    e.insert("timeout".into(), 300.into());
    (e, false, from_live)
}

fn goose_field_key(name: &str, field: &str) -> String {
    format!("extensions.{name}.{field}")
}

/// `finalGooseServers`: the metadata each server name ends up with (a later server of the
/// same name wins, at the first one's place).
fn final_goose_servers<'a>(servers: &[&'a Value]) -> Vec<(&'a str, &'a Value)> {
    let mut out: Vec<(&str, &Value)> = Vec::new();
    for r in servers {
        let Some(metadata) = r.get("metadata").filter(|m| truthy(m)) else {
            continue;
        };
        let name = str_field(r, "name");
        match out.iter_mut().find(|(n, _)| *n == name) {
            Some(slot) => slot.1 = metadata,
            None => out.push((name, metadata)),
        }
    }
    out
}

fn is_http(metadata: &Value) -> bool {
    prop(Some(metadata), "transport").and_then(Value::as_str) == Some("http")
}

/// `recordGooseCommandFields`: the `cmd` and `args` HarnessTap writes (only the values a
/// server sets itself, never one kept from the live extension).
fn record_goose_command_fields(servers: &[&Value]) -> Map<String, Value> {
    let mut recorded = Map::new();
    for (name, metadata) in final_goose_servers(servers) {
        if is_http(metadata) {
            continue;
        }
        for (meta_key, field) in [("command", "cmd"), ("args", "args")] {
            if let Some(value) = nullish(prop(Some(metadata), meta_key)) {
                recorded.insert(goose_field_key(name, field), json!([entry_hash(value)]));
            }
        }
    }
    recorded
}

/// `record[key]?.includes(hash)`.
fn record_includes(record: &Value, key: &str, hash: &str) -> JsResult<bool> {
    match prop(Some(record), key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Array(items)) => Ok(items.iter().any(|v| v.as_str() == Some(hash))),
        Some(Value::String(s)) => Ok(s.contains(hash)),
        Some(_) => Err(type_error(
            "record[gooseFieldKey(...)]?.includes is not a function",
        )),
    }
}

/// `withoutStaleCommandFields(extensions, mcpServers, record)`: the live extensions without
/// the `cmd` and `args` of servers HarnessTap now writes as http, when they are still what
/// the record says HarnessTap last wrote there. A value the user changed, or one with no
/// record, is kept.
fn without_stale_command_fields(
    extensions: &Map<String, Value>,
    servers: &[&Value],
    record: Option<&Value>,
) -> JsResult<Map<String, Value>> {
    let Some(record) = record.filter(|r| truthy(r)) else {
        return Ok(extensions.clone());
    };
    let mut next = extensions.clone();
    for (name, metadata) in final_goose_servers(servers) {
        if !is_http(metadata) {
            continue;
        }
        let Some(Value::Object(live)) = next.get(name) else {
            continue;
        };
        let mut kept = spread(&Value::Object(live.clone()));
        for field in GOOSE_COMMAND_FIELDS {
            let Some(value) = kept.get(field) else {
                continue;
            };
            if record_includes(record, &goose_field_key(name, field), &entry_hash(value))? {
                kept.shift_remove(field);
            }
        }
        next.insert(name.to_owned(), Value::Object(kept));
    }
    Ok(next)
}

fn key_path(keys: &[&str]) -> Vec<yaml_rs::PathStep> {
    keys.iter()
        .map(|k| yaml_rs::PathStep::Key((*k).to_owned()))
        .collect()
}

/// Whether the original adds its entries to the live `extensions` mapping itself:
/// `withoutStaleCommandFields` returns it as it is when there is no record.
fn merged_in_place(existing: &Map<String, Value>, record: Option<&Value>) -> bool {
    !record.is_some_and(truthy) && existing.get("extensions").is_some_and(Value::is_object)
}

fn get_at_mut<'a>(value: &'a mut Value, path: &[yaml_rs::PathStep]) -> Option<&'a mut Value> {
    let mut at = value;
    for step in path {
        at = match (step, at) {
            (yaml_rs::PathStep::Key(k), Value::Object(map)) => map.get_mut(k)?,
            (yaml_rs::PathStep::Index(i), Value::Array(items)) => items.get_mut(*i)?,
            _ => return None,
        };
    }
    Some(at)
}

fn set_at(value: &mut Value, path: &[yaml_rs::PathStep], to: Value) {
    if let Some(at) = get_at_mut(value, path) {
        *at = to;
    }
}

/// The live file's shared collections (`yaml_rs::parse_shared`), followed through the merge:
/// a path whose object the merge makes anew leaves its group, and so does every path below a
/// value it replaces or deletes. The paths left still reach one object in the original.
#[derive(Default)]
struct Shared {
    groups: yaml_rs::SharedGroups,
}

impl Shared {
    /// The paths of the object at `path`: its group, or `path` alone.
    fn group_of(&self, path: &[yaml_rs::PathStep]) -> Vec<Vec<yaml_rs::PathStep>> {
        self.groups
            .iter()
            .find(|g| g.iter().any(|p| p == path))
            .cloned()
            .unwrap_or_else(|| vec![path.to_vec()])
    }

    /// The object at `path` is new; the values inside it are kept.
    fn drop_at(&mut self, path: &[yaml_rs::PathStep]) {
        for group in &mut self.groups {
            group.retain(|p| p != path);
        }
    }

    /// The value at `path` is new, and so is everything inside it.
    fn drop_below(&mut self, path: &[yaml_rs::PathStep]) {
        for group in &mut self.groups {
            group.retain(|p| !p.starts_with(path));
        }
    }

    /// The groups that still reach one collection at two paths or more.
    fn resolve(&self) -> yaml_rs::SharedGroups {
        self.groups
            .iter()
            .filter(|g| g.len() > 1)
            .cloned()
            .collect()
    }
}

/// `mergeGooseConfig(existingContent, mcpServers, record)`: the live `config.yaml` with
/// HarnessTap's extensions merged in.
fn merge_goose_config(
    path: &str,
    existing_content: Option<&str>,
    servers: &[&Value],
    record: Option<&Value>,
) -> JsResult<String> {
    let existing_content = existing_content.filter(|c| !c.is_empty());
    let mut existing = Map::new();
    // The collections the live file reaches more than once (aliases): one object each in the
    // original, written with an anchor where `next` still reaches it twice.
    let mut shared = Shared::default();
    if let Some(content) = existing_content {
        match parse_goose_yaml(path, content)? {
            None => return Err(UNPARSEABLE_YAML.to_owned()),
            Some(Value::Object(map)) => {
                if yaml_rs::has_alias(content) {
                    shared.groups = yaml_rs::parse_shared(content)
                        .map_err(|e| held_yaml(path, &e))?
                        .1;
                }
                existing = map;
            }
            Some(Value::Null) => {}
            Some(_) => return Err(UNPARSEABLE_YAML.to_owned()),
        }
    }
    let extensions = key_path(&["extensions"]);
    // The paths the merged extensions mapping is reached at: with no record the original adds
    // its entries to the live mapping itself, so every alias of it shows them too.
    let mirrors: Vec<Vec<yaml_rs::PathStep>> = if merged_in_place(&existing, record) {
        shared.group_of(&extensions)
    } else {
        // A new mapping: a spread of the live one, or `{}` in place of another value.
        if existing.get("extensions").is_some_and(Value::is_object) {
            shared.drop_at(&extensions);
        } else {
            shared.drop_below(&extensions);
        }
        vec![extensions.clone()]
    };
    let below = |rest: &[&str]| -> Vec<Vec<yaml_rs::PathStep>> {
        mirrors
            .iter()
            .map(|m| {
                let mut p = m.clone();
                p.extend(key_path(rest));
                p
            })
            .collect()
    };
    let mut merged = spread(&Value::Object(existing));
    let mut current = match merged.get("extensions") {
        Some(Value::Object(extensions)) => {
            let next = without_stale_command_fields(extensions, servers, record)?;
            if record.is_some_and(truthy) {
                // A copy of each entry it changes, without the `cmd` and `args` it deletes.
                for (name, metadata) in final_goose_servers(servers) {
                    let (Some(Value::Object(live)), true) =
                        (extensions.get(name), is_http(metadata))
                    else {
                        continue;
                    };
                    for at in below(&[name]) {
                        shared.drop_at(&at);
                    }
                    let kept = next.get(name).and_then(Value::as_object);
                    for field in GOOSE_COMMAND_FIELDS {
                        if live.contains_key(field) && !kept.is_some_and(|k| k.contains_key(field))
                        {
                            for at in below(&[name, field]) {
                                shared.drop_below(&at);
                            }
                        }
                    }
                }
            }
            next
        }
        _ => Map::new(),
    };
    // The entries whose `uri` is `undefined` in the original (an own key that holds no value):
    // here it holds `null` in its place, and the editor and `stringify` leave it out.
    let mut undefined_uri: Vec<String> = Vec::new();
    for r in servers {
        let Some(metadata) = r.get("metadata").filter(|m| truthy(m)) else {
            continue;
        };
        let name = str_field(r, "name");
        // Assigning `__proto__` sets the object's prototype in the original, unless the
        // object has an own `__proto__` key (one the live file holds).
        if name == "__proto__" && !current.contains_key(name) {
            continue;
        }
        let live = current.get(name).filter(|v| v.is_object()).cloned();
        let was_undefined = live.is_some() && undefined_uri.iter().any(|n| n == name);
        let (entry, uri_undefined, from_live) =
            mcp_to_extension(name, metadata, live.as_ref(), was_undefined);
        // `{ ...live, ...entry }` or `entry`: a new mapping; the entry's own values are new
        // unless taken from the live entry.
        for at in below(&[name]) {
            if live.is_some() {
                shared.drop_at(&at);
                for key in entry.keys() {
                    if !from_live.contains(&key.as_str()) {
                        let mut inside = at.clone();
                        inside.push(yaml_rs::PathStep::Key(key.clone()));
                        shared.drop_below(&inside);
                    }
                }
            } else {
                shared.drop_below(&at);
            }
        }
        let has_uri = entry.contains_key("uri");
        let value = match live {
            Some(live) => {
                let mut both = spread(&live);
                both.extend(entry);
                both
            }
            None => entry,
        };
        undefined_uri.retain(|n| n != name);
        if uri_undefined || (was_undefined && !has_uri) {
            undefined_uri.push(name.to_owned());
        }
        current.insert(name.to_owned(), Value::Object(value));
    }
    let current = Value::Object(current);
    merged.insert("extensions".into(), current.clone());
    let mut next = Value::Object(merged);
    for mirror in mirrors.iter().filter(|m| **m != extensions) {
        set_at(&mut next, mirror, current.clone());
    }
    let groups = shared.resolve();
    // What `stringify` writes of it: the `undefined` keys left out.
    let mut written = next.clone();
    for mirror in &mirrors {
        if let Some(Value::Object(extensions)) = get_at_mut(&mut written, mirror) {
            for name in &undefined_uri {
                if let Some(Value::Object(entry)) = extensions.get_mut(name) {
                    entry.shift_remove("uri");
                }
            }
        }
    }
    let whole = || {
        format!(
            "{}\n",
            emit_rs::yaml::stringify_default_shared(&written, &groups)
        )
    };
    match existing_content {
        // A live file that reads as `null` gets the editor's fallback, the whole file. The
        // editor counts each `undefined` key as the original does.
        Some(content) => {
            let undefined: Vec<Vec<yaml_rs::PathStep>> = undefined_uri
                .iter()
                .flat_map(|name| below(&[name, "uri"]))
                .collect();
            yaml_rs::edit_yaml_preserving_comments_with(
                content,
                &next,
                &undefined,
                &groups,
                &|v, groups| emit_rs::yaml::stringify_default_shared(v, groups),
                &whole,
            )
            .map_err(|e| held_yaml(path, &e))
        }
        None => Ok(whole()),
    }
}

/// `instructionNameForPath`.
fn instruction_name_for_path(relative_path: &str) -> String {
    match relative_path {
        "AGENTS.md" => "agents-instructions".into(),
        ".goosehints" => "goosehints".into(),
        _ => match relative_path.strip_suffix("/.goosehints") {
            Some(dir) => format!("goosehints:{}", dir.replace('/', "-")),
            None => format!("goose-instructions:{relative_path}"),
        },
    }
}

/// `readdirSync`: the names in byte order (as libuv sorts them); an error throws.
pub(crate) fn readdir(path: &str) -> JsResult<Vec<String>> {
    let entries = std::fs::read_dir(path).map_err(|e| format!("Error: {e}, scandir '{path}'"))?;
    let mut names: Vec<Vec<u8>> = entries
        .filter_map(Result::ok)
        .map(|e| e.file_name().into_encoded_bytes())
        .collect();
    names.sort();
    Ok(names
        .iter()
        .map(|n| String::from_utf8_lossy(n).into_owned())
        .collect())
}

/// `GooseSerializer`.
pub struct GooseSerializer {
    pub base: BaseSerializer,
    plugin_sources: Box<dyn PluginSourceScanner>,
}

impl Default for GooseSerializer {
    fn default() -> Self {
        Self::new()
    }
}

impl GooseSerializer {
    /// A serializer that holds a scan meeting a plugin package.
    pub fn new() -> Self {
        Self::with_plugin_sources(Box::new(UnportedPluginSources))
    }

    /// A serializer that reads plugin packages with `plugin_sources`.
    pub fn with_plugin_sources(plugin_sources: Box<dyn PluginSourceScanner>) -> Self {
        Self {
            base: BaseSerializer::for_platform("goose").expect("goose is a registered platform"),
            plugin_sources,
        }
    }

    fn instruction(&self, relative_path: &str, content: &str) -> Value {
        self.base.make_resource(
            "instruction",
            instruction_name_for_path(relative_path).into(),
            content,
            relative_path,
            json!({}),
            "".into(),
        )
    }

    /// `scanConfigExtensionsAt`.
    fn scan_config_extensions_at(
        &self,
        config_path: &str,
        display_path: &str,
    ) -> JsResult<Vec<Value>> {
        let mut resources = Vec::new();
        let Some(content) = self.base.read_file(config_path) else {
            return Ok(resources);
        };
        let doc = parse_goose_yaml(display_path, &content)?;
        let Some(Value::Object(extensions)) = prop(doc.as_ref(), "extensions") else {
            return Ok(resources);
        };
        for (name, entry) in ordered_entries(extensions) {
            let Value::Object(entry) = entry else {
                continue;
            };
            if let Some(metadata) = extension_to_mcp_metadata(entry) {
                resources.push(self.base.make_resource(
                    "mcp_server",
                    name.as_str().into(),
                    "",
                    display_path,
                    metadata,
                    "".into(),
                ));
            }
        }
        Ok(resources)
    }

    /// `scanGooseConfigDir`.
    fn scan_goose_config_dir(&self, config_dir: &str, path_prefix: &str) -> JsResult<Vec<Value>> {
        let mut resources = Vec::new();
        for file_name in GOOSE_CONFIG_FILES {
            let config_path = join(&[config_dir, file_name]);
            if !self.base.file_exists(&config_path) {
                continue;
            }
            resources.extend(
                self.scan_config_extensions_at(&config_path, &format!("{path_prefix}{file_name}"))?,
            );
        }
        Ok(resources)
    }

    /// `scanInstructionsAt`.
    fn scan_instructions_at(&self, root_path: &str, relative_path: &str) -> Vec<Value> {
        let full_path = join(&[root_path, relative_path]);
        if !self.base.file_exists(&full_path) {
            return Vec::new();
        }
        match self.base.read_file(&full_path) {
            Some(content) => vec![self.instruction(relative_path, &content)],
            None => Vec::new(),
        }
    }

    /// `walkGoosehints`.
    fn walk_goosehints(
        &self,
        project_root: &str,
        current_dir: &str,
        results: &mut Vec<(String, String)>,
    ) -> JsResult<()> {
        if !self.base.is_directory(current_dir) {
            return Ok(());
        }
        let hints_path = join(&[current_dir, ".goosehints"]);
        if self.base.file_exists(&hints_path)
            && let Some(content) = self.base.read_file(&hints_path)
        {
            let relative_path = if current_dir == project_root {
                ".goosehints".to_owned()
            } else {
                format!(
                    "{}/.goosehints",
                    relative(project_root, current_dir)
                        .split('\\')
                        .collect::<Vec<_>>()
                        .join("/")
                )
            };
            results.push((relative_path, content));
        }
        for entry in readdir(current_dir)? {
            if entry.starts_with('.') && entry != ".goosehints" {
                continue;
            }
            if SKIP_WALK_DIRS.contains(&entry.as_str()) {
                continue;
            }
            self.walk_goosehints(project_root, &join(&[current_dir, &entry]), results)?;
        }
        Ok(())
    }

    /// `scanRecipesAt`.
    fn scan_recipes_at(&self, project_root: &str) -> Vec<Value> {
        let b = &self.base;
        let recipes_dir = join(&[project_root, "recipes"]);
        if !b.is_directory(&recipes_dir) {
            return Vec::new();
        }
        let mut resources = Vec::new();
        for entry in b.list_dir(&recipes_dir) {
            let Some(name) = entry
                .strip_suffix(".yaml")
                .or_else(|| entry.strip_suffix(".yml"))
            else {
                continue;
            };
            let Some(content) = b
                .read_file(&join(&[&recipes_dir, &entry]))
                .filter(|c| !c.is_empty())
            else {
                continue;
            };
            resources.push(b.make_resource(
                "command",
                name.into(),
                emit_rs::js::trim(&content),
                &format!("recipes/{entry}"),
                json!({ "recipe": true }),
                "".into(),
            ));
        }
        resources
    }

    /// `scanPluginsAt`.
    fn scan_plugins_at(&self, plugins_dir: &str, display_prefix: &str) -> JsResult<Vec<Value>> {
        if !self.base.is_directory(plugins_dir) {
            return Ok(Vec::new());
        }
        let mut resources = Vec::new();
        for entry in readdir(plugins_dir)? {
            if entry.starts_with('.') {
                continue;
            }
            let plugin_root = join(&[plugins_dir, &entry]);
            if !self.base.is_directory(&plugin_root) {
                continue;
            }
            let imported = match self.plugin_sources.scan(&plugin_root) {
                Ok(imports) => self.push_imported(&imports, display_prefix, &entry, &mut resources),
                Err(PluginScanError::Held(message)) => return Err(message),
                Err(PluginScanError::Thrown) => Err(()),
            };
            if imported.is_err() {
                let hooks_path = join(&[&plugin_root, "hooks", "hooks.json"]);
                if self.base.file_exists(&hooks_path) {
                    resources.extend(
                        scan_hooks_file(
                            std::path::Path::new(&hooks_path),
                            &format!("{display_prefix}{entry}/hooks/hooks.json"),
                        )
                        .into_iter()
                        .map(hook_resource_json),
                    );
                }
            }
        }
        Ok(resources)
    }

    /// The resources of `imports[0]`, each source shown under `display_prefix`; `Err` where
    /// the original's loop throws (the resources before it stay pushed).
    fn push_imported(
        &self,
        imports: &Value,
        display_prefix: &str,
        entry: &str,
        resources: &mut Vec<Value>,
    ) -> Result<(), ()> {
        let first = match imports {
            Value::Array(items) => items.first(),
            Value::Null => return Err(()),
            _ => None,
        };
        let listed = match nullish(prop(first, "resources")) {
            None => return Ok(()),
            Some(Value::Array(items)) => items,
            Some(_) => return Err(()),
        };
        for resource in listed {
            let Some(source) = prop(Some(resource), "source").and_then(Value::as_str) else {
                return Err(());
            };
            let mut next = spread(resource);
            let shown = if source.starts_with(display_prefix) {
                source.to_owned()
            } else {
                format!("{display_prefix}{entry}/{source}")
            };
            next.insert("source".into(), shown.into());
            resources.push(Value::Object(next));
        }
        Ok(())
    }

    /// `scan`.
    pub fn scan(&self, project_root: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let mut resources = self.scan_instructions_at(project_root, "AGENTS.md");
        let mut hints = Vec::new();
        self.walk_goosehints(project_root, project_root, &mut hints)?;
        for (relative_path, content) in hints {
            resources.push(self.instruction(&relative_path, &content));
        }
        let paths = &b.platform.project_paths;
        if let Some(skills) = paths.skills {
            resources.extend(b.scan_skills_dir(project_root, skills)?);
        }
        for alternate in paths
            .path_alternates
            .as_ref()
            .and_then(|a| a.skills)
            .unwrap_or_default()
        {
            resources.extend(b.scan_skills_dir(project_root, alternate)?);
        }
        resources.extend(self.scan_recipes_at(project_root));
        resources.extend(self.scan_plugins_at(
            &join(&[project_root, ".agents", "plugins"]),
            ".agents/plugins/",
        )?);
        resources.extend(
            self.scan_goose_config_dir(
                &join(&[project_root, ".config", "goose"]),
                ".config/goose/",
            )?,
        );
        Ok(resources)
    }

    /// `scanGlobal`.
    pub fn scan_global(&self, home_root: &str) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let mut resources =
            self.scan_instructions_at(&join(&[home_root, ".config", "goose"]), ".goosehints");
        if let Some(skills) = b.platform.global_paths.skills {
            resources.extend(b.scan_skills_dir_at(
                &b.resolve_home_path(home_root, skills),
                skills.strip_suffix('/').unwrap_or(skills),
            )?);
        }
        resources.extend(self.scan_plugins_at(
            &join(&[home_root, ".agents", "plugins"]),
            "~/.agents/plugins/",
        )?);
        resources.extend(
            self.scan_goose_config_dir(
                &join(&[home_root, ".config", "goose"]),
                "~/.config/goose/",
            )?,
        );
        Ok(resources)
    }

    /// `serialize`.
    pub fn serialize(
        &self,
        resources: &[Value],
        project_root: &str,
        options: &SerializeOptions,
    ) -> JsResult<Vec<Value>> {
        let b = &self.base;
        let mut files = Vec::new();
        let target = options.target.unwrap_or(SerializerTarget::Project);
        let paths = b.get_target_paths(target);
        let instruction_path = b
            .to_target_relative_path(paths.instructions, target)
            .unwrap_or_else(|| "AGENTS.md".into());
        let skills_path = b
            .to_target_relative_path(paths.skills, target)
            .unwrap_or_else(|| ".agents/skills/".into());
        let recipes_path = b.to_target_relative_path(paths.commands, target);
        let config_path = match target {
            SerializerTarget::Global => b.to_target_relative_path(paths.settings, target),
            SerializerTarget::Project => b.to_target_relative_path(paths.mcp, target),
        };
        let of_type = |t: &str| -> Vec<&Value> {
            resources
                .iter()
                .filter(|r| r.get("type").and_then(Value::as_str) == Some(t))
                .collect()
        };

        let instructions = of_type("instruction");
        let agents_md = instructions.iter().find(|r| {
            r.get("name").and_then(Value::as_str) == Some("agents-instructions")
                || r.get("source").and_then(Value::as_str) == Some("AGENTS.md")
        });
        if let Some(agents_md) = agents_md {
            files.push(file(
                &instruction_path,
                str_field(agents_md, "content").to_owned(),
            ));
        }
        for hint in &instructions {
            let Some(name) = hint.get("name").and_then(Value::as_str) else {
                return Err(type_error("r.name.startsWith is not a function"));
            };
            if !name.starts_with("goosehints") {
                continue;
            }
            let source = hint.get("source").filter(|s| truthy(s));
            let output = match source {
                Some(Value::String(s)) if s.ends_with(".goosehints") => Some(s.as_str()),
                Some(Value::String(_)) | None => (name == "goosehints").then_some(".goosehints"),
                Some(_) => return Err(type_error("hint.source.endsWith is not a function")),
            };
            if let Some(output) = output {
                files.push(file(output, str_field(hint, "content").to_owned()));
            }
        }

        let skills = of_type("skill");
        for skill in &skills {
            let path = format!("{skills_path}{}/SKILL.md", str_field(skill, "name"));
            files.extend(b.emit_skill_with_auxiliary(skill, &path, options)?);
        }

        if let Some(recipes_path) = &recipes_path {
            for recipe in of_type("command") {
                let source = match recipe.get("source") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) => Some(s.as_str()),
                    Some(_) => {
                        return Err(type_error("recipe.source?.endsWith is not a function"));
                    }
                };
                let extension = if source.is_some_and(|s| s.ends_with(".yml")) {
                    "yml"
                } else {
                    "yaml"
                };
                let output = match source {
                    Some(s) if s.contains('/') => s.to_owned(),
                    _ => format!("{recipes_path}{}.{extension}", str_field(recipe, "name")),
                };
                files.push(file(&output, str_field(recipe, "content").to_owned()));
            }
        }

        let hooks = of_type("hook");
        if !hooks.is_empty() && target == SerializerTarget::Project {
            let plugin_root = format!(".agents/plugins/{GOOSE_PLUGIN_PLUGIN_NAME}");
            let manifest = json!({
                "name": GOOSE_PLUGIN_PLUGIN_NAME,
                "version": "0.0.0",
                "description": "Hooks materialized by HarnessTap plugin apply",
            });
            files.push(file(
                &format!("{plugin_root}/plugin.json"),
                format!("{}\n", emit_rs::json::stringify(&manifest, "  ")),
            ));
            let entries: Vec<Value> = hook_entries(&hooks)
                .into_iter()
                .map(Value::Object)
                .collect();
            let built = build_hooks_json(
                &entries,
                &BuildHooksJsonOptions {
                    version: Some(1.into()),
                    ..BuildHooksJsonOptions::default()
                },
            );
            files.push(file(
                &format!("{plugin_root}/hooks/hooks.json"),
                emit_rs::json::stringify(&built, "  "),
            ));
        }

        let servers = b.mcp_servers_for_target(resources, config_path.as_deref())?;
        if let (false, Some(config_path)) = (servers.is_empty(), &config_path) {
            let existing = b.read_file(&join(&[project_root, config_path]));
            let record = options
                .managed_entry_records
                .and_then(|r| r.get(config_path.as_str()));
            let built = merge_goose_config(config_path, existing.as_deref(), &servers, record);
            push_shared_config_file(
                &mut files,
                b.platform_id,
                config_path,
                built,
                options,
                None,
                Some(record_goose_command_fields(&servers)),
            )?;
        }
        Ok(files)
    }
}
