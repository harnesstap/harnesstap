//! `checkPluginOrigins` and `updatePluginOrigins` (`services/plugin-origin-update.ts`) around
//! their requests: [`plan_origins`] gives the rows that need none and the origins to ask,
//! [`catalog_rows`] the rows of a catalog's answer, [`update_step`] what an update does with
//! each row, and [`apply_catalog_origin`] stores a package (`services/plugin-origin-apply.ts`).

use models_rs::Ctx;
use models_rs::resource::{
    ConflictPolicy, LISTABLE_RESOURCE_TYPES, Resource, UpsertResourceInput, UpsertResult,
    delete_resource, list_resources_by_origin_ref, upsert_resource,
};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

use crate::origin_locator::{
    OriginLocator, format_origin_locator, list_origin_update_candidates, recover_origin_locator,
    select_origin_update_target,
};
use crate::{
    Plugin, Result, StampOrigin, add_resource_to_plugin, assert_no_frozen_working_version,
    bump_plugin_working_version, err, get_plugin_by_id, get_plugin_resources,
    remove_resource_from_plugin, resolve_plugin_selector, stamp_plugin_origin, transaction,
};

pub const AUTHORED_CHECK_MESSAGE: &str = "authored plugin; there is no upstream to sync from";
pub const DUPLICATE_LOCATOR_MESSAGE: &str = "another working head owns this origin";
pub const FROZEN_UPDATE_MESSAGE: &str = "frozen plugin; origin update skips frozen cuts";
pub const MISSING_LOCATOR_MESSAGE: &str = "no recoverable origin locator";

/// `PluginOriginCheckRow`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OriginCheckRow {
    pub plugin_id: String,
    pub name: String,
    pub origin_locator: String,
    pub status: &'static str,
    pub local_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin_fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// An origin to ask: the working head it updates, and the others that share it.
#[derive(Debug, Clone, PartialEq)]
pub struct OriginAsk {
    pub locator: OriginLocator,
    pub target: Plugin,
    pub skipped: Vec<Plugin>,
}

/// What `checkPluginOrigins` knows before its first request.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OriginPlan {
    /// The first rows of the report.
    pub rows: Vec<OriginCheckRow>,
    pub asks: Vec<OriginAsk>,
}

/// `PluginOriginUpdateRow`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OriginUpdateRow {
    pub plugin_id: String,
    pub name: String,
    pub status: &'static str,
    pub local_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// What `rowForCheck` does with a row of the check.
#[derive(Debug, Clone, PartialEq)]
pub enum UpdateStep {
    Done(OriginUpdateRow),
    /// The package of the origin has to be stored.
    Apply(Box<Plugin>),
}

fn frozen(plugin: &Plugin) -> bool {
    plugin.frozen_at.as_deref().is_some_and(|f| !f.is_empty())
}

fn check_row(
    plugin: &Plugin,
    origin_locator: String,
    status: &'static str,
    message: Option<&str>,
) -> OriginCheckRow {
    OriginCheckRow {
        plugin_id: plugin.id.clone(),
        name: plugin.name.clone(),
        origin_locator,
        status,
        local_version: plugin.version.clone(),
        origin_version: None,
        origin_fingerprint: None,
        message: message.map(str::to_owned),
    }
}

/// `updateRow`.
pub fn update_row(
    plugin: &Plugin,
    status: &'static str,
    message: Option<String>,
) -> OriginUpdateRow {
    OriginUpdateRow {
        plugin_id: plugin.id.clone(),
        name: plugin.name.clone(),
        status,
        local_version: plugin.version.clone(),
        message,
    }
}

/// `namedOriginCandidates`.
fn named_candidates(ctx: &Ctx, eligible: &[Plugin], name: &str) -> Result<Vec<Plugin>> {
    let id = name.len() == 26
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase());
    let keep: Box<dyn Fn(&&Plugin) -> bool> = if id {
        Box::new(|p| p.id == name)
    } else if name.rfind('@').is_some_and(|at| at > 0) {
        let Some(named) = resolve_plugin_selector(ctx, name)? else {
            return Ok(Vec::new());
        };
        Box::new(move |p| p.id == named.id)
    } else {
        Box::new(|p| p.name == name)
    };
    Ok(eligible.iter().filter(keep).cloned().collect())
}

/// `resolveNamedOriginPlugin`.
fn named_plugin(ctx: &Ctx, eligible: &[Plugin], name: &str) -> Result<Option<Plugin>> {
    let mut working = named_candidates(ctx, eligible, name)?;
    if working.is_empty() {
        return resolve_plugin_selector(ctx, name);
    }
    if working.len() > 1
        && let Some(group) = select_origin_update_target(ctx, &working)?
            .into_iter()
            .next()
    {
        return Ok(Some(group.target));
    }
    Ok(Some(working.swap_remove(0)))
}

