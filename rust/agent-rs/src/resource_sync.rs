//! `syncLinkedResources` for one selector and `switchHostPluginCacheVersion`
//! (`src/services/resource-sync.ts`), `materializeUpstreamPlugin`
//! (`src/services/upstream-plugin.ts`).
//!
//! The library changes in one transaction. A resource of another origin is only replaced with
//! `force`, and a plugin tree that leads outside its folder is refused.

use std::cell::RefCell;
use std::collections::HashMap;

use host_plugins_rs::host_versions::{
    is_cache_version_directory_name, resolved_version_from_install_root,
};
use host_plugins_rs::install_root::{
    is_plugin_install_root, resolve_canonical_host_plugin_root, resolve_install_root,
};
use host_plugins_rs::manifest::parse_plugin_ref;
use models_rs::resource::{
    ConflictPolicy, LISTABLE_RESOURCE_TYPES, ListFilters, Resource, ResourceUpdate,
    UpsertResourceInput, UpsertResult, find_resource_by_key, get_resource, list_linked_resources,
    list_resources, list_resources_by_origin_ref, update_resource, upsert_resource,
};
use models_rs::services::resource_hash::hash_resource_body;
use models_rs::{Ctx, resource::ResolveMode};
use plugin_model_rs::composition::{
    CompositionHost, assert_no_marketplace_plugin_name_collision, format_plugin_ref,
};
use plugin_model_rs::dependency::parse_dependency_ref;
use plugin_model_rs::origin::{assert_syncable, get_plugin_origin};
use plugin_model_rs::{
    CreatePluginInput, StampOrigin, add_resource_to_plugin, create_plugin, get_plugin_by_name,
    get_plugin_resources, stamp_plugin_origin, transaction,
};
use serde_json::{Value, json};
use serializers_rs::plugin_source::{
    is_refused, read_plugin_version_from_install_root, scan_plugin_source, take_refusal,
};
use serializers_rs::scan_persist::normalized;

use crate::host_plugin_source::{Host, VersionError};
use crate::marketplace_catalog;
use crate::package_cache::ingest;

pub(crate) struct Options {
    pub(crate) policy: ConflictPolicy,
    pub(crate) dry_run: bool,
    pub(crate) force: bool,
}

/// `SyncLinkedResourcesResult`.
#[derive(Default)]
pub(crate) struct Synced {
    pub(crate) checked: usize,
    pub(crate) updated: Vec<Resource>,
    pub(crate) unchanged: Vec<Resource>,
    pub(crate) skipped: Vec<Resource>,
    pub(crate) stale: Vec<(Resource, String)>,
}

/// The plugins of a source; none when it holds nothing HarnessTap reads. A refusal is an error.
pub(crate) fn scan(mctx: &Ctx, root: &str) -> Result<Vec<Value>, String> {
    take_refusal();
    let scanned = scan_plugin_source(root, mctx.clock);
    if let Some(message) = take_refusal() {
        return Err(message);
    }
    match scanned {
        Ok(plugins) => Ok(plugins),
        Err(message) if is_refused(&message) => Err(message),
        Err(_) => Ok(Vec::new()),
    }
}

fn is_pinned(resource: &Resource) -> bool {
    resource.metadata["sync_status"] == "pinned"
}

/// `stabilizeImportedAt`: the stored import time stays, so the same body is no conflict.
fn keep_imported_at(existing: &Resource, metadata: &mut Value) {
    let at = &existing.metadata["imported_from"]["imported_at"];
    if at.as_str().is_some_and(|at| !at.is_empty())
        && let Some(Value::Object(from)) = metadata.get_mut("imported_from")
    {
        from.insert("imported_at".into(), at.clone());
    }
}

