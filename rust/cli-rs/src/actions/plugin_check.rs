//! `plugin diff` (`handlePluginDiffCommand`, `services/plugin-diff.ts`) and `plugin doctor
//! <name>` (`handlePluginDoctorCommand`, `services/plugin-doctor.ts` and its checks). Both only
//! read. Hands back the doctor's plugin picker, its table on a terminal or with text other than
//! printable ASCII. A package this port does not read, or with an MCP server it refuses, is
//! refused (ADR-021), and the doctor's report names such a server. The doctor only reads the
//! library (ADR-026). Text the library or a package holds is printed in escaped form.

use std::collections::HashMap;
use std::path::Path;

use apm_bundle_rs::ap_import::plugin_install_root_path;
use apm_bundle_rs::ap_package::{ParsedApPackage, REFUSED, parse_ap_package_files};
use apm_bundle_rs::{
    BundleError, is_ap_envelope_path, load_verified_package_files, read_contained_package_files,
};
use emit_rs::js::{trim, truthy};
use models_rs::Ctx as ModelCtx;
use models_rs::resource::{AttachedResource, LISTABLE_RESOURCE_TYPES};
use plugin_model_rs::dependency::{dependencies_from_resources, list_dependencies};
use plugin_model_rs::git_constraint::{GitDependencyPin, parse_git_dependency_constraint};
use plugin_model_rs::{
    Plugin, get_plugin, get_plugin_resources, list_plugin_dependencies, list_plugins,
};
use resolve_rs::plugin_constraints::parse_version_constraint;
use serde_json::{Map, Value, json};
use ui_rs::{ChangeEntry, ChangeKind, Column, TableOptions, render_change_list};

use super::harness::ctx as model_ctx;
use super::mcp::{undriven, undriven_lines};
use super::plugin::{
    DOCTOR_CHECKS, Local, count, find_local, first_arg, has_install_rows, narrow, strict_format,
};
use super::resource::wizard;
use super::scan::library;
use super::{Ctx, Format, Printed, fail, print_json, table, theme};
use crate::commander::ActionCall;

/// A message the original throws, or `None` where this port leaves the run to it.
type Thrown<T> = Result<T, Option<String>>;

/// `PluginView`. A resource's or pin's place is its index.
struct View {
    label: String,
    /// `(resourceKey, content)`.
    resources: Vec<(String, String)>,
    /// `(ref, version_constraint)`.
    pins: Vec<(String, String)>,
    description: String,
    tags: Vec<String>,
    claude: String,
    version: String,
    dependencies: String,
}

fn resource_key(kind: &str, name: &str, namespace: &str) -> String {
    if namespace.is_empty() {
        format!("{kind}:{name}")
    } else {
        format!("{kind}:{name}@{namespace}")
    }
}

/// `JSON.stringify` of the `dependency_name` and `version_constraint` pairs.
fn dependencies_json<'a>(pairs: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    Value::Array(
        pairs
            .map(|(name, constraint)| {
                json!({ "dependency_name": name, "version_constraint": constraint })
            })
            .collect(),
    )
    .to_string()
}

fn claude_json(claude: Option<&Value>) -> String {
    claude.unwrap_or(&Value::Null).to_string()
}

/// `isPackagePath`: an `.ap.json` envelope, or a folder with a plugin.json.
fn is_package_path(given: &str, resolved: &str) -> bool {
    is_ap_envelope_path(given)
        || (!given.is_empty()
            && Path::new(resolved).is_dir()
            && Path::new(resolved).join("plugin.json").exists())
}

/// What a package that cannot be read is refused with: the original's message, or this port's
/// where it refuses the package itself. Never a hand-back (ADR-021).
pub(super) fn refusal(error: &BundleError) -> String {
    let message = error.message();
    match error {
        BundleError::Held(_) | BundleError::Yaml(_) => format!("{REFUSED}{message}"),
        _ => message,
    }
}

/// The refusal of a package with an MCP server this port refuses, if it has one.
pub(super) fn unsafe_servers(parsed: &ParsedApPackage) -> Option<String> {
    let skipped = parsed.load_report.skipped.iter();
    let servers: Vec<String> = skipped
        .filter(|s| s.component == "mcp")
        .map(|s| format!("MCP server {}: {}", s.name, s.reason))
        .collect();
    parsed
        .stricter
        .then(|| format!("{REFUSED}{}", servers.join("; ")))
}

