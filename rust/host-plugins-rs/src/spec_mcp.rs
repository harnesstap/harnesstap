//! `src/services/agent-plugins/spec-mcp.ts`, the writing half: an Agent Plugins 1.0.0
//! `mcp.json` built from HarnessTap MCP metadata, with what the spec shape cannot carry kept in
//! `com.harnesstap/mcp.toml`. Text in, text out: nothing is read or written here.
//!
//! Servers are JSON objects as `parseMcpServersDocument` or resource metadata give them. Held,
//! as [`SpecMcpError::Held`], where a field has a type the original's typing does not allow
//! (it would then follow JavaScript coercions this port does not model): a `transport`,
//! `command`, `url`, `cwd`, `connection_type` or `http_transport` that is not a string
//! (`transport` must be present), `args` that is not an array, or `env` or `headers` that is
//! not an object of strings. Also held: a server named `__proto__`, or an `env` or `headers`
//! key `__proto__` (assigning it sets the prototype instead of adding a key). A held server
//! refuses the whole build.

use crate::js::utf16_cmp;
use crate::schema_registry::AP_MCP_SCHEMA_URL;
use serde_json::{Map, Value};

/// `HT_EXTENSION_NAMESPACE` of `agent-plugins/manifest.ts`.
pub const HT_EXTENSION_NAMESPACE: &str = "com.harnesstap";
/// `HT_EXTENSION_SCHEMA` of `agent-plugins/manifest.ts`.
pub const HT_EXTENSION_SCHEMA: &str = "urn:harnesstap:ap-extension:v1";
/// `HT_MCP_EXTRAS_PATH`.
pub const HT_MCP_EXTRAS_PATH: &str = "com.harnesstap/mcp.toml";

const RESERVED_ENV_NAMES: [&str; 2] = ["PLUGIN_ROOT", "PLUGIN_DATA"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpecMcpError {
    /// A server field of a type the port does not model; the build is refused.
    Held(String),
    /// `formatMcpExtrasToml`: smol-toml's `stringify` threw.
    Toml(String),
}

/// `SpecMcpBuild`.
#[derive(Debug, Clone, PartialEq)]
pub struct SpecMcpBuild {
    /// `{ $schema, mcpServers }`.
    pub document: Value,
    /// Per-server fields kept only in `com.harnesstap/mcp.toml`, in `Object.keys` order.
    pub extras: Map<String, Value>,
    pub warnings: Vec<String>,
}

fn array_index(key: &str) -> Option<u32> {
    if key.is_empty()
        || (key.len() > 1 && key.starts_with('0'))
        || !key.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    key.parse::<u32>().ok().filter(|&n| n != u32::MAX)
}

/// An object built by assigning `entries` in order: `Object.keys` lists array-index keys
/// first, ascending, then the rest in first-assignment order; a later value wins.
pub fn js_object(entries: Vec<(String, Value)>) -> Map<String, Value> {
    let mut assigned: Vec<(String, Value)> = Vec::new();
    for (k, v) in entries {
        match assigned.iter_mut().find(|(key, _)| *key == k) {
            Some(slot) => slot.1 = v,
            None => assigned.push((k, v)),
        }
    }
    let (mut indexed, rest): (Vec<_>, Vec<_>) = assigned
        .into_iter()
        .partition(|(k, _)| array_index(k).is_some());
    indexed.sort_by_key(|(k, _)| array_index(k));
    indexed.into_iter().chain(rest).collect()
}

/// `hasForeignPlaceholder`: a `${NAME}` other than `${PLUGIN_ROOT}` and `${PLUGIN_DATA}`.
pub fn has_foreign_placeholder(value: &str) -> bool {
    let b = value.as_bytes();
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] == b'$' && b[i + 1] == b'{' {
            let start = i + 2;
            let mut j = start;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
                j += 1;
            }
            if j > start && !b[start].is_ascii_digit() && j < b.len() && b[j] == b'}' {
                let name = &value[start..j];
                if name != "PLUGIN_ROOT" && name != "PLUGIN_DATA" {
                    return true;
                }
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    false
}

/// `/(?:^|_)(?:TOKEN|SECRET|KEY|PASSWORD)$/i` (ASCII case folding, as without the `u` flag).
fn secret_key(key: &str) -> bool {
    let b = key.as_bytes();
    ["TOKEN", "SECRET", "KEY", "PASSWORD"].iter().any(|w| {
        let n = w.len();
        b.len() >= n
            && b[b.len() - n..].eq_ignore_ascii_case(w.as_bytes())
            && (b.len() == n || b[b.len() - n - 1] == b'_')
    })
}

fn secret_header(key: &str) -> bool {
    [
        "authorization",
        "proxy-authorization",
        "x-api-key",
        "api-key",
    ]
    .iter()
    .any(|h| key.eq_ignore_ascii_case(h))
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Env,
    Header,
}

fn is_secret_like(key: &str, value: &str, kind: Kind) -> bool {
    has_foreign_placeholder(value)
        || (kind == Kind::Header && secret_header(key))
        || secret_key(key)
}

type Record = Vec<(String, String)>;

fn split_portable(record: Option<&Record>, kind: Kind) -> (Record, Record) {
    let (mut portable, mut moved) = (Vec::new(), Vec::new());
    for (key, value) in record.into_iter().flatten() {
        let pair = (key.clone(), value.clone());
        if (kind == Kind::Env && RESERVED_ENV_NAMES.contains(&key.as_str()))
            || is_secret_like(key, value, kind)
        {
            moved.push(pair);
        } else {
            portable.push(pair);
        }
    }
    (portable, moved)
}

fn record_value(record: &Record) -> Value {
    Value::Object(js_object(
        record
            .iter()
            .map(|(k, v)| (k.clone(), Value::from(v.as_str())))
            .collect(),
    ))
}

/// The typed view of one server; `None` fields are `undefined`.
struct Meta<'a> {
    raw: &'a Map<String, Value>,
    transport: &'a str,
    command: Option<&'a str>,
    url: Option<&'a str>,
    cwd: Option<&'a str>,
    connection_type: Option<&'a str>,
    http_transport: Option<&'a str>,
    args: Option<&'a Value>,
    env: Option<Record>,
    headers: Option<Record>,
}

