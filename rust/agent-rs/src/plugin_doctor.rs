//! A plugin's health checks (`services/plugin-doctor.ts` and its checks), for the sidecar and
//! `plugin doctor`. They only read (ADR-026).

use std::path::Path;

use apm_bundle_rs::ap_import::plugin_install_root_path;
use apm_bundle_rs::ap_package::{ParsedApPackage, REFUSED, parse_ap_package_files};
use apm_bundle_rs::{BundleError, read_contained_package_files};
use emit_rs::js::{trim, truthy};
use models_rs::Ctx as ModelCtx;
use models_rs::resource::{AttachedResource, LISTABLE_RESOURCE_TYPES};
use plugin_model_rs::dependency::dependencies_from_resources;
use plugin_model_rs::git_constraint::{GitDependencyPin, parse_git_dependency_constraint};
use plugin_model_rs::{Plugin, get_plugin_resources};
use resolve_rs::plugin_constraints::parse_version_constraint;
use serde_json::{Map, Value, json};

/// `listPluginDoctorChecks`: id and description, in registration order.
pub const DOCTOR_CHECKS: [(&str, &str); 5] = [
    (
        "empty-plugin",
        "Detect plugins that do not contain any resources",
    ),
    (
        "duplicate-resources",
        "Detect duplicate resource type/name entries in a plugin",
    ),
    (
        "empty-content",
        "Detect resources whose definition is empty or incomplete",
    ),
    (
        "plugin-metadata",
        "Validate plugin refs, versions, and Claude plugin metadata",
    ),
    (
        "skipped-files",
        "Detect package files that import skipped (bad frontmatter, unsupported dirs)",
    ),
];

/// The refusal of a package with an MCP server this port refuses, if it has one.
pub fn unsafe_servers(parsed: &ParsedApPackage) -> Option<String> {
    let skipped = parsed.load_report.skipped.iter();
    let servers: Vec<String> = skipped
        .filter(|s| s.component == "mcp")
        .map(|s| format!("MCP server {}: {}", s.name, s.reason))
        .collect();
    parsed
        .stricter
        .then(|| format!("{REFUSED}{}", servers.join("; ")))
}

/// Whether `recordedPluginInstallRoot` may find this plugin's install folder.
pub fn has_install_rows(mctx: &ModelCtx, plugin: &Plugin) -> Option<bool> {
    mctx.db
        .conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM plugin_install_files WHERE plugin_name = ? AND plugin_version = ?)",
            [&plugin.name, &plugin.version],
            |r| r.get(0),
        )
        .ok()
}

/// One `PluginDoctorResult`.
pub struct Finding {
    pub check: &'static str,
    pub error: bool,
    pub message: String,
    pub detail: Option<String>,
}

fn non_empty(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|s| !trim(s).is_empty())
}

/// `isResourceDefinitionEmpty`.
fn definition_empty(kind: &str, content: &str, metadata: &Value) -> bool {
    let field = |key: &str| metadata.get(key);
    match kind {
        "mcp_server" => {
            if field("transport").and_then(Value::as_str) == Some("http") {
                !non_empty(field("url"))
            } else {
                !non_empty(field("url")) && !non_empty(field("command"))
            }
        }
        "permission" => {
            !matches!(
                field("action").and_then(Value::as_str),
                Some("allow" | "deny" | "ask")
            ) || !non_empty(field("pattern"))
        }
        "env_var" => !non_empty(field("key")) || !field("value").is_some_and(Value::is_string),
        "model_config" => !non_empty(field("model")),
        _ => trim(content).is_empty(),
    }
}

