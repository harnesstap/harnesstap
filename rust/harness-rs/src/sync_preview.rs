//! `src/services/harness-sync-preview.ts`: how many resources a sync would add, remove or
//! change on each harness, one per `type:name:namespace` as the inventory counts them.
//! With `isHostPluginTreePlatform` (`host-plugin-material.ts`) and `isHostPluginPinResource`
//! (`host-plugin-serialize.ts`).

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::resource_union::{
    Held, ScanSlice, is_claude_local_mcp, resource_fingerprint, resource_identity,
};

/// `HarnessSyncChangeCount`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeCount {
    pub harness: String,
    pub changes: u64,
    pub added: u64,
    pub removed: u64,
    pub modified: u64,
}

/// What `extractHostPluginMaterial` hands the preview: plugin skills (objects with a `name`)
/// and plugin resources, both emitted to portable harnesses only.
#[derive(Clone, Copy, Debug, Default)]
pub struct Extracted<'a> {
    pub skills: &'a [Value],
    pub resources: &'a [Value],
}

/// `isHostPluginTreePlatform`: Claude Code and Cursor keep plugins as plugin trees.
pub fn is_host_plugin_tree_platform(id: &str) -> bool {
    id == "claude-code" || id == "cursor"
}

/// `isHostPluginPinResource({ type, metadata, origin_ref: origin_ref ?? "" })`.
fn is_host_plugin_pin(resource: &Value) -> Result<bool, Held> {
    if resource.get("type").and_then(Value::as_str) != Some("plugin") {
        return Ok(false);
    }
    let kind = match resource.get("metadata") {
        Some(Value::Object(metadata)) => metadata.get("source_kind").and_then(Value::as_str),
        _ => None,
    };
    match kind {
        Some("catalog") => return Ok(false),
        Some("marketplace" | "local") => return Ok(true),
        _ => {}
    }
    match resource.get("origin_ref") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::String(origin)) => Ok(origin.contains('@')),
        Some(Value::Array(items)) => Ok(items.iter().any(|v| v.as_str() == Some("@"))),
        Some(_) => Err(Held),
    }
}

fn skip(resource: &Value, portable: bool) -> Result<bool, Held> {
    Ok(is_claude_local_mcp(resource)? || (portable && is_host_plugin_pin(resource)?))
}

/// A skill name as a `Set` holds it; names that are not strings are held (`SameValueZero`
/// on other values is not modelled).
fn skill_name(value: Option<&Value>) -> Result<&str, Held> {
    value.and_then(Value::as_str).ok_or(Held)
}

/// `countHarnessSyncChanges`: per harness, in `platforms` order. `changes` is
/// `added + removed + modified`.
pub fn count_harness_sync_changes(
    platforms: &[String],
    slices: &[ScanSlice],
    union_resources: &[Value],
    extracted: Extracted,
) -> Result<Vec<ChangeCount>, Held> {
    let by_platform: HashMap<&str, &ScanSlice> =
        slices.iter().map(|s| (s.platform_id.as_str(), s)).collect();
    let mut out = Vec::new();
    for harness in platforms {
        let slice = by_platform.get(harness.as_str());
        let mut current: HashMap<String, &Value> = HashMap::new();
        let mut skill_names: HashSet<&str> = HashSet::new();
        for resource in slice.map_or(&[][..], |s| &s.resources[..]) {
            current.insert(resource_identity(resource), resource);
            if resource.get("type").and_then(Value::as_str) == Some("skill") {
                skill_names.insert(skill_name(resource.get("name"))?);
            }
        }
        let portable = !is_host_plugin_tree_platform(harness);
        let mut planned: HashSet<String> = HashSet::new();
        let (mut added, mut modified, mut removed) = (0, 0, 0);
        let mut consider = |resource: &Value| -> Result<(), Held> {
            if skip(resource, portable)? {
                return Ok(());
            }
            let identity = resource_identity(resource);
            if !planned.insert(identity.clone()) {
                return Ok(());
            }
            match current.get(&identity) {
                None => added += 1,
                Some(existing) => {
                    if resource_fingerprint(existing)? != resource_fingerprint(resource)? {
                        modified += 1;
                    }
                }
            }
            Ok(())
        };
        for resource in union_resources {
            consider(resource)?;
        }
        if portable {
            for resource in extracted.resources {
                consider(resource)?;
            }
            for skill in extracted.skills {
                let name = skill_name(skill.get("name"))?;
                if planned.insert(format!("skill:{name}:")) && !skill_names.contains(name) {
                    added += 1;
                }
            }
        }
        for (identity, resource) in &current {
            if !skip(resource, portable)? && !planned.contains(identity) {
                removed += 1;
            }
        }
        out.push(ChangeCount {
            harness: harness.clone(),
            changes: added + removed + modified,
            added,
            removed,
            modified,
        });
    }
    Ok(out)
}
