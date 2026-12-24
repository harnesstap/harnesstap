//! `parseApPackageFiles` (`agent-plugins/import.ts`) on the port of `loadSpecPackage`
//! (`spec-load.ts`) and `collectOpaquePackage` (`opaque.ts`): what an Agent Plugins package
//! holds, as the import writes it. Pure: nothing is read from disk or written.
//!
//! Errors are the original's, by message, but for what the original lets through unchecked
//! (ADR-021). A package is untrusted input, so nothing is handed back: the original would import
//! it without these checks. Refused whole, with a message that starts with [`REFUSED`]:
//! - a resource or plugin name that could lead a file out of its folder ([`name_problem`]);
//! - whatever this port does not read as the original does, listed below.
//!
//! Every MCP server is checked as the spec asks, also one from an `mcp.json` without the current
//! `$schema` and one `com.harnesstap/mcp.toml` adds to or declares. One that fails is skipped
//! and reported, and sets [`ParsedApPackage::stricter`].
//!
//! Not read as the original reads it, so refused:
//! - U+FFFD in a path or in text that is parsed: it may stand for a lone surrogate, which the
//!   original keeps and hashes differently;
//! - JSON nested past [`js_json_rs::MAX_DEPTH`] or with a number that is not finite;
//! - a `__proto__` key in a parsed document, and a skill named `constructor` (the original
//!   looks its name up on a plain object);
//! - TOML the `toml` crate refuses (smol-toml words its errors differently), TOML dates, and an
//!   `env.toml` value that is not a string, a finite number or a boolean;
//! - frontmatter `frontmatter-rs` does not reproduce (JSON errors, the `javascript` engine,
//!   cyclic aliases, a block that is one `!!binary` value).
//!
//! [`load_spec_package_path`] is `loadSpecPackagePath`, the load report alone. It reads a folder as
//! its author has it, links included, so it is the only one that passes `loadSpecPackage` a `root`.

use crate::ap_mcp::{STRICTER, SpecMcp, merge_extra, metadata_problem, parse_spec_mcp_json};
use crate::{
    ApEncoding, ApPackageFile, ApPackageFiles, BundleError, OBJECT_PROTOTYPE_KEYS, R, fs_error,
    is_directory, js_key_order, js_set, load_verified_package_files, read_linked_package_files,
    sha256_hex, utf16_cmp,
};
use apm_rs::path_containment::posix_resolve;
use emit_rs::js::{ordered_entries, utf16_len};
use frontmatter_rs::{FrontmatterError, JsValue, parse_frontmatter};
use fs_layer_rs::js_bytes::{from_base64, utf8_lossy};
use host_plugins_rs::ap_validate::{
    ApManifestMode, diagnose_ap_manifest, validate_ap_manifest, with_defaulted_ap_schema,
};
use models_rs::resource::UpsertResourceInput;
use plugin_model_rs::name::is_valid_agent_skill_name;
use plugin_model_rs::upstream::PluginUpstream;
use serde_json::{Map, Value, json};

pub const HT_EXTENSION_NAMESPACE: &str = "com.harnesstap";
const RESOURCE_SOURCE: &str = "ap-package";
const DESCRIPTION_MAX: usize = 1024;

/// `DEPENDENCY_SOURCE_KINDS`.
const DEPENDENCY_SOURCE_KINDS: [&str; 4] = ["local", "marketplace", "git", "catalog"];

/// `COMPONENT_LAYOUT`: resource type, path under `com.harnesstap/`, key in the TOML document.
const COMPONENT_LAYOUT: [(&str, &str, &str); 8] = [
    ("instruction", "instructions", "instructions"),
    ("rule", "rules", "rules"),
    ("agent", "agents", "agents"),
    ("command", "commands", "commands"),
    ("hook", "hooks.toml", "hooks"),
    ("permission", "permissions.toml", "permissions"),
    ("env_var", "env.toml", "envVars"),
    ("model_config", "model.toml", "modelConfig"),
];

/// `ApDependency`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApDependency {
    pub name: String,
    pub constraint: String,
    pub source: String,
}

/// `ApLoadSkipped`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApLoadSkipped {
    pub component: &'static str,
    pub name: String,
    pub path: String,
    pub reason: String,
}

/// `ApLoadReport` of a package that loads (`ok` is true; a refused one is an error here).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApLoadReport {
    pub declared_version: Option<String>,
    pub loaded_skills: Vec<String>,
    pub loaded_mcp_servers: Vec<String>,
    pub skipped: Vec<ApLoadSkipped>,
    /// `(field, message)`.
    pub reported: Vec<(String, String)>,
    pub mcp_disabled: Option<String>,
}

/// `ParsedApPackage`. Objects keep the order the original builds them in.
#[derive(Clone, Debug)]
pub struct ParsedApPackage {
    pub name: String,
    pub source_name: String,
    pub version: String,
    pub description: String,
    pub keywords: Vec<String>,
    pub profile: bool,
    pub dependencies: Vec<ApDependency>,
    pub version_overrides: Map<String, Value>,
    pub resource_overrides: Map<String, Value>,
    pub needs: Vec<String>,
    pub default_environment: Option<String>,
    pub resources: Vec<UpsertResourceInput>,
    /// `type:name` to harness ids; empty when the original leaves the field out.
    pub harness_scopes: Map<String, Value>,
    pub upstream: Option<PluginUpstream>,
    /// Only with an `extends` upstream.
    pub exclude: Vec<String>,
    pub claude: Option<Value>,
    pub load_report: ApLoadReport,
    pub author: Option<Value>,
    pub homepage: Option<String>,
    pub repository: Option<String>,
    pub license: Option<String>,
    pub opaque_extensions: Map<String, Value>,
    pub opaque_files: ApPackageFiles,
    /// The original would import a server this port skips: never hand this package back to it.
    pub stricter: bool,
    /// The line the original writes to stderr under `--verbose` (`withDefaultedApSchema`).
    pub schema_notice: Option<String>,
}

