//! The port of `src/services/agent-bridge.ts`: agents read from and written to Codex TOML and
//! Markdown (frontmatter) files. Text in, text out; nothing is written here.
//!
//! Metadata is JSON, as the library stores it (`resources.metadata`) and as the harness writers
//! receive it. What the parsers return is the JSON form `JSON.stringify` gives the original's
//! objects: `undefined` fields left out, YAML dates as ISO strings, `Buffer`s as
//! `{ type, data }`. A TOML date stays the object `config_edit_rs` makes for it (only
//! `TOML_DATE_KEY`): the original's `TomlDate` has no JSON form (its `toJSON` throws).

use config_edit_rs::{parse_toml, toml_stringify};
use emit_rs::js::{is_space, ordered_entries, truthy};
use frontmatter_rs::{FrontmatterError, JsValue, parse_frontmatter, stringify};
use serde_json::{Map, Value};

/// A JavaScript error the original throws: its `name` and `message`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentError {
    pub name: String,
    pub message: String,
}

impl From<FrontmatterError> for AgentError {
    fn from(e: FrontmatterError) -> Self {
        AgentError {
            name: e.name().to_owned(),
            message: e.message().to_owned(),
        }
    }
}

fn type_error(message: &str) -> AgentError {
    AgentError {
        name: "TypeError".into(),
        message: message.into(),
    }
}

/// `CanonicalAgent`; `metadata` is a JSON object (or whatever JSON the caller passed).
#[derive(Debug, Clone, PartialEq)]
pub struct CanonicalAgent {
    pub name: String,
    pub description: String,
    pub instructions: String,
    pub metadata: Value,
}

/// `MarkdownAgentFlavor`, plus the `"codex-toml"` that `serializedAgentDocument` takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentFlavor {
    Claude,
    Cursor,
    Generic,
    CodexToml,
}

const CODEX_KNOWN_KEYS: [&str; 6] = [
    "name",
    "description",
    "model",
    "model_reasoning_effort",
    "sandbox_mode",
    "developer_instructions",
];

const MARKDOWN_KNOWN_KEYS: [&str; 8] = [
    "name",
    "description",
    "model",
    "reasoning_effort",
    "effort",
    "sandbox_mode",
    "readonly",
    "is_background",
];

/// The names `key in object` also finds on a plain object, through `Object.prototype`.
fn inherited_key(key: &str) -> bool {
    matches!(
        key,
        "constructor"
            | "hasOwnProperty"
            | "isPrototypeOf"
            | "propertyIsEnumerable"
            | "toLocaleString"
            | "toString"
            | "valueOf"
            | "__proto__"
            | "__defineGetter__"
            | "__defineSetter__"
            | "__lookupGetter__"
            | "__lookupSetter__"
    )
}

/// A metadata object being built: `None` is a field set to `undefined`, which keeps its place.
type Slots = Vec<(String, Option<Value>)>;

fn set_slot(slots: &mut Slots, key: &str, value: Option<Value>) {
    match slots.iter_mut().find(|(k, _)| k == key) {
        Some(slot) => slot.1 = value,
        None => slots.push((key.to_owned(), value)),
    }
}

/// The object `slots` stand for, in `Object.keys` order, as JSON (`undefined` fields left out).
fn slots_json(slots: Slots) -> Value {
    let map: Map<String, Value> = slots
        .into_iter()
        .filter_map(|(k, v)| v.map(|v| (k, v)))
        .collect();
    Value::Object(
        ordered_entries(&map)
            .into_iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    )
}

/// `{ ...value }` for a JSON value: an object's own keys, a string's UTF-16 units (an astral
/// character's halves as U+FFFD), an array's items; anything else adds nothing.
fn json_spread_entries(value: &Value) -> Vec<(String, Value)> {
    match value {
        Value::Object(map) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v.clone()))
            .collect(),
        Value::String(s) => s
            .encode_utf16()
            .enumerate()
            .map(|(i, u)| (i.to_string(), Value::String(String::from_utf16_lossy(&[u]))))
            .collect(),
        _ => Vec::new(),
    }
}

