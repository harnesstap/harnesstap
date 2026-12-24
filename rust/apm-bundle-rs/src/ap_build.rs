//! Building the Agent Plugins package of a library plugin: `buildApPackageFiles`
//! (`src/services/agent-plugins/files.ts`) and `buildApManifest` (`manifest.ts`), without a skill
//! source folder, the package of one resource, and the `.ap.json` text of `writeApEnvelope` (`envelope.ts`). Reads
//! the library only; writing the result is the caller's.
//!
//! Held where the library holds a value the original's types rule out (metadata that is not an
//! object, a dependency without a text source kind), and where the ports it calls hold.

use std::collections::{BTreeMap, HashMap, HashSet};

use apm_rs::hook_serialization::js_value_from_json;
use apm_rs::path_containment::{assert_contained_path, has_parent_traversal_segment};
use collate_rs::locale_compare;
use frontmatter_rs::{FrontmatterError, JsValue, emit_frontmatter};
use host_plugins_rs::ap_validate::validate_ap_manifest;
use host_plugins_rs::schema_registry::AP_SCHEMA_URL;
use host_plugins_rs::spec_mcp::{
    HT_EXTENSION_SCHEMA, HT_MCP_EXTRAS_PATH, SpecMcpError, build_spec_mcp_json,
    format_mcp_extras_toml, format_spec_mcp_json, format_transport_toml, js_object,
};
use models_rs::Ctx;
use models_rs::environment::get_environment;
use models_rs::resource::{AttachedResource, Resource};
use plugin_model_rs::dependency::list_dependencies;
use plugin_model_rs::extends::{list_plugin_excludes, portable_upstream};
use plugin_model_rs::name::{is_valid_agent_skill_name, slugify_agent_skill_name, slugify_ap_name};
use plugin_model_rs::resolve::get_plugin_overrides;
use plugin_model_rs::{
    Plugin, get_plugin_by_id, get_plugin_by_name, get_plugin_resources, read_opaque_files,
    read_plugin_opaque_extensions, resolve_ap_name,
};
use serde_json::{Map, Value, json};

use crate::ap_package::{COMPONENT_LAYOUT, HT_EXTENSION_NAMESPACE};
use crate::vendor::{Vendor, VendorPlan, plan_vendor_extensions};
use crate::{AP_PACKAGE_SCHEMA, ApEncoding, ApPackageFile, ApPackageFiles, utf16_cmp};

/// The MCP fields package export carries (`exportedMcpMetadata`).
const MCP_FIELDS: [&str; 9] = [
    "transport",
    "command",
    "url",
    "args",
    "env",
    "headers",
    "http_transport",
    "cwd",
    "connection_type",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BuildError {
    /// What the original throws: its `message`.
    Thrown(String),
    /// The manifest is not one the Agent Plugins format takes (`ManifestValidationError`).
    Invalid(String),
    /// Where this port does not reproduce the original (see the module docs).
    Held(String),
}

impl BuildError {
    pub fn message(&self) -> &str {
        match self {
            BuildError::Thrown(m) | BuildError::Invalid(m) | BuildError::Held(m) => m,
        }
    }
}

pub(crate) type R<T> = Result<T, BuildError>;

fn library(message: String) -> BuildError {
    BuildError::Held(message)
}

/// Relative path to `(encoding, content)`.
type Files = BTreeMap<String, (String, String)>;

fn put(files: &mut Files, path: String, entry: (String, String)) -> R<()> {
    if has_parent_traversal_segment(&path) {
        return Err(BuildError::Thrown(format!(
            "Path escapes the package root: {path} (root: .)"
        )));
    }
    assert_contained_path(".", &path).map_err(|e| BuildError::Thrown(e.message))?;
    files.insert(path, entry);
    Ok(())
}

fn put_utf8(files: &mut Files, path: String, content: String) -> R<()> {
    put(files, path, ("utf8".into(), content))
}

fn metadata(resource: &Resource) -> R<&Map<String, Value>> {
    resource.metadata.as_object().ok_or_else(|| {
        BuildError::Held(format!(
            "the metadata of {} is not an object",
            resource.name
        ))
    })
}

/// `planSkillExport`.
#[derive(Default)]
struct SkillPlan {
    dir_by_id: HashMap<String, String>,
    names: Vec<(String, Value)>,
    warnings: Vec<String>,
}

/// The resources of a type, by name.
pub(crate) fn of_type<'a>(resources: &'a [AttachedResource], kind: &str) -> Vec<&'a Resource> {
    let mut found: Vec<&Resource> = resources
        .iter()
        .map(|attached| &attached.resource)
        .filter(|resource| resource.resource_type == kind)
        .collect();
    found.sort_by(|a, b| locale_compare(&a.name, &b.name));
    found
}