/// How the message of a package this port refuses and the original may take starts.
pub const REFUSED: &str = "Package refused: ";

/// Resource types whose name is a file or folder name in a harness.
const FILE_NAMED: [&str; 5] = ["skill", "agent", "command", "rule", "instruction"];

/// Why `name`, which a package chose, could lead a file out of its folder. A name that becomes a
/// file name is one path segment. Another (an MCP server `io.github.a/b`, a permission
/// `Read(src/**)`) may hold slashes, but no segment that goes up and no leading slash.
pub fn name_problem(resource_type: &str, name: &str) -> Option<&'static str> {
    if name.trim().is_empty() {
        return Some("is empty");
    }
    if name.chars().any(char::is_control) {
        return Some("holds a control character");
    }
    if FILE_NAMED.contains(&resource_type) && name.contains(['/', '\\']) {
        return Some("holds a path separator");
    }
    if name.starts_with(['/', '\\']) {
        return Some("is an absolute path");
    }
    // Windows drops trailing dots and spaces, so `.. ` goes up too.
    name.split(['/', '\\'])
        .any(|segment| !segment.is_empty() && segment.trim_matches(['.', ' ']).is_empty())
        .then_some("holds a \".\" or \"..\" path segment")
}

fn held(message: impl Into<String>) -> BundleError {
    BundleError::Held(message.into())
}

fn get<'a>(files: &'a ApPackageFiles, path: &str) -> Option<&'a ApPackageFile> {
    files.iter().find(|(p, _)| p == path).map(|(_, f)| f)
}

/// `Object.keys(files).sort()`, with the entries.
pub(crate) fn sorted(files: &ApPackageFiles) -> Vec<(&str, &ApPackageFile)> {
    let mut out: Vec<_> = files.iter().map(|(p, f)| (p.as_str(), f)).collect();
    out.sort_by(|a, b| utf16_cmp(a.0, b.0));
    out
}

/// `fileText(entry)`, for text that is parsed.
fn file_text(path: &str, entry: &ApPackageFile) -> R<String> {
    let text = match entry.encoding {
        ApEncoding::Base64 => utf8_lossy(&from_base64(&entry.content)),
        ApEncoding::Utf8 => entry.content.clone(),
    };
    if text.contains('\u{FFFD}') {
        return Err(held(format!("{path} holds U+FFFD")));
    }
    Ok(text)
}

/// Holds on a parsed value with a `__proto__` key or U+FFFD anywhere.
fn check_value(path: &str, value: &Value) -> R<()> {
    let check_text = |s: &str| {
        if s == "__proto__" || s.contains('\u{FFFD}') {
            Err(held(format!("{path} holds a __proto__ key or U+FFFD")))
        } else {
            Ok(())
        }
    };
    match value {
        Value::String(s) if s.contains('\u{FFFD}') => check_text(s),
        Value::Array(items) => items.iter().try_for_each(|v| check_value(path, v)),
        Value::Object(map) => map.iter().try_for_each(|(k, v)| {
            check_text(k)?;
            check_value(path, v)
        }),
        _ => Ok(()),
    }
}

/// `JSON.parse(fileText(entry))`; `None` where it throws.
fn json_document(path: &str, text: &str) -> R<Option<Value>> {
    let parsed = js_json_rs::parse_bounded(text)
        .ok_or_else(|| held(format!("{path} is nested too deep to read")))?;
    let Ok(parsed) = parsed else {
        return Ok(None);
    };
    let value = parsed
        .to_value()
        .ok_or_else(|| held(format!("{path} holds a number that is not finite")))?;
    check_value(path, &value)?;
    Ok(Some(value))
}

/// `parseTransportToml(fileText(entry), label)`.
fn toml_document(path: &str, entry: &ApPackageFile) -> R<Map<String, Value>> {
    fn has_date(value: &Value) -> bool {
        config_edit_rs::toml_date(value).is_some()
            || match value {
                Value::Array(items) => items.iter().any(has_date),
                Value::Object(map) => map.values().any(has_date),
                _ => false,
            }
    }
    let text = file_text(path, entry)?;
    if text.starts_with('\u{FEFF}') {
        return Err(held(format!("{path} starts with a byte order mark")));
    }
    let document = config_edit_rs::parse_toml(&text)
        .map(Value::Object)
        .map_err(|e| held(format!("{path} is not TOML this port reads: {e}")))?;
    if has_date(&document) {
        return Err(held(format!("{path} holds a TOML date")));
    }
    check_value(path, &document)?;
    match document {
        Value::Object(map) => Ok(map),
        _ => unreachable!("a TOML document is a table"),
    }
}

