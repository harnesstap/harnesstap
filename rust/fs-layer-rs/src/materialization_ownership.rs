//! materialization-ownership.ts: which resource owns each written file, and
//! the `generated_hash` rows an apply records for the bytes it wrote. Those
//! rows are what safe file removal later checks before it removes anything.
//!
//! Finding the paths a resource contributes runs the platform serializers,
//! which are ported with the harness writers, so that one step sits behind
//! [`ResourcePathSerializer`]. The hashing itself needs no serializer.

use crate::capture::{Encoding, SerializedFile};
use crate::hash::hash_generated_content;
use crate::js_bytes::{from_base64, utf8_lossy};
use crate::merged_host_config::is_mergeable_host_config_path;
use models_rs::Ctx;
use models_rs::resource::{Resource, format_resource_selector};
use models_rs::resource_materialization::{
    MaterializationRecord, record_resource_materialization, set_managed_entries_at,
};
use std::collections::{HashMap, HashSet};

/// The serializer step of `attachResourceOwnership`: the paths
/// `getPlatformSerializer(platformId).serialize([resource], rootPath, options)`
/// writes for one resource alone. The implementation holds the platform, root
/// and serialize options of the apply. The original keeps a memo of these
/// answers during status reads; that is a cache the implementation may keep.
pub trait ResourcePathSerializer {
    fn serialized_paths(&self, resource: &Resource) -> Result<Vec<String>, String>;
}

/// `SerializedResourceOwnership`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceOwnership {
    pub resource_id: String,
    /// `delete-file`, `delete-directory` or `edit-file`.
    pub action: &'static str,
    pub ownership_key: String,
    pub managed_container: bool,
}

/// A `SerializedFile` with its optional `ownership`.
#[derive(Debug, Clone, PartialEq)]
pub struct OwnedFile {
    pub file: SerializedFile,
    pub ownership: Option<Vec<ResourceOwnership>>,
}

fn ownership_key(resource: &Resource) -> String {
    format_resource_selector(
        &resource.resource_type,
        &resource.name,
        &resource.namespace,
        true,
    )
}

fn action_for_path(path: &str, shared: bool) -> &'static str {
    if shared || is_mergeable_host_config_path(path) {
        "edit-file"
    } else {
        "delete-file"
    }
}

/// `attachResourceOwnership`: mark each file with the resources whose own
/// serialization writes that path. A path several resources write, or a
/// shared host config, is edited, never deleted, when they go.
pub fn attach_resource_ownership(
    files: Vec<OwnedFile>,
    resources: &[Resource],
    serializer: &dyn ResourcePathSerializer,
) -> Result<Vec<OwnedFile>, String> {
    if resources.is_empty() || files.is_empty() {
        return Ok(files);
    }
    // Insertion-ordered sets of resource ids per path, like a Map of Sets.
    let mut contributors: HashMap<String, Vec<String>> = HashMap::new();
    for resource in resources {
        for path in serializer.serialized_paths(resource)? {
            let ids = contributors.entry(path).or_default();
            if !ids.contains(&resource.id) {
                ids.push(resource.id.clone());
            }
        }
    }
    // `new Map(resources.map(...))`: the last resource with an id wins.
    let by_id: HashMap<&str, &Resource> = resources.iter().map(|r| (r.id.as_str(), r)).collect();
    Ok(files
        .into_iter()
        .map(|owned| {
            let Some(ids) = contributors
                .get(&owned.file.path)
                .filter(|ids| !ids.is_empty())
            else {
                return owned;
            };
            let shared = ids.len() > 1;
            let ownership: Vec<ResourceOwnership> = ids
                .iter()
                .filter_map(|id| by_id.get(id.as_str()))
                .map(|resource| {
                    let action = action_for_path(&owned.file.path, shared);
                    ResourceOwnership {
                        resource_id: resource.id.clone(),
                        action,
                        ownership_key: ownership_key(resource),
                        managed_container: action == "delete-directory",
                    }
                })
                .collect();
            if ownership.is_empty() {
                owned
            } else {
                OwnedFile {
                    file: owned.file,
                    ownership: Some(ownership),
                }
            }
        })
        .collect())
}

/// One platform's part of `persistWrittenMaterializations`.
#[derive(Debug, Clone)]
pub struct PlatformWriteResult {
    pub platform_id: String,
    pub files: Vec<OwnedFile>,
    pub written_paths: Vec<String>,
}

/// `persistWrittenMaterializations`: record ownership rows for the files an
/// apply actually wrote. A skipped live file gets no row, so its
/// `generated_hash` stays what HarnessTap last wrote and a user edit is never
/// taken for HarnessTap's bytes.
pub fn persist_written_materializations(
    ctx: &Ctx,
    scope: &str,
    project_id: Option<&str>,
    root_path: &str,
    platform_results: &[PlatformWriteResult],
) -> Result<(), String> {
    for result in platform_results {
        let written: HashSet<&str> = result.written_paths.iter().map(String::as_str).collect();
        for owned in &result.files {
            let Some(ownership) = owned.ownership.as_ref().filter(|o| !o.is_empty()) else {
                continue;
            };
            if !written.contains(owned.file.path.as_str()) {
                continue;
            }
            // Hash the bytes the way the on-disk check reads them.
            let text = match owned.file.encoding {
                Some(Encoding::Base64) => utf8_lossy(&from_base64(&owned.file.content)),
                _ => owned.file.content.clone(),
            };
            let generated_hash = hash_generated_content(&text);
            for o in ownership {
                let exists = ctx
                    .db
                    .conn
                    .query_row(
                        "SELECT 1 as ok FROM resources WHERE id = ? LIMIT 1",
                        [&o.resource_id],
                        |_| Ok(()),
                    )
                    .is_ok();
                if !exists {
                    continue;
                }
                record_resource_materialization(
                    ctx,
                    &MaterializationRecord {
                        resource_id: &o.resource_id,
                        scope,
                        project_id,
                        root_path,
                        platform_id: &result.platform_id,
                        path: &owned.file.path,
                        action: o.action,
                        ownership_key: &o.ownership_key,
                        generated_hash: &generated_hash,
                        managed_container: o.managed_container,
                    },
                )
                .map_err(|e| e.to_string())?;
            }
        }
        // What HarnessTap added to each shared config it wrote, for the next apply.
        for owned in &result.files {
            let Some(record) = owned.file.managed_entries.as_ref() else {
                continue;
            };
            if !written.contains(owned.file.path.as_str()) {
                continue;
            }
            // No ownership row to hold it: the next apply keeps every live entry.
            let _ = set_managed_entries_at(
                ctx,
                root_path,
                &result.platform_id,
                &owned.file.path,
                record,
            );
        }
    }
    Ok(())
}
