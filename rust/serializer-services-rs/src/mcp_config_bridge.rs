//! `src/services/mcp-config-bridge.ts` and `src/services/environment-var-substitution.ts`:
//! MCP server entries read from and written to each harness's spelling, drift
//! equivalence, and `${VAR}` substitution. Pure: text and JSON in, JSON out.
//!
//! Metadata is the JSON object the original holds, read with JavaScript semantics
//! (`!== undefined` is "the key is there", `||` is truthiness), so odd stored values
//! behave as they do there, including the `TypeError`s a `null` raises.

use emit_rs::js::{ordered_entries, to_number, truthy, utf16_len};
use serde_json::{Map, Value};

/// A thrown error as `${name}: ${message}`.
pub type JsResult<T> = Result<T, String>;

/// A value with substitutions made, and the `${VAR}` names that had no value (sorted).
pub type Substituted<T> = (T, Vec<String>);

/// `AP_MCP_SCHEMA_URL` from `src/services/agent-plugins/schema-registry.ts`.
pub const AP_MCP_SCHEMA_URL: &str = "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json";

fn type_error(message: impl AsRef<str>) -> String {
    format!("TypeError: {}", message.as_ref())
}

fn null_read(property: &str) -> String {
    type_error(format!(
        "Cannot read properties of null (reading '{property}')"
    ))
}

/// `a ?? b` over object keys: the first that is there and not `null`.
fn nullish<'a>(entry: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .find_map(|key| entry.get(*key).filter(|v| !v.is_null()))
}

fn as_str(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str)
}

/// `Object.keys(value).length`.
fn keys_len(value: &Value) -> JsResult<usize> {
    Ok(match value {
        Value::Null => return Err(type_error("Cannot convert undefined or null to object")),
        Value::Object(map) => map.len(),
        Value::Array(items) => items.len(),
        Value::String(s) => utf16_len(s),
        Value::Bool(_) | Value::Number(_) => 0,
    })
}

/// `value.length > 0`.
fn has_length(value: &Value) -> JsResult<bool> {
    Ok(match value {
        Value::Null => return Err(null_read("length")),
        Value::Array(items) => !items.is_empty(),
        Value::String(s) => !s.is_empty(),
        Value::Object(map) => map.get("length").is_some_and(|n| to_number(n) > 0.0),
        Value::Bool(_) | Value::Number(_) => false,
    })
}

fn string_list(value: Option<&Value>) -> Option<Vec<Value>> {
    let list: Vec<Value> = value?
        .as_array()?
        .iter()
        .filter(|v| v.is_string())
        .cloned()
        .collect();
    (!list.is_empty()).then_some(list)
}

/// `parseStringRecord`: the string values of an object; `undefined` when none.
/// An own `__proto__` string cannot be assigned, as in the original.
fn string_record(value: Option<&Value>) -> Option<Map<String, Value>> {
    let map = value?.as_object()?;
    let out: Map<String, Value> = ordered_entries(map)
        .into_iter()
        .filter(|(k, v)| v.is_string() && k.as_str() != "__proto__")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    (!out.is_empty()).then_some(out)
}

/// `parseMcpToolFilters`.
pub fn parse_mcp_tool_filters(entry: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(list) = string_list(nullish(entry, &["enabled_tools", "includeTools"])) {
        out.insert("enabled_tools".into(), Value::Array(list));
    }
    if let Some(list) = string_list(nullish(
        entry,
        &["disabled_tools", "excludeTools", "disabledTools"],
    )) {
        out.insert("disabled_tools".into(), Value::Array(list));
    }
    out
}

fn auth_metadata(value: Option<&Value>) -> Option<Map<String, Value>> {
    let value = value?.as_object()?;
    let mut auth = Map::new();
    for key in ["CLIENT_ID", "CLIENT_SECRET"] {
        if let Some(v) = value.get(key).filter(|v| v.is_string()) {
            auth.insert(key.into(), v.clone());
        }
    }
    if let Some(scopes) = string_list(value.get("scopes")) {
        auth.insert("scopes".into(), Value::Array(scopes));
    }
    (!auth.is_empty()).then_some(auth)
}

