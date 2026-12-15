//! What the MCP Registry's answers hold: the parsers of `src/services/mcp-registry.ts` and
//! `mcpMetadataFromRegistryServer` (`src/services/mcp-registry-resolve.ts`), over
//! `serde_json` values whose keys keep the original's order.

use std::sync::LazyLock;

use emit_rs::js::trim;
use regex::{Captures, Regex};
use serde_json::{Map, Value, json};

type Record = Map<String, Value>;

/// Whether `payload` names `__proto__` anywhere: the original's `result[key] = value` then sets a
/// prototype instead of a key, which is not reproduced.
pub fn names_proto(payload: &Value) -> bool {
    match payload {
        Value::String(s) => s == "__proto__",
        Value::Array(items) => items.iter().any(names_proto),
        Value::Object(map) => map.iter().any(|(k, v)| k == "__proto__" || names_proto(v)),
        _ => false,
    }
}

/// `stringField(record[key])`.
fn string<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// `record[key]` as `stringField` keeps it, or `boolField` for `isRequired` and `isSecret`
/// (`is_required`).
fn field(record: &Record, key: &str) -> Option<Value> {
    if matches!(key, "isRequired" | "is_required" | "isSecret") {
        return record.get(key).filter(|v| v.is_boolean()).cloned();
    }
    string(record, key).map(Value::from)
}

/// Adds the `keys` of `record` that [`field`] keeps.
fn copy(out: &mut Record, record: &Record, keys: &[&str]) {
    for key in keys {
        if let Some(value) = field(record, key) {
            out.insert((*key).into(), value);
        }
    }
}

/// The parsed entries of an array, `None` when it is not one or none is kept.
fn list(value: Option<&Value>, parse: impl Fn(&Record) -> Option<Record>) -> Option<Value> {
    let kept: Vec<Value> = value?
        .as_array()?
        .iter()
        .filter_map(|entry| parse(entry.as_object()?).map(Value::Object))
        .collect();
    (!kept.is_empty()).then_some(Value::Array(kept))
}

fn insert(out: &mut Record, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        out.insert(key.into(), value);
    }
}

/// An entry that needs `keys[0]`, with the rest of `keys` after it.
fn named(record: &Record, keys: &[&str]) -> Option<Record> {
    string(record, keys[0])?;
    let mut out = Map::new();
    copy(&mut out, record, keys);
    Some(out)
}