/// `checkPluginOrigins` before its first request; `None` when no plugin has that name. An empty
/// name is no name.
pub fn plan_origins(ctx: &Ctx, name: Option<&str>) -> Result<Option<OriginPlan>> {
    let name = name.filter(|n| !n.is_empty());
    let eligible = list_origin_update_candidates(ctx)?;
    let mut candidates = eligible.clone();
    let mut rows = Vec::new();
    if let Some(name) = name {
        let Some(named) = named_plugin(ctx, &eligible, name)? else {
            return Ok(None);
        };
        if !frozen(&named) && named.origin == "authored" {
            return Ok(Some(OriginPlan {
                rows: vec![check_row(
                    &named,
                    String::new(),
                    "unknown",
                    Some(AUTHORED_CHECK_MESSAGE),
                )],
                asks: Vec::new(),
            }));
        }
        let owned: Vec<String> = select_origin_update_target(ctx, &eligible)?
            .into_iter()
            .flat_map(|group| group.skipped)
            .map(|p| p.id)
            .collect();
        let (duplicates, asked): (Vec<Plugin>, Vec<Plugin>) =
            named_candidates(ctx, &eligible, name)?
                .into_iter()
                .partition(|p| owned.contains(&p.id));
        for plugin in &duplicates {
            let locator = recover_origin_locator(ctx, plugin)?;
            rows.push(check_row(
                plugin,
                locator
                    .as_ref()
                    .map(format_origin_locator)
                    .unwrap_or_default(),
                "current",
                Some(DUPLICATE_LOCATOR_MESSAGE),
            ));
        }
        candidates = asked;
    }
    for plugin in &candidates {
        if recover_origin_locator(ctx, plugin)?.is_none() {
            rows.push(check_row(plugin, String::new(), "unknown", None));
        }
    }
    let mut asks = Vec::new();
    for group in select_origin_update_target(ctx, &candidates)? {
        if let Some(locator) = recover_origin_locator(ctx, &group.target)? {
            asks.push(OriginAsk {
                locator,
                target: group.target,
                skipped: group.skipped,
            });
        }
    }
    Ok(Some(OriginPlan { rows, asks }))
}

/// `catalogErrorMessage` and `applyErrorMessage`: `doing` is what needs an account.
fn catalog_error(message: &str, doing: &str) -> String {
    // The status, not a number that holds it, such as a port.
    let mut numbers = message.split(|c: char| !c.is_ascii_alphanumeric());
    if numbers.any(|n| n == "401") && !message.to_lowercase().contains("sign in") {
        return format!("{message}; sign in required to {doing} this catalog plugin");
    }
    message.to_owned()
}

/// `compareCatalog`, then the rows of the plugins that share the origin: `latest` is the
/// catalog's latest version, or why there is none. The stamp, if any, is for `ask.target`.
pub fn catalog_rows(
    ask: &OriginAsk,
    latest: std::result::Result<&str, &str>,
) -> (Vec<OriginCheckRow>, Option<StampOrigin>) {
    let locator = format_origin_locator(&ask.locator);
    let row =
        |plugin: &Plugin, status, message| check_row(plugin, locator.clone(), status, message);
    let latest = match latest {
        Ok(latest) => latest,
        Err(message) => {
            let message = catalog_error(message, "check");
            let plugins = std::iter::once(&ask.target).chain(&ask.skipped);
            let rows = plugins.map(|p| row(p, "error", Some(&message))).collect();
            return (rows, None);
        }
    };
    let stored = ask.target.origin_fingerprint.as_deref().unwrap_or("");
    let status = match stored {
        "" if ask.target.version == latest => "current",
        stored if stored == latest => "current",
        _ => "outdated",
    };
    let stamp = (stored.is_empty() && status == "current").then(|| StampOrigin {
        locator: locator.clone(),
        fingerprint: Some(latest.to_owned()),
        fingerprint_kind: Some("catalog_version".to_owned()),
    });
    let mut rows = vec![OriginCheckRow {
        origin_version: Some(latest.to_owned()),
        origin_fingerprint: Some(latest.to_owned()),
        ..row(&ask.target, status, None)
    }];
    for plugin in &ask.skipped {
        rows.push(row(plugin, "current", Some(DUPLICATE_LOCATOR_MESSAGE)));
    }
    (rows, stamp)
}

