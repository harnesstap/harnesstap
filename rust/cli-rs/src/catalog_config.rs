//! The `catalog` part of the user's `config.jsonc` (`src/config/catalog.ts`): the catalogs a user
//! connected to read from and registered to publish to. The file is the user's own.

use collate_rs::locale_compare;
use emit_rs::js::{to_string, trim};
use serde_json::{Map, Value, json};

/// `DEFAULT_CATALOG_ORG_SLUG`.
pub const DEFAULT_ORG: &str = "harnesstap-cloud";
/// `OPEN_CATALOG_ORG_ALIASES`.
pub const OPEN_ORGS: [&str; 2] = [DEFAULT_ORG, "harnessdeck-cloud"];
const DEFAULT_BASE_URL: &str = "https://harnesstap.com";
const INVALID_PUBLISH_SELECTOR: &str =
    "Invalid catalog selector. Use org/catalog (e.g. acme/internal) or account@org/catalog.";

/// `RegisteredCatalog`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisteredCatalog {
    pub org: String,
    pub catalog: String,
    pub account: Option<String>,
}

impl RegisteredCatalog {
    /// `publishCatalogKey`: two entries with the same key are the same catalog.
    pub fn same(&self, other: &Self) -> bool {
        (&self.org, &self.catalog) == (&other.org, &other.catalog)
    }

    /// `formatPublishCatalogSelector`.
    pub fn selector(&self) -> String {
        let base = format!("{}/{}", self.org, self.catalog);
        match &self.account {
            Some(account) => format!("{account}@{base}"),
            None => base,
        }
    }

    pub fn to_value(&self) -> Value {
        let mut out = json!({ "org": self.org, "catalog": self.catalog });
        if let Some(account) = &self.account {
            out["account"] = json!(account);
        }
        out
    }
}

/// `CatalogSettings`.
#[derive(Clone, Debug)]
pub struct CatalogSettings {
    pub cloud_base_url: String,
    pub connected_orgs: Vec<String>,
    pub connected_plugins: Vec<String>,
    pub public_catalog: bool,
    pub registered: Vec<RegisteredCatalog>,
}

impl Default for CatalogSettings {
    fn default() -> Self {
        CatalogSettings {
            cloud_base_url: DEFAULT_BASE_URL.into(),
            connected_orgs: Vec::new(),
            connected_plugins: Vec::new(),
            public_catalog: true,
            registered: Vec::new(),
        }
    }
}

/// `normalizeOrgSlug` and `normalizeCatalogSlug`.
pub fn slug(text: &str) -> String {
    trim(text).to_lowercase()
}

/// `normalizeSelector`.
pub fn plugin_selector(selector: &str) -> Result<String, String> {
    let parts: Vec<&str> = trim(selector)
        .split('/')
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() == 3 {
        Ok(parts.join("/"))
    } else {
        Err(format!(
            "Invalid plugin selector: {selector}. Use org/catalog/plugin."
        ))
    }
}

/// `parsePublishCatalogSelector`.
pub fn parse_publish_selector(selector: &str) -> Result<RegisteredCatalog, String> {
    let trimmed = trim(selector);
    let mut account = None;
    let mut path = trimmed;
    if let Some(at) = trimmed.find('@').filter(|&at| at > 0) {
        let (before, after) = (&trimmed[..at], &trimmed[at + 1..]);
        if !before.contains('/') && after.contains('/') {
            account = Some(trim(before).to_string()).filter(|a| !a.is_empty());
            path = after;
        }
    }
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let [org, catalog] = parts[..] else {
        return Err(INVALID_PUBLISH_SELECTOR.into());
    };
    Ok(RegisteredCatalog {
        org: slug(org),
        catalog: slug(catalog),
        account,
    })
}

/// `{ ...parsePublishCatalogSelector(selector), account }`, then parsed again from its text, as
/// `registerPublishCatalog` gets it.
pub fn parse_with_account(
    selector: &str,
    account: Option<&str>,
) -> Result<RegisteredCatalog, String> {
    let mut parsed = parse_publish_selector(selector)?;
    if let Some(account) = account.map(trim).filter(|a| !a.is_empty()) {
        parsed.account = Some(account.to_owned());
    }
    parse_publish_selector(&parsed.selector())
}