fn resource(
    resource_type: &str,
    name: &str,
    description: &str,
    content: String,
    metadata: Map<String, Value>,
) -> UpsertResourceInput {
    UpsertResourceInput {
        resource_type: resource_type.to_owned(),
        name: name.to_owned(),
        namespace: String::new(),
        description: description.to_owned(),
        content,
        metadata: Value::Object(metadata),
        source: RESOURCE_SOURCE.to_owned(),
        origin_kind: "manual".to_owned(),
        origin_ref: String::new(),
    }
}

// --- spec-load.ts ---

/// The frontmatter data when it is a record, else `{}`, as JSON stores it.
fn record_data(path: &str, data: &JsValue) -> R<Map<String, Value>> {
    if matches!(data, JsValue::Buffer(_)) {
        return Err(held(format!("{path} has a binary frontmatter block")));
    }
    let value = data.to_json();
    check_value(path, &value)?;
    Ok(match value {
        Value::Object(map) => map,
        _ => Map::new(),
    })
}

/// A string in the frontmatter (a YAML date is a `Date` in the original, not a string).
fn string_of<'a>(data: &'a JsValue, key: &str) -> Option<&'a str> {
    match data.get(key) {
        Some(JsValue::String(s)) => Some(s),
        _ => None,
    }
}

/// `hasFrontmatter`: `/^﻿?---[ \t]*\r?\n/`.
fn has_frontmatter(content: &str) -> bool {
    let text = content.strip_prefix('\u{FEFF}').unwrap_or(content);
    text.strip_prefix("---").is_some_and(|rest| {
        let rest = rest.trim_start_matches([' ', '\t']);
        rest.starts_with('\n') || rest.starts_with("\r\n")
    })
}

/// `yamlErrorReason`. The mark's line and column are read back from the message
/// (`<reason> at line L, column C`), which prints the same numbers.
fn yaml_error_reason(reason: &str, message: &str) -> String {
    let place = message
        .strip_prefix(reason)
        .and_then(|rest| rest.lines().next())
        .filter(|line| line.starts_with(" at line "))
        .map_or("", |line| line.trim_end_matches(':'));
    let hint = if reason.starts_with("incomplete explicit mapping pair") {
        "; quote values that contain \": \""
    } else {
        ""
    };
    let reason = if reason.is_empty() {
        String::new()
    } else {
        format!(": {reason}")
    };
    format!("SKILL.md frontmatter is not valid YAML{place}{reason}{hint}")
}

/// The paths under `prefix`, without it.
fn under<'a>(files: &'a ApPackageFiles, prefix: &str) -> Vec<&'a str> {
    files
        .iter()
        .filter_map(|(p, _)| p.strip_prefix(prefix))
        .collect()
}

fn sort_unique(mut names: Vec<&str>) -> Vec<&str> {
    names.sort_by(|a, b| utf16_cmp(a, b));
    names.dedup();
    names
}

fn skill_metadata(files: &ApPackageFiles, dir: &str) -> Map<String, Value> {
    let direct = |kind: &str| -> Vec<&str> {
        under(files, &format!("skills/{dir}/{kind}/"))
            .into_iter()
            .filter(|rest| !rest.is_empty() && !rest.contains('/'))
            .collect()
    };
    let mut references = direct("reference");
    references.extend(direct("references"));
    let companions = under(files, &format!("skills/{dir}/"))
        .into_iter()
        .filter(|rest| {
            !rest.is_empty()
                && *rest != "SKILL.md"
                && !rest.split('/').any(|segment| segment.starts_with('.'))
        })
        .collect();
    let mut metadata = Map::new();
    for (key, names) in [
        ("scripts", direct("scripts")),
        ("references", references),
        ("companions", companions),
    ] {
        if !names.is_empty() {
            metadata.insert(key.into(), json!(sort_unique(names)));
        }
    }
    metadata
}

/// One `skills/<dir>/SKILL.md`: the resource, or why it is skipped.
fn load_skill(
    files: &ApPackageFiles,
    path: &str,
    dir: &str,
    entry: &ApPackageFile,
    skill_names: Option<&Value>,
) -> R<Result<UpsertResourceInput, String>> {
    if entry.encoding != ApEncoding::Utf8 {
        return Ok(Err("SKILL.md is not UTF-8 text".into()));
    }
    let text = file_text(path, entry)?;
    if !has_frontmatter(&text) {
        return Ok(Err(
            "SKILL.md has no YAML frontmatter (expected name and description between --- lines)"
                .into(),
        ));
    }
    let parsed = match parse_frontmatter(&text) {
        Ok(parsed) => parsed,
        Err(FrontmatterError::Yaml(e)) => {
            return Ok(Err(yaml_error_reason(&e.reason, &e.message)));
        }
        Err(e) => return Err(held(format!("{path}: {e}"))),
    };
    record_data(path, &parsed.data)?;
    let text_of = |key: &str| string_of(&parsed.data, key).unwrap_or_default();
    let name = text_of("name");
    if !is_valid_agent_skill_name(name) || name != dir {
        return Ok(Err(if name.is_empty() {
            "SKILL.md frontmatter has no name; it must match the directory".into()
        } else {
            format!("skill name \"{name}\" must match the directory and Agent Skills name rules")
        }));
    }
    let description = text_of("description");
    if description.is_empty() || utf16_len(description) > DESCRIPTION_MAX {
        return Ok(Err("skill description must be 1 to 1024 characters".into()));
    }
    let original = skill_names
        .and_then(|names| names.get(dir))
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty());
    if original.is_none() && OBJECT_PROTOTYPE_KEYS.contains(&dir) {
        return Err(held(format!(
            "a skill named {dir} finds an Object.prototype member in the original"
        )));
    }
    Ok(Ok(resource(
        "skill",
        original.unwrap_or(name),
        description,
        parsed.content,
        skill_metadata(files, dir),
    )))
}

