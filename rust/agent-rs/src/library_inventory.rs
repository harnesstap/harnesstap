//! `GET /v1/library/inventory` (`handleLibraryInventory` in
//! `src/agent/library-inventory-handlers.ts`, `queryLibraryInventory` in
//! `src/services/library-inventory.ts`).

use std::collections::HashSet;

use emit_rs::js::trim;
use models_rs::resource::{ListFilters, Resource};
use serde_json::{Map, Value, json};
use serializers_rs::resource_display::{display_name, duplicate_plugin_names, human_name};

use crate::auth::require_agent_bearer_auth;
use crate::boot::{model, open_library};
use crate::library_resources::hook_inventory_wire;
use crate::{Ctx, Request, Response, Target};

/// One `LibraryInventoryRow`: its wire form plus what search and sort read.
struct Row {
    package: bool,
    name: String,
    row_type: String,
    description: String,
    namespace: Option<String>,
    origin_ref: Option<String>,
    origin_kind: Option<String>,
    tags: Option<Vec<String>>,
    /// The row as `formatResourceDisplayName` sees it.
    shown: Resource,
    human: String,
    wire: Value,
}

impl Row {
    /// `inventoryFilterType`.
    fn filter_type(&self) -> &str {
        if self.package {
            "plugin"
        } else if self.row_type == "plugin" {
            "plugin_ref"
        } else {
            &self.row_type
        }
    }

    fn display(&self, duplicates: &HashSet<String>) -> String {
        display_name(&self.shown, &self.human, duplicates.contains(&self.name))
    }

    /// `rowSearchHaystack`.
    fn haystack(&self, duplicates: &HashSet<String>) -> String {
        format!(
            "{} {} {} {} {} {} {}",
            self.name,
            self.display(duplicates),
            self.description,
            self.namespace.as_deref().unwrap_or(""),
            self.origin_ref.as_deref().unwrap_or(""),
            self.origin_kind.as_deref().unwrap_or(""),
            self.tags.as_ref().map(|t| t.join(" ")).unwrap_or_default(),
        )
    }
}

/// `None`: the original answers (a library that cannot be read, a hook label with non-ASCII
/// text, a page number past what the port echoes exactly).
pub(crate) fn handle_library_inventory(
    request: &Request,
    target: &Target,
    ctx: &Ctx,
) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let q = target
        .param("q")
        .map(|q| trim(&q).to_owned())
        .unwrap_or_default();
    let wanted_type = target
        .param("type")
        .map(|t| trim(&t).to_owned())
        .filter(|t| !t.is_empty());
    let limit = parse_optional_non_negative_int(target.param("limit").as_deref())?;
    let offset = parse_optional_non_negative_int(target.param("offset").as_deref())?.unwrap_or(0);

    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let rows = build_rows(&mctx, ctx)?;
    let searched = matches_search(rows, &q);
    // countByFilterType: keys in first-seen order.
    let mut type_counts = Map::new();
    for row in &searched {
        let count = type_counts
            .entry(row.filter_type().to_owned())
            .or_insert(json!(0));
        *count = json!(count.as_u64().unwrap_or(0) + 1);
    }
    let filtered: Vec<Row> = match &wanted_type {
        None => searched,
        Some(t) => searched
            .into_iter()
            .filter(|r| r.filter_type() == t)
            .collect(),
    };
    let ordered = sort_rows(filtered);
    let total = ordered.len();
    let start = usize::try_from(offset).unwrap_or(usize::MAX);
    let page: Vec<Value> = match limit {
        None => ordered.into_iter().skip(start).map(|r| r.wire).collect(),
        Some(n) => ordered
            .into_iter()
            .skip(start)
            .take(usize::try_from(n).unwrap_or(usize::MAX))
            .map(|r| r.wire)
            .collect(),
    };
    let mut body = json!({"rows": page, "total": total, "type_counts": type_counts});
    if let Value::Object(map) = &mut body {
        if let Some(n) = limit {
            map.insert("limit".into(), json!(n));
        }
        map.insert("offset".into(), json!(offset));
    }
    Some(Response::json(200, &body))
}

