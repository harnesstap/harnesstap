//! `checkPluginOrigins` (`services/plugin-origin-update.ts`) up to its first request: the rows
//! of plugins that have nowhere to ask.

use models_rs::Ctx;
use serde::Serialize;

use crate::origin_locator::{
    format_origin_locator, list_origin_update_candidates, recover_origin_locator,
    select_origin_update_target,
};
use crate::{Plugin, Result, get_plugin_by_id, resolve_plugin_selector};

pub const AUTHORED_CHECK_MESSAGE: &str = "authored plugin; there is no upstream to sync from";
pub const DUPLICATE_LOCATOR_MESSAGE: &str = "another working head owns this origin";
pub const FROZEN_UPDATE_MESSAGE: &str = "frozen plugin; origin update skips frozen cuts";
pub const MISSING_LOCATOR_MESSAGE: &str = "no recoverable origin locator";

/// `PluginOriginCheckRow` without what only an answer fills.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OriginCheckRow {
    pub plugin_id: String,
    pub name: String,
    pub origin_locator: String,
    pub status: &'static str,
    pub local_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<&'static str>,
}

/// `PluginOriginUpdateRow` for a plugin that is skipped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OriginSkipRow {
    pub plugin_id: String,
    pub name: String,
    pub status: &'static str,
    pub local_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<&'static str>,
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
    message: Option<&'static str>,
) -> OriginCheckRow {
    OriginCheckRow {
        plugin_id: plugin.id.clone(),
        name: plugin.name.clone(),
        origin_locator,
        status,
        local_version: plugin.version.clone(),
        message,
    }
}

fn skip_row(plugin: &Plugin, message: Option<&'static str>) -> OriginSkipRow {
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

/// `checkPluginOrigins`. An empty name is no name.
pub fn check_origins(ctx: &Ctx, name: Option<&str>) -> Result<Checked<OriginCheckRow>> {
    let name = name.filter(|n| !n.is_empty());
    let eligible = list_origin_update_candidates(ctx)?;
    let mut candidates = eligible.clone();
    let mut rows = Vec::new();
    if let Some(name) = name {
        let Some(named) = named_plugin(ctx, &eligible, name)? else {
            return Ok(Checked::NotFound);
        };
        if !frozen(&named) && named.origin == "authored" {
            return Ok(Checked::Rows(vec![check_row(
                &named,
                String::new(),
                "unknown",
                Some(AUTHORED_CHECK_MESSAGE),
            )]));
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
        if recover_origin_locator(ctx, plugin)?.is_some() {
            return Ok(Checked::Remote);
        }
        rows.push(check_row(plugin, String::new(), "unknown", None));
    }
    Ok(Checked::Rows(rows))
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
                Some(FROZEN_UPDATE_MESSAGE),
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
            check.message.or(Some(MISSING_LOCATOR_MESSAGE)),
        ));
    }
    Ok(Checked::Rows(rows))
}