/// A resource that a dry run would create.
fn planned(input: &UpsertResourceInput) -> Resource {
    Resource {
        id: String::new(),
        resource_type: input.resource_type.clone(),
        name: input.name.clone(),
        description: input.description.clone(),
        content: input.content.clone(),
        metadata: input.metadata.clone(),
        source: input.source.clone(),
        namespace: input.namespace.clone(),
        origin_kind: input.origin_kind.clone(),
        origin_ref: input.origin_ref.clone(),
        content_hash: String::new(),
        content_blob_ref: String::new(),
        created_at: String::new(),
        updated_at: String::new(),
    }
}

impl Synced {
    /// Stores what the source says of a resource whose row is `existing`, if any.
    fn store(
        &mut self,
        mctx: &Ctx,
        existing: Option<Resource>,
        mut input: UpsertResourceInput,
        options: &Options,
    ) -> Result<(), String> {
        if let Some(existing) = &existing {
            if is_pinned(existing) && !options.force {
                self.skipped.push(existing.clone());
                return Ok(());
            }
            keep_imported_at(existing, &mut input.metadata);
        }
        let held = find_resource_by_key(mctx, &input.resource_type, &input.name, &input.namespace)?;
        if let Some(held) = &held
            && existing.as_ref().is_none_or(|e| e.id != held.id)
            && options.policy == ConflictPolicy::Overwrite
            && !options.force
        {
            return Err(format!(
                "Resource conflict: the library has another {} named {}",
                input.resource_type, input.name
            ));
        }
        if options.dry_run {
            let hash = hash_resource_body(&input.resource_type, &input.content, &input.metadata);
            let row = held.clone().unwrap_or_else(|| planned(&input));
            let list = match &held {
                Some(held) if held.content_hash == hash => &mut self.unchanged,
                Some(_) if options.policy == ConflictPolicy::Skip => &mut self.skipped,
                _ => &mut self.updated,
            };
            list.push(row);
            return Ok(());
        }
        match upsert_resource(mctx, &input, Some(options.policy), None)? {
            UpsertResult::Created { resource } | UpsertResult::Updated { resource } => {
                self.updated.push(resource);
            }
            UpsertResult::Unchanged { resource } => self.unchanged.push(resource),
            UpsertResult::Skipped { existing } => self.skipped.push(existing),
        }
        Ok(())
    }
}

/// `materializeUpstreamPlugin`: the plugin `reference` at `version` as a row of its own, with the
/// resources that came with it.
pub(crate) fn materialize(
    mctx: &Ctx,
    reference: &str,
    name: &str,
    version: &str,
) -> Result<(), String> {
    assert_no_marketplace_plugin_name_collision(mctx, reference)?;
    let plugin = match get_plugin_by_name(mctx, name, Some(version))? {
        Some(plugin) if get_plugin_origin(mctx, &plugin.id)? != "upstream" => {
            return Err(format!(
                "{name}@{version} is an authored plugin; rename it or fork the upstream plugin under a different name."
            ));
        }
        Some(plugin) => plugin,
        None => create_plugin(
            mctx,
            &CreatePluginInput {
                name: name.to_owned(),
                version: Some(version.to_owned()),
                description: Some(format!("Upstream plugin {reference}")),
                origin: Some("upstream".to_owned()),
                ..Default::default()
            },
        )?,
    };
    let attached = get_plugin_resources(mctx, &plugin.id)?;
    for row in list_resources_by_origin_ref(mctx, reference, Some("marketplace_link"))? {
        let material = row.resource_type != "plugin"
            && LISTABLE_RESOURCE_TYPES.contains(&row.resource_type.as_str());
        if material && attached.iter().all(|a| a.resource.id != row.id) {
            add_resource_to_plugin(mctx, &plugin.id, &row.id, None)?;
        }
    }
    let stamp = StampOrigin {
        locator: reference.to_owned(),
        fingerprint: None,
        fingerprint_kind: None,
    };
    stamp_plugin_origin(mctx, &plugin.id, &stamp)
}

