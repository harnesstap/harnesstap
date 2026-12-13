//! The port of `src/services/plugin-apply-source.ts`, local half: which plugin an apply
//! selector names, from the local library or a plugin export path, and a bare name's catalog
//! lookup (`resolveBareNameFromCatalog`) when it is refused before any connection, and a published
//! selector whose org is out of the catalog scope (refused by `downloadCatalogPackage` before
//! any request). What reaches the network (a plugin URL, a catalog lookup or install) or would
//! prompt is held.

use apm_bundle_rs::{
    is_ap_envelope_path, is_plugin_package_directory, is_zip_bundle_path,
    looks_like_filesystem_path,
};
use models_rs::Ctx;

use crate::catalog::Catalog;
use plugin_model_rs::resolve::{ParsedPluginSelector, parse_plugin_selector};
use plugin_model_rs::{
    Plugin, format_published_plugin_selector, get_plugin, get_plugin_by_catalog_version,
    get_plugin_by_name, get_plugin_by_published_identity, list_latest_published_plugins_by_slug,
    resolve_plugin_selector,
};
use resolve_rs::plugin_constraints::satisfies_constraint;

/// `ResolvedApplyPluginSource`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedApplyPluginSource {
    Local { plugin_id: String },
    PluginExport { path: String },
}

/// What the original throws, or a held case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceError {
    /// `PluginResolveError(message, hints)`.
    Resolve { message: String, hints: Vec<String> },
    /// Any other error, by message.
    Thrown(String),
    /// A catalog lookup refused before any connection, by the message it throws.
    Refused(String),
    /// `Held: …`: the original goes on to the network or a prompt.
    Held(String),
}

fn not_found(selector: &str, hints: &[&str]) -> SourceError {
    SourceError::Resolve {
        message: format!("Plugin not found: {selector}"),
        hints: hints.iter().map(|h| (*h).to_owned()).collect(),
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
    catalog: Option<&Catalog>,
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
    // resolveBareNameFromCatalog, up to its lookup.
    let lookup = || held(selector, "looks the name up in the plugin catalog");
    let Some(catalog) = catalog else {
        return Err(lookup());
    };
    if !catalog.public {
        return Err(not_found(
            selector,
            &[
                "Enable catalog.publicCatalog in ~/.harnesstap/config.jsonc",
                "Or use a published selector: org/catalog/slug",
            ],
        ));
    }
    Err(catalog
        .bare_name_lookup(&name)
        .map_or_else(lookup, SourceError::Refused))
}

/// `resolveApplyPluginSource`. `can_prompt` is `shouldUseWizard({ interactive: options.interactive
/// ?? true, noInteractive, format, missingRequiredArgs: false })`, asked only when two installed
/// published plugins match a bare name. `catalog` answers a bare name's refused catalog lookup;
/// without it the lookup is held.
pub fn resolve_apply_plugin_source(
    ctx: &Ctx,
    selector: &str,
    can_prompt: bool,
    catalog: Option<&Catalog>,
) -> Result<ResolvedApplyPluginSource, SourceError> {
    if is_plugin_url(selector) {
        return Err(held(selector, "downloads the plugin export"));
    }
    if is_plugin_export_file_path(selector) {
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
    // installPluginFromCatalog: assertInstallPluginNameAvailable, then downloadCatalogPackage,
    // which refuses an org out of scope before any request when there is no account.
    let installs = || held(selector, "installs the plugin from the catalog");
    let (
        Some(scope),
        Ok(ParsedPluginSelector::Published {
            org, catalog, name, ..
        }),
    ) = (catalog, parse_plugin_selector(selector))
    else {
        return Err(installs());
    };
    if get_plugin(ctx, &name)
        .map_err(SourceError::Thrown)?
        .is_some()
    {
        return Err(installs());
    }
    Err(scope
        .out_of_scope(&org, &catalog, &name)
        .map_or_else(installs, SourceError::Thrown))
}