fn parse_variables(value: Option<&Value>) -> Option<Value> {
    let mut out = Map::new();
    for (key, entry) in value?.as_object()? {
        let Some(entry) = entry.as_object() else {
            continue;
        };
        let mut variable = Map::new();
        let keys = ["description", "format", "isRequired", "default", "isSecret"];
        copy(&mut variable, entry, &keys);
        out.insert(key.clone(), Value::Object(variable));
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

fn parse_argument(record: &Record) -> Option<Record> {
    let mut out = Map::new();
    copy(&mut out, record, &["type", "name", "value"]);
    let hint = field(record, "valueHint").or_else(|| field(record, "value_hint"));
    insert(&mut out, "valueHint", hint);
    copy(&mut out, record, &["description"]);
    let required = field(record, "isRequired").or_else(|| field(record, "is_required"));
    insert(&mut out, "isRequired", required);
    copy(&mut out, record, &["default"]);
    insert(
        &mut out,
        "variables",
        parse_variables(record.get("variables")),
    );
    Some(out)
}

fn parse_headers(record: &Record) -> Option<Value> {
    list(record.get("headers"), |r| {
        named(r, &["name", "value", "isSecret", "description"])
    })
}

fn parse_package(record: &Record) -> Option<Record> {
    let mut out = named(
        record,
        &["identifier", "registryType", "version", "runtimeHint"],
    )?;
    if let Some(transport) = record.get("transport").and_then(Value::as_object) {
        let mut parsed = Map::new();
        copy(&mut parsed, transport, &["type", "url"]);
        insert(&mut parsed, "headers", parse_headers(transport));
        out.insert("transport".into(), Value::Object(parsed));
    }
    for key in ["runtimeArguments", "packageArguments"] {
        insert(&mut out, key, list(record.get(key), parse_argument));
    }
    let env = list(record.get("environmentVariables"), |r| {
        let keys = ["name", "description", "isRequired", "isSecret", "default"];
        named(r, &keys)
    });
    insert(&mut out, "environmentVariables", env);
    Some(out)
}

fn parse_remote(record: &Record) -> Option<Record> {
    let mut out = named(record, &["url", "type"])?;
    insert(&mut out, "headers", parse_headers(record));
    Some(out)
}

/// `parseMcpRegistryServer(value)`.
pub fn parse_server(value: &Value) -> Option<Record> {
    let record = value.as_object()?;
    let record = record
        .get("server")
        .and_then(Value::as_object)
        .unwrap_or(record);
    let mut out = named(record, &["name", "description", "title", "version"])?;
    insert(
        &mut out,
        "packages",
        list(record.get("packages"), parse_package),
    );
    insert(
        &mut out,
        "remotes",
        list(record.get("remotes"), parse_remote),
    );
    Some(out)
}

/// `parseListPayload(payload)`: the result, or the message of the error it throws. `None` when
/// `metadata.count` is a number that is not a safe integer (printed as JavaScript reads it).
pub fn parse_list(payload: &Value) -> Option<Result<Record, &'static str>> {
    let Some(servers) = payload.get("servers").and_then(Value::as_array) else {
        return Some(Err("MCP registry list response is missing servers"));
    };
    let servers = servers
        .iter()
        .filter_map(parse_server)
        .map(|server| json!({ "server": server }));
    let mut out = Map::new();
    out.insert("servers".into(), servers.collect());
    if let Some(metadata) = payload.get("metadata").and_then(Value::as_object) {
        copy(&mut out, metadata, &["nextCursor"]);
        if let Some(count @ Value::Number(n)) = metadata.get("count") {
            n.as_i64().filter(|n| n.unsigned_abs() < 1 << 53)?;
            out.insert("count".into(), count.clone());
        }
    }
    Some(Ok(out))
}

fn placeholder(name: &str) -> String {
    format!("${{{name}}}")
}

/// `substituteTemplate(template, variables)`: the value, and `omit`.
fn substitute(template: &str, variables: Option<&Record>) -> (String, bool) {
    static ENV: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^([A-Z][A-Z0-9_]*)=\{[^}]+\}$").unwrap());
    static VARIABLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\{([A-Za-z0-9_]+)\}").unwrap());
    if let Some(found) = ENV.captures(template) {
        let name = &found[1];
        return (format!("{name}={}", placeholder(name)), false);
    }
    let mut omit = false;
    let value = VARIABLE.replace_all(template, |found: &Captures| {
        let variable = variables
            .and_then(|v| v.get(&found[1]))
            .and_then(Value::as_object);
        let default = variable.and_then(|v| string(v, "default"));
        let is = |key: &str, b: bool| variable.is_some_and(|v| v.get(key) == Some(&json!(b)));
        match default {
            Some(default) if !is("isSecret", true) => default.to_owned(),
            None if is("isRequired", false) => {
                omit = true;
                String::new()
            }
            _ => placeholder(&found[1].to_ascii_uppercase()),
        }
    });
    (value.into_owned(), omit)
}

/// `argumentTokens(arg)`.
fn argument_tokens(arg: &Record) -> Vec<String> {
    let required = arg.get("isRequired") != Some(&json!(false));
    let named = string(arg, "type") == Some("named");
    let flag = string(arg, "name")
        .filter(|name| named || name.starts_with('-'))
        .map(|name| {
            if name.starts_with('-') {
                name.to_owned()
            } else {
                format!("--{name}")
            }
        });
    let template = ["value", "valueHint", "default"]
        .iter()
        .find_map(|key| string(arg, key));
    let Some(template) = template else {
        return flag.filter(|_| required).into_iter().collect();
    };
    let variables = arg.get("variables").and_then(Value::as_object);
    let (value, omit) = substitute(template, variables);
    if omit && !required {
        return Vec::new();
    }
    flag.into_iter().chain([value]).collect()
}

/// The objects of `record[key]`, an array [`list`] parsed.
fn records<'a>(record: &'a Record, key: &str) -> impl Iterator<Item = &'a Record> {
    record
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
}

