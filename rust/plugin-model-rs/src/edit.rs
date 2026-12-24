//! `services/plugin-edit.ts`, and `validatePluginDependencyGraph` of
//! `services/plugin-resolver.ts`: the candidates `plugin edit` offers, and the membership
//! changes it applies.
//!
//! The original commits each step on its own; the caller decides here whether the steps before
//! an error are kept.

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;
use models_rs::Ctx;
use models_rs::resource::{LISTABLE_RESOURCE_TYPES, ListFilters, Resource, list_resources};
use serde_json::Value;

use crate::composition::{
    AddAttachment, CompositionHost, add_plugin_attachment, list_attached_plugin_pins,
    list_attached_plugin_refs, remove_plugin_attachment,
};
use crate::{
    Plugin, Result, get_plugin, get_plugin_resources, list_plugin_dependencies, list_plugins,
    set_plugin_resource_order, touch_plugin_updated_at,
};

/// What `PluginEditRow` needs outside the wizard.
#[derive(Debug, Clone, PartialEq)]
pub struct EditRow {
    /// `None` for a library plugin offered as a dependency (`plugin-candidate:<id>`).
    pub id: Option<String>,
    pub resource_type: String,
    pub name: String,
    pub namespace: String,
    /// `isPluginDependencyRow`.
    pub dependency: bool,
    pub checked: bool,
    pub version_constraint: Option<String>,
    pub embed: bool,
    pub sync: bool,
}

/// An entry of the `--apply` file whose key is a string.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ApplyAttachment {
    pub key: String,
    pub version_constraint: Option<String>,
    pub embed: bool,
    pub sync: bool,
}

/// `applyPluginEditScripting`'s adds and removes, with the options they share.
#[derive(Debug, Clone, Default)]
pub struct Scripting<'a> {
    pub adds: Vec<&'a str>,
    pub removes: Vec<&'a str>,
    pub resource_type: Option<&'a str>,
    pub version: Option<&'a str>,
    pub embed: bool,
    pub sync: bool,
}

fn key_of(resource_type: &str, name: &str, namespace: &str) -> String {
    if namespace.is_empty() {
        format!("{resource_type}:{name}")
    } else {
        format!("{resource_type}:{name}@{namespace}")
    }
}

fn resource_key(resource: &Resource) -> String {
    key_of(&resource.resource_type, &resource.name, &resource.namespace)
}

fn is_dependency(resource: &Resource) -> bool {
    resource.resource_type == "plugin"
        && resource.metadata.get("source_kind").and_then(Value::as_str) == Some("local")
}

impl EditRow {
    /// `attachmentKey`.
    pub fn key(&self) -> String {
        key_of(&self.resource_type, &self.name, &self.namespace)
    }

    /// `resolveAttachmentSelector`.
    pub fn selector(&self) -> String {
        if self.dependency || self.namespace.is_empty() {
            self.name.clone()
        } else {
            format!("{}@{}", self.name, self.namespace)
        }
    }

    fn of(resource: &Resource, checked: bool, constraints: &HashMap<String, String>) -> Self {
        EditRow {
            id: Some(resource.id.clone()),
            resource_type: resource.resource_type.clone(),
            name: resource.name.clone(),
            namespace: resource.namespace.clone(),
            dependency: is_dependency(resource),
            checked,
            version_constraint: constraints.get(&resource_key(resource)).cloned(),
            embed: false,
            sync: false,
        }
    }
}

/// `value || "latest"`.
fn or_latest(value: &Value) -> Result<String> {
    match value {
        Value::String(s) if !s.is_empty() => Ok(s.clone()),
        Value::Null | Value::String(_) => Ok("latest".into()),
        other => Err(format!("unexpected version constraint {other}")),
    }
}