/// `pluginMetadataCheck`: `(error, message)`. `None` for stored metadata of another shape.
fn metadata_findings(
    plugin: &Plugin,
    resources: &[AttachedResource],
) -> Option<Vec<(bool, String)>> {
    let mut out = Vec::new();
    for pin in dependencies_from_resources(resources) {
        let (reference, constraint) = (&pin.reference, pin.version_constraint.as_str()?);
        if pin.source_kind == "git" {
            match parse_git_dependency_constraint(Some(constraint)) {
                Ok(GitDependencyPin::None) => out.push((
                    false,
                    format!(
                        "Git dependency {reference} is not pinned and tracks the default branch HEAD. Pin a commit, tag or branch, for example #<sha> or ref:<tag>."
                    ),
                )),
                Ok(_) => {}
                Err(message) => out.push((true, format!("{message} ({reference})"))),
            }
            continue;
        }
        if !reference.contains('@') {
            out.push((
                true,
                format!("Plugin ref must include marketplace: {reference}"),
            ));
        }
        if let Err(message) = parse_version_constraint(constraint) {
            out.push((true, message));
        }
    }
    let claude = |key: &str| {
        plugin
            .claude
            .as_ref()
            .and_then(|c| c.get(key))
            .filter(|v| truthy(v))
    };
    if let Some(marketplaces) = claude("marketplaces") {
        for (name, entry) in marketplaces.as_object()? {
            let source = entry
                .as_object()?
                .get("source")
                .and_then(|s| s.get("source"));
            if !source.is_some_and(truthy) {
                out.push((false, format!("Marketplace \"{name}\" has no source type")));
            }
        }
    }
    if let Some(plugins) = claude("plugins") {
        for entry in plugins.as_array()? {
            let id = entry.get("id")?.as_str()?;
            if !id.contains('@') {
                out.push((
                    false,
                    format!("Claude plugin id should be ref@marketplace: {id}"),
                ));
            }
        }
    }
    Some(out)
}

/// `packageDiagnostics`' package: `None` for a plugin without an installed package, or with one
/// the original cannot read either. The error is this port's refusal. A server
/// this port refuses is in the load report, so `skipped-files` names its reason.
pub fn installed_package(
    mctx: &ModelCtx,
    plugin: &Plugin,
) -> Option<Result<Option<ParsedApPackage>, String>> {
    if !has_install_rows(mctx, plugin)? {
        return Some(Ok(None));
    }
    let root = plugin_install_root_path(mctx, &plugin.name, &plugin.version);
    if !Path::new(&root).exists() {
        return Some(Ok(None));
    }
    let parsed =
        read_contained_package_files(&root).and_then(|files| parse_ap_package_files(&files));
    Some(match parsed {
        Ok(parsed) => Ok(Some(parsed)),
        // Refused by this port.
        Err(e @ (BundleError::Held(_) | BundleError::Symlink(_))) => {
            Err(format!("{REFUSED}{}", e.message()))
        }
        Err(e) if e.message().starts_with(REFUSED) => Err(e.message()),
        Err(_) => Ok(None),
    })
}

/// `context.packageDiagnostics?.counts ?? libraryCounts(resources)`:
/// `(type, discovered, imported)`, `plugin` last.
pub fn resource_counts(
    resources: &[AttachedResource],
    package: Option<&ParsedApPackage>,
) -> Vec<(&'static str, usize, usize)> {
    LISTABLE_RESOURCE_TYPES
        .iter()
        .filter_map(|kind| {
            let imported = resources
                .iter()
                .filter(|r| r.resource.resource_type == *kind)
                .count();
            let discovered = match package {
                None => imported,
                Some(p) if *kind == "plugin" => p.dependencies.len(),
                Some(p) => {
                    let component = if *kind == "mcp_server" { "mcp" } else { kind };
                    p.resources
                        .iter()
                        .filter(|r| r.resource_type == *kind)
                        .count()
                        + p.load_report
                            .skipped
                            .iter()
                            .filter(|s| s.component == component)
                            .count()
                }
            };
            (discovered > 0 || imported > 0).then_some((*kind, discovered, imported))
        })
        .collect()
}