fn plan_skill_export(resources: &[AttachedResource]) -> SkillPlan {
    let mut plan = SkillPlan::default();
    let mut used: HashSet<String> = HashSet::new();
    for resource in of_type(resources, "skill") {
        let mut dir = if is_valid_agent_skill_name(&resource.name) {
            resource.name.clone()
        } else {
            slugify_agent_skill_name(&resource.name)
        };
        if used.contains(&dir) {
            let candidate = (2..)
                .map(|suffix| format!("{dir}-{suffix}"))
                .find(|candidate| !used.contains(candidate))
                .unwrap_or_default();
            dir = if candidate.len() > 64 {
                slugify_agent_skill_name(&candidate)
            } else {
                candidate
            };
        }
        used.insert(dir.clone());
        plan.dir_by_id.insert(resource.id.clone(), dir.clone());
        if dir != resource.name {
            plan.warnings.push(format!(
                "skill \"{}\" was renamed to \"{dir}\" for Agent Skills; the original name is kept in com.harnesstap",
                resource.name
            ));
            plan.names.push((dir, Value::from(resource.name.as_str())));
        }
    }
    plan
}

/// `buildApManifest`, with the skill names and the extensions of other tools added.
fn manifest(
    ctx: &Ctx,
    plugin: &Plugin,
    resources: &[AttachedResource],
    skill_names: Vec<(String, Value)>,
    nested: bool,
) -> R<Value> {
    let mut components = Map::new();
    for (kind, path, key) in COMPONENT_LAYOUT {
        if resources.iter().any(|r| r.resource.resource_type == kind) {
            components.insert(
                key.into(),
                Value::from(format!("{HT_EXTENSION_NAMESPACE}/{path}")),
            );
        }
    }
    let mut scopes = Vec::new();
    for attached in resources {
        if let Some(scope) = &attached.harness_scope
            && scope.get("kind").and_then(Value::as_str) == Some("subset")
        {
            scopes.push((
                format!(
                    "{}:{}",
                    attached.resource.resource_type, attached.resource.name
                ),
                scope.get("harnesses").cloned().unwrap_or_default(),
            ));
        }
    }
    let environment = match plugin.default_environment_id.as_deref() {
        Some(id) if !id.is_empty() => get_environment(ctx, id).map_err(library)?.map(|e| e.name),
        _ => None,
    };
    let upstream = portable_upstream(ctx, plugin).map_err(library)?;
    let exclude = if !nested && upstream.as_ref().is_some_and(|u| u.kind == "extends") {
        list_plugin_excludes(ctx, &plugin.id).map_err(library)?
    } else {
        Vec::new()
    };
    let mut dependencies = Vec::new();
    for dependency in list_dependencies(ctx, &plugin.id).map_err(library)? {
        let constraint = match &dependency.version_constraint {
            Value::Null => "*".to_owned(),
            Value::String(s) if s.is_empty() => "*".to_owned(),
            Value::String(s) => s.clone(),
            _ => return Err(BuildError::Held("a constraint that is not text".into())),
        };
        if !dependency.source_kind.is_string() {
            return Err(BuildError::Held("a source kind that is not text".into()));
        }
        dependencies.push(json!({
            "name": dependency.reference,
            "constraint": constraint,
            "source": dependency.source_kind,
        }));
    }
    let overrides = get_plugin_overrides(ctx, &plugin.id).map_err(library)?;

    let mut extension = Map::new();
    let mut set = |key: &str, value: Value| {
        extension.insert(key.into(), value);
    };
    set("schema", HT_EXTENSION_SCHEMA.into());
    set("sourceName", plugin.name.as_str().into());
    set("profile", plugin.tags.iter().any(|t| t == "profile").into());
    set("dependencies", dependencies.into());
    set(
        "overrides",
        json!({ "versions": overrides.versions, "resources": overrides.resources }),
    );
    set("needs", plugin.needs.clone().unwrap_or_default().into());
    if let Some(name) = environment.filter(|name| !name.is_empty()) {
        set("defaultEnvironment", name.into());
    }
    set("components", components.into());
    if !scopes.is_empty() {
        set("harnessScopes", js_object(scopes).into());
    }
    if let Some(upstream) = upstream {
        set("upstream", json!(upstream));
    }
    if !exclude.is_empty() {
        set("exclude", exclude.into());
    }
    if !skill_names.is_empty() {
        set("skillNames", js_object(skill_names).into());
    }

    let mut extensions = Map::new();
    extensions.insert(HT_EXTENSION_NAMESPACE.into(), extension.into());
    let foreign = read_plugin_opaque_extensions(ctx, &plugin.id).map_err(library)?;
    extensions.extend(foreign);

    let mut manifest = Map::new();
    manifest.insert("$schema".into(), AP_SCHEMA_URL.into());
    manifest.insert(
        "name".into(),
        resolve_ap_name(&plugin.name, plugin.ap_name.as_deref()).into(),
    );
    manifest.insert("version".into(), plugin.version.as_str().into());
    if !plugin.description.is_empty() {
        manifest.insert("description".into(), plugin.description.as_str().into());
    }
    if let Some(author) = plugin.author.as_ref().filter(|a| emit_rs::js::truthy(a)) {
        manifest.insert("author".into(), author.clone());
    }
    for (key, value) in [
        ("homepage", &plugin.homepage),
        ("repository", &plugin.repository),
        ("license", &plugin.license),
    ] {
        if let Some(value) = value.as_deref().filter(|v| !v.is_empty()) {
            manifest.insert(key.into(), value.into());
        }
    }
    if !plugin.tags.is_empty() {
        manifest.insert("keywords".into(), plugin.tags.clone().into());
    }
    manifest.insert("extensions".into(), extensions.into());
    Ok(manifest.into())
}