/// `buildPluginEditCandidates`.
pub fn build_plugin_edit_candidates(ctx: &Ctx, target: &Plugin) -> Result<Vec<EditRow>> {
    let attached = get_plugin_resources(ctx, &target.id)?;
    let attached_keys: HashSet<String> =
        attached.iter().map(|a| resource_key(&a.resource)).collect();
    let mut constraints = HashMap::new();
    for pin in list_attached_plugin_pins(ctx, &target.id)? {
        constraints.insert(
            resource_key(&pin.resource.resource),
            or_latest(&pin.version_constraint)?,
        );
    }
    for dependency in list_attached_plugin_refs(ctx, &target.id)? {
        let constraint = if dependency.version_constraint.is_empty() {
            "latest".into()
        } else {
            dependency.version_constraint
        };
        constraints.insert(resource_key(&dependency.resource.resource), constraint);
    }

    let mut rows: Vec<EditRow> = Vec::new();
    let mut ids: HashSet<String> = HashSet::new();
    let listed = list_resources(
        ctx,
        &ListFilters {
            include_composition: true,
            ..ListFilters::default()
        },
    )?;
    for resource in listed.iter().filter(|r| !is_dependency(r)) {
        ids.insert(resource.id.clone());
        let checked = attached_keys.contains(&resource_key(resource));
        rows.push(EditRow::of(resource, checked, &constraints));
    }
    for resource in attached.iter().map(|a| &a.resource) {
        if ids.insert(resource.id.clone()) {
            rows.push(EditRow::of(resource, true, &constraints));
        }
    }

    // An attached dependency is always a row by now, so only its name has to be looked up.
    let mut offered: HashSet<String> = rows
        .iter()
        .filter(|row| row.dependency)
        .map(|row| row.name.clone())
        .collect();
    for plugin in list_plugins(ctx)? {
        if plugin.id == target.id || !offered.insert(plugin.name.clone()) {
            continue;
        }
        let key = format!("plugin:{}", plugin.name);
        let constraint = constraints
            .get(&key)
            .cloned()
            .unwrap_or_else(|| "latest".into());
        rows.push(EditRow {
            id: None,
            resource_type: "plugin".into(),
            namespace: if constraint == "latest" {
                String::new()
            } else {
                constraint.clone()
            },
            dependency: true,
            checked: attached_keys.contains(&key),
            version_constraint: Some(constraint),
            embed: false,
            sync: false,
            name: plugin.name,
        });
    }
    Ok(rows)
}

/// `buildPendingFromApplySpec`: the candidates with only the listed ones checked.
pub fn pending_from_apply_spec(
    candidates: &[EditRow],
    attachments: &[ApplyAttachment],
) -> Vec<EditRow> {
    let specs: HashMap<&str, &ApplyAttachment> =
        attachments.iter().map(|a| (a.key.as_str(), a)).collect();
    candidates
        .iter()
        .map(|row| {
            let spec = specs.get(row.key().as_str());
            EditRow {
                checked: spec.is_some(),
                version_constraint: spec.map(|spec| {
                    spec.version_constraint
                        .clone()
                        .or_else(|| row.version_constraint.clone())
                        .unwrap_or_else(|| "latest".into())
                }),
                embed: spec.is_some_and(|spec| spec.embed),
                sync: spec.is_some_and(|spec| spec.sync),
                ..row.clone()
            }
        })
        .collect()
}

/// `computePluginEditDiff`: the rows added and the rows removed.
pub fn plugin_edit_diff<'a>(
    initial: &'a [EditRow],
    pending: &'a [EditRow],
) -> (Vec<&'a EditRow>, Vec<&'a EditRow>) {
    fn checked(rows: &[EditRow]) -> IndexMap<String, &EditRow> {
        rows.iter()
            .filter(|row| row.checked)
            .map(|row| (row.key(), row))
            .collect()
    }
    fn missing<'a>(
        from: &IndexMap<String, &'a EditRow>,
        other: &IndexMap<String, &'a EditRow>,
    ) -> Vec<&'a EditRow> {
        from.iter()
            .filter(|(key, _)| !other.contains_key(*key))
            .map(|(_, row)| *row)
            .collect()
    }
    let (before, after) = (checked(initial), checked(pending));
    (missing(&after, &before), missing(&before, &after))
}

/// `validatePluginDependencyGraph`: refuses a cycle reached from `root`, whose dependencies are
/// `dependencies` instead of the stored ones.
pub fn validate_plugin_dependency_graph(
    ctx: &Ctx,
    root: &str,
    dependencies: &[String],
) -> Result<()> {
    struct Walk<'a> {
        ctx: &'a Ctx<'a>,
        root: &'a str,
        dependencies: &'a [String],
        visiting: Vec<String>,
        // Everything under these is free of cycles: the original walks them again.
        done: HashSet<String>,
    }
    impl Walk<'_> {
        fn visit(&mut self, name: &str) -> Result<()> {
            if self.visiting.iter().any(|v| v == name) {
                self.visiting.push(name.to_owned());
                return Err(format!(
                    "Plugin dependency cycle detected: {}",
                    self.visiting.join(" → ")
                ));
            }
            if self.done.contains(name) {
                return Ok(());
            }
            let next = if name == self.root {
                self.dependencies.to_vec()
            } else if let Some(plugin) = get_plugin(self.ctx, name)? {
                list_plugin_dependencies(self.ctx, &plugin.id)?
                    .into_iter()
                    .map(|d| d.dependency_name)
                    .collect()
            } else {
                Vec::new()
            };
            self.visiting.push(name.to_owned());
            for dependency in &next {
                self.visit(dependency)?;
            }
            self.visiting.pop();
            self.done.insert(name.to_owned());
            Ok(())
        }
    }
    Walk {
        ctx,
        root,
        dependencies,
        visiting: Vec::new(),
        done: HashSet::new(),
    }
    .visit(root)
}