/// `buildInventoryRows`: resources (`listResources()`), then unfrozen plugins.
fn build_rows(mctx: &models_rs::Ctx, ctx: &crate::Ctx) -> Option<Vec<Row>> {
    let registered = registered_harness_ids(mctx)?;
    let mut rows = Vec::new();
    let home = crate::health::resolve_home_root_in(ctx.env);
    for resource in models_rs::resource::list_resources(mctx, &ListFilters::default()).ok()? {
        let origin_kind = crate::codync_skills::wire_origin_kind(
            &resource.origin_kind,
            &resource.origin_ref,
            &resource.source,
            ctx.env,
            &home,
        );
        rows.push(resource_row_in(&resource, &registered, Some(&origin_kind))?);
    }
    for plugin in plugin_model_rs::list_plugins(mctx).ok()? {
        if !plugin_model_rs::is_frozen_plugin(&plugin) {
            rows.push(package_row(mctx, plugin)?);
        }
    }
    rows.extend(codync_rows(mctx, ctx, &registered)?);
    Some(rows)
}

/// Detected Codync skills that are not in the library yet.
fn codync_rows(mctx: &models_rs::Ctx, ctx: &crate::Ctx, registered: &[String]) -> Option<Vec<Row>> {
    let home = crate::health::resolve_home_root_in(ctx.env);
    let imported = crate::codync_skills::imported_origin_refs(mctx, ctx.env, &home)?;
    let mut rows = Vec::new();
    for skill in crate::codync_skills::detect(ctx.env, &home) {
        if imported.iter().any(|origin| origin == &skill.skill_md) {
            continue;
        }
        rows.push(codync_row(&skill, registered)?);
    }
    Some(rows)
}

fn codync_row(skill: &crate::codync_skills::CodyncSkill, registered: &[String]) -> Option<Row> {
    let origin_ref = Some(skill.skill_md.clone());
    let wire = crate::codync_skills::inventory_wire(skill, registered);
    let shown = Resource {
        id: crate::codync_skills::selector_for(&skill.id),
        resource_type: "skill".into(),
        name: skill.name.clone(),
        description: skill.description.clone(),
        content: String::new(),
        metadata: json!({}),
        source: skill.skill_md.clone(),
        namespace: String::new(),
        origin_kind: crate::codync_skills::ORIGIN_KIND.into(),
        origin_ref: skill.skill_md.clone(),
        content_hash: String::new(),
        content_blob_ref: String::new(),
        created_at: String::new(),
        updated_at: String::new(),
    };
    Some(Row {
        package: false,
        name: skill.name.clone(),
        row_type: "skill".into(),
        description: skill.description.clone(),
        namespace: None,
        origin_ref,
        origin_kind: Some(crate::codync_skills::ORIGIN_KIND.into()),
        tags: None,
        human: human_name(&shown)?,
        shown,
        wire,
    })
}

/// `registeredHarnessIds`: the default preference, already normalized by the model.
fn registered_harness_ids(mctx: &models_rs::Ctx) -> Option<Vec<String>> {
    Some(
        models_rs::harness::get_harness_preference(mctx)
            .ok()?
            .map(|preference| preference.registered_harnesses)
            .unwrap_or_default(),
    )
}

/// `resourceToInventoryRow`. A listed resource has no harness scope, so it applies wherever a
/// harness is registered (`whereResourceAppliesNow` with `HARNESS_SCOPE_ALL`).
fn resource_row_in(
    resource: &Resource,
    registered: &[String],
    origin_kind: Option<&str>,
) -> Option<Row> {
    let hook = hook_inventory_wire(resource);
    let namespace = Some(trim(&resource.namespace).to_owned()).filter(|n| !n.is_empty());
    let origin_ref = Some(resource.origin_ref.clone()).filter(|r| !r.is_empty());
    let origin_kind = origin_kind.unwrap_or(&resource.origin_kind);
    let mut wire = json!({
        "listKind": "resource",
        "id": resource.id,
        "name": resource.name,
        "type": resource.resource_type,
        "namespace": namespace,
        "description": resource.description,
        "source": resource.source,
        "updated_at": resource.updated_at,
        "origin_kind": origin_kind,
        "origin_ref": origin_ref,
    });
    if let Value::Object(map) = &mut wire {
        if let Some(hook) = &hook {
            map.insert("hook".into(), hook.clone());
        }
        map.insert("apply_harnesses".into(), json!(registered));
        map.insert("apply_not_set_up".into(), json!(registered.is_empty()));
    }
    // The label reads the row's `hook` wire, which is the stored event and script (or trimmed
    // body), so the stored resource names it the same way.
    let shown = resource.clone();
    Some(Row {
        package: false,
        name: resource.name.clone(),
        row_type: resource.resource_type.clone(),
        description: resource.description.clone(),
        namespace,
        origin_ref,
        origin_kind: Some(origin_kind.to_owned()).filter(|k| !k.is_empty()),
        tags: None,
        human: human_name(&shown)?,
        shown,
        wire,
    })
}

