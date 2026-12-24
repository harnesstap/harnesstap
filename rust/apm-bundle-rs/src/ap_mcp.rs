//! Reading a package's MCP servers: `parseSpecMcpJson` (`agent-plugins/spec-mcp-parse.ts`) and
//! the merge of `com.harnesstap/mcp.toml` (`mergeExtra` in `spec-load.ts`, the same rule as
//! `readApMcpServers` in `spec-mcp.ts`). Pure, but for a package read from a folder (`root`): the
//! links its `./` commands and working folders go through are followed.

use apm_rs::path_containment::posix_resolve;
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

/// `insideRoot`.
fn inside_root(root: &str, path: &str) -> bool {
    path == root
        || path
            .strip_prefix(root.trim_end_matches('/'))
            .and_then(|rest| rest.strip_prefix('/'))
            .is_some_and(|rest| !rest.starts_with(".."))
}

/// `escapesRoot`, which only follows the last entry of a path. A link on the way to it that
/// leaves the folder counts here too.
fn escapes_root(root: &str, start: &str) -> bool {
    let real = |path: &str| std::fs::canonicalize(path).ok();
    last_entry_escapes(root, start)
        || real(root)
            .zip(real(start))
            .is_some_and(|(root, path)| !path.starts_with(root))
}

fn last_entry_escapes(root: &str, start: &str) -> bool {
    let mut current = start.to_owned();
    // A loop runs out of hops: it escapes, as in the original.
    for _ in 0..16 {
        let link = std::fs::symlink_metadata(&current).is_ok_and(|m| m.is_symlink());
        if !link {
            return !inside_root(root, &current);
        }
        let Some(target) = std::fs::read_link(&current)
            .ok()
            .and_then(|t| t.to_str().map(str::to_owned))
        else {
            return true;
        };
        if target.starts_with('/') {
            return !inside_root(root, &posix_resolve(&[&target]));
        }
        // `windowsAbsolute`.
        if target.starts_with('\\') || target.as_bytes().get(1) == Some(&b':') {
            return true;
        }
        current = posix_resolve(&[&current, "..", &target]);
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

/// A path the original takes: on Windows `\` separates folders too, so `./a\..\..\b` leaves
/// the root there.
pub(crate) const BACKSLASH: &str = "paths must use forward slashes";

/// The reasons for which this port skips a server of the current `$schema` the original imports.
pub(crate) const STRICTER: [&str; 2] = [URL_NOT_ASCII, BACKSLASH];

fn cwd_problem(cwd: &str, root: Option<&str>) -> Option<String> {
    if cwd.contains('\\') && cwd_suffix(cwd).is_some() {
        return Some(BACKSLASH.into());
    }
    match cwd_suffix(cwd) {
        None => Some(format!(
            "cwd \"{cwd}\" is not plugin-relative or a PLUGIN_ROOT or PLUGIN_DATA path"
        )),
        Some(suffix) if !lexical_inside(suffix) => {
            Some(format!("cwd \"{cwd}\" resolves outside its root"))
        }
        Some(suffix) => root
            .filter(|_| !cwd.starts_with("${PLUGIN_DATA}"))
            .filter(|root| escapes_root(root, &posix_resolve(&[root, suffix])))
            .map(|_| format!("cwd \"{cwd}\" resolves outside the plugin root")),
    }
}

fn command_problem(command: &str, root: Option<&str>) -> Option<String> {
    if command.is_empty() || command.contains(['\0', '\n']) {
        return Some("command must be a single executable token".into());
    }
    if let Some(relative) = command.strip_prefix("./") {
        if relative.contains('\\') {
            return Some(BACKSLASH.into());
        }
        if relative.is_empty() || !lexical_inside(relative) {
            return Some(format!("command \"{command}\" escapes the plugin root"));
        }
        return root
            .filter(|root| escapes_root(root, &posix_resolve(&[root, relative])))
            .map(|_| format!("command \"{command}\" resolves outside the plugin root"));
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

/// A URL the original takes: its host goes through IDNA tables that may not be the same version
/// as Node's, so what it reaches is not known here.
pub(crate) const URL_NOT_ASCII: &str = "url must be ASCII; write the host in punycode";

/// `urlProblem`, and [`URL_NOT_ASCII`].
fn url_problem(raw: &str) -> Option<&'static str> {
    if !raw.is_ascii() {
        return Some(URL_NOT_ASCII);
    }
    let url = match url::Url::parse(raw) {
        Ok(url) if matches!(url.scheme(), "http" | "https") => url,
        _ => return Some("url must be an absolute http or https URL"),
    };
    if !url.username().is_empty() || url.password().is_some_and(|p| !p.is_empty()) {
        Some("url must not contain user info")
    } else if url.fragment().is_some_and(|f| !f.is_empty()) {
        Some("url must not contain a fragment")
    } else if url.scheme() == "http" && !is_loopback(&url) {
        Some("non-loopback url must use https")
    } else {
        None
    }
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
fn parse_server(entry: &Value, root: Option<&str>) -> Result<Value, String> {
    let Value::Object(entry) = entry else {
        return Err("server entry must be an object".into());
    };
    let kind = match entry.get("type").and_then(Value::as_str) {
        Some(kind @ ("stdio" | "streamable-http" | "sse")) => kind,
        _ => {
            return Err("type must be stdio, streamable-http, or sse".into());
        }
    };
    if kind == "stdio" {
        return parse_stdio(entry, root);
    }
    if let Some(reason) = unknown_field(entry, &["type", "url", "headers"]) {
        return Err(reason);
    }
    let Some(url) = entry
        .get("url")
        .and_then(Value::as_str)
        .filter(|u| !u.is_empty())
    else {
        return Err("url is required".into());
    };
    if let Some(reason) = url_problem(url) {
        return Err(reason.into());
    }
    let headers = entry.get("headers");
    if let Some(reason) = headers.and_then(header_problem) {
        return Err(reason);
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
    Ok(Value::Object(metadata))
}

fn env_problem(env: &Value) -> Option<String> {
    let Some(vars) = env.as_object().filter(|v| v.values().all(Value::is_string)) else {
        return Some("env must be an object of strings".into());
    };
    ordered_entries(vars)
        .into_iter()
        .find(|(k, _)| matches!(k.as_str(), "PLUGIN_ROOT" | "PLUGIN_DATA"))
        .map(|(key, _)| format!("env must not set reserved name {key}"))
}

/// A file inside the plugin: as a `cwd`, or a relative path with no `./`.
fn env_file_problem(path: &str) -> Option<String> {
    let inside = match cwd_suffix(path) {
        Some(suffix) => lexical_inside(suffix),
        None => !path.starts_with(['/', '~', '$']) && !path.contains(':') && lexical_inside(path),
    };
    (path.is_empty() || path.contains(['\\', '\0']) || !inside)
        .then(|| format!("env_file \"{path}\" is not a file inside the plugin"))
}

fn strings_problem(key: &str, value: &Value) -> Option<String> {
    value
        .as_array()
        .is_none_or(|items| !items.iter().all(Value::is_string))
        .then(|| format!("{key} must be an array of strings"))
}

/// Why a server no spec check has seen (from an `mcp.json` without the current `$schema`, or with
/// the fields of `com.harnesstap/mcp.toml` over it) is not imported: the checks of
/// [`parse_server`] on its metadata, and nothing but the fields HarnessTap exports. The original
/// imports it.
pub(crate) fn metadata_problem(
    metadata: &Map<String, Value>,
    root: Option<&str>,
) -> Option<String> {
    let required = match metadata.get("transport").and_then(Value::as_str) {
        Some("http") => "url",
        _ => "command",
    };
    if metadata.get(required).is_none() {
        return Some(format!("{required} is required"));
    }
    ordered_entries(metadata)
        .into_iter()
        .find_map(|(key, value)| field_problem(key, value, root))
}

fn field_problem(key: &str, value: &Value, root: Option<&str>) -> Option<String> {
    let text = |check: &dyn Fn(&str) -> Option<String>| match value {
        Value::String(text) => check(text),
        _ => Some(format!("{key} must be a string")),
    };
    match key {
        "command" => text(&|command| command_problem(command, root)),
        "url" => text(&|url| url_problem(url).map(str::to_owned)),
        "cwd" => text(&|cwd| cwd_problem(cwd, root)),
        "env_file" => text(&env_file_problem),
        "transport" | "http_transport" | "connection_type" | "mode" | "framing" => text(&|_| None),
        "args" | "enabled_tools" | "disabled_tools" => strings_problem(key, value),
        "env" => env_problem(value),
        "headers" => header_problem(value),
        "enabled" => (!value.is_boolean()).then(|| "enabled must be a boolean".into()),
        "auth" => auth_problem(value),
        _ => Some(format!("unknown field \"{key}\"")),
    }
}

fn auth_problem(auth: &Value) -> Option<String> {
    let Value::Object(auth) = auth else {
        return Some("auth must be an object".into());
    };
    ordered_entries(auth)
        .into_iter()
        .find_map(|(key, value)| match key.as_str() {
            "CLIENT_ID" | "CLIENT_SECRET" => {
                (!value.is_string()).then(|| format!("auth {key} must be a string"))
            }
            "scopes" => strings_problem("auth scopes", value),
            _ => Some(format!("unknown auth field \"{key}\"")),
        })
}

fn parse_stdio(entry: &Map<String, Value>, root: Option<&str>) -> Result<Value, String> {
    if let Some(reason) = unknown_field(entry, &["type", "command", "args", "env", "cwd"]) {
        return Err(reason);
    }
    let Some(command) = entry.get("command").and_then(Value::as_str) else {
        return Err("stdio command is required".into());
    };
    if let Some(reason) = command_problem(command, root) {
        return Err(reason);
    }
    let mut metadata = Map::new();
    metadata.insert("transport".into(), json!("stdio"));
    metadata.insert("command".into(), json!(command));
    let args = entry.get("args");
    let env = entry.get("env");
    if let Some(reason) = args
        .and_then(|args| strings_problem("args", args))
        .or_else(|| env.and_then(env_problem))
    {
        return Err(reason);
    }
    if let Some(args) = args.filter(|a| a.as_array().is_some_and(|a| !a.is_empty())) {
        metadata.insert("args".into(), args.clone());
    }
    if let Some(env) = non_empty_object(env) {
        metadata.insert("env".into(), env.clone());
    }
    if let Some(cwd) = entry.get("cwd") {
        let text = cwd.as_str().ok_or("cwd must be a string")?;
        if let Some(reason) = cwd_problem(text, root) {
            return Err(reason);
        }
        metadata.insert("cwd".into(), cwd.clone());
    }
    Ok(Value::Object(metadata))
}

/// `parseSpecMcpJson(document, { root })` for an object whose `$schema` is the current one.
pub(crate) fn parse_spec_mcp_json(document: &Map<String, Value>, root: Option<&str>) -> SpecMcp {
    if let Some((key, _)) = ordered_entries(document)
        .into_iter()
        .find(|(k, _)| !matches!(k.as_str(), "$schema" | "mcpServers"))
    {
        return SpecMcp::Disabled(format!("mcp.json has unknown top-level field \"{key}\""));
    }
    let Some(Value::Object(entries)) = document.get("mcpServers") else {
        return SpecMcp::Disabled("mcp.json mcpServers must be an object".into());
    };
    let mut servers = Map::new();
    let mut skipped = Vec::new();
    for (name, entry) in ordered_entries(entries) {
        match parse_server(entry, root) {
            Ok(metadata) => {
                servers.insert(name.clone(), metadata);
            }
            Err(reason) => skipped.push((name.clone(), reason)),
        }
    }
    SpecMcp::Servers { servers, skipped }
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