/// `inferMcpTransport`.
pub fn infer_mcp_transport(entry: &Map<String, Value>) -> &'static str {
    if let Some(Value::String(t)) = nullish(entry, &["type", "transport"]) {
        match t.to_lowercase().as_str() {
            "http" | "remote" | "sse" | "streamable_http" | "streamable-http"
            | "streamablehttp" => return "http",
            "stdio" => return "stdio",
            _ => {}
        }
    }
    if as_str(entry.get("protocol")) == Some("sse")
        || ["url", "uri", "serverUrl", "httpUrl"]
            .iter()
            .any(|k| entry.get(*k).is_some_and(Value::is_string))
    {
        return "http";
    }
    "stdio"
}

fn remote_transport(entry: &Map<String, Value>, raw_type: Option<&str>) -> Option<&'static str> {
    match raw_type {
        Some("sse") => Some("sse"),
        Some("streamable-http" | "streamableHttp") => Some("streamable-http"),
        _ if entry.get("httpUrl").is_some_and(Value::is_string)
            && !entry.get("url").is_some_and(Value::is_string) =>
        {
            Some("streamable-http")
        }
        _ => None,
    }
}

/// `parseMcpServerEntry`: `None` for anything but an object.
pub fn parse_mcp_server_entry(entry: &Value) -> Option<Map<String, Value>> {
    let entry = entry.as_object()?;
    let transport = infer_mcp_transport(entry);
    let mut command = None;
    let mut args: Option<Vec<Value>> = None;
    match nullish(entry, &["command", "cmd"]) {
        Some(Value::Array(parts)) => {
            command = parts.first().filter(|v| v.is_string()).cloned();
            args = Some(
                parts
                    .iter()
                    .skip(1)
                    .filter(|v| v.is_string())
                    .cloned()
                    .collect(),
            );
        }
        Some(v @ Value::String(_)) => command = Some(v.clone()),
        _ => {}
    }
    if let Some(Value::Array(items)) = entry.get("args") {
        args = Some(items.iter().filter(|v| v.is_string()).cloned().collect());
    }
    let url = ["url", "uri", "serverUrl", "httpUrl"]
        .iter()
        .find_map(|k| entry.get(*k).filter(|v| v.is_string()));
    let env = string_record(nullish(entry, &["env", "envs", "environment"]));
    let headers = string_record(entry.get("headers"));
    let auth = auth_metadata(entry.get("auth"));
    let raw_type = as_str(entry.get("type"));
    let http_transport = remote_transport(entry, raw_type);
    let cwd = entry.get("cwd").filter(|v| v.is_string());
    let env_file = entry
        .get("envFile")
        .filter(|v| v.is_string())
        .or_else(|| entry.get("env_file").filter(|v| v.is_string()));

    let mut out = Map::new();
    out.insert("transport".into(), transport.into());
    if let Some(command) = command {
        out.insert("command".into(), command);
    }
    if let Some(url) = url {
        out.insert("url".into(), url.clone());
    }
    if let Some(args) = args.filter(|a| !a.is_empty()) {
        out.insert("args".into(), Value::Array(args));
    }
    if let Some(env) = env {
        out.insert("env".into(), Value::Object(env));
    }
    if let Some(headers) = headers {
        out.insert("headers".into(), Value::Object(headers));
    }
    if let Some(t) = http_transport {
        out.insert("http_transport".into(), t.into());
    }
    if let Some(cwd) = cwd {
        out.insert("cwd".into(), cwd.clone());
    }
    if let Some(t) = raw_type {
        out.insert("connection_type".into(), t.into());
    }
    if let Some(f) = env_file {
        out.insert("env_file".into(), f.clone());
    }
    if let Some(auth) = auth {
        out.insert("auth".into(), Value::Object(auth));
    }
    out.extend(parse_mcp_tool_filters(entry));
    Some(out)
}

/// `parseMcpServersDocument`: servers by name, in `Object.entries` order. A server
/// named `__proto__` becomes the result's prototype in the original, so it is left out.
pub fn parse_mcp_servers_document(document: &Value) -> Map<String, Value> {
    let mut result = Map::new();
    let Some(document) = document.as_object() else {
        return result;
    };
    let Some(Value::Object(servers)) = nullish(
        document,
        &["mcpServers", "mcp_servers", "mcp", "context_servers"],
    ) else {
        return result;
    };
    let agent_plugins = as_str(document.get("$schema")) == Some(AP_MCP_SCHEMA_URL);
    for (name, entry) in ordered_entries(servers) {
        let Some(mut metadata) = parse_mcp_server_entry(entry) else {
            continue;
        };
        if agent_plugins && as_str(metadata.get("connection_type")) != Some("sse") {
            metadata.shift_remove("connection_type");
        }
        if name != "__proto__" {
            result.insert(name.clone(), Value::Object(metadata));
        }
    }
    result
}

