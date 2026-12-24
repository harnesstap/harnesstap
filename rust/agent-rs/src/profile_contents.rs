//! `buildProfileContents` (`src/services/profile-contents.ts`): what a profile holds, as the
//! status, the apply preview and the stash show it.

use std::collections::HashSet;

use models_rs::resource::LISTABLE_RESOURCE_TYPES;
use plugin_model_rs::AttachedResource;
use plugin_model_rs::extends::get_composed_plugin_resources;
use plugin_model_rs::origin_locator::{OriginLocator, parse_origin_locator};
use serde_json::{Map, Value, json};

use crate::Ctx;
use crate::profile_add_resource::Thrown;
use crate::profile_detail::{contents_resource_now, registered_harness_ids, subset_harnesses};
use crate::profile_discard::{plain, text};

/// The contents of a profile; `None` when the name is no profile's.
pub(crate) fn build(mctx: &models_rs::Ctx, ctx: &Ctx, name: &str) -> Thrown<Option<Value>> {
    if emit_rs::js::trim(name) == serializers_rs::profile_apply::CLEARED_GLOBAL_PROFILE_NAME {
        return Ok(Some(from_resources(Vec::new())));
    }
    let Some(profile) = plugin_model_rs::resolve_plugin_selector(mctx, name)
        .map_err(plain)?
        .filter(plugin_model_rs::profile::is_profile_plugin)
    else {
        return Ok(None);
    };
    let ids =
        plugin_model_rs::profile::collect_profile_plugin_ids(mctx, &profile).map_err(plain)?;
    let merged =
        plugin_model_rs::apply_merge::merge_plugins_for_apply(mctx, &ids).map_err(plain)?;
    let registered = registered_harness_ids(mctx).ok_or("The library cannot be read")?;
    let view =
        |resource: &AttachedResource| contents_resource_now(mctx, ctx, resource, &registered);
    let root = get_composed_plugin_resources(mctx, &profile.id).map_err(plain)?;

    let mut plugins = Vec::new();
    for plugin in &merged.plugins {
        let mut attached = get_composed_plugin_resources(mctx, &plugin.id).map_err(plain)?;
        let stored = plugin_model_rs::get_plugin_by_id(mctx, &plugin.id).map_err(plain)?;
        if let Some(environment) = stored
            .as_ref()
            .and_then(|p| p.default_environment_id.as_deref())
            .filter(|id| !id.is_empty())
        {
            attached.extend(
                models_rs::environment::get_environment_resources(mctx, environment)
                    .map_err(plain)?
                    .into_iter()
                    .map(|r| AttachedResource::from(r.resource)),
            );
        }
        let mut seen = HashSet::new();
        let resources: Vec<Value> = attached
            .iter()
            .filter(|r| r.resource.resource_type != "plugin")
            .filter(|r| seen.insert((&r.resource.resource_type, &r.resource.name)))
            .map(view)
            .collect();
        let mut out = json!({
            "id": plugin.id,
            "name": plugin.name,
            "version": plugin.version,
            "resources": resources,
        });
        let attachment = root
            .iter()
            .find(|r| r.resource.resource_type == "plugin" && r.resource.name == plugin.name);
        attachment_fields(&mut out, attachment);
        origin_fields(
            &mut out,
            stored.as_ref().and_then(|p| p.origin_locator.as_deref()),
        );
        plugins.push(out);
    }

    let pins: Vec<Value> = merged
        .plugin_pins
        .iter()
        .map(|pin| {
            let mut out =
                json!({ "ref": pin.reference, "version_constraint": pin.version_constraint });
            let attachment = root.iter().find(|r| {
                r.resource.name == pin.reference || r.resource.origin_ref == pin.reference
            });
            attachment_fields(&mut out, attachment);
            out
        })
        .collect();
    let resources = merged
        .resources
        .iter()
        .filter(|r| r.resource.resource_type != "plugin")
        .map(view)
        .collect();
    Ok(Some(assemble(plugins, resources, pins, true)))
}