/// The report of `updatePluginOrigins(name)` when the check has no row: a frozen plugin.
pub fn frozen_row(ctx: &Ctx, name: &str) -> Result<Option<OriginUpdateRow>> {
    let eligible = list_origin_update_candidates(ctx)?;
    let named = named_plugin(ctx, &eligible, name)?.filter(frozen);
    Ok(named.map(|plugin| update_row(&plugin, "skipped", Some(FROZEN_UPDATE_MESSAGE.to_owned()))))
}

/// `rowForCheck`, up to the package of a catalog. `force`: a current plugin is updated too.
pub fn update_step(ctx: &Ctx, check: &OriginCheckRow, force: bool) -> Result<UpdateStep> {
    let Some(plugin) = get_plugin_by_id(ctx, &check.plugin_id)? else {
        return Ok(UpdateStep::Done(OriginUpdateRow {
            plugin_id: check.plugin_id.clone(),
            name: check.name.clone(),
            status: "failed",
            local_version: check.local_version.clone(),
            message: Some(format!("Plugin not found: {}", check.plugin_id)),
        }));
    };
    let done = |status, message: Option<&str>| {
        let row = update_row(&plugin, status, message.map(str::to_owned));
        Ok(UpdateStep::Done(row))
    };
    let said = check.message.as_deref();
    let missing = Some(said.unwrap_or(MISSING_LOCATOR_MESSAGE));
    if frozen(&plugin) {
        return done("skipped", Some(FROZEN_UPDATE_MESSAGE));
    }
    if plugin.origin == "authored" || said == Some(AUTHORED_CHECK_MESSAGE) {
        return done("skipped", Some(AUTHORED_CHECK_MESSAGE));
    }
    if said == Some(DUPLICATE_LOCATOR_MESSAGE) {
        return done("skipped", said);
    }
    if check.origin_locator.is_empty() && recover_origin_locator(ctx, &plugin)?.is_none() {
        return done("skipped", missing);
    }
    match check.status {
        "current" if !force => done("skipped", None),
        "current" | "outdated" => Ok(UpdateStep::Apply(Box::new(plugin))),
        "error" => done("failed", said),
        _ => done("skipped", missing),
    }
}

/// `originApplyFailureRow`.
pub fn apply_failure_row(plugin: &Plugin, message: &str) -> OriginUpdateRow {
    update_row(plugin, "failed", Some(catalog_error(message, "update")))
}

/// `applyCheckedPluginOrigin` once the package of a catalog is read: the plugin holds
/// `resources`, has the package's `version`, and `fingerprint`, the catalog's version of it. One
/// savepoint: a failure leaves the plugin as it was. Returns the plugin as stored.
pub fn apply_catalog_origin(
    ctx: &Ctx,
    plugin: &Plugin,
    locator: &OriginLocator,
    fingerprint: &str,
    version: &str,
    resources: &[UpsertResourceInput],
) -> Result<Plugin> {
    let kind = "catalog_version";
    apply_origin(
        ctx,
        plugin,
        locator,
        (fingerprint, kind),
        version,
        resources,
    )
}

/// [`apply_catalog_origin`] of any origin, with the kind of its fingerprint.
pub fn apply_origin(
    ctx: &Ctx,
    plugin: &Plugin,
    locator: &OriginLocator,
    (fingerprint, fingerprint_kind): (&str, &str),
    version: &str,
    resources: &[UpsertResourceInput],
) -> Result<Plugin> {
    let locator = format_origin_locator(locator);
    transaction(ctx, || {
        assert_no_frozen_working_version(ctx, plugin, version)?;
        replace_attachments(ctx, plugin, resources, &locator)?;
        bump_plugin_working_version(ctx, &plugin.id, version)?;
        let stamp = StampOrigin {
            locator: locator.clone(),
            fingerprint: Some(fingerprint.to_owned()).filter(|f| !f.is_empty()),
            fingerprint_kind: Some(fingerprint_kind.to_owned()),
        };
        stamp_plugin_origin(ctx, &plugin.id, &stamp)?;
        get_plugin_by_id(ctx, &plugin.id)?.ok_or_else(|| format!("Plugin not found: {}", plugin.id))
    })
}

