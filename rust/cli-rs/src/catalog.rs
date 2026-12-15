//! What the catalog lookups read from the run before they reach the network
//! (`resolveCatalogAccess` in `src/services/catalog-client.ts`, `resolveCatalogScope` and
//! `isPublicCatalogEnabled` in `src/config/catalog.ts`), for the lookups `cloud_rs` answers:
//! no `cloud-accounts.json` (`ensureCloudAccountAccess` may refresh a token and rewrite it) and
//! no `catalog` settings in the config (registered catalogs, connected orgs or plugins, a base
//! URL, `publicCatalog`).

use std::cmp::Reverse;
use std::path::Path;

use emit_rs::js::trim;
use serde_json::Value;

use crate::Host;
use crate::actions::mcp::drives_terminal;
use crate::actions::resource::parse_iso_ms;
use crate::mcp_registry::names_proto;
use crate::plugin_apply_source::SourceError;

/// The `limit` of the bare-name lookup.
const LOOKUP_LIMIT: usize = 100;

/// The catalog scope with the default settings and no account.
pub struct Catalog<'a> {
    host: &'a dyn Host,
    /// `resolveCloudBaseUrl(base_url)`.
    pub base_url: String,
    /// `isPublicCatalogEnabled()`.
    pub public: bool,
}

/// `None` when the run has an accounts file or catalog settings.
pub fn catalog<'a>(
    host: &'a dyn Host,
    harnesstap_dir: &str,
    base_url: Option<&str>,
) -> Option<Catalog<'a>> {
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
    let public = host
        .var("HARNESSTAP_PUBLIC_CATALOG")
        .map(|v| trim(&v).to_lowercase())
        .is_none_or(|v| !matches!(v.as_str(), "0" | "false" | "no"));
    Some(Catalog {
        host,
        base_url: cloud_rs::resolve_cloud_base_url(
            base_url,
            host.var("HARNESSTAP_CLOUD_URL").as_deref(),
        ),
        public,
    })
}

impl Catalog<'_> {
    /// `resolveBareNameFromCatalog(selector)` with the public catalog on, where `name` is the
    /// parsed selector's: the error it throws when its lookup (`listPluginsInScope({ q: name,
    /// limit: 100, sort: "name" })`) is refused before any connection, or gets a page
    /// [`bare_name_error`] answers. `None` for the rest; nothing is sent on a terminal or when
    /// the original may prompt.
    pub fn bare_name_lookup(&self, selector: &str, name: &str) -> Option<SourceError> {
        let url = cloud_rs::public_plugins_url(
            &self.base_url,
            &cloud_rs::ListOptions {
                q: Some(name),
                limit: Some(LOOKUP_LIMIT as u32),
                sort: Some("name"),
                orgs: &cloud_rs::OPEN_CATALOG_ORG_ALIASES,
                ..Default::default()
            },
        );
        if let Some(message) = cloud_rs::fetch_refused(&url) {
            return Some(SourceError::Refused(message));
        }
        let host = self.host;
        if host.stdin_is_tty()
            || host.stdout_is_tty()
            || host.stderr_is_tty()
            || host.var("HARNESSTAP_FORCE_WIZARD").as_deref() == Some("1")
            || trim(name).is_empty()
            || !printable(selector)
        {
            return None;
        }
        // `cloudFetch`'s headers, and the User-Agent Node's fetch adds.
        let version = crate::package_version();
        let headers = [
            ("User-Agent", "node"),
            ("X-HarnessTap-CLI-Version", version.as_str()),
            ("X-HarnessTap-API-Version", "1"),
        ];
        let payload = cloud_rs::get_json(&url, &headers, &|name| host.var(name))?;
        bare_name_error(selector, name, &payload)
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

/// Whether text can be printed as the original does: no control, bidi or separator character
/// ([`drives_terminal`]: the catalog is not trusted) and no U+FFFD.
fn printable(text: &str) -> bool {
    !drives_terminal(text) && !text.contains('\u{fffd}')
}

/// A catalog row, as `normalizeCatalogPlugin` returns it.
struct Row<'a> {
    /// `catalogPluginKey`.
    key: String,
    slug: &'a str,
    name: &'a str,
    version: &'a str,
    updated_at: &'a str,
    /// `visibilityRank[visibility]`.
    visibility: usize,
}