/// Every check's findings, in `listPluginDoctorChecks` order.
pub fn findings(
    plugin: &Plugin,
    resources: &[AttachedResource],
    package: Option<&ParsedApPackage>,
) -> Option<Vec<Finding>> {
    let mut out = Vec::new();
    let mut found = |check, error, message, detail| {
        out.push(Finding {
            check,
            error,
            message,
            detail,
        });
    };
    if resources.is_empty() {
        found(
            "empty-plugin",
            false,
            "Plugin has no resources".into(),
            None,
        );
    }
    let mut selectors: Map<String, Value> = Map::new();
    for AttachedResource { resource: r, .. } in resources {
        let seen = selectors
            .entry(format!("{}:{}", r.resource_type, r.name))
            .or_insert(json!(0));
        *seen = json!(seen.as_u64().unwrap_or(0) + 1);
    }
    for (key, times) in &selectors {
        if times.as_u64() > Some(1) {
            found(
                "duplicate-resources",
                true,
                format!("Duplicate resource in plugin: {key}"),
                Some(format!("{times} resources share the same selector")),
            );
        }
    }
    for AttachedResource { resource: r, .. } in resources {
        if definition_empty(&r.resource_type, &r.content, &r.metadata) {
            found(
                "empty-content",
                false,
                format!(
                    "Resource has empty definition: {}:{}",
                    r.resource_type, r.name
                ),
                None,
            );
        }
    }
    for (error, message) in metadata_findings(plugin, resources)? {
        found("plugin-metadata", error, message, None);
    }
    for skipped in package.iter().flat_map(|p| &p.load_report.skipped) {
        found(
            "skipped-files",
            true,
            format!("{}: {}", skipped.path, skipped.reason),
            None,
        );
    }
    Some(out)
}

pub fn report_json(
    plugin: &str,
    valid: bool,
    checks: &[&str],
    results: &[Finding],
    counts: &[(&str, usize, usize)],
) -> Value {
    let results: Vec<Value> = results
        .iter()
        .map(|f| {
            let severity = if f.error { "error" } else { "warn" };
            let mut entry = json!({ "check": f.check, "severity": severity, "message": f.message });
            if let Some(detail) = &f.detail {
                entry["detail"] = json!(detail);
            }
            entry
        })
        .collect();
    let counts: Vec<Value> = counts
        .iter()
        .map(|(kind, discovered, imported)| {
            json!({ "type": kind, "discovered": discovered, "imported": imported })
        })
        .collect();
    json!({
        "plugin": plugin,
        "valid": valid,
        "checks": checks,
        "results": results,
        "resource_counts": counts,
    })
}

/// `runPluginDoctor`: the report on `plugin`, of the checks `wanted` names (all when empty).
/// Only reads (ADR-026).
pub fn doctor_report(mctx: &ModelCtx, plugin: &Plugin, wanted: &[String]) -> Result<Value, String> {
    let known = |id: &String| DOCTOR_CHECKS.iter().any(|(known, _)| known == id);
    if let Some(unknown) = wanted.iter().find(|id| !known(id)) {
        return Err(format!("Unknown doctor check: {unknown}"));
    }
    let checks: Vec<&str> = DOCTOR_CHECKS
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| wanted.is_empty() || wanted.iter().any(|w| w == id))
        .collect();
    let resources = get_plugin_resources(mctx, &plugin.id)?;
    let package = installed_package(mctx, plugin)
        .ok_or_else(|| format!("The package of {} could not be read", plugin.name))??;
    let results: Vec<Finding> = findings(plugin, &resources, package.as_ref())
        .ok_or_else(|| {
            let refused = package.as_ref().and_then(unsafe_servers);
            refused.unwrap_or_else(|| format!("The settings of {} could not be read", plugin.name))
        })?
        .into_iter()
        .filter(|f| checks.contains(&f.check))
        .collect();
    let counts = resource_counts(&resources, package.as_ref());
    let valid = !results.iter().any(|f| f.error);
    Ok(report_json(&plugin.name, valid, &checks, &results, &counts))
}