fn held(name: &str, field: &str) -> SpecMcpError {
    SpecMcpError::Held(format!(
        "MCP server \"{name}\": `{field}` has a type the port does not model"
    ))
}

fn meta<'a>(name: &str, value: &'a Value) -> Result<Meta<'a>, SpecMcpError> {
    let raw = value.as_object().ok_or_else(|| held(name, "metadata"))?;
    let string = |field: &str| -> Result<Option<&'a str>, SpecMcpError> {
        match raw.get(field) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.as_str())),
            Some(_) => Err(held(name, field)),
        }
    };
    let record = |field: &str| -> Result<Option<Record>, SpecMcpError> {
        match raw.get(field) {
            None => Ok(None),
            Some(Value::Object(m)) => m
                .iter()
                .map(|(k, v)| match v {
                    Value::String(s) if k != "__proto__" => Ok((k.clone(), s.clone())),
                    _ => Err(held(name, field)),
                })
                .collect::<Result<Vec<_>, _>>()
                .map(Some),
            Some(_) => Err(held(name, field)),
        }
    };
    let args = match raw.get("args") {
        None => None,
        Some(a @ Value::Array(_)) => Some(a),
        Some(_) => return Err(held(name, "args")),
    };
    Ok(Meta {
        raw,
        transport: string("transport")?.ok_or_else(|| held(name, "transport"))?,
        command: string("command")?,
        url: string("url")?,
        cwd: string("cwd")?,
        connection_type: string("connection_type")?,
        http_transport: string("http_transport")?,
        args,
        env: record("env")?,
        headers: record("headers")?,
    })
}

fn non_empty(record: &Option<Record>) -> bool {
    record.as_ref().is_some_and(|r| !r.is_empty())
}

fn spec_remote_type(meta: &Meta) -> &'static str {
    match meta.http_transport {
        Some("sse") => "sse",
        Some("streamable-http") => "streamable-http",
        _ if meta.connection_type.map(str::to_lowercase).as_deref() == Some("sse") => "sse",
        _ => "streamable-http",
    }
}

struct SpecEntry {
    entry: Option<Map<String, Value>>,
    extra: Vec<(String, Value)>,
    moved_secret: bool,
}