fn equivalence_key(metadata: &Map<String, Value>) -> String {
    let mut key = Map::new();
    if let Some(t) = metadata.get("transport") {
        key.insert("transport".into(), t.clone());
    }
    for field in [
        "command",
        "url",
        "args",
        "env",
        "headers",
        "env_file",
        "auth",
        "enabled_tools",
        "disabled_tools",
    ] {
        let value = metadata.get(field).cloned().unwrap_or(Value::Null);
        key.insert(field.into(), value);
    }
    emit_rs::json::stringify(&Value::Object(key), "")
}

/// `mcpServerMetadataEquivalent`.
pub fn mcp_server_metadata_equivalent(
    left: &Map<String, Value>,
    right: &Map<String, Value>,
) -> bool {
    equivalence_key(left) == equivalence_key(right)
}

fn utf16_sorted(map: &Map<String, Value>) -> Vec<&String> {
    let mut names: Vec<&String> = map.keys().collect();
    names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    names
}

/// `mcpConfigContentsEquivalent`. `JSON.parse` takes a lone surrogate escape and
/// numbers past the f64 range, which serde_json refuses; such text is not equivalent
/// here.
pub fn mcp_config_contents_equivalent(left: &str, right: &str) -> bool {
    let (Ok(left), Ok(right)) = (
        serde_json::from_str::<Value>(left),
        serde_json::from_str::<Value>(right),
    ) else {
        return false;
    };
    let left = parse_mcp_servers_document(&left);
    let right = parse_mcp_servers_document(&right);
    let (left_names, right_names) = (utf16_sorted(&left), utf16_sorted(&right));
    left_names == right_names
        && left_names.iter().all(|name| {
            let as_map =
                |m: &Map<String, Value>| m[name.as_str()].as_object().cloned().unwrap_or_default();
            mcp_server_metadata_equivalent(&as_map(&left), &as_map(&right))
        })
}

fn unique_sorted(mut keys: Vec<String>) -> Vec<String> {
    keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    keys.dedup();
    keys
}

/// `substituteEnvironmentVars`: `${NAME}` (`[A-Z_][A-Z0-9_]*`) replaced from `vars`;
/// names with no value are left as written and reported, sorted.
pub fn substitute_environment_vars(
    template: &str,
    vars: &Map<String, Value>,
) -> (String, Vec<String>) {
    let mut out = String::with_capacity(template.len());
    let mut missing = Vec::new();
    let mut rest = template;
    while let Some(at) = rest.find("${") {
        out.push_str(&rest[..at]);
        let after = &rest[at + 2..];
        let name_len = after
            .char_indices()
            .take_while(|(i, c)| {
                c.is_ascii_uppercase() || *c == '_' || (*i > 0 && c.is_ascii_digit())
            })
            .count();
        if name_len > 0 && after[name_len..].starts_with('}') {
            let name = &after[..name_len];
            match vars.get(name) {
                Some(value) => out.push_str(&emit_rs::js::to_string(value)),
                None => {
                    missing.push(name.to_owned());
                    out.push_str(&rest[at..at + 3 + name_len]);
                }
            }
            rest = &after[name_len + 1..];
        } else {
            out.push('$');
            rest = &rest[at + 1..];
        }
    }
    out.push_str(rest);
    (out, unique_sorted(missing))
}

/// `collectEnvironmentVarPlaceholders`.
pub fn collect_environment_var_placeholders(template: &str) -> Vec<String> {
    substitute_environment_vars(template, &Map::new()).1
}

/// `substituteEnvironmentVars(template, vars)` where the original's `template` may not
/// be a string: `template.replace` throws as it does there.
fn substitute_value(
    template: &Value,
    vars: &Map<String, Value>,
    missing: &mut Vec<String>,
) -> JsResult<Value> {
    match template {
        Value::String(s) => {
            let (value, keys) = substitute_environment_vars(s, vars);
            missing.extend(keys);
            Ok(Value::String(value))
        }
        Value::Null => Err(null_read("replace")),
        _ => Err(type_error("template.replace is not a function")),
    }
}

