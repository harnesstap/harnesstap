//! Reading a package's MCP servers: `parseSpecMcpJson` (`agent-plugins/spec-mcp-parse.ts`) and
//! the merge of `com.harnesstap/mcp.toml` (`mergeExtra` in `spec-load.ts`, the same rule as
//! `readApMcpServers` in `spec-mcp.ts`). Pure. The checks that follow symlinks under a package
//! root are not ported: no import passes a root.

use crate::{BundleError, R};
use emit_rs::js::{is_space, ordered_entries};
use serde_json::{Map, Value, json};

/// `SpecMcpParse`: the servers by name, the skipped ones with the reason, or why the file is
/// unusable.
pub(crate) enum SpecMcp {
    Disabled(String),
    Servers {
        servers: Map<String, Value>,
        skipped: Vec<(String, String)>,
    },
}

/// `lexicalInside`.
fn lexical_inside(path: &str) -> bool {
    let mut depth = 0i64;
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => depth += 1,
        }
    }
    true
}

/// What follows `./`, `${PLUGIN_ROOT}` or `${PLUGIN_DATA}` in a `cwd`.
fn cwd_suffix(cwd: &str) -> Option<&str> {
    if let Some(rest) = cwd.strip_prefix("./") {
        return Some(rest);
    }
    let rest = cwd
        .strip_prefix("${PLUGIN_ROOT}")
        .or_else(|| cwd.strip_prefix("${PLUGIN_DATA}"))?;
    if rest.is_empty() {
        Some("")
    } else {
        rest.strip_prefix('/')
    }
}

fn cwd_problem(cwd: &str) -> Option<String> {
    match cwd_suffix(cwd) {
        None => Some(format!(
            "cwd \"{cwd}\" is not plugin-relative or a PLUGIN_ROOT or PLUGIN_DATA path"
        )),
        Some(suffix) if !lexical_inside(suffix) => {
            Some(format!("cwd \"{cwd}\" resolves outside its root"))
        }
        Some(_) => None,
    }
}

fn command_problem(command: &str) -> Option<String> {
    if command.is_empty() || command.contains(['\0', '\n']) {
        return Some("command must be a single executable token".into());
    }
    if let Some(relative) = command.strip_prefix("./") {
        return (relative.is_empty() || !lexical_inside(relative))
            .then(|| format!("command \"{command}\" escapes the plugin root"));
    }
    // Every Windows absolute path holds a slash or a backslash.
    (matches!(command, "." | "..") || command.contains(['/', '\\']) || command.contains(is_space))
        .then(|| {
            format!(
                "command \"{command}\" must be a bare name or a plugin-relative path starting with ./"
            )
        })
}

fn header_problem(headers: &Value) -> Option<String> {
    let Value::Object(headers) = headers else {
        return Some("headers must be an object of strings".into());
    };
    let mut seen: Vec<String> = Vec::new();
    for (name, value) in ordered_entries(headers) {
        let token = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
        if name.is_empty() || !name.bytes().all(token) {
            return Some(format!(
                "header name \"{name}\" is not a valid HTTP header name"
            ));
        }
        if value
            .as_str()
            .is_none_or(|v| v.contains(['\r', '\n', '\0']))
        {
            return Some(format!("header \"{name}\" has an invalid value"));
        }
        let folded = name.to_ascii_lowercase();
        if seen.contains(&folded) {
            return Some(format!(
                "header \"{name}\" is repeated under a different casing"
            ));
        }
        seen.push(folded);
    }
    None
}

fn is_loopback(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(d)) => d == "localhost",
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// `urlProblem`. Held on a URL with non-ASCII text, whose host goes through IDNA tables that
/// may not be the same version as Node's.
fn url_problem(raw: &str) -> R<Option<&'static str>> {
    if !raw.is_ascii() {
        return Err(BundleError::Held(format!(
            "an MCP url with non-ASCII text: {raw}"
        )));
    }
    let url = match url::Url::parse(raw) {
        Ok(url) if matches!(url.scheme(), "http" | "https") => url,
        _ => return Ok(Some("url must be an absolute http or https URL")),
    };
    Ok(
        if !url.username().is_empty() || url.password().is_some_and(|p| !p.is_empty()) {
            Some("url must not contain user info")
        } else if url.fragment().is_some_and(|f| !f.is_empty()) {
            Some("url must not contain a fragment")
        } else if url.scheme() == "http" && !is_loopback(&url) {
            Some("non-loopback url must use https")
        } else {
            None
        },
    )
}

fn unknown_field(entry: &Map<String, Value>, allowed: &[&str]) -> Option<String> {
    ordered_entries(entry)
        .into_iter()
        .find(|(k, _)| !allowed.contains(&k.as_str()))
        .map(|(k, _)| format!("unknown field \"{k}\""))
}

fn non_empty_object(value: Option<&Value>) -> Option<&Value> {
    value.filter(|v| v.as_object().is_some_and(|o| !o.is_empty()))
}