fn load_skills(
    files: &ApPackageFiles,
    extension: Option<&Value>,
) -> R<(Vec<UpsertResourceInput>, Vec<ApLoadSkipped>)> {
    let skill_names = extension
        .and_then(|e| e.get("skillNames"))
        .filter(|names| names.is_object());
    let mut resources = Vec::new();
    let mut skipped = Vec::new();
    for (path, entry) in sorted(files) {
        let Some(dir) = path
            .strip_prefix("skills/")
            .and_then(|rest| rest.strip_suffix("/SKILL.md"))
            .filter(|dir| !dir.is_empty() && !dir.contains('/'))
        else {
            continue;
        };
        match load_skill(files, path, dir, entry, skill_names)? {
            Ok(skill) => resources.push(skill),
            Err(reason) => skipped.push(ApLoadSkipped {
                component: "skill",
                name: dir.to_owned(),
                path: path.to_owned(),
                reason,
            }),
        }
    }
    Ok((resources, skipped))
}

struct LoadedMcp {
    stricter: bool,
    resources: Vec<UpsertResourceInput>,
    skipped: Vec<ApLoadSkipped>,
    disabled: Option<String>,
}

fn load_mcp(files: &ApPackageFiles, root: Option<&str>) -> R<LoadedMcp> {
    let mut loaded = LoadedMcp {
        stricter: false,
        resources: Vec::new(),
        skipped: Vec::new(),
        disabled: None,
    };
    let Some(entry) = get(files, "mcp.json") else {
        return Ok(loaded);
    };
    let Some(document) = json_document("mcp.json", &file_text("mcp.json", entry)?)? else {
        loaded.disabled = Some("mcp.json is not valid JSON".into());
        return Ok(loaded);
    };
    let extras_path = format!("{HT_EXTENSION_NAMESPACE}/mcp.toml");
    let extras = match get(files, &extras_path) {
        Some(entry) => toml_document(&extras_path, entry)?,
        None => Map::new(),
    };
    let extras: Vec<(&String, &Value)> = match extras.get("servers") {
        Some(Value::Object(servers)) => ordered_entries(servers),
        _ => Vec::new(),
    };

    let mut skip = |name: String, reason: String| {
        loaded.skipped.push(ApLoadSkipped {
            component: "mcp",
            name,
            path: "mcp.json".into(),
            reason,
        });
    };
    let mut servers;
    // The servers no check has seen yet: the original imports them as they are.
    let mut unchecked: Vec<String> = Vec::new();
    match document.as_object() {
        Some(spec) if host_plugins_rs::spec_mcp::is_spec_mcp_document(&document) => {
            let skipped;
            (servers, skipped) = match parse_spec_mcp_json(spec, root) {
                SpecMcp::Disabled(reason) => {
                    loaded.disabled = Some(reason);
                    return Ok(loaded);
                }
                SpecMcp::Servers { servers, skipped } => (servers, skipped),
            };
            for (name, extra) in extras {
                if !skipped.iter().any(|(s, _)| s == name) && extra.is_object() {
                    merge_extra(&mut servers, name, extra);
                    unchecked.push(name.clone());
                }
            }
            for (name, reason) in skipped {
                loaded.stricter |= STRICTER.contains(&reason.as_str());
                skip(name, reason);
            }
        }
        _ => {
            servers =
                serializer_services_rs::mcp_config_bridge::parse_mcp_servers_document(&document);
            for (name, extra) in extras {
                merge_extra(&mut servers, name, extra);
            }
            unchecked.extend(servers.keys().cloned());
        }
    }
    for name in unchecked {
        if let Some(reason) = servers
            .get(&name)
            .and_then(Value::as_object)
            .and_then(|metadata| metadata_problem(metadata, root))
        {
            servers.shift_remove(&name);
            loaded.stricter = true;
            skip(name, reason);
        }
    }
    let mut servers: Vec<(String, Value)> = servers.into_iter().collect();
    servers.sort_by(|a, b| utf16_cmp(&a.0, &b.0));
    for (name, metadata) in servers {
        let Value::Object(metadata) = metadata else {
            unreachable!("server metadata is an object")
        };
        loaded
            .resources
            .push(resource("mcp_server", &name, "", String::new(), metadata));
    }
    Ok(loaded)
}

/// `base.replace(/\.(a|b)$/i, "")` for ASCII extensions.
fn strip_extension_ci<'a>(base: &'a str, extensions: &[&str]) -> &'a str {
    extensions
        .iter()
        .find_map(|ext| {
            let at = base.len().checked_sub(ext.len())?;
            base.get(at..)?
                .eq_ignore_ascii_case(ext)
                .then(|| &base[..at])
        })
        .unwrap_or(base)
}