fn package_view(given: &str, resolved: &str) -> Thrown<View> {
    let refused = |e| Some(refusal(&e));
    let files = load_verified_package_files(resolved).map_err(refused)?;
    let parsed = parse_ap_package_files(&files).map_err(refused)?;
    // Compared without the server, the package would look like one that never had it.
    if let Some(message) = unsafe_servers(&parsed) {
        return Err(Some(message));
    }
    Ok(View {
        label: given.to_owned(),
        resources: parsed
            .resources
            .iter()
            .map(|r| {
                let namespace = &r.namespace;
                (
                    resource_key(&r.resource_type, &r.name, namespace),
                    r.content.clone(),
                )
            })
            .collect(),
        pins: parsed
            .dependencies
            .iter()
            .map(|d| (d.name.clone(), d.constraint.clone()))
            .collect(),
        dependencies: dependencies_json(
            parsed
                .dependencies
                .iter()
                .map(|d| (d.name.as_str(), d.constraint.as_str())),
        ),
        claude: claude_json(parsed.claude.as_ref()),
        description: parsed.description,
        tags: parsed.keywords,
        version: parsed.version,
    })
}

/// What the original throws for a selector whose version is no range; `None` for any other
/// error, which is the database's.
pub(super) fn selector_message(error: impl std::fmt::Display) -> Option<String> {
    Some(error.to_string()).filter(|m| m.starts_with("Invalid version constraint: "))
}

/// `loadPluginView`.
fn view(ctx: &Ctx, mctx: &ModelCtx, given: &str) -> Thrown<View> {
    let resolved = ctx.resolve(given).ok_or(None)?;
    if is_package_path(given, &resolved) {
        return package_view(given, &resolved);
    }
    let plugin = get_plugin(mctx, given)
        .map_err(selector_message)?
        .ok_or_else(|| Some(format!("Plugin not found: {given}")))?;
    let resources = get_plugin_resources(mctx, &plugin.id).map_err(|_| None)?;
    let pins = list_dependencies(mctx, &plugin.id)
        .map_err(|_| None)?
        .into_iter()
        .map(|d| Some((d.reference, d.version_constraint.as_str()?.to_owned())))
        .collect::<Option<_>>()
        .ok_or(None)?;
    let dependencies = list_plugin_dependencies(mctx, &plugin.id).map_err(|_| None)?;
    Ok(View {
        resources: resources
            .into_iter()
            .map(|AttachedResource { resource: r, .. }| {
                (
                    resource_key(&r.resource_type, &r.name, &r.namespace),
                    r.content,
                )
            })
            .collect(),
        pins,
        dependencies: dependencies_json(
            dependencies
                .iter()
                .map(|d| (d.dependency_name.as_str(), d.version_constraint.as_str())),
        ),
        claude: claude_json(plugin.claude.as_ref()),
        label: plugin.name,
        description: plugin.description,
        tags: plugin.tags,
        version: plugin.version,
    })
}

/// `new Map(entries)`: a repeated key keeps its first place and its last value. The number is
/// the entry's index in the list.
fn keyed(entries: &[(String, String)]) -> Vec<(&str, usize, &str)> {
    let mut at: HashMap<&str, usize> = HashMap::new();
    let mut out: Vec<(&str, usize, &str)> = Vec::new();
    for (order, (key, value)) in entries.iter().enumerate() {
        let slot = *at.entry(key).or_insert(out.len());
        if slot == out.len() {
            out.push((key, order, value));
        } else {
            out[slot] = (key, order, value);
        }
    }
    out
}