/// `Object.entries(value)` for the original's `Object.fromEntries(Object.entries(x).map(...))`.
fn js_entries(value: &Value) -> JsResult<Vec<(String, Value)>> {
    Ok(match value {
        Value::Null => return Err(type_error("Cannot convert undefined or null to object")),
        Value::Object(map) => ordered_entries(map)
            .into_iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v.clone()))
            .collect(),
        Value::String(s) => s
            .chars()
            .enumerate()
            .map(|(i, c)| (i.to_string(), Value::String(c.to_string())))
            .collect(),
        Value::Bool(_) | Value::Number(_) => Vec::new(),
    })
}

/// `substituteMcpServerMetadata`: the metadata with `${VAR}`s replaced in `command`,
/// `args`, `url`, `env` and `headers` values and the OAuth client id and secret, and
/// the names that had no value.
pub fn substitute_mcp_server_metadata(
    metadata: &Map<String, Value>,
    vars: &Map<String, Value>,
) -> JsResult<Substituted<Map<String, Value>>> {
    let mut missing = Vec::new();
    let mut out = metadata.clone();
    if let Some(command) = metadata.get("command") {
        out["command"] = substitute_value(command, vars, &mut missing)?;
    }
    if let Some(args) = metadata.get("args") {
        out["args"] = match args {
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .map(|arg| substitute_value(arg, vars, &mut missing))
                    .collect::<JsResult<_>>()?,
            ),
            Value::Null => return Err(null_read("map")),
            _ => return Err(type_error("args.map is not a function")),
        };
    }
    if let Some(url) = metadata.get("url") {
        out["url"] = substitute_value(url, vars, &mut missing)?;
    }
    for field in ["env", "headers"] {
        if let Some(record) = metadata.get(field) {
            let mut substituted = Map::new();
            for (key, value) in js_entries(record)? {
                substituted.insert(key, substitute_value(&value, vars, &mut missing)?);
            }
            out[field] = Value::Object(substituted);
        }
    }
    if let Some(auth) = metadata.get("auth") {
        if auth.is_null() {
            return Err(null_read("CLIENT_ID"));
        }
        let fields = auth.as_object();
        let mut next = Map::new();
        for key in ["CLIENT_ID", "CLIENT_SECRET"] {
            if let Some(value) = fields.and_then(|f| f.get(key)) {
                next.insert(key.into(), substitute_value(value, vars, &mut missing)?);
            }
        }
        if let Some(scopes) = fields.and_then(|f| f.get("scopes")) {
            next.insert("scopes".into(), scopes.clone());
        }
        out["auth"] = Value::Object(next);
    }
    Ok((out, unique_sorted(missing)))
}

/// `substituteResourceMetadata`: an `mcp_server` resource's metadata substituted; any
/// other resource as it is.
pub fn substitute_resource_metadata(
    resource: &Map<String, Value>,
    vars: &Map<String, Value>,
) -> JsResult<Substituted<Map<String, Value>>> {
    if resource.get("type").and_then(Value::as_str) != Some("mcp_server") {
        return Ok((resource.clone(), Vec::new()));
    }
    let metadata = match resource.get("metadata") {
        Some(Value::Object(map)) => map,
        None => {
            return Err(type_error(
                "Cannot read properties of undefined (reading 'command')",
            ));
        }
        Some(Value::Null) => return Err(null_read("command")),
        // Not a stored shape: the original would read a primitive's (absent) fields.
        Some(_) => return Ok((resource.clone(), Vec::new())),
    };
    let (metadata, missing) = substitute_mcp_server_metadata(metadata, vars)?;
    let mut out = resource.clone();
    out.insert("metadata".into(), Value::Object(metadata));
    Ok((out, missing))
}

/// `substituteResourcesForApply`.
pub fn substitute_resources_for_apply(
    resources: &[Map<String, Value>],
    vars: &Map<String, Value>,
) -> JsResult<Substituted<Vec<Map<String, Value>>>> {
    let mut missing = Vec::new();
    let mut out = Vec::with_capacity(resources.len());
    for resource in resources {
        let (updated, keys) = substitute_resource_metadata(resource, vars)?;
        missing.extend(keys);
        out.push(updated);
    }
    Ok((out, unique_sorted(missing)))
}