/// `unsupportedRootFiles`.
fn unsupported_root_files(files: &ApPackageFiles) -> Vec<ApLoadSkipped> {
    let mut skipped = Vec::new();
    for (path, _) in sorted(files) {
        let Some((head, rest)) = path.split_once('/') else {
            continue;
        };
        let (component, alternative) = match head {
            "rules" => ("rule", "move rules to com.harnesstap/rules/"),
            "instructions" => (
                "instruction",
                "move instructions to com.harnesstap/instructions/",
            ),
            "mcp-servers" | "mcp_servers" => ("mcp", "declare MCP servers in a root mcp.json"),
            _ => continue,
        };
        let base = rest.rsplit('/').next().unwrap_or(rest);
        if base.starts_with('.') {
            continue;
        }
        skipped.push(ApLoadSkipped {
            component,
            name: strip_extension_ci(base, &[".md", ".mdc", ".json"]).to_owned(),
            path: path.to_owned(),
            reason: format!(
                "root {head}/ is not part of the Agent Plugins layout and is not imported; {alternative}"
            ),
        });
    }
    skipped
}

/// `reportedField`.
fn reported_field(message: &str) -> String {
    let unknown = message
        .strip_prefix("unknown top-level field \"")
        .and_then(|rest| rest.split_once('"'))
        .map(|(field, _)| field)
        .filter(|field| !field.is_empty());
    match unknown {
        Some(field) => field.to_owned(),
        None if message.starts_with("extensions") => "extensions".into(),
        None => "plugin.json".into(),
    }
}

/// `libraryVersion`.
fn library_version(declared: Option<&str>, plugin_json: &str) -> String {
    match declared {
        Some(v) if node_semver_rs::valid(v, node_semver_rs::Options::STRICT).is_some() => {
            v.to_owned()
        }
        _ => format!("0.0.0+ap.{}", &sha256_hex(plugin_json.as_bytes())[..12]),
    }
}

// --- import.ts ---

fn record<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a Map<String, Value>> {
    value?.get(key)?.as_object()
}

/// The string values of an object, in `Object.entries` order.
fn string_entries(value: Option<&Map<String, Value>>) -> Map<String, Value> {
    value
        .map(ordered_entries)
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, v)| v.is_string())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

fn parse_dependencies(raw: Option<&Value>) -> Vec<ApDependency> {
    let items = raw.and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    items
        .iter()
        .filter_map(|entry| {
            let text = |key: &str| entry.get(key).and_then(Value::as_str);
            Some(ApDependency {
                name: text("name")?.to_owned(),
                constraint: text("constraint").unwrap_or("*").to_owned(),
                source: text("source")
                    .filter(|s| DEPENDENCY_SOURCE_KINDS.contains(s))
                    .unwrap_or("local")
                    .to_owned(),
            })
        })
        .collect()
}

fn parse_harness_scopes(raw: Option<&Map<String, Value>>) -> R<Map<String, Value>> {
    let mut scopes = Map::new();
    for (key, value) in raw.map(ordered_entries).unwrap_or_default() {
        let scope = harness_scope_rs::port::parse_harness_scope(value.clone())
            .map_err(BundleError::Held)?;
        if scope["kind"] == "subset" {
            scopes.insert(key.clone(), scope["harnesses"].clone());
        }
    }
    Ok(scopes)
}

/// A Markdown file as a resource: the frontmatter without `name` and `description` is its
/// metadata.
fn markdown_resource(
    resource_type: &str,
    path: &str,
    entry: &ApPackageFile,
    fallback: &str,
) -> R<UpsertResourceInput> {
    let parsed = parse_frontmatter(&file_text(path, entry)?).map_err(|e| match e {
        FrontmatterError::Yaml(e) => BundleError::Error(e.message),
        FrontmatterError::Engine(m) => BundleError::Error(m),
        e => held(format!("{path}: {e}")),
    })?;
    let mut data = record_data(path, &parsed.data)?;
    data.shift_remove("name");
    data.shift_remove("description");
    let name = string_of(&parsed.data, "name")
        .filter(|n| !n.is_empty())
        .unwrap_or(fallback);
    let description = string_of(&parsed.data, "description").unwrap_or_default();
    Ok(resource(
        resource_type,
        name,
        description,
        parsed.content,
        data,
    ))
}

/// `parseNativeMarkdownResources`: every `.md` under a root folder, at any depth.
fn native_markdown(
    resource_type: &str,
    dir: &str,
    files: &ApPackageFiles,
    out: &mut Vec<UpsertResourceInput>,
) -> R<()> {
    for (path, entry) in sorted(files) {
        let Some(rest) = path.strip_prefix(dir).and_then(|r| r.strip_prefix('/')) else {
            continue;
        };
        if !path.ends_with(".md") {
            continue;
        }
        let base = rest.rsplit('/').next().unwrap_or(rest);
        let base = strip_extension_ci(base, &[".agent.md", ".prompt.md", ".instructions.md"]);
        let base = strip_extension_ci(base, &[".md"]);
        out.push(markdown_resource(resource_type, path, entry, base)?);
    }
    Ok(())
}

/// `/^hooks\/.+\.json$/` (`.` stops at a line terminator), or `hooks.json`.
fn is_hooks_path(path: &str) -> bool {
    path == "hooks.json"
        || path
            .strip_prefix("hooks/")
            .and_then(|rest| rest.strip_suffix(".json"))
            .is_some_and(|name| {
                !name.is_empty() && !name.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
            })
}

