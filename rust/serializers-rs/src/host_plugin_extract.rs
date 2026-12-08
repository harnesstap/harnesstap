//! `extractHostPluginMaterial` from `src/services/host-plugin-material.ts`, with
//! `pluginTranslationSourceFromPin` (`src/services/plugin-translation-source.ts`): the skills
//! and other resources inside the Claude Code and Cursor plugin install trees, for the
//! harnesses that do not load those trees. Reads only.
//!
//! Held (an error with `HELD_PREFIX`) where the original throws or a value is not one it is
//! meant to hold: a pin `origin_ref`, `name`, `marketplace_name` or `resolved_version` that is
//! not a string, a scanned resource whose `name` or `source` is not a string, and what the
//! install root lookup and the plugin scan hold. Results spell out `Result<_, String>` (the
//! crate's `JsResult`) so mutation testing can replace their bodies.

use std::collections::HashSet;
use std::path::Path;

use host_plugins_rs::install_root::resolve_install_root;
use host_plugins_rs::manifest::parse_plugin_ref;
use models_rs::{Clock, Ctx};
use serde_json::{Map, Value};

use crate::HELD_PREFIX;
use crate::claude_code::is_host_plugin_pin_resource;
use crate::js::{dirname, join};
use crate::plugin_source::scan_plugin_source_for_merge;

fn held(what: &str) -> String {
    format!("{HELD_PREFIX}extractHostPluginMaterial {what}")
}

/// `PluginTranslationSource`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginTranslationSource {
    pub plugin: String,
    pub marketplace: String,
    pub origin_ref: String,
    pub version: Option<String>,
}

impl PluginTranslationSource {
    /// As `JSON.stringify` prints it (`version` only when set).
    pub fn to_value(&self) -> Value {
        let mut o = Map::new();
        o.insert("plugin".into(), self.plugin.clone().into());
        o.insert("marketplace".into(), self.marketplace.clone().into());
        o.insert("origin_ref".into(), self.origin_ref.clone().into());
        if let Some(version) = &self.version {
            o.insert("version".into(), version.clone().into());
        }
        Value::Object(o)
    }
}

/// `ExtractedPluginSkill`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtractedPluginSkill {
    pub name: String,
    pub source_dir: String,
    pub plugin: PluginTranslationSource,
}

/// `ExtractHostPluginMaterialResult`; `resource_plugins` in `Map` insertion order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Extracted {
    pub skills: Vec<ExtractedPluginSkill>,
    pub resources: Vec<Value>,
    pub resource_plugins: Vec<(String, PluginTranslationSource)>,
}

/// A string field, `None` when nullish, held otherwise.
fn opt_str<'a>(map: Option<&'a Map<String, Value>>, key: &str) -> Result<Option<&'a str>, String> {
    match map.and_then(|m| m.get(key)) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(held(&format!("with a {key} that is not a string"))),
    }
}

/// `pluginTranslationSourceFromPin(pin)`.
pub fn plugin_translation_source_from_pin(
    pin: &Value,
) -> Result<Option<PluginTranslationSource>, String> {
    if !is_host_plugin_pin_resource(pin)? {
        return Ok(None);
    }
    let fields = pin.as_object();
    let metadata = fields
        .and_then(|f| f.get("metadata"))
        .and_then(Value::as_object);
    let Some(name) = opt_str(fields, "name")? else {
        return Err(held("with a name that is not a string"));
    };
    let trimmed = opt_str(fields, "origin_ref")?
        .map(emit_rs::js::trim)
        .unwrap_or("");
    let origin_ref = if trimmed.is_empty() { name } else { trimmed };
    let marketplace_name = opt_str(metadata, "marketplace_name")?;
    let has_at = origin_ref.contains('@');
    let reference = if has_at {
        origin_ref.to_owned()
    } else {
        format!("{name}@{}", marketplace_name.unwrap_or("local"))
    };
    let (parsed_name, parsed_marketplace) = parse_plugin_ref(&reference);
    let marketplace = [
        parsed_marketplace,
        marketplace_name.map(emit_rs::js::trim).unwrap_or(""),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or("local")
    .to_owned();
    let plugin = if parsed_name.is_empty() {
        name
    } else {
        parsed_name
    }
    .to_owned();
    let resolved_origin = if has_at {
        origin_ref.to_owned()
    } else {
        format!("{plugin}@{marketplace}")
    };
    let version = opt_str(metadata, "resolved_version")?
        .map(emit_rs::js::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned);
    Ok(Some(PluginTranslationSource {
        plugin,
        marketplace,
        origin_ref: resolved_origin,
        version,
    }))
}

fn string_field<'a>(resource: &'a Value, key: &str) -> Result<&'a str, String> {
    resource.get(key).and_then(Value::as_str).ok_or_else(|| {
        held(&format!(
            "with a scanned resource {key} that is not a string"
        ))
    })
}