/// The pin's row with the version its tree has.
fn set_resolved(mctx: &Ctx, pin: &Resource, version: &str) -> Result<Resource, String> {
    let mut metadata = pin.metadata.as_object().cloned().unwrap_or_default();
    metadata.insert("resolved_version".into(), json!(version));
    metadata.insert("sync_status".into(), json!("synced"));
    if !metadata.get("manifests").is_some_and(Value::is_object) {
        metadata.insert("manifests".into(), json!({}));
    }
    let update = ResourceUpdate {
        name: None,
        description: None,
        content: None,
        metadata: Some(Value::Object(metadata)),
    };
    update_resource(mctx, &pin.id, &update)?;
    get_resource(mctx, &pin.id, ResolveMode::Compose)?
        .ok_or_else(|| format!("Resource not found: {}", pin.id))
}

/// The folder of an installed plugin: a harness's, else HarnessTap's own copy of the version
/// `row` came from, which is all there is before a first apply.
pub(crate) fn installed(
    mctx: &Ctx,
    host: &Host,
    origin_ref: &str,
    row: &Resource,
) -> Result<Option<String>, String> {
    if let Some(root) = resolve_install_root(mctx, origin_ref, &host.home, &host.cwd)? {
        return Ok(Some(root));
    }
    let from = &row.metadata["imported_from"]["plugin_version"];
    let version = row.metadata["resolved_version"].as_str().or(from.as_str());
    resolve_canonical_host_plugin_root(mctx, &host.dot, origin_ref, version)
}

/// The library plugin a `local` plugin row stands for.
fn local_plugin(mctx: &Ctx, pin: &Resource) -> Result<Option<plugin_model_rs::Plugin>, String> {
    let kind = match pin.metadata["source_kind"].as_str() {
        Some(kind) => kind,
        None => parse_dependency_ref(&format_plugin_ref(pin)).source_kind,
    };
    if kind != "local" {
        return Ok(None);
    }
    let plugin = get_plugin_by_name(mctx, &pin.name, None)?;
    if plugin.is_none() && !pin.origin_ref.is_empty() {
        return get_plugin_by_name(mctx, &pin.origin_ref, None);
    }
    Ok(plugin)
}

/// Whether `pin` is a plugin written here, which has no upstream.
pub(crate) fn is_authored(mctx: &Ctx, pin: &Resource) -> Result<bool, String> {
    Ok(local_plugin(mctx, pin)?.is_some_and(|plugin| assert_syncable(mctx, &plugin.id).is_err()))
}