/// `parseNativeHookResources`.
fn native_hooks(files: &ApPackageFiles, out: &mut Vec<UpsertResourceInput>) -> R<()> {
    for (path, entry) in sorted(files) {
        if !is_hooks_path(path) {
            continue;
        }
        let text = file_text(path, entry)?;
        // Holds on what only `JSON.parse` reads, which would look like a file with no hooks.
        json_document(path, &text)?;
        if js_json_rs::only_json_parse_reads(&text) {
            return Err(held(format!("{path} is JSON only JSON.parse reads")));
        }
        let hooks = apm_rs::hook_serialization::parse_hooks_json_content(&text, path);
        if hooks.is_empty() {
            let name = path.strip_prefix("hooks/").unwrap_or(path);
            let name = name.strip_suffix(".json").unwrap_or(name).replace('/', "-");
            out.push(resource("hook", &name, "", text, Map::new()));
            continue;
        }
        for hook in hooks {
            let Value::Object(metadata) = hook.metadata.to_json() else {
                unreachable!("hook metadata is an object")
            };
            out.push(resource(
                "hook",
                &hook.name,
                &hook.description,
                hook.content,
                metadata,
            ));
        }
    }
    Ok(())
}

/// `parseTomlComponent`.
fn toml_component(
    resource_type: &str,
    path: &str,
    key: &str,
    entry: &ApPackageFile,
    out: &mut Vec<UpsertResourceInput>,
) -> R<()> {
    let document = toml_document(path, entry)?;
    if resource_type == "env_var" {
        let Some(Value::Object(vars)) = document.get("vars") else {
            return Ok(());
        };
        let mut vars: Vec<_> = vars.iter().collect();
        vars.sort_by(|a, b| utf16_cmp(a.0, b.0));
        for (name, value) in vars {
            if !matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_)) {
                return Err(held(format!(
                    "{path}: {name} is not a string, a finite number or a boolean"
                )));
            }
            let mut metadata = Map::new();
            metadata.insert("key".into(), json!(name));
            metadata.insert("value".into(), json!(emit_rs::js::to_string(value)));
            out.push(resource(resource_type, name, "", String::new(), metadata));
        }
        return Ok(());
    }
    let rows = document.get(key).and_then(Value::as_array);
    for row in rows.into_iter().flatten().filter_map(Value::as_object) {
        let Some(Value::String(name)) = row.get("name") else {
            continue;
        };
        let text = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or_default();
        let metadata = ordered_entries(row)
            .into_iter()
            .filter(|(k, _)| !matches!(k.as_str(), "name" | "description" | "content"))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        out.push(resource(
            resource_type,
            name,
            text("description"),
            text("content").to_owned(),
            metadata,
        ));
    }
    Ok(())
}

/// `parseComponentResources`: what lives under `com.harnesstap/`.
fn component_resources(files: &ApPackageFiles, out: &mut Vec<UpsertResourceInput>) -> R<()> {
    for (resource_type, layout, key) in COMPONENT_LAYOUT {
        let path = format!("{HT_EXTENSION_NAMESPACE}/{layout}");
        if layout.ends_with(".toml") {
            if let Some(entry) = get(files, &path) {
                toml_component(resource_type, &path, key, entry, out)?;
            }
            continue;
        }
        let prefix = format!("{path}/");
        for (file, entry) in sorted(files) {
            let name = file
                .strip_prefix(&prefix)
                .and_then(|rest| rest.strip_suffix(".md"))
                .filter(|name| !name.is_empty() && !name.contains('/'));
            if let Some(name) = name {
                out.push(markdown_resource(resource_type, file, entry, name)?);
            }
        }
    }
    Ok(())
}

/// `parseClaudeConfig`.
fn claude_config(files: &ApPackageFiles) -> R<Option<Value>> {
    let path = format!("{HT_EXTENSION_NAMESPACE}/claude.toml");
    let Some(entry) = get(files, &path) else {
        return Ok(None);
    };
    let mut document = toml_document(&path, entry)?;
    document.shift_remove("schema");
    Ok((!document.is_empty()).then_some(Value::Object(document)))
}

/// `collectOpaquePackage`.
fn opaque_package(
    files: &ApPackageFiles,
    extensions: Option<&Value>,
) -> R<(Map<String, Value>, ApPackageFiles)> {
    const OURS: [&str; 8] = [
        "plugin.json",
        "mcp.json",
        "skills",
        "agents",
        "commands",
        "hooks",
        "hooks.json",
        HT_EXTENSION_NAMESPACE,
    ];
    let foreign: Map<String, Value> = extensions
        .and_then(Value::as_object)
        .map(ordered_entries)
        .unwrap_or_default()
        .into_iter()
        .filter(|(k, v)| *k != HT_EXTENSION_NAMESPACE && v.is_object())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let mut opaque = Vec::new();
    for (path, entry) in files {
        let head = path.split('/').next().unwrap_or_default();
        if head.is_empty() || OURS.contains(&head) {
            continue;
        }
        if foreign.contains_key(head) || head.contains('.') {
            js_set(&mut opaque, path, entry.clone())?;
        }
    }
    Ok((foreign, js_key_order(opaque)))
}

/// `specAuthor`.
fn spec_author(value: Option<&Value>) -> Option<Value> {
    let author: Map<String, Value> = ["name", "email", "url"]
        .into_iter()
        .filter_map(|key| {
            let text = value?.get(key).filter(|v| v.is_string())?;
            Some((key.to_owned(), text.clone()))
        })
        .collect();
    (!author.is_empty()).then_some(Value::Object(author))
}