/// `diffPlugins`' changes, as the JSON entries the original prints.
fn changes(left: &View, right: &View) -> Vec<Value> {
    let mut out = Vec::new();
    let mut metadata = |key: &str, l: &str, r: &str| {
        out.push(json!({
            "kind": "metadata", "key": key, "left": l, "right": r, "change": "modified"
        }));
    };
    if left.description != right.description {
        metadata("description", &left.description, &right.description);
    }
    if left.tags != right.tags {
        metadata("tags", &left.tags.join(", "), &right.tags.join(", "));
    }
    if left.claude != right.claude {
        out.push(json!({ "kind": "metadata", "key": "claude", "change": "modified" }));
    }
    let mut metadata = |key: &str, l: &str, r: &str| {
        if l != r {
            out.push(json!({
                "kind": "metadata", "key": key, "left": l, "right": r, "change": "modified"
            }));
        }
    };
    metadata("version", &left.version, &right.version);
    metadata("dependencies", &left.dependencies, &right.dependencies);

    let entry =
        |kind: &str, key: &str, change: &str| json!({ "kind": kind, "key": key, "change": change });
    for (kind, from, to) in [
        ("resource", &left.resources, &right.resources),
        ("plugin_pin", &left.pins, &right.pins),
    ] {
        let (from, to) = (keyed(from), keyed(to));
        let index = |side: &[(&str, usize, &str)]| -> HashMap<String, usize> {
            side.iter()
                .enumerate()
                .map(|(at, (key, ..))| ((*key).to_owned(), at))
                .collect()
        };
        let (in_from, in_to) = (index(&from), index(&to));
        for (key, order, value) in &from {
            let Some((_, other_order, other)) = in_to.get(*key).map(|at| to[*at]) else {
                out.push(entry(kind, key, "removed"));
                continue;
            };
            if kind == "plugin_pin" {
                if *value != other {
                    out.push(json!({
                        "kind": kind, "key": key, "left": value, "right": other,
                        "change": "modified"
                    }));
                }
                continue;
            }
            if *value != other {
                out.push(entry(kind, key, "modified"));
            }
            if *order != other_order {
                out.push(entry(kind, key, "reordered"));
            }
        }
        for (key, ..) in &to {
            if !in_from.contains_key(*key) {
                out.push(entry(kind, key, "added"));
            }
        }
    }
    out
}

/// `plugin diff <left> <right>`.
pub(super) fn diff(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let (left, right) = (first_arg(call)?, call.args.get(1)?.as_str()?);
    let format = strict_format(call)?;
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    library(ctx, |db| {
        let mctx = model_ctx(db, &env);
        let views = view(ctx, &mctx, left).and_then(|l| Ok((l, view(ctx, &mctx, right)?)));
        let (left, right) = match views {
            Ok(views) => views,
            Err(message) => {
                let out = fail(&undriven_lines(&message?), &[]);
                return ctx.answers(out.themed).then_some(out);
            }
        };
        let changes = changes(&left, &right);
        let out = if matches!(format, Format::Json) {
            print_json(&json!({ "left": left.label, "right": right.label, "changes": changes }))
        } else {
            diff_text(&left.label, &right.label, &changes)
        };
        ctx.answers(out.themed).then_some(out)
    })
}

fn diff_text(left: &str, right: &str, changes: &[Value]) -> Printed {
    let mut out = Printed::styled();
    if changes.is_empty() {
        out.success("No differences.");
        return out;
    }
    let text = |c: &Value, key: &str| undriven(c[key].as_str().unwrap_or(""));
    let rows: Vec<(ChangeKind, String, String, String)> = changes
        .iter()
        .map(|c| {
            let kind = match c["change"].as_str() {
                Some("added") => ChangeKind::Added,
                Some("removed") => ChangeKind::Removed,
                _ => ChangeKind::Modified,
            };
            (kind, text(c, "kind"), text(c, "key"), text(c, "change"))
        })
        .collect();
    let entries: Vec<ChangeEntry> = rows
        .iter()
        .map(|(kind, scope, key, detail)| ChangeEntry {
            kind: *kind,
            scope,
            key,
            detail,
        })
        .collect();
    let of = |word: &str| changes.iter().filter(|c| c["change"] == word).count();
    let (added, removed) = (of("added"), of("removed"));
    out.stdout.push_str(&format!(
        "DIFF  {} \u{2194} {}\n\n{}\n\n{} \u{b7} {added} added \u{b7} {removed} removed \u{b7} {} modified\n",
        undriven(left),
        undriven(right),
        render_change_list(&theme(), &entries),
        count(changes.len(), "change"),
        changes.len() - added - removed,
    ));
    out
}

