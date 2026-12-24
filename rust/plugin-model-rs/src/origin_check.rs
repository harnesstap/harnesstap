//! `checkPluginOrigins` (`services/plugin-origin-update.ts`) around its requests:
//! [`plan_origins`] gives the rows that need none and the origins to ask, [`catalog_rows`] the
//! rows of a catalog's answer.

use models_rs::Ctx;
use serde::Serialize;

use crate::origin_locator::{
    OriginLocator, format_origin_locator, list_origin_update_candidates, recover_origin_locator,
    select_origin_update_target,
};
use crate::{Plugin, Result, StampOrigin, get_plugin_by_id, resolve_plugin_selector};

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

/// `PluginOriginUpdateRow` for a plugin that is skipped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OriginSkipRow {
    pub plugin_id: String,
    pub name: String,
    pub status: &'static str,
    pub local_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Checked<T> {
    /// No plugin has that name.
    NotFound,
    /// An origin has to be asked over the network.
    Remote,
    Rows(Vec<T>),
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

fn skip_row(plugin: &Plugin, message: Option<String>) -> OriginSkipRow {
    OriginSkipRow {
        plugin_id: plugin.id.clone(),
        name: plugin.name.clone(),
        status: "skipped",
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

/// `checkPluginOrigins` where there is nothing to ask.
fn check_origins(ctx: &Ctx, name: Option<&str>) -> Result<Checked<OriginCheckRow>> {
    Ok(match plan_origins(ctx, name)? {
        None => Checked::NotFound,
        Some(plan) if !plan.asks.is_empty() => Checked::Remote,
        Some(plan) => Checked::Rows(plan.rows),
    })
}

/// `catalogErrorMessage`.
fn catalog_error(message: &str) -> String {
    if message.contains("401") && !message.to_lowercase().contains("sign in") {
        return format!("{message}; sign in required to check this catalog plugin");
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
            let message = catalog_error(message);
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

/// `updatePluginOrigins`: without an origin to ask, every plugin is skipped.
pub fn update_origins(ctx: &Ctx, name: Option<&str>) -> Result<Checked<OriginSkipRow>> {
    let checks = match check_origins(ctx, name)? {
        Checked::Rows(rows) => rows,
        Checked::NotFound => return Ok(Checked::NotFound),
        Checked::Remote => return Ok(Checked::Remote),
    };
    if let Some(name) = name.filter(|_| checks.is_empty()) {
        let eligible = list_origin_update_candidates(ctx)?;
        if let Some(named) = named_plugin(ctx, &eligible, name)?.filter(frozen) {
            return Ok(Checked::Rows(vec![skip_row(
                &named,
                Some(FROZEN_UPDATE_MESSAGE.to_owned()),
            )]));
        }
    }
    let mut rows = Vec::new();
    for check in checks {
        let Some(plugin) = get_plugin_by_id(ctx, &check.plugin_id)? else {
            return Ok(Checked::Remote);
        };
        rows.push(skip_row(
            &plugin,
            Some(
                check
                    .message
                    .unwrap_or_else(|| MISSING_LOCATOR_MESSAGE.to_owned()),
            ),
        ));
    }
    Ok(Checked::Rows(rows))
}