/// `parseApPackageFiles(files)`, with the checks of ADR-021. Never [`BundleError::Held`].
pub fn parse_ap_package_files(files: &ApPackageFiles) -> R<ParsedApPackage> {
    let refused = |reason: String| BundleError::Error(format!("{REFUSED}{reason}"));
    let parsed = parse(files).map_err(|e| match e {
        BundleError::Held(reason) => refused(reason),
        e => e,
    })?;
    let names = parsed
        .resources
        .iter()
        .map(|r| (r.resource_type.as_str(), r.name.as_str()))
        .chain([("plugin", parsed.source_name.as_str())]);
    for (kind, name) in names {
        if let Some(problem) = name_problem(kind, name) {
            return Err(refused(format!("the {kind} name {name:?} {problem}")));
        }
    }
    Ok(parsed)
}

/// Why `loadSpecPackage` rejects a package, with the `(field, message)` it reports even so.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RejectedApPackage {
    /// The line the original prints about `$schema` under `--verbose`, when it got that far.
    pub schema_notice: Option<String>,
    pub message: String,
    pub reported: Vec<(String, String)>,
}

impl RejectedApPackage {
    fn new(message: impl Into<String>) -> Self {
        Self {
            schema_notice: None,
            message: message.into(),
            reported: Vec::new(),
        }
    }
}

/// `SpecPackageLoad` of a package that loads.
struct SpecPackage {
    manifest: Map<String, Value>,
    name: String,
    version: String,
    skills: Vec<UpsertResourceInput>,
    mcp: Vec<UpsertResourceInput>,
    report: ApLoadReport,
    stricter: bool,
    schema_notice: Option<String>,
}

/// The `com.harnesstap` extension, when it is an object.
fn ht_extension(manifest: &Map<String, Value>) -> Option<&Value> {
    manifest
        .get("extensions")
        .and_then(|e| e.get(HT_EXTENSION_NAMESPACE))
        .filter(|e| e.is_object())
}

/// `locationNotes`.
fn location_notes(root: &str) -> Vec<(String, String)> {
    let mut notes = Vec::new();
    let mut note = |field: &str, message: &str| notes.push((field.into(), message.into()));
    // Not through a link: `symlink_metadata`.
    if std::fs::symlink_metadata(format!("{root}/skills")).is_ok_and(|m| m.is_file()) {
        note("skills", "skills is not a directory; no skills were loaded");
    }
    if std::fs::metadata(format!("{root}/mcp.json")).is_ok_and(|m| !m.is_file()) {
        note("mcp.json", "mcp.json is not a file; MCP is disabled");
    }
    notes
}

/// `loadSpecPackage(files, { root })`.
fn load_spec_package(
    files: &ApPackageFiles,
    root: Option<&str>,
) -> R<Result<SpecPackage, RejectedApPackage>> {
    let rejected = |message: &str| Ok(Err(RejectedApPackage::new(message)));
    if let Some((path, _)) = files
        .iter()
        .find(|(p, _)| p == "__proto__" || p.contains('\u{FFFD}'))
    {
        return Err(held(format!(
            "a package path this port does not read: {path}"
        )));
    }
    let Some(entry) = get(files, "plugin.json") else {
        return rejected("Missing plugin.json: not an Agent Plugins package");
    };
    let manifest_text = file_text("plugin.json", entry)?;
    let Some(raw) = json_document("plugin.json", &manifest_text)? else {
        return rejected("Invalid plugin.json: expected JSON");
    };
    let defaulted = with_defaulted_ap_schema(&raw);
    let diagnosis = diagnose_ap_manifest(&defaulted.manifest, ApManifestMode::Import);
    let mut reported: Vec<(String, String)> = diagnosis
        .reported
        .into_iter()
        .map(|message| (reported_field(&message), message))
        .collect();
    reported.extend(root.map(location_notes).unwrap_or_default());
    let Some(manifest) = diagnosis.manifest else {
        return Ok(Err(RejectedApPackage {
            schema_notice: defaulted.notice,
            message: diagnosis.fatal.join("; "),
            reported,
        }));
    };
    let text = |key: &str| manifest.get(key).and_then(Value::as_str).map(str::to_owned);
    let declared_version = text("version");
    let version = library_version(declared_version.as_deref(), &manifest_text);
    let (skills, mut skipped) = load_skills(files, ht_extension(&manifest))?;
    let mcp = load_mcp(files, root)?;
    if let Some(reason) = &mcp.disabled {
        reported.push(("mcp.json".into(), reason.clone()));
    }
    skipped.extend(mcp.skipped);
    skipped.extend(unsupported_root_files(files));
    let names = |resources: &[UpsertResourceInput]| -> Vec<String> {
        resources.iter().map(|r| r.name.clone()).collect()
    };
    Ok(Ok(SpecPackage {
        name: text("name").unwrap_or_default(),
        report: ApLoadReport {
            declared_version: declared_version.filter(|v| !v.is_empty() && *v != version),
            loaded_skills: names(&skills),
            loaded_mcp_servers: names(&mcp.resources),
            skipped,
            reported,
            mcp_disabled: mcp.disabled,
        },
        version,
        skills,
        mcp: mcp.resources,
        stricter: mcp.stricter,
        schema_notice: defaulted.notice,
        manifest,
    }))
}

/// `loadSpecPackagePath(filePath)` of a package that loads.
#[derive(Clone, Debug)]
pub struct LoadedSpecPackage {
    pub name: String,
    pub version: String,
    pub report: ApLoadReport,
    /// The line the original writes to stderr under `--verbose`.
    pub schema_notice: Option<String>,
}

