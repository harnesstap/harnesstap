//! The port of `forkPlugin` (`src/services/plugin-fork.ts`): a new authored plugin that shares
//! the resources of its source and records where it came from.

use models_rs::{Ctx, js_trim};

use crate::extends::catalog_upstream_base;
use crate::origin::get_plugin_origin;
use crate::upstream::{PluginUpstream, build_upstream, format_upstream_label, set_plugin_upstream};
use crate::{
    CreatePluginInput, Plugin, add_resource_to_plugin, create_plugin, get_plugin_by_id,
    get_plugin_by_name, get_plugin_resources, resolve_plugin_selector, transaction,
};

/// `PluginForkError`, plus what the database refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForkError {
    NotFound(String),
    /// `already_authored`: the message and the source's name.
    AlreadyAuthored {
        message: String,
        source: String,
    },
    /// `plugin_exists`: the message and the source's name.
    PluginExists {
        message: String,
        source: String,
    },
    Database(String),
}

impl From<String> for ForkError {
    fn from(message: String) -> Self {
        ForkError::Database(message)
    }
}

/// `forkPlugin(selector, asName, { allowAuthored, defaultSuffix })`'s options.
#[derive(Debug, Clone, Default)]
pub struct ForkOptions<'a> {
    pub allow_authored: bool,
    /// `None` is `-fork`.
    pub default_suffix: Option<&'a str>,
}

/// `ForkResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct ForkResult {
    pub plugin: Plugin,
    pub source: Plugin,
    pub upstream: PluginUpstream,
    /// Human label of the source, e.g. `org/catalog/slug@1.0.0`.
    pub forked_from: String,
}

/// `forkUpstream`: a catalog source gets its catalog selector, any other its local name.
pub fn fork_upstream(source: &Plugin) -> PluginUpstream {
    let base = catalog_upstream_base(source).unwrap_or_else(|| source.name.clone());
    build_upstream("fork", &base, &source.version)
}

/// `forkPlugin`.
pub fn fork_plugin(
    ctx: &Ctx,
    selector: &str,
    as_name: Option<&str>,
    options: &ForkOptions,
) -> Result<ForkResult, ForkError> {
    let Some(source) = resolve_plugin_selector(ctx, selector)? else {
        return Err(ForkError::NotFound(format!("Plugin not found: {selector}")));
    };
    if !options.allow_authored && get_plugin_origin(ctx, &source.id)? == "authored" {
        return Err(ForkError::AlreadyAuthored {
            message: format!(
                "{} is already authored; there is nothing to fork.",
                source.name
            ),
            source: source.name,
        });
    }
    let name = match as_name.map(js_trim).filter(|n| !n.is_empty()) {
        Some(name) => name.to_owned(),
        None => format!(
            "{}{}",
            source.name,
            options.default_suffix.unwrap_or("-fork")
        ),
    };
    if get_plugin_by_name(ctx, &name, None)?.is_some() {
        return Err(ForkError::PluginExists {
            message: format!("Plugin {name} already exists."),
            source: source.name,
        });
    }

    let upstream = fork_upstream(&source);
    let id = transaction(ctx, || {
        let description = if source.description.is_empty() {
            format!("Fork of {}@{}", source.name, source.version)
        } else {
            source.description.clone()
        };
        let created = create_plugin(
            ctx,
            &CreatePluginInput {
                name: name.clone(),
                version: Some(source.version.clone()),
                description: Some(description),
                tags: Some(source.tags.clone()),
                claude: source.claude.clone(),
                needs: source.needs.clone(),
                origin: Some("authored".to_owned()),
                ..Default::default()
            },
        )?;
        set_plugin_upstream(ctx, &created.id, &upstream, &source.id)?;
        // The resource rows are shared, not copied.
        for attached in get_plugin_resources(ctx, &source.id)? {
            add_resource_to_plugin(ctx, &created.id, &attached.resource.id, None)?;
        }
        Ok(created.id)
    })?;
    let Some(plugin) = get_plugin_by_id(ctx, &id)? else {
        return Err(ForkError::NotFound(format!(
            "Plugin not found after fork: {name}"
        )));
    };
    let forked_from = format_upstream_label(&upstream);
    Ok(ForkResult {
        plugin,
        source,
        upstream,
        forked_from,
    })
}