pub(crate) fn markdown(entries: Vec<(String, Value)>, content: &str) -> R<String> {
    let data: Vec<(String, JsValue)> = js_object(entries)
        .iter()
        .map(|(key, value)| (key.clone(), js_value_from_json(value)))
        .collect();
    emit_frontmatter(&data, content).map_err(|e| match e {
        // Its words are this port's, not the original's.
        FrontmatterError::Json(m) | FrontmatterError::Unsupported(m) => BuildError::Held(m),
        other => BuildError::Thrown(other.message().to_owned()),
    })
}

fn spread(entries: &mut Vec<(String, Value)>, metadata: &Map<String, Value>) {
    entries.extend(metadata.iter().map(|(k, v)| (k.clone(), v.clone())));
}

/// `buildTomlComponentDocument`.
fn toml_document(kind: &str, key: &str, resources: &[&Resource]) -> R<Map<String, Value>> {
    let mut document = Map::new();
    document.insert("schema".into(), HT_EXTENSION_SCHEMA.into());
    if kind == "env_var" {
        let mut vars = Vec::new();
        for resource in resources {
            let meta = metadata(resource)?;
            let name = match meta.get("key") {
                None | Some(Value::Null) => resource.name.clone(),
                Some(Value::String(s)) if s.is_empty() => resource.name.clone(),
                Some(Value::String(s)) => s.clone(),
                Some(_) => return Err(BuildError::Held("a variable name that is not text".into())),
            };
            let value = meta
                .get("value")
                .filter(|v| v.is_string())
                .ok_or_else(|| BuildError::Held(format!("{name} has no text value")))?;
            vars.push((name, value.clone()));
        }
        document.insert("vars".into(), js_object(vars).into());
        return Ok(document);
    }
    let mut rows = Vec::new();
    for resource in resources {
        let mut row = vec![("name".to_owned(), Value::from(resource.name.as_str()))];
        for (key, value) in [
            ("description", &resource.description),
            ("content", &resource.content),
        ] {
            if !value.is_empty() {
                row.push((key.into(), value.as_str().into()));
            }
        }
        spread(&mut row, metadata(resource)?);
        rows.push(Value::Object(js_object(row)));
    }
    document.insert(key.into(), rows.into());
    Ok(document)
}

