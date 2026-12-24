//! The port of `src/services/plugin-apply-source.ts`, local half: which plugin an apply
//! selector names, from the local library or a plugin export path. What the library does not
//! hold is asked of the caller's [`Installs`]; without one it is held, as is what would prompt.

use apm_bundle_rs::{
    is_ap_envelope_path, is_plugin_package_directory, is_zip_bundle_path,
    looks_like_filesystem_path,
};
use models_rs::Ctx;

use plugin_model_rs::resolve::{ParsedPluginSelector, parse_plugin_selector};
use plugin_model_rs::{
    Plugin, format_published_plugin_selector, get_plugin_by_catalog_version, get_plugin_by_name,
    get_plugin_by_published_identity, list_latest_published_plugins_by_slug,
    resolve_plugin_selector,
};
use resolve_rs::plugin_constraints::satisfies_constraint;

/// `ResolvedApplyPluginSource`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedApplyPluginSource {
    Local {
        plugin_id: String,
    },
    /// A path, or a URL for a caller with an [`Installs`].
    PluginExport {
        path: String,
    },
}

/// An error, with what to try next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub message: String,
    pub hints: Vec<String>,
}

impl From<String> for Refusal {
    fn from(message: String) -> Self {
        Refusal {
            message,
            hints: Vec::new(),
        }
    }
}

/// Installs a plugin of a catalog in the library.
pub trait Installs {
    /// The id of the plugin `selector` names.
    fn install(&mut self, selector: &str) -> Result<String, Refusal>;
    /// The id of the plugin in the package at `source`, a URL or a path.
    fn import(&mut self, source: &str) -> Result<String, Refusal>;
}

impl From<Refusal> for SourceError {
    fn from(Refusal { message, hints }: Refusal) -> Self {
        SourceError::Resolve { message, hints }
    }
}

/// What the original throws, or a held case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceError {
    /// `PluginResolveError(message, hints)`.
    Resolve { message: String, hints: Vec<String> },
    /// Any other error, by message.
    Thrown(String),
    /// `Held: …`: the original goes on to the network or a prompt.
    Held(String),
}

fn not_found(selector: &str, hints: &[&str]) -> SourceError {
    SourceError::Resolve {
        message: format!("Plugin not found: {selector}"),
        hints: hints.iter().map(|h| (*h).to_owned()).collect(),
    }
}

/// The plugin `selector` names, once `catalog` installed it.
fn installed(
    selector: &str,
    catalog: Option<&mut dyn Installs>,
) -> Result<ResolvedApplyPluginSource, SourceError> {
    let Some(catalog) = catalog else {
        return Err(held(selector, "installs the plugin from the catalog"));
    };
    match catalog.install(selector) {
        Ok(plugin_id) => Ok(ResolvedApplyPluginSource::Local { plugin_id }),
        Err(refusal) => Err(refusal.into()),
    }
}

fn held(selector: &str, what: &str) -> SourceError {
    SourceError::Held(format!("Held: applying {selector} {what}"))
}

