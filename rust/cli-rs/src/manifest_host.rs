//! What `apm.yml` asks for while its plugin is built: git packages, servers of the MCP registry,
//! environments and a profile (`apm-git-resolve.ts`, `mcp-registry-resolve.ts` and
//! `project-config-use.ts` in `src/services`).

use agent_rs::{apm_fetch, project_use};
use apm_import_rs::git_import::{PluginSourceScanner, ResourceInput, ScannedPluginSource};
use apm_import_rs::graph::{ApmGraphHost, FetchedApmGit};
use apm_import_rs::project_plugin::{ProfilePullOptions, ProjectPluginHost, ResolvedMcpDependency};
use apm_import_rs::{ApmError, Result};
use apm_rs::dependencies::{McpTransport, ParsedApmDependency, ParsedMcpDependency};
use apm_rs::project_config::{ProjectProfileEntry, ResolvedProjectConfig};
use cloud_rs::client::{Method, Request, send};
use db_rs::paths::Env;
use host_plugins_rs::install_root::is_plugin_install_root;
use lockfile_rs::Lockfile;
use serde_json::{Map, Value, json};

use crate::mcp_registry::{parse_server, server_metadata};

/// Installs a profile of a catalog: the id of its plugin.
pub type Pull<'a> = &'a dyn Fn(&str) -> std::result::Result<String, String>;

pub struct ManifestHost<'a> {
    pub env: &'a dyn Env,
    pub mctx: &'a models_rs::Ctx<'a>,
    /// Without it a profile the library does not hold is an error.
    pub pull: Option<Pull<'a>>,
}

fn thrown(message: String) -> ApmError {
    ApmError::new("Error", message)
}

impl PluginSourceScanner for ManifestHost<'_> {
    fn is_plugin_install_root(&self, source_path: &str) -> bool {
        is_plugin_install_root(source_path) == Ok(true)
    }

    fn scan_plugin_source(
        &self,
        mctx: &models_rs::Ctx,
        source_path: &str,
    ) -> Result<ScannedPluginSource> {
        let scanned = apm_fetch::scan(mctx, source_path).map_err(thrown)?;
        let resources = scanned.resources.into_iter().map(|r| ResourceInput {
            resource_type: r.resource_type,
            name: r.name,
            namespace: Some(r.namespace).filter(|n| !n.is_empty()),
            description: r.description,
            content: r.content,
            metadata: r.metadata,
            source: r.source,
        });
        Ok(ScannedPluginSource {
            name: scanned.name,
            version: scanned.version,
            resources: resources.collect(),
        })
    }
}

impl ApmGraphHost for ManifestHost<'_> {
    fn fetch_git(
        &self,
        dependency: &ParsedApmDependency,
        harnesstap_dir: &str,
        update: bool,
        lock: Option<&Lockfile>,
    ) -> Result<FetchedApmGit> {
        apm_fetch::fetch(
            self.env,
            self.mctx,
            dependency,
            harnesstap_dir,
            update,
            lock,
        )
        .map(|(resolution, checkout_root)| FetchedApmGit {
            resolution,
            checkout_root,
        })
        .map_err(|message| ApmError::new("ApmGitResolveError", message))
    }
}

impl ProjectPluginHost for ManifestHost<'_> {
    fn resolve_mcp_dependencies(
        &self,
        deps: &[ParsedMcpDependency],
    ) -> Result<Vec<ResolvedMcpDependency>> {
        let resolve = |dep: &ParsedMcpDependency| {
            let metadata = if mcp_dependency_needs_registry(dep) {
                let identity = dep.registry_id.as_deref().unwrap_or_default();
                registry_metadata(self.env, identity)
                    .map_err(|message| ApmError::new("McpRegistryError", message))?
            } else {
                metadata_from_inline(dep)
            };
            Ok(ResolvedMcpDependency {
                name: dep.name.clone(),
                registry_id: dep.registry_id.clone(),
                metadata,
            })
        };
        deps.iter().map(resolve).collect()
    }

    fn import_project_config_environments(
        &self,
        mctx: &models_rs::Ctx,
        config: &ResolvedProjectConfig,
    ) -> Result<()> {
        project_use::import_environments(mctx, &config.config).map_err(thrown)
    }

    fn resolve_project_profile_plugin_name(
        &self,
        mctx: &models_rs::Ctx,
        config: &ResolvedProjectConfig,
        entry: &ProjectProfileEntry,
        options: ProfilePullOptions,
    ) -> Result<String> {
        let pull = self.pull.filter(|_| options.pull);
        project_use::profile_plugin(mctx, config, entry, pull).map_err(thrown)
    }
}

/// `registryGet(url)`: the payload, or the message of the error it throws.
pub(crate) fn registry_get(env: &dyn Env, url: &str) -> std::result::Result<Value, String> {
    let request = Request {
        accept: Some("application/json"),
        third_party: true,
        user_agent: "harnesstap",
        ..Request::new(Method::Get, url)
    };
    let version = crate::package_version();
    let answer = send(&request, &version, &|name| env.var(name))?;
    if answer.status == 404 {
        return Err(format!("MCP registry server not found ({url})"));
    }
    if !answer.ok() {
        let status = answer.status_line();
        return Err(format!("MCP registry request failed ({status}): {url}"));
    }
    let invalid = || format!("MCP registry returned invalid JSON: {url}");
    answer.json().ok_or_else(invalid)
}

/// How to run the server `identity` of the registry.
fn registry_metadata(env: &dyn Env, identity: &str) -> std::result::Result<Value, String> {
    let base = cloud_rs::mcp_registry_base_url(env.var("HARNESSTAP_MCP_REGISTRY_URL").as_deref());
    let payload = registry_get(env, &cloud_rs::mcp_registry_server_url(&base, identity))?;
    let server = parse_server(&payload).ok_or_else(|| {
        format!("MCP registry returned an unusable server document for {identity}")
    })?;
    server_metadata(&server).map(Value::Object)
}

/// `mcpDependencyNeedsRegistry(dep)` (`mcp-registry-resolve.ts`).
pub fn mcp_dependency_needs_registry(dep: &ParsedMcpDependency) -> bool {
    let set = |v: &Option<String>| v.as_deref().is_some_and(|s| !s.is_empty());
    !dep.self_defined && !set(&dep.command) && !set(&dep.url) && set(&dep.registry_id)
}

/// `metadataFromInline(dep)` (`mcp-registry-resolve.ts`): the keys in its order, `command` and
/// `url` only when not empty.
pub fn metadata_from_inline(dep: &ParsedMcpDependency) -> Value {
    let text = |v: &Option<String>| v.clone().filter(|s| !s.is_empty());
    let pairs = |v: &[(String, String)]| {
        Value::Object(
            v.iter()
                .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                .collect(),
        )
    };
    let transport = match dep.transport {
        Some(McpTransport::Stdio) => "stdio",
        Some(McpTransport::Http) => "http",
        None if text(&dep.url).is_some() => "http",
        None => "stdio",
    };
    let mut metadata = Map::new();
    metadata.insert("transport".into(), json!(transport));
    if let Some(command) = text(&dep.command) {
        metadata.insert("command".into(), json!(command));
    }
    if let Some(args) = &dep.args {
        metadata.insert("args".into(), json!(args));
    }
    if let Some(url) = text(&dep.url) {
        metadata.insert("url".into(), json!(url));
    }
    if let Some(env) = &dep.env {
        metadata.insert("env".into(), pairs(env));
    }
    if let Some(headers) = &dep.headers {
        metadata.insert("headers".into(), pairs(headers));
    }
    Value::Object(metadata)
}