fn transport_toml(document: &Map<String, Value>) -> R<String> {
    format_transport_toml(document).map_err(BuildError::Thrown)
}

fn mcp_error(e: SpecMcpError) -> BuildError {
    match e {
        SpecMcpError::Held(m) => BuildError::Held(m),
        SpecMcpError::Toml(m) => BuildError::Thrown(m),
    }
}

/// `emitResourceFiles`: the warnings.
fn emit_resource_files(
    files: &mut Files,
    resources: &[AttachedResource],
    plan: &SkillPlan,
) -> R<Vec<String>> {
    for resource in of_type(resources, "skill") {
        let dir = plan.dir_by_id.get(&resource.id).unwrap_or(&resource.name);
        let data = vec![
            ("name".to_owned(), Value::from(dir.as_str())),
            ("description".into(), resource.description.as_str().into()),
        ];
        let text = markdown(data, &resource.content)?;
        put_utf8(files, format!("skills/{dir}/SKILL.md"), text)?;
    }

    let mut warnings = Vec::new();
    let mut servers = Map::new();
    for attached in resources {
        let resource = &attached.resource;
        if resource.resource_type != "mcp_server" {
            continue;
        }
        let meta = metadata(resource)?;
        let exported: Map<String, Value> = MCP_FIELDS
            .iter()
            .filter_map(|key| Some(((*key).to_owned(), meta.get(*key)?.clone())))
            .collect();
        servers.insert(resource.name.clone(), exported.into());
    }
    if !servers.is_empty() {
        let built = build_spec_mcp_json(&servers, &[]).map_err(mcp_error)?;
        put_utf8(
            files,
            "mcp.json".into(),
            format_spec_mcp_json(&built.document),
        )?;
        if !built.extras.is_empty() {
            let toml = format_mcp_extras_toml(&built.extras).map_err(mcp_error)?;
            put_utf8(files, HT_MCP_EXTRAS_PATH.into(), toml)?;
        }
        warnings = built.warnings;
    }

    let (markdown_types, toml_types) = COMPONENT_LAYOUT.split_at(4);
    for (kind, path, _) in markdown_types {
        for resource in of_type(resources, kind) {
            let mut data = vec![
                ("name".to_owned(), Value::from(resource.name.as_str())),
                ("description".into(), resource.description.as_str().into()),
            ];
            spread(&mut data, metadata(resource)?);
            let text = markdown(data, &resource.content)?;
            let path = format!("{HT_EXTENSION_NAMESPACE}/{path}/{}.md", resource.name);
            put_utf8(files, path, text)?;
        }
    }
    for (kind, path, key) in toml_types {
        let typed = of_type(resources, kind);
        if typed.is_empty() {
            continue;
        }
        let text = transport_toml(&toml_document(kind, key, &typed)?)?;
        put_utf8(files, format!("{HT_EXTENSION_NAMESPACE}/{path}"), text)?;
    }
    Ok(warnings)
}