/// `isPluginUrl` (`plugin-source.ts`): `/^https?:\/\//i`.
pub fn is_plugin_url(source: &str) -> bool {
    let lower = source.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// `isPluginExportFilePath` (`plugin-source.ts`).
pub fn is_plugin_export_file_path(source: &str) -> bool {
    is_ap_envelope_path(source)
        || source.ends_with("/plugin.json")
        || source.ends_with("\\plugin.json")
        || is_zip_bundle_path(source)
        || (looks_like_filesystem_path(source) && is_plugin_package_directory(source))
}

fn resolve_local_plugin(ctx: &Ctx, selector: &str) -> Result<Option<Plugin>, SourceError> {
    if let Some(plugin) = resolve_plugin_selector(ctx, selector).map_err(SourceError::Thrown)? {
        return Ok(Some(plugin));
    }
    // The rest sits in a `try` whose `catch` returns undefined.
    let published = || -> Result<Option<Plugin>, String> {
        let ParsedPluginSelector::Published {
            org,
            catalog,
            name,
            version,
        } = parse_plugin_selector(selector)?
        else {
            return Ok(None);
        };
        let Some(version) = version else {
            return get_plugin_by_name(ctx, &name, None);
        };
        if let Some(plugin) =
            get_plugin_by_published_identity(ctx, &name, &version, Some(&org), Some(&catalog))?
        {
            return Ok(Some(plugin));
        }
        get_plugin_by_catalog_version(ctx, &org, &catalog, &version)
    };
    Ok(published().unwrap_or(None))
}

fn is_published_selector(selector: &str) -> bool {
    matches!(
        parse_plugin_selector(selector),
        Ok(ParsedPluginSelector::Published { .. })
    )
}

fn is_bare_plugin_name(selector: &str) -> bool {
    !is_plugin_url(selector) && !is_plugin_export_file_path(selector) && !selector.contains('/')
}

fn published_selector(plugin: &Plugin) -> String {
    format_published_plugin_selector(
        &plugin.org_slug,
        &plugin.catalog_slug,
        &plugin.name,
        &plugin.version,
    )
}

/// `pickLocalPublishedPlugin`; `can_prompt` is its `shouldUseWizard` answer.
fn pick_local_published_plugin(
    selector: &str,
    plugins: Vec<Plugin>,
    can_prompt: bool,
) -> Result<Plugin, SourceError> {
    if plugins.len() == 1 {
        return Ok(plugins.into_iter().next().expect("one plugin"));
    }
    if can_prompt {
        return Err(held(selector, "would ask which installed plugin to use"));
    }
    let lines: Vec<String> = plugins
        .iter()
        .map(|p| format!("  {}", published_selector(p)))
        .collect();
    Err(SourceError::Resolve {
        message: format!("Ambiguous plugin name: {selector}\n{}", lines.join("\n")),
        hints: vec!["Use a fully qualified selector: org/catalog/slug@version".to_owned()],
    })
}

/// `resolveBareApplyPluginSource`.
fn resolve_bare(
    ctx: &Ctx,
    selector: &str,
    can_prompt: bool,
    catalog: Option<&mut dyn Installs>,
) -> Result<ResolvedApplyPluginSource, SourceError> {
    let ParsedPluginSelector::Local { name, version } =
        parse_plugin_selector(selector).map_err(SourceError::Thrown)?
    else {
        return Err(not_found(selector, &[]));
    };
    let mut published =
        list_latest_published_plugins_by_slug(ctx, &name).map_err(SourceError::Thrown)?;
    if let Some(constraint) = version {
        let mut kept = Vec::new();
        for plugin in published {
            if satisfies_constraint(&constraint, &plugin.version).map_err(SourceError::Thrown)? {
                kept.push(plugin);
            }
        }
        published = kept;
    }
    if !published.is_empty() {
        let plugin = pick_local_published_plugin(selector, published, can_prompt)?;
        return Ok(ResolvedApplyPluginSource::Local {
            plugin_id: plugin.id,
        });
    }
    // getUnpublishedLocalByName
    if let Some(plugin) = resolve_plugin_selector(ctx, &name)
        .map_err(SourceError::Thrown)?
        .filter(|p| p.org_slug.is_empty() && p.catalog_slug.is_empty())
    {
        return Ok(ResolvedApplyPluginSource::Local {
            plugin_id: plugin.id,
        });
    }
    installed(selector, catalog)
}

/// `resolveApplyPluginSource`. `can_prompt` is `shouldUseWizard({ interactive: options.interactive
/// ?? true, noInteractive, format, missingRequiredArgs: false })`, asked only when two installed
/// published plugins match a bare name. `catalog` installs what the
/// library does not hold; without it that is held.
pub fn resolve_apply_plugin_source(
    ctx: &Ctx,
    selector: &str,
    can_prompt: bool,
    catalog: Option<&mut dyn Installs>,
) -> Result<ResolvedApplyPluginSource, SourceError> {
    if is_plugin_url(selector) && catalog.is_none() {
        return Err(held(selector, "downloads the plugin export"));
    }
    if is_plugin_url(selector) || is_plugin_export_file_path(selector) {
        return Ok(ResolvedApplyPluginSource::PluginExport {
            path: selector.to_owned(),
        });
    }
    let local = resolve_local_plugin(ctx, selector)?;
    let bare = is_bare_plugin_name(selector);
    if let Some(plugin) = local
        && !bare
    {
        return Ok(ResolvedApplyPluginSource::Local {
            plugin_id: plugin.id,
        });
    }
    if bare {
        return resolve_bare(ctx, selector, can_prompt, catalog);
    }
    if !is_published_selector(selector) {
        return Err(not_found(
            selector,
            &[
                "ht plugin list --search <query> --remote-only",
                "ht plugin pull org/catalog/name",
                "ht plugin list",
            ],
        ));
    }
    installed(selector, catalog)
}
