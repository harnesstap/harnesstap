//! `src/services/harness-resource-union.ts` with `src/services/reference-resources.ts`: the
//! union of what every configured harness holds on disk, and the portable form the sync
//! emits from it.
//!
//! Resources are the JSON objects the scanners return (`serializers_rs` `scan_global`). A
//! key the original sets to `undefined` is left out, as `JSON.stringify` leaves it out.

use std::collections::HashMap;

use emit_rs::js::to_string;
use serde_json::{Map, Value};
use serializer_services_rs::mcp_target::is_claude_local_mcp_resource;
use sha2::{Digest, Sha256};

/// The original throws: content that is not a string (`content.replace`), a resource that
/// is not an object, a `source` that is neither a string nor nullish (`source?.startsWith`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Held;

/// One harness's scan (`HarnessScanSlice`).
#[derive(Clone, Debug, Default)]
pub struct ScanSlice {
    pub platform_id: String,
    pub resources: Vec<Value>,
    /// identity to mtime in milliseconds, read by the last-write policy.
    pub mtimes_ms: Option<HashMap<String, f64>>,
}

/// `UnionConflict`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnionConflict {
    pub identity: String,
    pub winner_platform_id: String,
    pub loser_platform_id: String,
}

/// `UnionHarnessResourcesResult`.
#[derive(Clone, Debug, PartialEq)]
pub struct UnionResult {
    pub resources: Vec<Value>,
    pub conflicts: Vec<UnionConflict>,
}

fn nullish(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Null))
}

/// `${value}` in a template literal.
fn template(value: Option<&Value>) -> String {
    value.map_or_else(|| "undefined".to_owned(), to_string)
}

/// `resourceIdentity`: `type:name:namespace`, the namespace empty when nullish.
pub fn resource_identity(resource: &Value) -> String {
    let namespace = resource.get("namespace");
    let namespace = if nullish(namespace) {
        String::new()
    } else {
        template(namespace)
    };
    format!(
        "{}:{}:{namespace}",
        template(resource.get("type")),
        template(resource.get("name"))
    )
}

/// `resourceFingerprint`: `hashResourceBody({ type, content, metadata })`, the sha256 of
/// `JSON.stringify` with the content's line endings normalized.
pub fn resource_fingerprint(resource: &Value) -> Result<String, Held> {
    let Some(Value::String(content)) = resource.get("content") else {
        return Err(Held);
    };
    let content = content.replace("\r\n", "\n");
    let mut payload = Map::new();
    if let Some(kind) = resource.get("type") {
        payload.insert("type".into(), kind.clone());
    }
    payload.insert(
        "content".into(),
        Value::String(content.trim_end_matches('\n').to_owned()),
    );
    if let Some(metadata) = resource.get("metadata") {
        payload.insert("metadata".into(), metadata.clone());
    }
    let json = emit_rs::json::stringify(&Value::Object(payload), "");
    let hex: String = Sha256::digest(json.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(format!("sha256:{hex}"))
}

/// `unionHarnessResources`: the same identity keeps the newest mtime; equal or missing
/// mtimes keep the later slice. A different body is a conflict either way.
pub fn union_harness_resources(slices: &[ScanSlice]) -> Result<UnionResult, Held> {
    struct Entry<'a> {
        resource: &'a Value,
        platform_id: &'a str,
        mtime: f64,
    }
    let mut entries: Vec<Entry> = Vec::new();
    let mut by_identity: HashMap<String, usize> = HashMap::new();
    let mut conflicts = Vec::new();
    for slice in slices {
        for resource in &slice.resources {
            let identity = resource_identity(resource);
            let mtime = slice
                .mtimes_ms
                .as_ref()
                .and_then(|m| m.get(&identity).copied())
                .unwrap_or(f64::NEG_INFINITY);
            let Some(&index) = by_identity.get(&identity) else {
                by_identity.insert(identity, entries.len());
                entries.push(Entry {
                    resource,
                    platform_id: &slice.platform_id,
                    mtime,
                });
                continue;
            };
            let existing = &mut entries[index];
            if resource_fingerprint(existing.resource)? == resource_fingerprint(resource)? {
                if mtime > existing.mtime {
                    existing.mtime = mtime;
                    existing.platform_id = &slice.platform_id;
                }
                continue;
            }
            if mtime >= existing.mtime {
                conflicts.push(UnionConflict {
                    identity,
                    winner_platform_id: slice.platform_id.clone(),
                    loser_platform_id: existing.platform_id.to_owned(),
                });
                *existing = Entry {
                    resource,
                    platform_id: &slice.platform_id,
                    mtime,
                };
            } else {
                conflicts.push(UnionConflict {
                    identity,
                    winner_platform_id: existing.platform_id.to_owned(),
                    loser_platform_id: slice.platform_id.clone(),
                });
            }
        }
    }
    Ok(UnionResult {
        resources: entries.into_iter().map(|e| e.resource.clone()).collect(),
        conflicts,
    })
}