/// `normalizeListResult` then `dedupeCatalogPlugins`: the installable rows of a page, one per
/// plugin. `None` when a row holds a type the original does not expect.
fn rows(payload: &Value) -> Option<Vec<Row<'_>>> {
    let mut rows: Vec<Row> = Vec::new();
    for plugin in payload.get("plugins")?.as_array()? {
        let plugin = plugin.as_object()?;
        // `plugin[key] ?? fallback`.
        let text = |key: &str, fallback| match plugin.get(key) {
            None | Some(Value::Null) => fallback,
            Some(value) => value.as_str(),
        };
        let org = text("orgSlug", None)?;
        let slug = text("slug", None)?;
        let catalog = text("catalogSlug", Some("default"))?;
        text("summary", Some(""))?;
        match plugin.get("tags") {
            None | Some(Value::Null) => {}
            Some(tags) if tags.as_array()?.iter().all(Value::is_string) => {}
            Some(_) => return None,
        }
        let visibility = text("visibility", Some("public"))?;
        let row = Row {
            key: format!("{org}/{catalog}/{slug}"),
            slug,
            name: text("name", Some(slug))?,
            version: text("latestVersion", Some(""))?,
            updated_at: text("updatedAt", Some(""))?,
            visibility: ["public", "shared", "organization"]
                .iter()
                .position(|v| *v == visibility)?,
        };
        if row.version.is_empty() {
            continue;
        }
        // A Map: the first row keeps its place, a more private one replaces it there.
        match rows.iter_mut().find(|kept| kept.key == row.key) {
            Some(kept) if row.visibility > kept.visibility => *kept = row,
            Some(_) => {}
            None => rows.push(row),
        }
    }
    Some(rows)
}

/// What `resolveBareNameFromCatalog(selector)` throws once the lookup of `name` returned
/// `payload`: no plugin has that slug or name, or several do and the run cannot prompt. `None`
/// for one match (the original downloads it), and where the original crashes or orders the
/// matches in a way not reproduced: more rows than the limit, an `updatedAt` not in
/// `toISOString`'s form, a tie only `localeCompare` breaks.
fn bare_name_error(selector: &str, name: &str, payload: &Value) -> Option<SourceError> {
    if names_proto(payload) {
        return None;
    }
    let rows = rows(payload)?;
    // The original ranks every row and cuts past the limit before it looks for exact matches.
    if rows.len() > LOOKUP_LIMIT {
        return None;
    }
    let query = trim(name).to_lowercase();
    // catalogSearchRank of an exact match, then compareUpdatedDesc.
    let mut matches = Vec::new();
    let mut dated = true;
    for row in &rows {
        let updated = match row.updated_at {
            "" => Some(0),
            date => parse_iso_ms(date),
        };
        // An invalid date is NaN to the comparator, which moves the rows around it too.
        dated &= updated.is_some();
        let slug = row.slug.to_lowercase();
        if slug == query || row.name.to_lowercase() == query {
            let rank = if slug == query {
                0
            } else if slug.starts_with(&query) {
                1
            } else {
                2
            };
            matches.push(((rank, Reverse(updated)), row));
        }
    }
    if matches.is_empty() {
        return Some(SourceError::Resolve {
            message: format!("Plugin not found: {selector}"),
            hints: vec![
                "ht plugin list --search <query> --remote-only".to_owned(),
                "ht plugin pull org/catalog/slug".to_owned(),
                "ht plugin list".to_owned(),
            ],
        });
    }
    if matches.len() == 1 || !dated {
        return None;
    }
    matches.sort_by_key(|(order, _)| *order);
    if matches
        .windows(2)
        .any(|pair| pair[0].0 == pair[1].0 && pair[0].1.slug != pair[1].1.slug)
    {
        return None;
    }
    // PluginAmbiguityError
    let mut message = format!("Ambiguous plugin name: {selector}");
    for (_, row) in &matches {
        let line = format!("{}@{}", row.key, row.version);
        if !printable(&line) {
            return None;
        }
        message.push_str(&format!("\n  {line}"));
    }
    Some(SourceError::Resolve {
        message,
        hints: vec!["Use a fully qualified selector: org/catalog/slug@version".to_owned()],
    })
}

/// `isBareInstallSelector` (`src/services/plugin-bare-name-resolve.ts`).
pub fn is_bare_install_selector(selector: &str) -> bool {
    use crate::plugin_apply_source::{is_plugin_export_file_path, is_plugin_url};
    !is_plugin_url(selector) && !is_plugin_export_file_path(selector) && !selector.contains('/')
}

/// `resolveInstallSelector(selector, { account, baseUrl })` with no `--org`, `--catalog` or
/// `--version`, when it ends in an error of [`Catalog::bare_name_lookup`]: its message and hints.
/// `None` for every other outcome (a published selector, the public catalog off, a selector
/// that does not parse, a lookup handed back).
pub fn install_selector_error(catalog: &Catalog, selector: &str) -> Option<(String, Vec<String>)> {
    if !is_bare_install_selector(selector) || !catalog.public {
        return None;
    }
    let plugin_model_rs::resolve::ParsedPluginSelector::Local { name, .. } =
        plugin_model_rs::resolve::parse_plugin_selector(selector).ok()?
    else {
        return None;
    };
    match catalog.bare_name_lookup(selector, &name)? {
        SourceError::Resolve { message, hints } => Some((message, hints)),
        SourceError::Refused(message) | SourceError::Thrown(message) => Some((message, Vec::new())),
        SourceError::Held(_) => None,
    }
}
