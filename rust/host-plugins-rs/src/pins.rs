//! `src/plugins/types.ts` `PluginInstall` and `src/plugins/host-plugin-pins.ts`.

use crate::js::{self, JsError};
use crate::manifest::parse_plugin_ref;
use serde_json::{Map, Value, json};

/// `PluginInstall["metadata"]`. Fields keep whatever JSON the manifest held.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PluginMetadata {
    pub description: Option<Value>,
    pub repository: Option<Value>,
    pub homepage: Option<Value>,
}

impl PluginMetadata {
    /// The three fields of a parsed manifest.
    pub fn from_manifest(manifest: &Map<String, Value>) -> Self {
        Self {
            description: manifest.get("description").cloned(),
            repository: manifest.get("repository").cloned(),
            homepage: manifest.get("homepage").cloned(),
        }
    }

    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        for (key, value) in [
            ("description", &self.description),
            ("repository", &self.repository),
            ("homepage", &self.homepage),
        ] {
            if let Some(value) = value {
                out.insert(key.to_owned(), value.clone());
            }
        }
        Value::Object(out)
    }
}

/// `PluginInstall`. `None` is `undefined`; `name`, `version` and `scope` keep
/// whatever JSON the host file held.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginInstall {
    pub reference: String,
    pub platform_id: &'static str,
    pub name: Value,
    pub version: Option<Value>,
    pub version_source: &'static str,
    pub scope: Option<Value>,
    pub enabled: bool,
    pub install_path: Option<String>,
    pub metadata: Option<PluginMetadata>,
}

impl PluginInstall {
    /// The row as `JSON.stringify` sees it.
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("ref".into(), json!(self.reference));
        out.insert("platformId".into(), json!(self.platform_id));
        out.insert("name".into(), self.name.clone());
        if let Some(version) = &self.version {
            out.insert("version".into(), version.clone());
        }
        out.insert("versionSource".into(), json!(self.version_source));
        if let Some(scope) = &self.scope {
            out.insert("scope".into(), scope.clone());
        }
        out.insert("enabled".into(), json!(self.enabled));
        if let Some(path) = &self.install_path {
            out.insert("installPath".into(), json!(path));
        }
        if let Some(metadata) = &self.metadata {
            out.insert("metadata".into(), metadata.to_json());
        }
        Value::Object(out)
    }

    fn scope_is_user(&self) -> bool {
        self.scope.as_ref().and_then(Value::as_str) == Some("user")
    }
}

/// `hasInstallPath`: an install path that exists (an empty path never does).
pub fn has_install_path(install: &PluginInstall) -> bool {
    install.install_path.as_deref().is_some_and(js::exists)
}

/// `pluginInstallToPinInput`: the `ResourceCreateInput` of a plugin pin.
pub fn plugin_install_to_pin_input(
    install: &PluginInstall,
    source: &str,
) -> Result<Value, JsError> {
    let (name, marketplace) = parse_plugin_ref(&install.reference);
    let remote = !marketplace.is_empty() && marketplace != "local";
    let mut metadata = Map::new();
    metadata.insert(
        "source_kind".into(),
        json!(if remote { "marketplace" } else { "local" }),
    );
    if remote {
        metadata.insert("marketplace_name".into(), json!(marketplace));
    }
    if let Some(version) = install
        .version
        .as_ref()
        .filter(|v| emit_rs::js::truthy(v) && v.as_str() != Some("unknown"))
    {
        metadata.insert("resolved_version".into(), version.clone());
    }
    metadata.insert("sync_status".into(), json!("never_synced"));
    metadata.insert("portable".into(), json!("reference"));
    let description = match install
        .metadata
        .as_ref()
        .and_then(|m| m.description.as_ref())
    {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(emit_rs::js::trim(s).to_owned()),
        Some(_) => {
            return Err(JsError::type_error(
                "install.metadata?.description?.trim is not a function".to_owned(),
            ));
        }
    }
    .filter(|d| !d.is_empty())
    .unwrap_or_else(|| format!("Plugin pin: {}", install.reference));
    let pin_name = if emit_rs::js::truthy(&install.name) {
        install.name.clone()
    } else {
        json!(name)
    };
    Ok(json!({
        "type": "plugin",
        "name": pin_name,
        "namespace": marketplace,
        "description": description,
        "content": "{}",
        "metadata": metadata,
        "source": source,
        "origin_kind": if remote { "marketplace_link" } else { "manual" },
        "origin_ref": install.reference,
    }))
}

/// `preferPluginInstall`: enabled first, then user scope; otherwise keep the current row.
pub fn prefer_plugin_install(current: Option<&PluginInstall>, candidate: &PluginInstall) -> bool {
    let Some(current) = current else {
        return true;
    };
    if candidate.enabled != current.enabled {
        return candidate.enabled;
    }
    candidate.scope_is_user() && !current.scope_is_user()
}

/// `dedupePluginInstalls`: one row per ref, sorted by `localeCompare` of the refs.
pub fn dedupe_plugin_installs(installs: &[PluginInstall]) -> Vec<PluginInstall> {
    let mut by_ref: Vec<PluginInstall> = Vec::new();
    for install in installs {
        let at = by_ref
            .iter()
            .position(|row| row.reference == install.reference);
        if prefer_plugin_install(at.map(|i| &by_ref[i]), install) {
            match at {
                Some(i) => by_ref[i] = install.clone(),
                None => by_ref.push(install.clone()),
            }
        }
    }
    by_ref.sort_by(|a, b| collate_rs::locale_compare(&a.reference, &b.reference));
    by_ref
}