/// `validatePluginEditSelection`.
pub fn validate_plugin_edit_selection(
    ctx: &Ctx,
    target: &Plugin,
    pending: &[EditRow],
) -> Result<()> {
    let names: Vec<String> = pending
        .iter()
        .filter(|row| row.checked && row.dependency)
        .map(|row| row.name.clone())
        .collect();
    if names.contains(&target.name) {
        return Err(format!(
            "Plugin \"{}\" cannot reference itself",
            target.name
        ));
    }
    validate_plugin_dependency_graph(ctx, &target.name, &names)
}

/// Whether `Date.parse` orders this like the text itself: `toISOString()` in a four-digit year.
fn is_iso(date: &str) -> bool {
    date.len() == 24
        && date.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            10 => b == b'T',
            13 | 16 => b == b':',
            19 => b == b'.',
            23 => b == b'Z',
            _ => b.is_ascii_digit(),
        })
}

/// `finalizePluginMembership`: the attachments by type, the newest update first.
fn finalize_plugin_membership(ctx: &Ctx, plugin: &Plugin) -> Result<()> {
    let mut remaining: Vec<Resource> = get_plugin_resources(ctx, &plugin.id)?
        .into_iter()
        .map(|a| a.resource)
        .collect();
    if let Some(odd) = remaining.iter().find(|r| !is_iso(&r.updated_at)) {
        return Err(format!("unexpected updated_at {}", odd.updated_at));
    }
    remaining.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    let order: Vec<&str> = LISTABLE_RESOURCE_TYPES
        .iter()
        .flat_map(|t| remaining.iter().filter(move |r| r.resource_type == *t))
        .map(|r| r.id.as_str())
        .collect();
    set_plugin_resource_order(ctx, &plugin.id, &order)?;
    touch_plugin_updated_at(ctx, &plugin.id)
}

/// `applyPluginEditScripting` without `dryRun`: the messages it prints.
pub fn apply_plugin_edit_scripting(
    ctx: &Ctx,
    host: &dyn CompositionHost,
    plugin: &Plugin,
    input: &Scripting,
) -> Result<Vec<String>> {
    let mut messages = Vec::new();
    for selector in &input.removes {
        let (message, removed) =
            remove_plugin_attachment(ctx, plugin, selector, input.resource_type)?;
        if !removed {
            return Err(message);
        }
        messages.push(message);
    }
    for selector in &input.adds {
        messages.push(add_plugin_attachment(
            ctx,
            host,
            plugin,
            &AddAttachment {
                selector,
                resource_type: input.resource_type,
                version: input.version,
                embed: input.embed,
                sync: input.sync,
            },
        )?);
    }
    finalize_plugin_membership(ctx, plugin)?;
    Ok(messages)
}

/// `applyPluginEdit`: how many attachments it added and removed (or would).
pub fn apply_plugin_edit(
    ctx: &Ctx,
    host: &dyn CompositionHost,
    plugin: &Plugin,
    initial: &[EditRow],
    pending: &[EditRow],
    dry_run: bool,
) -> Result<(usize, usize)> {
    let (added, removed) = plugin_edit_diff(initial, pending);
    validate_plugin_edit_selection(ctx, plugin, pending)?;
    let counts = (added.len(), removed.len());
    if dry_run {
        return Ok(counts);
    }
    for row in removed {
        // An attachment already gone is not an error here.
        remove_plugin_attachment(ctx, plugin, &row.selector(), Some(&row.resource_type))?;
    }
    for row in added {
        let is_plugin = row.resource_type == "plugin";
        add_plugin_attachment(
            ctx,
            host,
            plugin,
            &AddAttachment {
                selector: &row.selector(),
                resource_type: Some(&row.resource_type),
                version: row.version_constraint.as_deref().filter(|_| is_plugin),
                embed: is_plugin && row.embed,
                sync: is_plugin && row.sync,
            },
        )?;
    }
    finalize_plugin_membership(ctx, plugin)?;
    Ok(counts)
}