fn build(
    ctx: &Ctx,
    plugin_id: &str,
    visited: &[String],
    vendor: Vendor,
    warnings: &mut Vec<String>,
) -> R<Files> {
    let mut path = visited.to_vec();
    path.push(plugin_id.to_owned());
    if visited.iter().any(|id| id == plugin_id) {
        return Err(BuildError::Thrown(format!(
            "Cycle detected while embedding plugins: {}",
            path.join(" -> ")
        )));
    }
    let Some(plugin) = get_plugin_by_id(ctx, plugin_id).map_err(library)? else {
        return Err(BuildError::Thrown(format!("Plugin not found: {plugin_id}")));
    };
    let mut files = Files::new();
    let resources = get_plugin_resources(ctx, plugin_id).map_err(library)?;
    let mut plan = plan_skill_export(&resources);
    let names = std::mem::take(&mut plan.names);
    let mut manifest = manifest(ctx, &plugin, &resources, names, !visited.is_empty())?;
    let vendor_plan = match vendor {
        Vendor::None => VendorPlan::default(),
        vendor => plan_vendor_extensions(&plugin, &resources, &mut manifest, vendor.home())
            .map_err(BuildError::Thrown)?,
    };
    validate_ap_manifest(&manifest).map_err(|e| BuildError::Invalid(e.message()))?;
    put_utf8(
        &mut files,
        "plugin.json".into(),
        emit_rs::json::stringify(&manifest, "  "),
    )?;

    let more = emit_resource_files(&mut files, &resources, &plan)?;
    for (path, encoding, content) in read_opaque_files(ctx, plugin_id).map_err(library)? {
        if !files.contains_key(&path) {
            put(&mut files, path, (encoding, content))?;
        }
    }
    warnings.append(&mut plan.warnings);
    warnings.extend(more);
    warnings.extend(vendor_plan.warnings);
    for (path, text) in vendor_plan.files {
        if files.contains_key(&path) {
            warnings.push(format!(
                "left {path} in place; vendor export does not replace an existing file"
            ));
        } else {
            put_utf8(&mut files, path, text)?;
        }
    }

    if let Some(claude) = plugin.claude.as_ref().filter(|c| !c.is_null()) {
        let claude = claude
            .as_object()
            .ok_or_else(|| BuildError::Held("a Claude config that is not an object".into()))?;
        let mut entries = vec![("schema".to_owned(), Value::from(HT_EXTENSION_SCHEMA))];
        spread(&mut entries, claude);
        put_utf8(
            &mut files,
            format!("{HT_EXTENSION_NAMESPACE}/claude.toml"),
            transport_toml(&js_object(entries))?,
        )?;
    }

    for dependency in list_dependencies(ctx, plugin_id).map_err(library)? {
        if !dependency.embed_on_export {
            continue;
        }
        let name = &dependency.name;
        let Some(embedded) = get_plugin_by_name(ctx, name, None).map_err(library)? else {
            return Err(BuildError::Thrown(format!(
                "Cannot embed dependency \"{name}\": plugin not found in the local library"
            )));
        };
        for (inner, entry) in build(ctx, &embedded.id, &path, vendor, warnings)? {
            put(
                &mut files,
                format!("{HT_EXTENSION_NAMESPACE}/embedded/{name}/{inner}"),
                entry,
            )?;
        }
    }
    Ok(files)
}

/// The files of a package, with what to warn about.
pub struct Built {
    pub warnings: Vec<String>,
    /// By path, in UTF-16 order.
    pub files: ApPackageFiles,
}

fn sorted(files: Files) -> ApPackageFiles {
    let mut files: ApPackageFiles = files
        .into_iter()
        .map(|(path, (encoding, content))| {
            let encoding = match encoding.as_str() {
                "base64" => ApEncoding::Base64,
                _ => ApEncoding::Utf8,
            };
            (path, ApPackageFile { encoding, content })
        })
        .collect();
    files.sort_by(|(a, _), (b, _)| utf16_cmp(a, b));
    files
}

/// `buildApPackageFiles`; `vendor_home`: also write the vendor files (`--vendor-extensions`),
/// reading `~` in a hook's command as this folder.
pub fn plugin_files(ctx: &Ctx, plugin_id: &str, vendor_home: Option<&str>) -> R<Built> {
    let mut warnings = Vec::new();
    let vendor = vendor_home.map_or(Vendor::None, Vendor::Scripts);
    let files = build(ctx, plugin_id, &[], vendor, &mut warnings)?;
    Ok(Built {
        warnings,
        files: sorted(files),
    })
}