/// `skillSourceDir(installRoot, resource)`: the folder of the skill's `SKILL.md`.
fn skill_source_dir(install_root: &str, resource: &Value) -> Result<Option<String>, String> {
    let relative = string_field(resource, "source")?.replace('\\', "/");
    let dir = join(&[install_root, &dirname(&relative)]);
    Ok(Path::new(&join(&[&dir, "SKILL.md"]))
        .exists()
        .then_some(dir))
}

/// `extractHostPluginMaterial(pins, homeRoot, occupiedIdentities)`. `occupied` is the set's
/// contents; `cwd` is the working folder relative refs resolve against.
pub fn extract_host_plugin_material(
    ctx: &Ctx,
    clock: &dyn Clock,
    pins: &[Value],
    home_root: &str,
    occupied: &[String],
    cwd: &str,
) -> Result<Extracted, String> {
    let mut out = Extracted::default();
    let mut seen_skills: HashSet<String> = HashSet::new();
    let mut seen_identities: HashSet<String> = occupied.iter().cloned().collect();
    for identity in occupied {
        if let Some(rest) = identity.strip_prefix("skill:") {
            let name = rest.split(':').next().unwrap_or("");
            if !name.is_empty() {
                seen_skills.insert(name.to_owned());
            }
        }
    }
    for pin in pins {
        if !is_host_plugin_pin_resource(pin)? {
            continue;
        }
        // The original skips an empty `origin_ref` here; the install root lookup finds
        // nothing for one (no plugin name), so the port lets it fall through.
        let origin_ref = match pin.get("origin_ref") {
            None | Some(Value::Null) => continue,
            Some(Value::String(s)) => s.as_str(),
            Some(_) => return Err(held("with an origin_ref that is not a string")),
        };
        let install_root = resolve_install_root(ctx, origin_ref, home_root, cwd)
            .map_err(|e| held(&format!("where the install root lookup failed ({e})")))?;
        // `listExistingInstallRoots` returns folders that exist, never an empty path.
        let Some(install_root) = install_root.filter(|r| Path::new(r).exists()) else {
            continue;
        };
        let Some(source) = plugin_translation_source_from_pin(pin)? else {
            continue;
        };
        for scan in scan_plugin_source_for_merge(&install_root, clock)? {
            let resources = scan.get("resources").and_then(Value::as_array);
            for resource in resources.into_iter().flatten() {
                if resource.get("type").and_then(Value::as_str) == Some("skill") {
                    let name = string_field(resource, "name")?;
                    if seen_skills.contains(name) {
                        continue;
                    }
                    let Some(source_dir) = skill_source_dir(&install_root, resource)? else {
                        continue;
                    };
                    seen_skills.insert(name.to_owned());
                    out.skills.push(ExtractedPluginSkill {
                        name: name.to_owned(),
                        source_dir,
                        plugin: source.clone(),
                    });
                    continue;
                }
                let identity = identity(resource);
                if !seen_identities.insert(identity.clone()) {
                    continue;
                }
                out.resources.push(resource.clone());
                out.resource_plugins.push((identity, source.clone()));
            }
        }
    }
    Ok(out)
}

/// `resourceIdentity`: `type:name:namespace`, the namespace empty when nullish.
fn identity(resource: &Value) -> String {
    let part = |key: &str| match resource.get(key) {
        None => "undefined".to_owned(),
        Some(v) => emit_rs::js::to_string(v),
    };
    let namespace = match resource.get("namespace") {
        None | Some(Value::Null) => String::new(),
        Some(v) => emit_rs::js::to_string(v),
    };
    format!("{}:{}:{namespace}", part("type"), part("name"))
}