/// `headerRecord(headers)`.
fn header_record(record: &Record) -> Option<Value> {
    static SEPARATORS: LazyLock<Regex> = LazyLock::new(|| Regex::new("[^A-Za-z0-9]+").unwrap());
    let mut out = Map::new();
    for header in records(record, "headers") {
        let name = string(header, "name")?;
        let value = match string(header, "value") {
            Some(value) => substitute(value, None).0,
            None => {
                let env = placeholder(&SEPARATORS.replace_all(name, "_").to_ascii_uppercase());
                if name.to_lowercase() == "authorization" {
                    format!("Bearer {env}")
                } else {
                    env
                }
            }
        };
        out.insert(name.into(), value.into());
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

/// `envRecord(vars)`.
fn env_record(package: &Record) -> Option<Value> {
    let mut out = Map::new();
    for entry in records(package, "environmentVariables") {
        let name = string(entry, "name")?;
        let secret = entry.get("isSecret") == Some(&json!(true));
        let value = match string(entry, "default") {
            Some(default) if !secret => default.to_owned(),
            None if !secret && entry.get("isRequired") == Some(&json!(false)) => continue,
            _ => placeholder(name),
        };
        out.insert(name.into(), value.into());
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

/// `ensureFlag(args, flag)`.
fn ensure_flag(mut args: Vec<String>, flag: &str) -> Vec<String> {
    if !args.iter().any(|arg| arg == flag) {
        args.insert(0, flag.into());
    }
    args
}

/// `metadataFromPackage(pkg)`.
fn package_metadata(package: &Record) -> Option<Record> {
    let identifier = string(package, "identifier")?;
    let mut out = Map::new();
    if let Some(transport) = package.get("transport").and_then(Value::as_object)
        && let Some(url) = string(transport, "url")
        && matches!(
            string(transport, "type")
                .unwrap_or_default()
                .to_lowercase()
                .as_str(),
            "http" | "sse" | "streamable-http" | "streamable_http" | "remote"
        )
    {
        out.insert("transport".into(), "http".into());
        out.insert("url".into(), url.into());
        insert(&mut out, "headers", header_record(transport));
        insert(&mut out, "env", env_record(package));
        return Some(out);
    }

    let flatten =
        |key| -> Vec<String> { records(package, key).flat_map(argument_tokens).collect() };
    let mut args = flatten("runtimeArguments");
    let kind = string(package, "registryType")
        .unwrap_or_default()
        .to_lowercase();
    let hint = string(package, "runtimeHint")
        .map(trim)
        .filter(|hint| !hint.is_empty());
    let command = hint.or(match kind.as_str() {
        "npm" => Some("npx"),
        "oci" => Some("docker"),
        "pypi" => Some("uvx"),
        "nuget" => Some("dnx"),
        _ => None,
    })?;
    if kind == "npm" && command == "npx" {
        args = ensure_flag(args, "-y");
    } else if kind == "oci" && command == "docker" {
        args = ensure_flag(ensure_flag(args, "--rm"), "-i");
        args.insert(0, "run".into());
    }
    // npmPackageRef: the version, unless the identifier has an `@` past its first character.
    args.push(match string(package, "version") {
        Some(version)
            if matches!(kind.as_str(), "npm" | "pypi")
                && !identifier.chars().skip(1).any(|c| c == '@') =>
        {
            format!("{identifier}@{version}")
        }
        _ => identifier.to_owned(),
    });
    args.extend(flatten("packageArguments"));
    out.insert("transport".into(), "stdio".into());
    out.insert("command".into(), command.into());
    out.insert("args".into(), args.into());
    insert(&mut out, "env", env_record(package));
    Some(out)
}

/// `mcpMetadataFromRegistryServer(server)`: the metadata, or the message of the error it throws.
pub fn server_metadata(server: &Record) -> Result<Record, String> {
    if let Some(remote) = records(server, "remotes").next() {
        let mut out = Map::new();
        out.insert("transport".into(), "http".into());
        copy(&mut out, remote, &["url"]);
        insert(&mut out, "headers", header_record(remote));
        return Ok(out);
    }
    let kind = |package: &&Record| {
        string(package, "registryType")
            .unwrap_or_default()
            .to_lowercase()
    };
    ["npm", "oci", "pypi", "nuget"]
        .iter()
        .find_map(|wanted| records(server, "packages").find(|p| kind(p) == *wanted))
        .or_else(|| records(server, "packages").next())
        .and_then(package_metadata)
        .ok_or_else(|| {
            format!(
                "MCP registry server {} has no usable remote or package (npm/oci/pypi/nuget)",
                string(server, "name").unwrap_or_default()
            )
        })
}