/// `pluginToInventoryRow`.
fn package_row(mctx: &models_rs::Ctx, plugin: plugin_model_rs::Plugin) -> Option<Row> {
    let origin_ref = plugin.origin_locator.clone();
    let format_label = plugin_format_label_for_name(mctx, &plugin.name, &plugin.origin)?;
    let wire = json!({
        "listKind": "plugin-package",
        "id": plugin.id,
        "name": plugin.name,
        "type": "plugin",
        "namespace": null,
        "description": plugin.description,
        "source": null,
        "updated_at": plugin.updated_at,
        "origin_kind": if plugin.origin == "authored" { "manual" } else { "marketplace_link" },
        "origin_ref": origin_ref,
        "version": plugin.version,
        "dirty": plugin.dirty,
        "pluginOrigin": plugin.origin,
        "tags": plugin.tags,
        "format_label": format_label,
    });
    let shown = Resource {
        id: plugin.id.clone(),
        resource_type: "plugin".into(),
        name: plugin.name.clone(),
        description: plugin.description.clone(),
        content: String::new(),
        metadata: json!({}),
        source: String::new(),
        namespace: String::new(),
        origin_kind: String::new(),
        origin_ref: origin_ref.clone().unwrap_or_default(),
        content_hash: String::new(),
        content_blob_ref: String::new(),
        created_at: String::new(),
        updated_at: String::new(),
    };
    Some(Row {
        package: true,
        name: plugin.name,
        row_type: "plugin".into(),
        description: plugin.description,
        namespace: None,
        origin_ref,
        origin_kind: Some(if plugin.origin == "authored" {
            "manual".into()
        } else {
            "marketplace_link".into()
        }),
        tags: Some(plugin.tags),
        human: human_name(&shown)?,
        shown,
        wire,
    })
}

/// `pluginFormatLabelForName`: the latest imported snapshot's kind, else by origin.
pub(crate) fn plugin_format_label_for_name(
    mctx: &models_rs::Ctx,
    name: &str,
    origin: &str,
) -> Option<String> {
    let kind = models_rs::imported_snapshot::get_latest_imported_snapshot(mctx, name)
        .ok()?
        .map(
            |snapshot| match snapshot.metadata.get("source_plugin_kind") {
                Some(Value::String(nested)) if !nested.is_empty() => nested.clone(),
                _ => snapshot.source_kind,
            },
        );
    Some(plugin_format_label(kind.as_deref(), origin).to_owned())
}

/// `pluginFormatLabel`.
fn plugin_format_label(kind: Option<&str>, origin: &str) -> &'static str {
    match kind.unwrap_or("") {
        "agent-plugin" => "Agent Plugins 1.0",
        "claude-plugin" => "Claude plugin",
        "cursor-plugin" => "Cursor plugin",
        "codex-plugin" => "Codex plugin",
        "copilot-plugin" => "Copilot plugin",
        "goose-plugin" => "Goose plugin",
        "skill-package" | "marketplace" => "HarnessTap legacy",
        _ if origin == "authored" => "HarnessTap",
        _ => "HarnessTap legacy",
    }
}

/// The resource rows of `rows`, for `duplicatePluginNames` (packages never count).
fn duplicates(rows: &[Row]) -> HashSet<String> {
    let refs: Vec<Resource> = rows
        .iter()
        .filter(|r| !r.package)
        .map(|r| r.shown.clone())
        .collect();
    duplicate_plugin_names(&refs)
}

/// `RESOURCE_TYPE_PREFIXES`.
const TYPE_PREFIXES: [&str; 13] = [
    "instruction",
    "skill",
    "rule",
    "mcp_server",
    "permission",
    "hook",
    "agent",
    "command",
    "env_var",
    "model_config",
    "plugin",
    "plugin_pin",
    "plugin_ref",
];