/// `sharedResourceChange`: the first resource [`apply_catalog_origin`] would rewrite while a
/// plugin of another name also uses it, as `type:name` and that plugin's name. A row that is not
/// this origin's is only ever written when no other plugin holds it.
pub fn shared_resource_change(
    ctx: &Ctx,
    plugin: &Plugin,
    locator: &OriginLocator,
    resources: &[UpsertResourceInput],
) -> Result<Option<(String, String)>> {
    let locator = format_origin_locator(locator);
    let linked = list_resources_by_origin_ref(ctx, &locator, Some("marketplace_link"))?;
    for resource in resources.iter().filter(|r| is_material(&r.resource_type)) {
        let Some(row) = linked_row(&linked, plugin, resource) else {
            continue;
        };
        if row.content == resource.content {
            continue;
        }
        let sql = "SELECT p.name FROM plugin_resources pr JOIN plugins p ON p.id = pr.plugin_id
             WHERE pr.resource_id = ? AND p.name != ? ORDER BY p.name LIMIT 1";
        let owner: Option<String> = ctx
            .db
            .conn
            .query_row(sql, [&row.id, &plugin.name], |r| r.get(0))
            .optional()
            .map_err(err)?;
        if let Some(owner) = owner {
            let key = format!("{}:{}", resource.resource_type, resource.name);
            return Ok(Some((key, owner)));
        }
    }
    Ok(None)
}

/// The row of this origin a resource of its package is written to. Apply syncs the plugin under
/// its name as namespace: that row comes first.
fn linked_row<'a>(
    linked: &'a [Resource],
    plugin: &Plugin,
    resource: &UpsertResourceInput,
) -> Option<&'a Resource> {
    let same = || {
        linked
            .iter()
            .filter(|row| row.resource_type == resource.resource_type && row.name == resource.name)
    };
    same()
        .find(|row| row.namespace == plugin.name)
        .or_else(|| same().next())
}

/// A material type: every listable one but `plugin`.
pub fn is_material(resource_type: &str) -> bool {
    resource_type != "plugin" && LISTABLE_RESOURCE_TYPES.contains(&resource_type)
}

/// `remainingAttachers`.
fn holders(ctx: &Ctx, resource_id: &str) -> Result<i64> {
    let sql = "SELECT COUNT(*) FROM plugin_resources WHERE resource_id = ?";
    let count = ctx.db.conn.query_row(sql, [resource_id], |r| r.get(0));
    count.map_err(err)
}

/// `replacePluginAttachments`, which never writes over a resource that is neither this
/// plugin's alone nor this origin's (ADR-032).
fn replace_attachments(
    ctx: &Ctx,
    plugin: &Plugin,
    resources: &[UpsertResourceInput],
    locator: &str,
) -> Result<()> {
    let linked = list_resources_by_origin_ref(ctx, locator, Some("marketplace_link"))?;
    let before = get_plugin_resources(ctx, &plugin.id)?;
    let mut keep: Vec<String> = Vec::new();
    for resource in resources.iter().filter(|r| is_material(&r.resource_type)) {
        let kind = resource.resource_type.as_str();
        let namespace = match linked_row(&linked, plugin, resource) {
            Some(row) => row.namespace.as_str(),
            None => {
                let ours = |namespace: &str| -> Result<bool> {
                    let id: Option<String> = ctx
                        .db
                        .conn
                        .query_row(
                            "SELECT id FROM resources WHERE type = ? AND name = ? AND namespace = ?",
                            params![kind, resource.name, namespace],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(err)?;
                    let Some(id) = id.filter(|id| !keep.contains(id)) else {
                        return Ok(true);
                    };
                    let attached = before.iter().any(|a| a.resource.id == id);
                    Ok(attached && holders(ctx, &id)? == 1)
                };
                if ours(&resource.namespace)? {
                    resource.namespace.as_str()
                } else if ours(&plugin.name)? {
                    plugin.name.as_str()
                } else {
                    return Err(format!(
                        "The library has another {kind} named {}: rename it, then update again",
                        resource.name
                    ));
                }
            }
        };
        let input = UpsertResourceInput {
            namespace: namespace.to_owned(),
            origin_kind: "marketplace_link".to_owned(),
            origin_ref: locator.to_owned(),
            ..resource.clone()
        };
        let stored = match upsert_resource(ctx, &input, Some(ConflictPolicy::Overwrite), None)? {
            UpsertResult::Created { resource }
            | UpsertResult::Unchanged { resource }
            | UpsertResult::Updated { resource } => resource,
            UpsertResult::Skipped { existing } => existing,
        };
        add_resource_to_plugin(ctx, &plugin.id, &stored.id, None)?;
        keep.push(stored.id);
    }
    for attached in get_plugin_resources(ctx, &plugin.id)? {
        let resource = attached.resource;
        if !is_material(&resource.resource_type) || keep.contains(&resource.id) {
            continue;
        }
        remove_resource_from_plugin(ctx, &plugin.id, &resource.id)?;
        if holders(ctx, &resource.id)? == 0 {
            delete_resource(ctx, &resource.id)?;
        }
    }
    Ok(())
}