/// One `PluginDoctorResult`.
struct Finding {
    check: &'static str,
    error: bool,
    message: String,
    detail: Option<String>,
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
fn installed_package(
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
fn resource_counts(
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
fn findings(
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

/// `plugin doctor [name]`, without `--list-checks`.
pub(super) fn doctor(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let json = matches!(strict_format(call)?, Format::Json);
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    let answer = |out: Printed| ctx.answers(out.themed).then_some(out);
    let wanted: Vec<&str> = match call.opts().get("check") {
        Some(Value::Array(ids)) => ids.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    library(ctx, |db| {
        let mctx = model_ctx(db, &env);
        let Some(name) = first_arg(call).filter(|n| !n.is_empty()) else {
            // An empty name is not asked for again.
            if first_arg(call).is_none() && wizard(ctx, json) {
                return None;
            }
            return answer(if list_plugins(&mctx).ok()?.is_empty() {
                fail(
                    "No plugins found. Create one with `ht plugin create <name>` first.",
                    &[],
                )
            } else {
                fail("error: missing required argument 'name'", &[])
            });
        };
        let plugin = match get_plugin(&mctx, name) {
            Err(e) => return answer(fail(&selector_message(e)?, &[])),
            Ok(Some(plugin)) => plugin,
            Ok(None) => match find_local(&mctx, name, false)? {
                Local::Found(plugin) => *plugin,
                Local::Missing => {
                    return answer(fail(&format!("Plugin not found: {name}"), &[]));
                }
                Local::Ambiguous(message, hint) => {
                    let message = message.split('\n').map(undriven).collect::<Vec<_>>();
                    let message = message.join("\n");
                    let hint = hint.replace("ht plugin show", "ht plugin doctor");
                    return answer(fail(&message, &[&hint]));
                }
            },
        };
        let resources = get_plugin_resources(&mctx, &plugin.id).ok()?;
        // A check does not write: it reports the library as it is (ADR-026).
        let package = match installed_package(&mctx, &plugin)? {
            Ok(package) => package,
            Err(message) => return answer(fail(&undriven(&message), &[])),
        };
        // A package with a refused server is never handed back (ADR-021).
        let hold = || {
            let message = unsafe_servers(package.as_ref()?)?;
            answer(fail(&undriven(&message), &[]))
        };
        if let Some(unknown) = wanted
            .iter()
            .find(|id| !DOCTOR_CHECKS.iter().any(|(known, _)| known == *id))
        {
            return answer(fail(&format!("Unknown doctor check: {unknown}"), &[]));
        }
        let checks: Vec<&str> = DOCTOR_CHECKS
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| wanted.is_empty() || wanted.contains(id))
            .collect();
        let Some(found) = findings(&plugin, &resources, package.as_ref()) else {
            return hold();
        };
        let results: Vec<Finding> = found
            .into_iter()
            .filter(|f| checks.contains(&f.check))
            .collect();
        let counts = resource_counts(&resources, package.as_ref());
        let valid = !results.iter().any(|f| f.error);
        let mut out = if json {
            print_json(&report_json(
                &plugin.name,
                valid,
                &checks,
                &results,
                &counts,
            ))
        } else {
            match report_text(&plugin.name, valid, &checks, &results, &counts) {
                Some(report) => report,
                None => return hold(),
            }
        };
        out.code = u8::from(!valid);
        answer(out).or_else(hold)
    })
}

fn report_json(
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

fn report_text(
    plugin: &str,
    valid: bool,
    checks: &[&str],
    results: &[Finding],
    counts: &[(&str, usize, usize)],
) -> Option<Printed> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    for check in checks {
        let before = rows.len();
        for f in results.iter().filter(|f| f.check == *check) {
            let message = undriven(&f.message);
            if !narrow(&message) {
                return None;
            }
            let result = if f.error {
                "\u{2717} error"
            } else {
                "\u{2717} warn"
            };
            rows.push(vec![(*check).to_owned(), result.to_owned(), message]);
        }
        if rows.len() == before {
            rows.push(vec![
                (*check).to_owned(),
                "\u{2713} pass".to_owned(),
                String::new(),
            ]);
        }
    }
    let column = |header, width| Column {
        header,
        width,
        ..Default::default()
    };
    let summary = format!(
        "{}: {}",
        undriven(plugin),
        if valid { "valid" } else { "invalid" }
    );
    let mut out = Printed::styled();
    out.stdout.push_str(&table::print(&TableOptions {
        columns: vec![
            column("CHECK", 22),
            column("RESULT", 12),
            column("MESSAGE", 44),
        ],
        rows,
        summary: Some(&summary),
        word_wrap: Some(true),
        ..Default::default()
    }));
    let counted: Vec<String> = counts
        .iter()
        .map(|(kind, discovered, imported)| {
            let label = if *kind == "plugin" {
                "dependency".to_owned()
            } else {
                kind.replace('_', " ")
            };
            format!("{label} {imported} of {discovered}")
        })
        .collect();
    let counted = if counted.is_empty() {
        "none".to_owned()
    } else {
        counted.join(", ")
    };
    out.info(&format!("Resources, imported of discovered: {counted}"));
    Some(out)
}