/// `buildContentsFromResources`: contents that are resources alone (`emptyProfileContents`
/// without any).
pub(crate) fn from_resources(resources: Vec<Value>) -> Value {
    assemble(Vec::new(), resources, Vec::new(), false)
}

fn assemble(plugins: Vec<Value>, resources: Vec<Value>, pins: Vec<Value>, built: bool) -> Value {
    let mut counts = Map::new();
    if !plugins.is_empty() {
        counts.insert("plugin".into(), json!(plugins.len()));
    }
    for resource in &resources {
        let count = counts
            .entry(text(resource, "type"))
            .or_insert_with(|| json!(0));
        *count = json!(count.as_u64().unwrap_or(0) + 1);
    }
    let count_of = |kind: &str| counts.get(kind).and_then(Value::as_u64);
    // The profile's summary follows the order of the listings, the stash's its own.
    let mut kinds: Vec<&str> = LISTABLE_RESOURCE_TYPES
        .into_iter()
        .filter(|kind| *kind != "plugin")
        .collect();
    if !built {
        kinds.sort_unstable();
    }
    let summary = kinds
        .into_iter()
        .filter_map(|kind| {
            count_of(kind).map(|n| format!("{n} {kind}{}", if n == 1 { "" } else { "s" }))
        })
        .collect::<Vec<_>>()
        .join(", ");
    let mcp_servers: Vec<&str> = resources
        .iter()
        .filter(|r| built && text(r, "type") == "mcp_server")
        .map(|r| text(r, "name"))
        .collect();
    let mcp_servers = json!(mcp_servers);
    if !pins.is_empty() {
        counts.insert("plugin_pin".into(), json!(pins.len()));
    }
    json!({
        "plugins": plugins,
        "stack_resource_count": resources.len(),
        "stack_summary": (!summary.is_empty()).then_some(summary),
        "type_counts": counts,
        "resources": resources,
        "plugin_pins": pins,
        "mcp_servers": mcp_servers,
    })
}

fn attachment_fields(out: &mut Value, attachment: Option<&AttachedResource>) {
    let Some(attachment) = attachment else {
        return;
    };
    out["attachment_id"] = json!(attachment.resource.id);
    if let Some(harnesses) = subset_harnesses(attachment.harness_scope.as_ref()) {
        out["harness_scope"] = json!(harnesses);
    }
}

/// `pluginOriginFields`.
fn origin_fields(out: &mut Value, locator: Option<&str>) {
    match locator.and_then(parse_origin_locator) {
        None => {}
        Some(OriginLocator::Marketplace { reference }) => {
            let namespace = plugin_model_rs::dependency::parse_dependency_ref(&reference).namespace;
            out["origin_ref"] = json!(reference);
            if !namespace.is_empty() {
                out["namespace"] = json!(namespace);
            }
        }
        Some(OriginLocator::Catalog { org, catalog, .. }) => {
            out["namespace"] = json!(format!("{org}/{catalog}"));
        }
        Some(OriginLocator::Git { url, .. }) if url.contains('@') => {
            out["origin_ref"] = json!(url);
        }
        Some(OriginLocator::Git { url, .. }) => out["namespace"] = json!(url),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_and_summary() {
        let of = |kind: &str| json!({ "type": kind, "name": "x" });
        assert_eq!(from_resources(Vec::new())["stack_summary"], Value::Null);
        let contents = from_resources(vec![of("skill"), of("agent"), of("skill")]);
        assert_eq!(contents["stack_summary"], "1 agent, 2 skills");
        assert_eq!(contents["type_counts"], json!({"skill": 2, "agent": 1}));
    }

    #[test]
    fn origins() {
        let of = |locator: &str| {
            let mut out = json!({});
            origin_fields(&mut out, Some(locator));
            out
        };
        assert_eq!(of("a@m"), json!({"origin_ref": "a@m", "namespace": "m"}));
        assert_eq!(of("o/c/s"), json!({"namespace": "o/c"}));
        assert_eq!(
            of("https://h.test/r.git#v1"),
            json!({"namespace": "https://h.test/r.git"})
        );
    }
}