/// `buildApPackageFilesForResource`: a package of one resource, at version 0.0.0.
pub fn resource_files(resource: &Resource) -> R<Built> {
    let attached = [AttachedResource {
        resource: resource.clone(),
        order: None,
        harness_scope: None,
    }];
    let mut plan = plan_skill_export(&attached);
    let mut extension = json!({
        "schema": HT_EXTENSION_SCHEMA,
        "sourceName": resource.name,
        "profile": false,
        "dependencies": [],
        "overrides": { "versions": {}, "resources": {} },
        "needs": [],
        "components": {},
    });
    for (kind, path, key) in COMPONENT_LAYOUT {
        if resource.resource_type == kind {
            extension["components"][key] = format!("{HT_EXTENSION_NAMESPACE}/{path}").into();
        }
    }
    let names = std::mem::take(&mut plan.names);
    if !names.is_empty() {
        extension["skillNames"] = js_object(names).into();
    }
    let mut manifest = json!({
        "$schema": AP_SCHEMA_URL,
        "name": slugify_ap_name(&resource.name),
        "version": "0.0.0",
    });
    if !resource.description.is_empty() {
        manifest["description"] = resource.description.as_str().into();
    }
    manifest["extensions"] = json!({ HT_EXTENSION_NAMESPACE: extension });
    validate_ap_manifest(&manifest).map_err(|e| BuildError::Invalid(e.message()))?;
    let mut files = Files::new();
    let text = emit_rs::json::stringify(&manifest, "  ");
    put_utf8(&mut files, "plugin.json".into(), text)?;
    let more = emit_resource_files(&mut files, &attached, &plan)?;
    let mut warnings = plan.warnings;
    warnings.extend(more);
    Ok(Built {
        warnings,
        files: sorted(files),
    })
}

/// `envelopeFromFiles`; `files` as [`Built`] orders them.
pub fn envelope(files: &ApPackageFiles) -> Value {
    let files = files
        .iter()
        .map(|(path, file)| {
            let entry = json!({ "encoding": file.encoding.as_str(), "content": file.content });
            (path.clone(), entry)
        })
        .collect();
    json!({ "schema": AP_PACKAGE_SCHEMA, "files": js_object(files) })
}

/// What `writeApEnvelope` writes.
pub fn envelope_text(files: &ApPackageFiles) -> String {
    format!("{}\n", emit_rs::json::stringify(&envelope(files), "  "))
}

/// What [`plugin_envelope`] made: the original prints each warning as `warning: <text>` on
/// stderr, before what it throws.
pub struct Envelope {
    pub warnings: Vec<String>,
    /// The `.ap.json` text, or the message of what the original throws.
    pub text: Result<String, String>,
}

/// The `.ap.json` envelope of a plugin: `exportToFile(id, path, { singleFile: true })` up to
/// the write; `vendor` is its `vendorExtensions`. The error is why the port does not answer.
pub fn plugin_envelope(ctx: &Ctx, plugin: &Plugin, vendor: bool) -> Result<Envelope, String> {
    let mut warnings = Vec::new();
    if plugin.dirty {
        return Ok(Envelope {
            warnings,
            text: Err(format!(
                "Cannot share plugins with unpublished edits: {}@{}. Cut a frozen version first (plugin cut <name> --version <semver>).",
                plugin.name, plugin.version
            )),
        });
    }
    // What is shared holds the library's content only, never a file of this computer.
    let vendor = match vendor {
        true => Vendor::Library,
        false => Vendor::None,
    };
    let text = match build(ctx, &plugin.id, &[], vendor, &mut warnings) {
        Ok(files) => Ok(envelope_text(&sorted(files))),
        Err(BuildError::Held(reason)) => return Err(reason),
        Err(e) => Err(e.message().to_owned()),
    };
    Ok(Envelope { warnings, text })
}