fn unique(items: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

/// `sortRegisteredCatalogs`.
fn sort_registered(catalogs: &mut [RegisteredCatalog]) {
    catalogs.sort_by(|a, b| {
        locale_compare(&a.org, &b.org).then_with(|| locale_compare(&a.catalog, &b.catalog))
    });
}

/// The settings file: its settings, and what else it holds.
pub struct CatalogConfig {
    path: String,
    record: Map<String, Value>,
    pub settings: CatalogSettings,
}

impl CatalogConfig {
    /// `loadCatalogSettings`. `None` for a file whose root is a list or a text, which the
    /// original spreads into the object it saves.
    pub fn load(harnesstap_dir: &str) -> Option<Self> {
        let at = |name: &str| db_rs::paths::posix_join(&[harnesstap_dir, name]);
        let exists = |path: &str| std::path::Path::new(path).exists();
        let mut path = at("config.jsonc");
        if !exists(&path) && exists(&at("config.json")) {
            path = at("config.json");
        }
        let root = std::fs::read(&path)
            .ok()
            .and_then(|bytes| settings_rs::parse_jsonc(&String::from_utf8_lossy(&bytes)).ok());
        let record = match root {
            Some(Value::Object(record)) => record,
            Some(Value::Array(_) | Value::String(_)) => return None,
            _ => Map::new(),
        };
        let settings = read_settings(record.get("catalog")).unwrap_or_default();
        Some(CatalogConfig {
            path,
            record,
            settings,
        })
    }

    /// `saveCatalogSettings`.
    pub fn save(&self) -> std::io::Result<()> {
        let s = &self.settings;
        let registered: Vec<Value> = s
            .registered
            .iter()
            .map(RegisteredCatalog::to_value)
            .collect();
        let mut record = self.record.clone();
        record.insert(
            "catalog".into(),
            json!({
                "cloudBaseUrl": s.cloud_base_url,
                "connectedOrgs": s.connected_orgs,
                "connectedPlugins": s.connected_plugins,
                "publicCatalog": s.public_catalog,
                "registered": registered,
            }),
        );
        let text = emit_rs::json::stringify(&Value::Object(record), "  ");
        std::fs::write(&self.path, format!("{text}\n"))
    }

    /// The path [`CatalogConfig::save`] writes.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// `registerPublishCatalog`: the entry, whether it is new and whether there is one to save.
    pub fn register(&mut self, parsed: RegisteredCatalog) -> (RegisteredCatalog, bool, bool) {
        let registered = &mut self.settings.registered;
        if let Some(existing) = registered.iter_mut().find(|c| c.same(&parsed)) {
            let adds_account = parsed.account.is_some() && existing.account.is_none();
            if adds_account {
                existing.account = parsed.account;
            }
            return (existing.clone(), false, adds_account);
        }
        registered.push(parsed.clone());
        sort_registered(registered);
        (parsed, true, true)
    }

    /// `isSelectorInCatalogScope` in `resolveCatalogScope()`. As in the original, a connected
    /// plugin of a `default` catalog is not found here.
    pub fn in_scope(&self, org: &str, catalog: &str, plugin: &str) -> bool {
        let org = slug(org);
        let s = &self.settings;
        if OPEN_ORGS.contains(&org.as_str()) || s.connected_orgs.iter().any(|o| slug(o) == org) {
            return true;
        }
        let catalog = Some(trim(catalog)).filter(|c| !c.is_empty());
        let catalog = catalog.unwrap_or("default");
        let wanted = format!("{org}/{catalog}/{}", trim(plugin));
        catalog != "default"
            && s.connected_plugins
                .iter()
                .any(|p| plugin_selector(p).is_ok_and(|p| p == wanted))
    }

    /// `resolveCloudBaseUrl`.
    pub fn base_url(&self, given: Option<&str>, env: Option<&str>) -> String {
        [given, env]
            .into_iter()
            .flatten()
            .find(|url| !trim(url).is_empty())
            .unwrap_or(&self.settings.cloud_base_url)
            .trim_end_matches('/')
            .to_owned()
    }
}

/// The `catalog` value as `loadCatalogSettings` reads it; `None` where it falls back on every
/// default (a connected plugin that is not `org/catalog/plugin`).
fn read_settings(catalog: Option<&Value>) -> Option<CatalogSettings> {
    let get = |key: &str| catalog.and_then(|c| c.get(key));
    let list = |key: &str| {
        get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let mut connected_orgs = unique(
        list("connectedOrgs")
            .iter()
            .map(|org| slug(&to_string(org)))
            .filter(|org| !org.is_empty())
            .collect(),
    );
    connected_orgs.retain(|org| org != DEFAULT_ORG);
    let connected_plugins = list("connectedPlugins")
        .iter()
        .map(|selector| plugin_selector(&to_string(selector)).ok())
        .collect::<Option<Vec<_>>>()?;
    let mut sorted: Vec<RegisteredCatalog> = list("registered")
        .iter()
        .filter_map(|entry| {
            let text = |key: &str| entry.get(key).and_then(Value::as_str);
            Some(RegisteredCatalog {
                org: slug(text("org")?),
                catalog: slug(text("catalog")?),
                account: text("account")
                    .map(|a| trim(a).to_owned())
                    .filter(|a| !a.is_empty()),
            })
        })
        .collect();
    sort_registered(&mut sorted);
    let mut registered: Vec<RegisteredCatalog> = Vec::new();
    for entry in sorted {
        if !registered.iter().any(|seen| seen.same(&entry)) {
            registered.push(entry);
        }
    }
    Some(CatalogSettings {
        cloud_base_url: get("cloudBaseUrl")
            .and_then(Value::as_str)
            .filter(|url| !trim(url).is_empty())
            .map_or(DEFAULT_BASE_URL, |url| url.trim_end_matches('/'))
            .to_owned(),
        connected_orgs,
        connected_plugins: unique(connected_plugins),
        public_catalog: get("publicCatalog")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        registered,
    })
}

/// `formatCatalogScopeLabel(resolveCatalogScope())`.
pub fn scope_label(settings: &CatalogSettings) -> String {
    let orgs = OPEN_ORGS.iter().map(|org| (*org).to_owned());
    let mut extras = unique(
        orgs.chain(settings.connected_orgs.iter().cloned())
            .collect(),
    );
    extras.retain(|org| org != DEFAULT_ORG);
    extras.extend(settings.connected_plugins.iter().cloned());
    format!("{DEFAULT_ORG} + {}", extras.join(", "))
}