/// `matchesInventorySearch` with `parseListSearchQuery` and `matchesListSearchQuery`.
fn matches_search(rows: Vec<Row>, q: &str) -> Vec<Row> {
    if q.is_empty() {
        return rows;
    }
    // A colon first leaves an empty section, never a prefix, so all of `q` stays the text.
    let section = q.find(':').map(|i| (&q[..i], &q[i + 1..]));
    let prefix = section
        .map(|(s, _)| s.to_lowercase())
        .filter(|s| TYPE_PREFIXES.contains(&s.as_str()));
    let text = match (&prefix, section) {
        (Some(_), Some((_, after))) => after,
        _ => q,
    };
    let needle = trim(text).to_lowercase();
    let dups = duplicates(&rows);
    rows.into_iter()
        .filter(|row| {
            if let Some(p) = &prefix {
                let wanted = if p == "plugin_pin" {
                    "plugin"
                } else {
                    p.as_str()
                };
                let search_type = row.filter_type();
                let ok = if wanted == "plugin" {
                    search_type == "plugin" || search_type == "plugin_ref"
                } else {
                    search_type == wanted
                };
                if !ok {
                    return false;
                }
            }
            needle.is_empty() || row.haystack(&dups).to_lowercase().contains(&needle)
        })
        .collect()
}

/// `sortInventoryRows`: groups by filter type, then display names, both by `localeCompare`.
fn sort_rows(rows: Vec<Row>) -> Vec<Row> {
    let dups = duplicates(&rows);
    let mut groups: Vec<(String, Vec<(String, Row)>)> = Vec::new();
    for row in rows {
        let key = row.filter_type().to_owned();
        let shown = row.display(&dups);
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, bucket)) => bucket.push((shown, row)),
            None => groups.push((key, vec![(shown, row)])),
        }
    }
    groups.sort_by(|a, b| collate_rs::locale_compare(&a.0, &b.0));
    let mut sorted = Vec::new();
    for (_, mut bucket) in groups {
        bucket.sort_by(|a, b| collate_rs::locale_compare(&a.0, &b.0));
        sorted.extend(bucket.into_iter().map(|(_, row)| row));
    }
    sorted
}

/// `parseOptionalNonNegativeInt`: `Some(None)` when absent, blank, not a number or negative.
/// `None` hands back a value too long to echo exactly.
fn parse_optional_non_negative_int(raw: Option<&str>) -> Option<Option<u64>> {
    let Some(raw) = raw else {
        return Some(None);
    };
    let text = trim(raw);
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let run = digits.bytes().take_while(u8::is_ascii_digit).count();
    if run == 0 {
        return Some(None);
    }
    let digits = &digits[..run];
    if negative {
        // `-0` is not below zero, and `JSON.stringify(-0)` is `0`.
        return Some(digits.bytes().all(|b| b == b'0').then_some(0));
    }
    // Past 15 digits `parseInt` rounds and the echoed number would differ.
    if run > 15 {
        return None;
    }
    Some(digits.parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_numbers_parse_as_the_original_does() {
        let p = |s: &str| parse_optional_non_negative_int(Some(s));
        assert_eq!(parse_optional_non_negative_int(None), Some(None));
        assert_eq!(p(" "), Some(None));
        assert_eq!(p("7x"), Some(Some(7)));
        assert_eq!(p("+2"), Some(Some(2)));
        assert_eq!(p("-0"), Some(Some(0)));
        assert_eq!(p("-3"), Some(None));
        assert_eq!(p("abc"), Some(None));
        assert_eq!(p("999999999999999"), Some(Some(999_999_999_999_999)));
        assert_eq!(p("9999999999999999"), None);
    }

    #[test]
    fn format_labels() {
        assert_eq!(
            plugin_format_label(Some("claude-plugin"), "catalog"),
            "Claude plugin"
        );
        assert_eq!(
            plugin_format_label(Some("marketplace"), "authored"),
            "HarnessTap legacy"
        );
        assert_eq!(plugin_format_label(Some("other"), "authored"), "HarnessTap");
        assert_eq!(plugin_format_label(None, "catalog"), "HarnessTap legacy");
        assert_eq!(
            plugin_format_label(Some("agent-plugin"), "x"),
            "Agent Plugins 1.0"
        );
        assert_eq!(
            plugin_format_label(Some("cursor-plugin"), "x"),
            "Cursor plugin"
        );
        assert_eq!(
            plugin_format_label(Some("codex-plugin"), "x"),
            "Codex plugin"
        );
        assert_eq!(
            plugin_format_label(Some("copilot-plugin"), "x"),
            "Copilot plugin"
        );
        assert_eq!(
            plugin_format_label(Some("goose-plugin"), "x"),
            "Goose plugin"
        );
        assert_eq!(
            plugin_format_label(Some("skill-package"), "authored"),
            "HarnessTap legacy"
        );
    }
}