/// `{ ...resource, [key]: value }`: an existing key keeps its place; `None` is `undefined`.
fn set(map: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    match value {
        Some(value) => {
            map.insert(key.to_owned(), value);
        }
        None => {
            map.shift_remove(key);
        }
    }
}

/// `value ?? fallback`.
fn or(value: Option<&Value>, fallback: Option<Value>) -> Option<Value> {
    if nullish(value) {
        fallback
    } else {
        value.cloned()
    }
}

/// `isClaudeLocalMcpResource`, held where `source?.startsWith` throws (a `source` that is
/// neither a string nor nullish).
pub(crate) fn is_claude_local_mcp(resource: &Value) -> Result<bool, Held> {
    match resource.get("source") {
        None | Some(Value::Null | Value::String(_)) => Ok(is_claude_local_mcp_resource(resource)),
        Some(_) => Err(Held),
    }
}

/// `toPortableEmitResources`: Claude local-scope MCP servers left out, the rest given a
/// `sync:` id and the stored fields a resource row has; MCP servers lose their path binding
/// (`source` becomes `manual`).
pub fn to_portable_emit_resources(resources: &[Value]) -> Result<Vec<Value>, Held> {
    let mut out = Vec::new();
    for resource in resources {
        let Value::Object(fields) = resource else {
            return Err(Held);
        };
        let source = fields.get("source");
        if is_claude_local_mcp(resource)? {
            continue;
        }
        let portable_source = if fields.get("type").and_then(Value::as_str) == Some("mcp_server") {
            Some(Value::String("manual".into()))
        } else {
            source.cloned()
        };
        let text = |s: &str| Some(Value::String(s.to_owned()));
        let mut map = fields.clone();
        set(
            &mut map,
            "id",
            Some(Value::String(format!(
                "sync:{}",
                resource_identity(resource)
            ))),
        );
        set(&mut map, "namespace", or(fields.get("namespace"), text("")));
        set(
            &mut map,
            "origin_kind",
            or(fields.get("origin_kind"), text("manual")),
        );
        set(
            &mut map,
            "origin_ref",
            or(fields.get("origin_ref"), source.cloned()),
        );
        set(
            &mut map,
            "content_hash",
            Some(Value::String(resource_fingerprint(resource)?)),
        );
        set(
            &mut map,
            "content_blob_ref",
            or(fields.get("content_blob_ref"), text("")),
        );
        set(&mut map, "source", portable_source);
        set(&mut map, "created_at", text(""));
        set(&mut map, "updated_at", text(""));
        out.push(Value::Object(map));
    }
    Ok(out)
}

/// `mergeReferenceResourceInputs`: the plugin resources whose identity the main scan (or an
/// earlier plugin resource) does not hold, after the main scan.
pub fn merge_reference_resource_inputs(main: &[Value], supplemental: &[Value]) -> Vec<Value> {
    let mut seen: std::collections::HashSet<String> = main.iter().map(resource_identity).collect();
    let mut merged = main.to_vec();
    for resource in supplemental {
        if seen.insert(resource_identity(resource)) {
            merged.push(resource.clone());
        }
    }
    merged
}

fn has_skill(resources: &[Value]) -> bool {
    resources
        .iter()
        .any(|r| r.get("type").and_then(Value::as_str) == Some("skill"))
}

/// `mainScanLacksPluginSkills`.
pub fn main_scan_lacks_plugin_skills(main: &[Value], plugin: &[Value]) -> bool {
    !has_skill(main) && has_skill(plugin)
}