/// `parseServer`: the metadata, or why the server is skipped.
fn parse_server(entry: &Value) -> R<Result<Value, String>> {
    let Value::Object(entry) = entry else {
        return Ok(Err("server entry must be an object".into()));
    };
    let kind = match entry.get("type").and_then(Value::as_str) {
        Some(kind @ ("stdio" | "streamable-http" | "sse")) => kind,
        _ => {
            return Ok(Err("type must be stdio, streamable-http, or sse".into()));
        }
    };
    if kind == "stdio" {
        return Ok(parse_stdio(entry));
    }
    if let Some(reason) = unknown_field(entry, &["type", "url", "headers"]) {
        return Ok(Err(reason));
    }
    let Some(url) = entry
        .get("url")
        .and_then(Value::as_str)
        .filter(|u| !u.is_empty())
    else {
        return Ok(Err("url is required".into()));
    };
    if let Some(reason) = url_problem(url)? {
        return Ok(Err(reason.into()));
    }
    let headers = entry.get("headers");
    if let Some(reason) = headers.and_then(header_problem) {
        return Ok(Err(reason));
    }
    let mut metadata = Map::new();
    metadata.insert("transport".into(), json!("http"));
    metadata.insert("url".into(), json!(url));
    metadata.insert("http_transport".into(), json!(kind));
    if let Some(headers) = non_empty_object(headers) {
        metadata.insert("headers".into(), headers.clone());
    }
    if kind == "sse" {
        metadata.insert("connection_type".into(), json!("sse"));
    }
    Ok(Ok(Value::Object(metadata)))
}

fn parse_stdio(entry: &Map<String, Value>) -> Result<Value, String> {
    if let Some(reason) = unknown_field(entry, &["type", "command", "args", "env", "cwd"]) {
        return Err(reason);
    }
    let Some(command) = entry.get("command").and_then(Value::as_str) else {
        return Err("stdio command is required".into());
    };
    if let Some(reason) = command_problem(command) {
        return Err(reason);
    }
    let mut metadata = Map::new();
    metadata.insert("transport".into(), json!("stdio"));
    metadata.insert("command".into(), json!(command));
    if let Some(args) = entry.get("args") {
        let items = args
            .as_array()
            .filter(|items| items.iter().all(Value::is_string))
            .ok_or("args must be an array of strings")?;
        if !items.is_empty() {
            metadata.insert("args".into(), args.clone());
        }
    }
    if let Some(env) = entry.get("env") {
        let vars = env
            .as_object()
            .filter(|vars| vars.values().all(Value::is_string))
            .ok_or("env must be an object of strings")?;
        if let Some((key, _)) = ordered_entries(vars)
            .into_iter()
            .find(|(k, _)| matches!(k.as_str(), "PLUGIN_ROOT" | "PLUGIN_DATA"))
        {
            return Err(format!("env must not set reserved name {key}"));
        }
        if !vars.is_empty() {
            metadata.insert("env".into(), env.clone());
        }
    }
    if let Some(cwd) = entry.get("cwd") {
        let text = cwd.as_str().ok_or("cwd must be a string")?;
        if let Some(reason) = cwd_problem(text) {
            return Err(reason);
        }
        metadata.insert("cwd".into(), cwd.clone());
    }
    Ok(Value::Object(metadata))
}

/// `parseSpecMcpJson(document)` for an object whose `$schema` is the current one.
pub(crate) fn parse_spec_mcp_json(document: &Map<String, Value>) -> R<SpecMcp> {
    if let Some((key, _)) = ordered_entries(document)
        .into_iter()
        .find(|(k, _)| !matches!(k.as_str(), "$schema" | "mcpServers"))
    {
        return Ok(SpecMcp::Disabled(format!(
            "mcp.json has unknown top-level field \"{key}\""
        )));
    }
    let Some(Value::Object(entries)) = document.get("mcpServers") else {
        return Ok(SpecMcp::Disabled(
            "mcp.json mcpServers must be an object".into(),
        ));
    };
    let mut servers = Map::new();
    let mut skipped = Vec::new();
    for (name, entry) in ordered_entries(entries) {
        match parse_server(entry)? {
            Ok(metadata) => {
                servers.insert(name.clone(), metadata);
            }
            Err(reason) => skipped.push((name.clone(), reason)),
        }
    }
    Ok(SpecMcp::Servers { servers, skipped })
}

/// `mergeExtra`: the server with the extension's fields over it (`env` and `headers` key by
/// key). An extra that is not an object changes nothing.
pub(crate) fn merge_extra(servers: &mut Map<String, Value>, name: &str, extra: &Value) {
    let Value::Object(extra) = extra else {
        return;
    };
    let mut merged = match servers.get(name) {
        Some(Value::Object(base)) => base.clone(),
        _ => Map::new(),
    };
    for (key, value) in ordered_entries(extra) {
        match (key.as_str(), value) {
            ("env" | "headers", Value::Object(value)) => {
                let mut fields = match merged.get(key) {
                    Some(Value::Object(prior)) => prior.clone(),
                    _ => Map::new(),
                };
                for (k, v) in ordered_entries(value) {
                    fields.insert(k.clone(), v.clone());
                }
                merged.insert(key.clone(), Value::Object(fields));
            }
            _ => {
                merged.insert(key.clone(), value.clone());
            }
        }
    }
    if !matches!(
        merged.get("transport").and_then(Value::as_str),
        Some("stdio" | "http")
    ) {
        let remote = merged.get("url").is_some_and(Value::is_string);
        merged.insert(
            "transport".into(),
            json!(if remote { "http" } else { "stdio" }),
        );
    }
    servers.insert(name.to_owned(), Value::Object(merged));
}