/// `syncPluginResource`, from the folder `fetched` if it is given.
pub(crate) fn sync_plugin(
    mctx: &Ctx,
    host: &Host,
    pin: &Resource,
    fetched: Option<String>,
    options: &Options,
) -> Result<Synced, String> {
    let origin_ref = format_plugin_ref(pin);
    let parsed = parse_dependency_ref(&origin_ref);
    if let Some(plugin) = local_plugin(mctx, pin)? {
        assert_syncable(mctx, &plugin.id)?;
    }
    let marketplace = parsed.source_kind == "marketplace";
    if marketplace {
        assert_no_marketplace_plugin_name_collision(mctx, &parsed.origin_ref)?;
    }
    let mut synced = Synced {
        checked: 1,
        ..Synced::default()
    };
    let root = match fetched {
        Some(root) => Some(root),
        None => installed(mctx, host, &origin_ref, pin)?,
    };
    let Some(root) = root else {
        synced.stale.push((
            pin.clone(),
            "install path not found; install plugin via harness or sync after marketplace fetch"
                .into(),
        ));
        return Ok(synced);
    };
    // Read, and refused if it has to be, before anything is written.
    let plugin = scan(mctx, &root)?.into_iter().next();
    let declared = match &plugin {
        Some(plugin) => plugin["plugin_version"].as_str().map(str::to_owned),
        None => {
            let folder = root.trim_end_matches('/').rsplit('/').next().unwrap_or("");
            let version = read_plugin_version_from_install_root(&root)
                .ok()
                .flatten()
                .or_else(|| {
                    (is_plugin_install_root(&root) == Ok(true)
                        && is_cache_version_directory_name(folder))
                    .then(|| folder.to_owned())
                });
            if version.is_none() {
                synced
                    .stale
                    .push((pin.clone(), "plugin tree is empty".into()));
                return Ok(synced);
            }
            version
        }
    };
    let version = resolved_version_from_install_root(&root, declared.as_deref());
    transaction(mctx, || {
        let mut row = pin.clone();
        if !options.dry_run {
            row = set_resolved(mctx, pin, &version)?;
        }
        let found = plugin.as_ref().map(|plugin| &plugin["resources"]);
        if found.is_none() {
            synced.updated.push(row);
        }
        for candidate in found.and_then(Value::as_array).into_iter().flatten() {
            synced.checked += 1;
            let mut input = normalized(candidate, &pin.name, "marketplace_link", &|| {
                Ok(origin_ref.clone())
            })?;
            let filters = ListFilters {
                resource_type: Some(&input.resource_type),
                include_composition: true,
                ..ListFilters::default()
            };
            let mut same: Vec<Resource> = list_resources(mctx, &filters)?
                .into_iter()
                .filter(|row| {
                    row.name == input.name
                        && row.origin_kind == "marketplace_link"
                        && row.origin_ref == origin_ref
                })
                .collect();
            let at = same.iter().position(|row| row.namespace == pin.name);
            let existing = (!same.is_empty()).then(|| same.swap_remove(at.unwrap_or(0)));
            input.namespace = existing
                .as_ref()
                .map_or_else(|| pin.name.clone(), |row| row.namespace.clone());
            input.origin_kind = "marketplace_link".to_owned();
            input.origin_ref = origin_ref.clone();
            synced.store(mctx, existing, input, options)?;
        }
        if marketplace && !options.dry_run {
            materialize(mctx, &parsed.origin_ref, &parsed.name, &version)?;
        }
        // Last: a copy on disk is not rolled back.
        if !options.dry_run && !parse_plugin_ref(&origin_ref).1.is_empty() {
            ingest(mctx, &host.dot, &origin_ref, &root, &version, Some(&pin.id))?;
        }
        Ok(())
    })?;
    Ok(synced)
}

/// `syncLinkedResources` for the resources, no plugin, that `selector` names, or for all. When
/// all are synced, a folder that is refused leaves its resources as they are.
pub(crate) fn sync_linked(
    mctx: &Ctx,
    host: &Host,
    selector: Option<&str>,
    options: &Options,
) -> Result<Synced, String> {
    let mut synced = Synced::default();
    let mut found = Vec::new();
    let mut trees: HashMap<String, Result<Vec<Value>, String>> = HashMap::new();
    for resource in list_linked_resources(mctx, selector)? {
        if resource.resource_type == "plugin" {
            continue;
        }
        synced.checked += 1;
        let root = installed(mctx, host, &resource.origin_ref, &resource)?;
        let Some(root) = root else {
            synced
                .stale
                .push((resource, "install path not found".into()));
            continue;
        };
        let scanned = match trees
            .entry(root)
            .or_insert_with_key(|root| scan(mctx, root))
        {
            Ok(scanned) => scanned,
            Err(message) if selector.is_none() => {
                synced.stale.push((resource, message.clone()));
                continue;
            }
            Err(message) => return Err(message.clone()),
        };
        let same = scanned
            .iter()
            .filter_map(|plugin| plugin["resources"].as_array())
            .flatten()
            .find(|c| {
                c["type"] == resource.resource_type.as_str() && c["name"] == resource.name.as_str()
            });
        match same {
            Some(candidate) => found.push((resource, candidate.clone())),
            None => synced
                .stale
                .push((resource, "resource missing from install tree".into())),
        }
    }
    transaction(mctx, || {
        for (resource, candidate) in found {
            let mut input = normalized(&candidate, "", "marketplace_link", &|| Ok(String::new()))?;
            input.namespace = resource.namespace.clone();
            input.origin_kind = "marketplace_link".to_owned();
            input.origin_ref = resource.origin_ref.clone();
            synced.store(mctx, Some(resource), input, options)?;
        }
        Ok(())
    })?;
    Ok(synced)
}