fn is_remote(metadata: &Map<String, Value>) -> bool {
    as_str(metadata.get("transport")) == Some("http") || metadata.get("url").is_some_and(truthy)
}

fn copy(entry: &mut Map<String, Value>, metadata: &Map<String, Value>, from: &str, to: &str) {
    if let Some(v) = metadata.get(from) {
        entry.insert(to.into(), v.clone());
    }
}

fn copy_if(
    entry: &mut Map<String, Value>,
    metadata: &Map<String, Value>,
    key: &str,
    keep: fn(&Value) -> JsResult<bool>,
) -> JsResult<()> {
    if let Some(v) = metadata.get(key)
        && keep(v)?
    {
        entry.insert(key.into(), v.clone());
    }
    Ok(())
}

fn has_keys(v: &Value) -> JsResult<bool> {
    Ok(keys_len(v)? > 0)
}

fn stdio_fields(entry: &mut Map<String, Value>, metadata: &Map<String, Value>) -> JsResult<()> {
    copy(entry, metadata, "command", "command");
    copy_if(entry, metadata, "args", has_length)?;
    copy_if(entry, metadata, "env", has_keys)
}

/// `emitCursorMcpServerEntry`.
pub fn emit_cursor_mcp_server_entry(metadata: &Map<String, Value>) -> JsResult<Map<String, Value>> {
    let mut entry = Map::new();
    if is_remote(metadata) {
        copy(&mut entry, metadata, "url", "url");
        copy_if(&mut entry, metadata, "headers", has_keys)?;
        if let Some(auth) = metadata.get("auth") {
            if auth.is_null() {
                return Err(null_read("CLIENT_ID"));
            }
            let fields = auth.as_object();
            let mut out = Map::new();
            for key in ["CLIENT_ID", "CLIENT_SECRET"] {
                if let Some(v) = fields.and_then(|f| f.get(key)) {
                    out.insert(key.into(), v.clone());
                }
            }
            if let Some(scopes) = fields.and_then(|f| f.get("scopes"))
                && has_length(scopes)?
            {
                out.insert("scopes".into(), scopes.clone());
            }
            if !out.is_empty() {
                entry.insert("auth".into(), Value::Object(out));
            }
        }
        return Ok(entry);
    }
    entry.insert("type".into(), "stdio".into());
    stdio_fields(&mut entry, metadata)?;
    copy(&mut entry, metadata, "env_file", "envFile");
    Ok(entry)
}

/// `emitGeminiMcpServerEntry`: remote servers under `httpUrl`, or `url` for SSE.
pub fn emit_gemini_mcp_server_entry(metadata: &Map<String, Value>) -> JsResult<Map<String, Value>> {
    let mut entry = Map::new();
    if is_remote(metadata) {
        let sse = as_str(metadata.get("http_transport")) == Some("sse")
            || as_str(metadata.get("connection_type")) == Some("sse");
        copy(
            &mut entry,
            metadata,
            "url",
            if sse { "url" } else { "httpUrl" },
        );
        copy_if(&mut entry, metadata, "headers", has_keys)?;
    } else {
        stdio_fields(&mut entry, metadata)?;
        copy(&mut entry, metadata, "cwd", "cwd");
    }
    copy(&mut entry, metadata, "enabled_tools", "includeTools");
    copy(&mut entry, metadata, "disabled_tools", "excludeTools");
    Ok(entry)
}

/// `emitPlainMcpServerEntry(metadata, { typeField, disabledToolsKey })`.
pub fn emit_plain_mcp_server_entry(
    metadata: &Map<String, Value>,
    type_field: bool,
    disabled_tools_key: Option<&str>,
) -> JsResult<Map<String, Value>> {
    let mut entry = Map::new();
    if is_remote(metadata) {
        if type_field {
            entry.insert("type".into(), "http".into());
        }
        copy(&mut entry, metadata, "url", "url");
        copy_if(&mut entry, metadata, "headers", has_keys)?;
    } else {
        if type_field {
            entry.insert("type".into(), "stdio".into());
        }
        stdio_fields(&mut entry, metadata)?;
    }
    if let Some(key) = disabled_tools_key {
        copy(&mut entry, metadata, "disabled_tools", key);
    }
    Ok(entry)
}
