//! `mergePluginsForApply` (`src/services/plugin-apply-merge.ts`): plugins merged in apply order,
//! each with its default environment's resources, scoped by the ref that attaches it.

use models_rs::environment::get_environment_resources;
use models_rs::{Ctx, Result};

use crate::resolve::{apply_incoming_harness_scope, incoming_scope_by_plugin_id};
use crate::{
    AttachedResource, MergedPluginContent, get_plugin_by_id, merge_claude_config,
    merge_plugins_by_id,
};

/// `mergeResources`: a later resource with the same `type:name` replaces the earlier one in place.
fn merge_resources(
    base: Vec<AttachedResource>,
    next: Vec<AttachedResource>,
) -> Vec<AttachedResource> {
    let mut out: Vec<AttachedResource> = Vec::with_capacity(base.len() + next.len());
    for resource in base.into_iter().chain(next) {
        let same = |r: &&mut AttachedResource| {
            r.resource.resource_type == resource.resource.resource_type
                && r.resource.name == resource.resource.name
        };
        match out.iter_mut().find(same) {
            Some(slot) => *slot = resource,
            None => out.push(resource),
        }
    }
    out
}

/// `mergePluginsForApply`.
pub fn merge_plugins_for_apply(ctx: &Ctx, plugin_ids: &[String]) -> Result<MergedPluginContent> {
    let mut merged = MergedPluginContent {
        plugins: Vec::new(),
        resources: Vec::new(),
        claude: None,
        plugin_pins: Vec::new(),
    };
    let incoming = incoming_scope_by_plugin_id(ctx, plugin_ids)?;
    for plugin_id in plugin_ids {
        let Some(plugin) = get_plugin_by_id(ctx, plugin_id)? else {
            return Err(format!("Plugin not found: {plugin_id}"));
        };
        let parent = incoming.get(plugin_id);
        let scoped = |resources: Vec<AttachedResource>| match parent {
            Some(scope) => apply_incoming_harness_scope(resources, scope),
            None => Ok(resources),
        };
        let own = merge_plugins_by_id(ctx, std::slice::from_ref(plugin_id))?;
        merged.plugins.extend(own.plugins);
        merged.resources = merge_resources(merged.resources, scoped(own.resources)?);
        merged.claude = merge_claude_config(merged.claude.as_ref(), own.claude.as_ref());
        for pin in own.plugin_pins {
            match merged
                .plugin_pins
                .iter_mut()
                .find(|p| p.reference == pin.reference)
            {
                Some(slot) => *slot = pin,
                None => merged.plugin_pins.push(pin),
            }
        }
        if let Some(environment_id) = plugin.default_environment_id.as_deref()
            && !environment_id.is_empty()
        {
            let environment = get_environment_resources(ctx, environment_id)?
                .into_iter()
                .map(|e| AttachedResource {
                    resource: e.resource,
                    order: Some(e.order),
                    harness_scope: None,
                })
                .collect();
            merged.resources = merge_resources(merged.resources, scoped(environment)?);
        }
    }
    Ok(merged)
}