pub(crate) fn now(mctx: &Ctx) -> String {
    mctx.clock.now_iso()
}

/// `switchHostPluginCacheVersion`: the folder of the version, and the sync that follows.
pub(crate) fn switch_version(
    mctx: &Ctx,
    host: &Host,
    pin: &Resource,
    version: &str,
) -> Result<(String, Synced), VersionError> {
    let failed = |message: String| VersionError {
        code: "version_switch_failed",
        message,
    };
    let path = host.switch(mctx, &format_plugin_ref(pin), version)?;
    let pin = set_resolved(mctx, pin, version).map_err(failed)?;
    let options = Options {
        policy: ConflictPolicy::Overwrite,
        dry_run: false,
        force: false,
    };
    let synced = sync_plugin(mctx, host, &pin, None, &options).map_err(failed)?;
    Ok((path, synced))
}

/// The selector of a plugin without its type.
pub(crate) fn bare(selector: &str) -> &str {
    selector
        .strip_prefix("plugin:")
        .or_else(|| selector.strip_prefix("plugin_pin:"))
        .unwrap_or(selector)
}

/// What the attachment services ask of the sidecar. They run in a transaction, so the network is
/// used before it: see [`SidecarHost::prepare`].
pub(crate) struct SidecarHost<'a> {
    pub(crate) host: &'a Host<'a>,
    pub(crate) mctx: &'a Ctx<'a>,
    /// The folders `prepare` fetched, by plugin.
    pub(crate) fetched: RefCell<HashMap<String, String>>,
}

impl SidecarHost<'_> {
    /// Fetches the marketplace plugin of an attachment with `sync`. As in the original a failed
    /// install does not stop the attachment: the sync finds what there is.
    pub(crate) fn prepare(&self, selector: &str, version: Option<&str>) -> Result<(), String> {
        let reference = bare(selector);
        if parse_dependency_ref(reference).source_kind == "marketplace" {
            let (_, path) = self.host.install_pin(self.mctx, reference, version)?;
            let plugin = parse_dependency_ref(reference).origin_ref;
            self.fetched.borrow_mut().insert(plugin, path);
        }
        Ok(())
    }
}

impl CompositionHost for SidecarHost<'_> {
    fn marketplace_catalog_warnings(
        &self,
        harnesstap_dir: &str,
        marketplace: &str,
    ) -> Result<Vec<String>, String> {
        let warnings = marketplace_catalog::folder(harnesstap_dir, marketplace)
            .and_then(|folder| marketplace_catalog::stored(&folder)?.remove("warnings"));
        let warnings = warnings.iter().filter_map(Value::as_array).flatten();
        Ok(warnings
            .filter_map(|w| w.as_str().map(str::to_owned))
            .collect())
    }

    fn catalog_plugin_names(
        &self,
        harnesstap_dir: &str,
        marketplace: &str,
    ) -> Result<Vec<String>, String> {
        Ok(marketplace_catalog::list(harnesstap_dir, marketplace)
            .iter()
            .filter_map(|plugin| plugin["name"].as_str().map(str::to_owned))
            .collect())
    }

    /// [`SidecarHost::prepare`] did it.
    fn install_marketplace_pin_into_cache(
        &self,
        _origin_ref: &str,
        _version_constraint: &str,
        _home_root: &str,
    ) -> Result<(), String> {
        Ok(())
    }

    fn sync_plugin_resource(&self, ctx: &Ctx, resource: &Resource) -> Result<(), String> {
        let options = Options {
            policy: ConflictPolicy::Overwrite,
            dry_run: false,
            force: false,
        };
        let plugin = parse_dependency_ref(&format_plugin_ref(resource)).origin_ref;
        let fetched = self.fetched.borrow().get(&plugin).cloned();
        sync_plugin(ctx, self.host, resource, fetched, &options).map(|_| ())
    }
}
