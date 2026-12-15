//! What the catalog lookups read from the run before they reach the network
//! (`resolveCatalogAccess` in `src/services/catalog-client.ts`, `resolveCatalogScope` and
//! `isPublicCatalogEnabled` in `src/config/catalog.ts`), for the lookups `cloud_rs` answers:
//! no `cloud-accounts.json` (`ensureCloudAccountAccess` may refresh a token and rewrite it) and
//! no `catalog` settings in the config (registered catalogs, connected orgs or plugins, a base
//! URL, `publicCatalog`).

use std::path::Path;

use emit_rs::js::trim;

/// The catalog scope with the default settings and no account.
pub struct Catalog {
    /// `resolveCloudBaseUrl(base_url)`.
    pub base_url: String,
    /// `isPublicCatalogEnabled()`.
    pub public: bool,
}

/// `None` when the run has an accounts file or catalog settings.
pub fn catalog(
    env: &dyn Fn(&str) -> Option<String>,
    harnesstap_dir: &str,
    base_url: Option<&str>,
) -> Option<Catalog> {
    if Path::new(harnesstap_dir)
        .join("cloud-accounts.json")
        .exists()
    {
        return None;
    }
    // loadCatalogSettings falls back to its defaults when the file is missing or unreadable.
    let config = std::fs::read_to_string(settings_rs::settings_path(harnesstap_dir))
        .ok()
        .and_then(|text| settings_rs::parse_jsonc(&text).ok());
    if config.is_some_and(|c| c.get("catalog").is_some_and(|v| !v.is_null())) {
        return None;
    }
    let public = env("HARNESSTAP_PUBLIC_CATALOG")
        .map(|v| trim(&v).to_lowercase())
        .is_none_or(|v| !matches!(v.as_str(), "0" | "false" | "no"));
    Some(Catalog {
        base_url: cloud_rs::resolve_cloud_base_url(
            base_url,
            env("HARNESSTAP_CLOUD_URL").as_deref(),
        ),
        public,
    })
}

impl Catalog {
    /// The public client's `listPlugins` of `listPluginsInScope({ q: name, limit: 100, sort:
    /// "name" })`, the lookup of `resolveBareNameFromCatalog`, when it is refused before any
    /// connection: the error it throws. `None` when the request would go out.
    pub fn bare_name_lookup(&self, name: &str) -> Option<String> {
        let url = cloud_rs::public_plugins_url(
            &self.base_url,
            &cloud_rs::ListOptions {
                q: Some(name),
                limit: Some(100),
                sort: Some("name"),
                orgs: &cloud_rs::OPEN_CATALOG_ORG_ALIASES,
                ..Default::default()
            },
        );
        cloud_rs::fetch_refused(&url)
    }

    /// `downloadCatalogPackage`'s scope check with no account (`isSelectorInCatalogScope` over
    /// the default scope, which holds only the open catalog orgs): the `formatOutOfScopeMessage`
    /// error it throws before any request. `None` for an org in scope (the download goes out).
    pub fn out_of_scope(&self, org: &str, catalog: &str, name: &str) -> Option<String> {
        let normalized = trim(org).to_lowercase();
        if cloud_rs::OPEN_CATALOG_ORG_ALIASES.contains(&normalized.as_str()) {
            return None;
        }
        // formatPublishedSelector
        let selector = if catalog == "default" {
            format!("{org}/{name}")
        } else {
            format!("{org}/{catalog}/{name}")
        };
        Some(format!(
            "Plugin {selector} is not in your catalog scope.\nConnect the org: ht plugin catalog connect org <slug>\nConnect one lib: ht plugin catalog connect plugin {selector}"
        ))
    }

    /// `downloadCatalogPackage` with no account: the scope check's error, else the public
    /// client's `downloadPackage` when it is refused before any connection. `None` when the
    /// download would go out.
    pub fn download_refused(
        &self,
        org: &str,
        catalog: &str,
        name: &str,
        version: Option<&str>,
    ) -> Option<String> {
        self.out_of_scope(org, catalog, name).or_else(|| {
            cloud_rs::fetch_refused(&cloud_rs::public_package_url(
                &self.base_url,
                org,
                catalog,
                name,
                version.unwrap_or("latest"),
            ))
        })
    }
}

/// `isBareInstallSelector` (`src/services/plugin-bare-name-resolve.ts`).
pub fn is_bare_install_selector(selector: &str) -> bool {
    use crate::plugin_apply_source::{is_plugin_export_file_path, is_plugin_url};
    !is_plugin_url(selector) && !is_plugin_export_file_path(selector) && !selector.contains('/')
}

/// `resolveInstallSelector(selector, { account, baseUrl })` with no `--org`, `--catalog` or
/// `--version`, when it ends in `resolveBareNameFromCatalog`'s refused lookup: the error it
/// throws. `None` for every other outcome (a published selector, the public catalog off, a
/// selector that does not parse, a request that would go out).
pub fn install_selector_refused(catalog: &Catalog, selector: &str) -> Option<String> {
    if !is_bare_install_selector(selector) || !catalog.public {
        return None;
    }
    match plugin_model_rs::resolve::parse_plugin_selector(selector).ok()? {
        plugin_model_rs::resolve::ParsedPluginSelector::Local { name, .. } => {
            catalog.bare_name_lookup(&name)
        }
        _ => None,
    }
}