/// `loadSpecPackagePath(filePath)`. What the import refuses though the original takes it
/// (ADR-021) is rejected here too, with [`REFUSED`]; any other error of the import is not the
/// load's, and leaves the report as it is.
pub fn load_spec_package_path(file_path: &str) -> Result<LoadedSpecPackage, RejectedApPackage> {
    let rejected = |e: BundleError| {
        RejectedApPackage::new(match e {
            e @ (BundleError::Held(_) | BundleError::Yaml(_)) => {
                format!("{REFUSED}{}", e.message())
            }
            e => e.message(),
        })
    };
    let resolved = posix_resolve(&[file_path]);
    if let Err(e) = std::fs::metadata(&resolved)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(rejected(fs_error(&e, "stat", &resolved)));
    }
    let root = is_directory(&resolved).then_some(resolved.as_str());
    let files = match root {
        Some(root) => read_linked_package_files(root),
        None => load_verified_package_files(&resolved),
    }
    .map_err(rejected)?;
    let loaded = load_spec_package(&files, root).map_err(rejected)??;
    if let Err(BundleError::Error(message)) = parse_ap_package_files(&files)
        && message.starts_with(REFUSED)
    {
        return Err(RejectedApPackage::new(message));
    }
    Ok(LoadedSpecPackage {
        name: loaded.name,
        version: loaded.version,
        report: loaded.report,
        schema_notice: loaded.schema_notice,
    })
}

/// `ApPackageValidation`.
#[derive(Clone, Debug)]
pub struct ApPackageValidation {
    pub package: ParsedApPackage,
    pub schema_defaulted: bool,
    pub schema_upgraded_from: Option<String>,
    /// The effective `$schema`.
    pub schema: String,
}

/// `validateApPackagePath(filePath, { strict })`. The caller refuses a
/// [`ParsedApPackage::stricter`] package.
pub fn validate_ap_package_path(file_path: &str, strict: bool) -> R<ApPackageValidation> {
    let files = load_verified_package_files(file_path)?;
    // `parse_ap_package_files` words the error of a manifest that cannot be read.
    let raw = get(&files, "plugin.json")
        .and_then(|entry| file_text("plugin.json", entry).ok())
        .and_then(|text| json_document("plugin.json", &text).ok().flatten());
    let schema = raw.as_ref().map(with_defaulted_ap_schema);
    if strict && let (Some(raw), Some(read)) = (&raw, &schema) {
        validate_ap_manifest(if read.defaulted { raw } else { &read.manifest })
            .map_err(|e| BundleError::Error(e.to_string()))?;
    }
    let package = parse_ap_package_files(&files)?;
    let read = schema.expect("a package that parses has a manifest");
    Ok(ApPackageValidation {
        package,
        schema: read.manifest["$schema"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        schema_defaulted: read.defaulted,
        schema_upgraded_from: read.upgraded_from,
    })
}

fn parse(files: &ApPackageFiles) -> R<ParsedApPackage> {
    let SpecPackage {
        manifest,
        name,
        version,
        skills: mut resources,
        mcp,
        report: load_report,
        stricter,
        schema_notice,
    } = load_spec_package(files, None)?.map_err(|e| BundleError::Error(e.message))?;
    let text = |key: &str| manifest.get(key).and_then(Value::as_str).map(str::to_owned);
    let extension = ht_extension(&manifest);
    let field = |key: &str| extension.and_then(|e| e.get(key));
    let non_empty = |key: &str| {
        field(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let upstream = field("upstream").and_then(plugin_model_rs::upstream::parse_upstream);
    let exclude = match (&upstream, field("exclude")) {
        (Some(u), Some(raw)) if u.kind == "extends" => {
            plugin_model_rs::extends::parse_exclude_list(raw)
        }
        _ => Vec::new(),
    };
    let overrides = field("overrides");
    let harness_scopes = parse_harness_scopes(record(extension, "harnessScopes"))?;

    resources.extend(mcp);
    native_markdown("agent", "agents", files, &mut resources)?;
    native_markdown("command", "commands", files, &mut resources)?;
    native_hooks(files, &mut resources)?;
    component_resources(files, &mut resources)?;
    let claude = claude_config(files)?;
    let (opaque_extensions, opaque_files) = opaque_package(files, manifest.get("extensions"))?;

    let strings = |value: Option<&Value>| -> Vec<String> {
        value
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    };
    Ok(ParsedApPackage {
        source_name: non_empty("sourceName").unwrap_or_else(|| name.clone()),
        description: text("description").unwrap_or_default(),
        keywords: strings(manifest.get("keywords")),
        profile: field("profile") == Some(&Value::Bool(true)),
        dependencies: parse_dependencies(field("dependencies")),
        version_overrides: string_entries(record(overrides, "versions")),
        resource_overrides: string_entries(record(overrides, "resources")),
        needs: strings(field("needs")),
        default_environment: non_empty("defaultEnvironment"),
        resources,
        harness_scopes,
        upstream,
        exclude,
        claude,
        load_report,
        author: spec_author(manifest.get("author")),
        homepage: text("homepage"),
        repository: text("repository"),
        license: text("license"),
        opaque_extensions,
        opaque_files,
        stricter,
        schema_notice,
        name,
        version,
    })
}