/// A JSON value as gray-matter's data sees it.
fn js_value(value: &Value) -> JsValue {
    match value {
        Value::Null => JsValue::Null,
        Value::Bool(b) => JsValue::Bool(*b),
        Value::Number(n) => JsValue::Number(n.as_f64().unwrap_or(f64::NAN)),
        Value::String(s) => JsValue::String(s.clone()),
        Value::Array(items) => JsValue::Array(items.iter().map(js_value).collect()),
        Value::Object(map) => JsValue::Object(
            ordered_entries(map)
                .into_iter()
                .map(|(k, v)| (k.clone(), js_value(v)))
                .collect(),
        ),
    }
}

/// `pickExtra` over a TOML document (always an object).
fn pick_extra_toml(doc: &Map<String, Value>) -> Option<Value> {
    // `extra[key] = value`: a `__proto__` key goes through the setter and is no key.
    let extra: Map<String, Value> = ordered_entries(doc)
        .into_iter()
        .filter(|(k, _)| !CODEX_KNOWN_KEYS.contains(&k.as_str()) && *k != "__proto__")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    (!extra.is_empty()).then_some(Value::Object(extra))
}

/// `Object.entries(value)` for frontmatter data (never `null`: gray-matter makes that `{}`).
fn js_entries(value: &JsValue) -> Vec<(String, JsValue)> {
    match value {
        JsValue::Object(entries) => entries.clone(),
        JsValue::Array(items) => items
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v.clone()))
            .collect(),
        JsValue::Buffer(bytes) => bytes
            .iter()
            .enumerate()
            .map(|(i, b)| (i.to_string(), JsValue::Number(f64::from(*b))))
            .collect(),
        JsValue::String(s) => s
            .encode_utf16()
            .enumerate()
            .map(|(i, u)| {
                (
                    i.to_string(),
                    JsValue::String(String::from_utf16_lossy(&[u])),
                )
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// `pickExtra` over frontmatter data. An own `undefined` field counts as a key, though
/// `JSON.stringify` leaves it out (js-yaml never makes one).
fn pick_extra_markdown(data: &JsValue) -> Option<Value> {
    let picked: Vec<(String, JsValue)> = js_entries(data)
        .into_iter()
        .filter(|(k, _)| !MARKDOWN_KNOWN_KEYS.contains(&k.as_str()) && k != "__proto__")
        .collect();
    (!picked.is_empty()).then(|| JsValue::Object(picked).to_json())
}

fn toml_string_field(doc: &Map<String, Value>, key: &str) -> Option<String> {
    doc.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn js_string_field(data: &JsValue, key: &str) -> Option<String> {
    match data {
        JsValue::Object(_) => match data.get(key) {
            Some(JsValue::String(s)) => Some(s.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn js_bool_field(data: &JsValue, key: &str) -> Option<bool> {
    match data.get(key) {
        Some(JsValue::Bool(b)) => Some(*b),
        _ => None,
    }
}

fn opt_string(value: Option<String>) -> Option<Value> {
    value.map(Value::String)
}

/// The metadata slots of a parsed Codex agent.
fn codex_metadata(doc: &Map<String, Value>) -> Slots {
    vec![
        ("model".into(), opt_string(toml_string_field(doc, "model"))),
        (
            "reasoning_effort".into(),
            opt_string(toml_string_field(doc, "model_reasoning_effort")),
        ),
        (
            "sandbox_mode".into(),
            opt_string(toml_string_field(doc, "sandbox_mode")),
        ),
        ("extra".into(), pick_extra_toml(doc)),
        (
            "wire_format".into(),
            Some(Value::String("codex-toml".into())),
        ),
    ]
}

fn parse_codex(raw: &str) -> Option<(String, String, String, Slots)> {
    let doc = parse_toml(raw).ok()?;
    let name = toml_string_field(&doc, "name").filter(|n| !n.is_empty())?;
    Some((
        name,
        toml_string_field(&doc, "description").unwrap_or_default(),
        toml_string_field(&doc, "developer_instructions").unwrap_or_default(),
        codex_metadata(&doc),
    ))
}

/// `parseCodexAgentToml`: `None` when the text is not TOML or has no non-empty string `name`.
pub fn parse_codex_agent_toml(raw: &str) -> Option<CanonicalAgent> {
    let (name, description, instructions, slots) = parse_codex(raw)?;
    Some(CanonicalAgent {
        name,
        description,
        instructions,
        metadata: slots_json(slots),
    })
}

/// `agent.metadata.<key>` on `null` metadata throws.
fn null_metadata(agent: &CanonicalAgent, key: &str) -> Result<(), AgentError> {
    if agent.metadata.is_null() {
        return Err(type_error(&format!(
            "Cannot read properties of null (reading '{key}')"
        )));
    }
    Ok(())
}

fn meta<'a>(agent: &'a CanonicalAgent, key: &str) -> Option<&'a Value> {
    match &agent.metadata {
        Value::Object(map) => map.get(key),
        _ => None,
    }
}

fn meta_truthy(agent: &CanonicalAgent, key: &str) -> Option<Value> {
    meta(agent, key).filter(|v| truthy(v)).cloned()
}

/// `emitCodexAgentToml`. `Err` with smol-toml's message where its `stringify` throws.
pub fn emit_codex_agent_toml(agent: &CanonicalAgent) -> Result<String, AgentError> {
    null_metadata(agent, "model")?;
    let mut doc: Slots = vec![
        ("name".into(), Some(Value::String(agent.name.clone()))),
        (
            "description".into(),
            Some(Value::String(if agent.description.is_empty() {
                format!("Agent {}", agent.name)
            } else {
                agent.description.clone()
            })),
        ),
    ];
    if let Some(model) = meta_truthy(agent, "model") {
        doc.push(("model".into(), Some(model)));
    }
    if let Some(effort) = meta_truthy(agent, "reasoning_effort") {
        doc.push(("model_reasoning_effort".into(), Some(effort)));
    }
    if let Some(mode) = meta_truthy(agent, "sandbox_mode") {
        doc.push(("sandbox_mode".into(), Some(mode)));
    }
    doc.push((
        "developer_instructions".into(),
        Some(Value::String(agent.instructions.clone())),
    ));
    if let Some(extra) = meta(agent, "extra") {
        for (k, v) in json_spread_entries(extra) {
            set_slot(&mut doc, &k, Some(v));
        }
    }
    let Value::Object(doc) = slots_json(doc) else {
        unreachable!("slots are an object")
    };
    toml_stringify(&doc).map_err(|message| AgentError {
        // smol-toml throws a plain `Error` only for the depth limit.
        name: if message.starts_with("Could not stringify") {
            "Error"
        } else {
            "TypeError"
        }
        .into(),
        message,
    })
}

/// `raw.replace(/\.(agent\.)?md$/, "")`.
fn name_from_file(filename: &str) -> &str {
    filename
        .strip_suffix(".agent.md")
        .or_else(|| filename.strip_suffix(".md"))
        .unwrap_or(filename)
}

fn parse_markdown(raw: &str, filename: &str) -> Option<(String, String, String, Slots)> {
    if raw.trim_matches(is_space).is_empty() {
        return None;
    }
    let mut data = JsValue::Object(Vec::new());
    let mut instructions = raw.to_owned();
    let fenced = raw.starts_with("---");
    if fenced {
        let Ok(parsed) = parse_frontmatter(raw) else {
            return None;
        };
        if parsed.content == raw {
            return None;
        }
        data = parsed.data;
        instructions = parsed.content.trim_start_matches(is_space).to_owned();
    }
    let name =
        js_string_field(&data, "name").unwrap_or_else(|| name_from_file(filename).to_owned());
    if name.is_empty() {
        return None;
    }
    let reasoning_effort =
        js_string_field(&data, "reasoning_effort").or_else(|| js_string_field(&data, "effort"));
    let description = js_string_field(&data, "description").unwrap_or_default();
    let slots: Slots = vec![
        ("model".into(), opt_string(js_string_field(&data, "model"))),
        ("reasoning_effort".into(), opt_string(reasoning_effort)),
        (
            "sandbox_mode".into(),
            opt_string(js_string_field(&data, "sandbox_mode")),
        ),
        (
            "readonly".into(),
            js_bool_field(&data, "readonly").map(Value::Bool),
        ),
        (
            "is_background".into(),
            js_bool_field(&data, "is_background").map(Value::Bool),
        ),
        ("extra".into(), pick_extra_markdown(&data)),
        (
            "wire_format".into(),
            Some(Value::String(
                if fenced {
                    "markdown-frontmatter"
                } else {
                    "markdown-body"
                }
                .into(),
            )),
        ),
    ];
    Some((name, description, instructions, slots))
}

/// `parseMarkdownAgent`: `None` for a blank text, unreadable or unclosed frontmatter, or no
/// name.
pub fn parse_markdown_agent(raw: &str, filename: &str) -> Option<CanonicalAgent> {
    parse_markdown(raw, filename).map(|(name, description, instructions, slots)| CanonicalAgent {
        name,
        description,
        instructions,
        metadata: slots_json(slots),
    })
}

/// `emitMarkdownAgent` (flavor `CodexToml` is taken as `Generic`, which the original's types
/// rule out).
pub fn emit_markdown_agent(
    agent: &CanonicalAgent,
    flavor: AgentFlavor,
) -> Result<String, AgentError> {
    let mut fm: Slots = vec![("name".into(), Some(Value::String(agent.name.clone())))];
    if !agent.description.is_empty() {
        fm.push((
            "description".into(),
            Some(Value::String(agent.description.clone())),
        ));
    }
    let specific = matches!(flavor, AgentFlavor::Claude | AgentFlavor::Cursor);
    if specific {
        null_metadata(agent, "model")?;
        if let Some(model) = meta_truthy(agent, "model") {
            set_slot(&mut fm, "model", Some(model));
        }
        if let Some(effort) = meta_truthy(agent, "reasoning_effort") {
            set_slot(&mut fm, "reasoning_effort", Some(effort));
        }
    }
    match flavor {
        AgentFlavor::Claude => {
            if let Some(mode) = meta_truthy(agent, "sandbox_mode") {
                set_slot(&mut fm, "sandbox_mode", Some(mode));
            }
        }
        AgentFlavor::Cursor => {
            let readonly = match meta(agent, "readonly") {
                Some(v) if !v.is_null() => truthy(v),
                _ => meta(agent, "sandbox_mode").and_then(Value::as_str) == Some("read-only"),
            };
            if readonly {
                set_slot(&mut fm, "readonly", Some(Value::Bool(true)));
            }
            if meta(agent, "is_background").is_some_and(truthy) {
                set_slot(&mut fm, "is_background", Some(Value::Bool(true)));
            }
        }
        _ => {}
    }
    if specific && let Some(extra) = meta(agent, "extra").filter(|v| truthy(v)) {
        for (key, value) in json_spread_entries(extra) {
            // `key in frontmatter` also sees `Object.prototype`.
            if !inherited_key(&key) && !fm.iter().any(|(k, _)| *k == key) {
                fm.push((key, Some(value)));
            }
        }
    }
    let Value::Object(fm) = slots_json(fm) else {
        unreachable!("slots are an object")
    };
    let non_empty: Vec<(String, JsValue)> = fm
        .iter()
        .filter(|(_, v)| !v.is_null() && v.as_str() != Some(""))
        .map(|(k, v)| (k.clone(), js_value(v)))
        .collect();
    if non_empty.is_empty() {
        return Ok(agent.instructions.trim_start_matches(is_space).to_owned());
    }
    Ok(stringify(&agent.instructions, &JsValue::Object(non_empty))?)
}

/// A library agent resource as the harness writers pass it.
#[derive(Debug, Clone, Copy)]
pub struct AgentResource<'a> {
    pub name: &'a str,
    pub description: &'a str,
    pub content: &'a str,
    pub metadata: &'a Value,
}

/// `canonicalAgentFromResource`.
pub fn canonical_agent_from_resource(resource: &AgentResource) -> CanonicalAgent {
    CanonicalAgent {
        name: resource.name.to_owned(),
        description: resource.description.to_owned(),
        instructions: resource.content.to_owned(),
        metadata: resource.metadata.clone(),
    }
}

/// `serializedAgentDocument`: a full live document (frontmatter) as it is; a Codex TOML
/// document as it is when it still reads; otherwise the agent written for `flavor`.
pub fn serialized_agent_document(
    resource: &AgentResource,
    flavor: AgentFlavor,
) -> Result<String, AgentError> {
    if resource.content.starts_with("---") {
        return Ok(resource.content.to_owned());
    }
    let agent = canonical_agent_from_resource(resource);
    if flavor == AgentFlavor::CodexToml {
        null_metadata(&agent, "wire_format")?;
        if meta(&agent, "wire_format").and_then(Value::as_str) == Some("codex-toml")
            && parse_codex(resource.content).is_some()
        {
            return Ok(resource.content.to_owned());
        }
        return emit_codex_agent_toml(&agent);
    }
    emit_markdown_agent(&agent, flavor)
}

/// The input of `normalizeAgentInput`; `None` for a field left `undefined`.
#[derive(Debug, Clone, Copy)]
pub struct AgentInput<'a> {
    pub name: &'a str,
    pub description: Option<&'a str>,
    pub content: &'a str,
    pub metadata: Option<&'a Value>,
    pub source: &'a str,
}

/// What `normalizeAgentInput` returns.
#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedAgent {
    pub name: String,
    pub description: String,
    pub content: String,
    pub metadata: Value,
}

/// `input.metadata?.<key>`: JSON `null` reads as nullish too.
fn input_meta<'a>(input: &AgentInput<'a>, key: &str) -> Option<&'a Value> {
    match input.metadata? {
        Value::Object(map) => map.get(key),
        _ => None,
    }
}