fn to_spec_entry(meta: &Meta, carry: &[&str]) -> SpecEntry {
    let mut extra: Vec<(String, Value)> = Vec::new();
    let mut entry: Option<Vec<(String, Value)>> = None;
    let mut moved_secret = false;
    let truthy = |s: Option<&str>| s.is_some_and(|s| !s.is_empty());

    if meta.transport == "http" && truthy(meta.url) {
        let mut e = vec![
            ("type".to_owned(), Value::from(spec_remote_type(meta))),
            ("url".to_owned(), Value::from(meta.url.unwrap_or_default())),
        ];
        let (portable, moved) = split_portable(meta.headers.as_ref(), Kind::Header);
        if !portable.is_empty() {
            e.push(("headers".into(), record_value(&portable)));
        }
        if !moved.is_empty() {
            extra.push(("headers".into(), record_value(&moved)));
            moved_secret = true;
        }
        let (portable, moved) = split_portable(meta.env.as_ref(), Kind::Env);
        if !portable.is_empty() || !moved.is_empty() {
            let mut merged = moved.clone();
            merged.extend(portable);
            extra.push(("env".into(), record_value(&merged)));
        }
        if !moved.is_empty() {
            moved_secret = true;
        }
        if let Some(c) = meta.connection_type.filter(|c| *c != "sse") {
            extra.push(("connection_type".into(), Value::from(c)));
        }
        entry = Some(e);
    } else if truthy(meta.command) {
        let mut e = vec![
            ("type".to_owned(), Value::from("stdio")),
            (
                "command".to_owned(),
                Value::from(meta.command.unwrap_or_default()),
            ),
        ];
        if let Some(args) = meta.args {
            e.push(("args".into(), args.clone()));
        }
        if let Some(cwd) = meta.cwd.filter(|c| !c.is_empty()) {
            e.push(("cwd".into(), Value::from(cwd)));
        }
        let (portable, moved) = split_portable(meta.env.as_ref(), Kind::Env);
        if !portable.is_empty() {
            e.push(("env".into(), record_value(&portable)));
        }
        if !moved.is_empty() {
            if moved
                .iter()
                .any(|(k, _)| !RESERVED_ENV_NAMES.contains(&k.as_str()))
            {
                moved_secret = true;
            }
            extra.push(("env".into(), record_value(&moved)));
        }
        if meta.transport != "stdio" {
            extra.push(("transport".into(), Value::from(meta.transport)));
        }
        if let Some(c) = meta.connection_type {
            extra.push(("connection_type".into(), Value::from(c)));
        }
        entry = Some(e);
    } else {
        extra.push(("transport".into(), Value::from(meta.transport)));
        if let Some(url) = meta.url {
            extra.push(("url".into(), Value::from(url)));
        }
        if let Some(args) = meta.args {
            extra.push(("args".into(), args.clone()));
        }
        if non_empty(&meta.env) {
            extra.push((
                "env".into(),
                record_value(meta.env.as_ref().unwrap_or(&Vec::new())),
            ));
        }
        if non_empty(&meta.headers) {
            extra.push((
                "headers".into(),
                record_value(meta.headers.as_ref().unwrap_or(&Vec::new())),
            ));
        }
        if let Some(c) = meta.connection_type {
            extra.push(("connection_type".into(), Value::from(c)));
        }
    }

    for key in carry {
        if let Some(value) = meta.raw.get(*key)
            && !extra.iter().any(|(k, _)| k == key)
        {
            extra.push(((*key).to_owned(), value.clone()));
        }
    }
    SpecEntry {
        entry: entry.map(js_object),
        extra,
        moved_secret,
    }
}

/// `buildSpecMcpJson(servers, { carry })`. `servers` is in `Object.keys` order.
pub fn build_spec_mcp_json(
    servers: &Map<String, Value>,
    carry: &[&str],
) -> Result<SpecMcpBuild, SpecMcpError> {
    let mut names: Vec<&String> = servers.keys().collect();
    names.sort_by(|a, b| utf16_cmp(a, b));
    let mut mcp_servers = Vec::new();
    let mut extras = Vec::new();
    let mut warnings = Vec::new();
    for name in names {
        let value = &servers[name];
        if value.is_null() {
            continue;
        }
        if name == "__proto__" {
            return Err(held(name, "name"));
        }
        let meta = meta(name, value)?;
        let built = to_spec_entry(&meta, carry);
        if let Some(entry) = built.entry {
            mcp_servers.push((name.clone(), Value::Object(entry)));
        }
        if !built.extra.is_empty() {
            extras.push((name.clone(), Value::Object(js_object(built.extra))));
        }
        if built.moved_secret {
            warnings.push(format!(
                "MCP server \"{name}\": moved secret-like env or header values to com.harnesstap; other Agent Plugins clients need setup outside HarnessTap"
            ));
        }
    }
    let mut document = Map::new();
    document.insert("$schema".into(), Value::from(AP_MCP_SCHEMA_URL));
    document.insert("mcpServers".into(), Value::Object(js_object(mcp_servers)));
    Ok(SpecMcpBuild {
        document: Value::Object(document),
        extras: js_object(extras),
        warnings,
    })
}

/// `formatSpecMcpJson`: `JSON.stringify(document, null, 2)`.
pub fn format_spec_mcp_json(document: &Value) -> String {
    emit_rs::json::stringify(document, "  ")
}

/// `sortKeysDeep`: keys sorted by UTF-16 units, then placed as a JavaScript object places them.
fn sort_keys_deep(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(sort_keys_deep).collect()),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| utf16_cmp(a, b));
            Value::Object(js_object(
                keys.into_iter()
                    .map(|k| (k.clone(), sort_keys_deep(&map[k])))
                    .collect(),
            ))
        }
        other => other.clone(),
    }
}

/// `formatTransportToml`.
pub fn format_transport_toml(document: &Map<String, Value>) -> Result<String, String> {
    let Value::Object(sorted) = sort_keys_deep(&Value::Object(document.clone())) else {
        unreachable!("an object sorts to an object")
    };
    config_edit_rs::toml_stringify(&sorted).map(|text| format!("{text}\n"))
}

/// `formatMcpExtrasToml`: `formatTransportToml({ schema, servers: extras })`.
pub fn format_mcp_extras_toml(extras: &Map<String, Value>) -> Result<String, SpecMcpError> {
    let mut doc = Map::new();
    doc.insert("schema".into(), Value::from(HT_EXTENSION_SCHEMA));
    doc.insert("servers".into(), Value::Object(extras.clone()));
    format_transport_toml(&doc).map_err(SpecMcpError::Toml)
}

/// `isSpecMcpDocument`.
pub fn is_spec_mcp_document(document: &Value) -> bool {
    document
        .as_object()
        .is_some_and(|d| d.get("$schema").and_then(Value::as_str) == Some(AP_MCP_SCHEMA_URL))
}