fn merged_metadata(mut slots: Slots, input: &AgentInput) -> Value {
    if let Some(meta) = input.metadata {
        for (k, v) in json_spread_entries(meta) {
            set_slot(&mut slots, &k, Some(v));
        }
    }
    slots_json(slots)
}

/// `normalizeAgentInput`: a Codex TOML or Markdown agent read into name, description,
/// instructions and metadata; `None` when it does not read. `Err` where the original throws.
pub fn normalize_agent_input(input: &AgentInput) -> Result<Option<NormalizedAgent>, AgentError> {
    let wire_format = input_meta(input, "wire_format");
    if input.source.ends_with(".toml") || wire_format.and_then(Value::as_str) == Some("codex-toml")
    {
        let Some((name, description, instructions, slots)) = parse_codex(input.content) else {
            return Ok(None);
        };
        return Ok(Some(NormalizedAgent {
            name,
            description,
            content: instructions,
            metadata: merged_metadata(slots, input),
        }));
    }
    let filename = input.source.rsplit('/').next().unwrap_or_default();
    let markdown = input.content.starts_with("---")
        || match wire_format {
            None | Some(Value::Null) => false,
            Some(Value::String(s)) => s.starts_with("markdown"),
            Some(_) => {
                return Err(type_error(
                    "input.metadata?.wire_format?.startsWith is not a function",
                ));
            }
        };
    if markdown {
        let Some((name, description, instructions, slots)) =
            parse_markdown(input.content, filename)
        else {
            return Ok(None);
        };
        let description = if description.is_empty() {
            input.description.unwrap_or_default().to_owned()
        } else {
            description
        };
        return Ok(Some(NormalizedAgent {
            name,
            description,
            content: instructions,
            metadata: merged_metadata(slots, input),
        }));
    }
    Ok(Some(NormalizedAgent {
        name: input.name.to_owned(),
        description: input.description.unwrap_or_default().to_owned(),
        content: input.content.to_owned(),
        metadata: match input.metadata {
            None | Some(Value::Null) => Value::Object(Map::new()),
            Some(meta) => meta.clone(),
        },
    }))
}
