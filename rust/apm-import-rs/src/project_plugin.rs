//! `src/services/apm-project-plugin.ts`: builds the project plugin from
//! `apm.yml` (its dependencies, MCP servers and `.apm/` primitives) and picks
//! the selectors `apply` runs.
//!
//! The MCP registry lookup goes over the network, and importing the project's
//! environments and installing a catalog profile belong to
//! `project-config-use.ts` (TOML import, cloud install), so all three go
//! through [`ProjectPluginHost`].

use apm_rs::dependencies::{ParsedMcpDependency, SourceKind, is_filesystem_apm_dependency};
use apm_rs::project_config::{
    ProfileSource, ProjectProfileEntry, ResolvedProjectConfig, find_project_config,
    get_profile_entry,
};
use indexmap::IndexMap;
use lockfile_rs::ApmGitLockFields;
use models_rs::Ctx;
use models_rs::resource::{ConflictPolicy, UpsertResourceInput, UpsertResult, upsert_resource};
use plugin_model_rs::dependency::{AddDependencyOptions, add_dependency};
use plugin_model_rs::resolve::{ParsedPluginSelector, parse_plugin_selector};
use plugin_model_rs::{
    CreatePluginInput, Plugin, add_resource_to_plugin, create_plugin, get_plugin_by_name,
    get_plugin_resources, remove_resource_from_plugin, resolve_plugin_selector,
};
use serde_json::Value;

use crate::graph::{
    ApmGraphHost, ImportedApmPackage, MaterializeApmGraphResult, MaterializeOptions,
    git_dependency_key, materialize_apm_dependency_graph,
};
use crate::{ApmError, Result};

/// `ResolvedMcpDependency`: the parsed dependency's name and registry id with
/// the server metadata the registry gave.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedMcpDependency {
    pub name: String,
    pub registry_id: Option<String>,
    pub metadata: Value,
}

/// `resolveProjectProfilePluginName`'s options.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProfilePullOptions<'a> {
    pub pull: bool,
    pub account: Option<&'a str>,
    pub base_url: Option<&'a str>,
}

/// What the project plugin hands to code that is not ported, on top of the
/// graph's git fetch and scanner.
pub trait ProjectPluginHost: ApmGraphHost {
    /// `resolveMcpDependencies(deps)` (`mcp-registry-resolve.ts`, registry
    /// over the network).
    fn resolve_mcp_dependencies(
        &self,
        deps: &[ParsedMcpDependency],
    ) -> Result<Vec<ResolvedMcpDependency>>;
    /// `importProjectConfigEnvironments(config)` (`project-config-use.ts`).
    fn import_project_config_environments(
        &self,
        ctx: &Ctx,
        config: &ResolvedProjectConfig,
    ) -> Result<()>;
    /// `resolveProjectProfilePluginName(config, entry, options)`
    /// (`project-config-use.ts`, which can install from the cloud catalog).
    fn resolve_project_profile_plugin_name(
        &self,
        ctx: &Ctx,
        config: &ResolvedProjectConfig,
        entry: &ProjectProfileEntry,
        options: ProfilePullOptions,
    ) -> Result<String>;
}

fn is_profile_plugin(plugin: &Plugin) -> bool {
    plugin.tags.iter().any(|t| t == "profile")
}

/// `allocateApmProjectPluginName(preferred)`.
pub fn allocate_apm_project_plugin_name(ctx: &Ctx, preferred: &str) -> Result<String> {
    Ok(match get_plugin_by_name(ctx, preferred, None)? {
        Some(existing) if is_profile_plugin(&existing) => format!("{preferred}-project"),
        _ => preferred.to_owned(),
    })
}

fn ensure_project_plugin(
    ctx: &Ctx,
    name: &str,
    version: &str,
    description: String,
) -> Result<Plugin> {
    if let Some(existing) = get_plugin_by_name(ctx, name, None)? {
        for resource in get_plugin_resources(ctx, &existing.id)? {
            remove_resource_from_plugin(ctx, &existing.id, &resource.resource.id)?;
        }
        return Ok(existing);
    }
    Ok(create_plugin(
        ctx,
        &CreatePluginInput {
            name: name.to_owned(),
            version: Some(version.to_owned()),
            description: Some(description),
            ..CreatePluginInput::default()
        },
    )?)
}

fn upsert_and_attach(ctx: &Ctx, plugin_id: &str, input: &UpsertResourceInput) -> Result<()> {
    let saved = match upsert_resource(ctx, input, Some(ConflictPolicy::Overwrite), None)? {
        UpsertResult::Skipped { existing } => existing,
        UpsertResult::Created { resource }
        | UpsertResult::Unchanged { resource }
        | UpsertResult::Updated { resource } => resource,
    };
    add_resource_to_plugin(ctx, plugin_id, &saved.id, None)?;
    Ok(())
}

/// `config.apm_name ?? "apm"`. A config from `findProjectConfig` always has a
/// name (`apm.yml` requires one), so the fallbacks here and in
/// `materialize_apm_project_plugin` only matter for hand-built configs.
fn apm_namespace(config: &ResolvedProjectConfig) -> String {
    config
        .config
        .apm_name
        .clone()
        .unwrap_or_else(|| "apm".to_owned())
}

fn attach_mcp_servers(
    ctx: &Ctx,
    host: &dyn ProjectPluginHost,
    plugin_id: &str,
    config: &ResolvedProjectConfig,
) -> Result<()> {
    let namespace = apm_namespace(config);
    for mcp in host.resolve_mcp_dependencies(&config.mcp_dependencies)? {
        upsert_and_attach(
            ctx,
            plugin_id,
            &UpsertResourceInput {
                resource_type: "mcp_server".to_owned(),
                name: mcp.name.clone(),
                namespace: namespace.clone(),
                description: mcp.registry_id.clone().unwrap_or_default(),
                content: String::new(),
                metadata: mcp.metadata.clone(),
                source: "apm.yml".to_owned(),
                origin_kind: "manual".to_owned(),
                origin_ref: mcp
                    .registry_id
                    .clone()
                    .unwrap_or_else(|| format!("apm.yml#mcp:{}", mcp.name)),
            },
        )?;
    }
    Ok(())
}

fn attach_overlay_primitives(
    ctx: &Ctx,
    plugin_id: &str,
    config: &ResolvedProjectConfig,
) -> Result<()> {
    let Some(overlay) = &config.overlay else {
        return Ok(());
    };
    let namespace = apm_namespace(config);
    for primitive in &overlay.primitives {
        upsert_and_attach(
            ctx,
            plugin_id,
            &UpsertResourceInput {
                resource_type: primitive.resource_type.to_owned(),
                name: primitive.name.clone(),
                namespace: namespace.clone(),
                description: primitive.description.clone(),
                content: primitive.content.clone(),
                metadata: primitive.metadata.to_json(),
                source: primitive.source_relative.clone(),
                origin_kind: "local_snapshot".to_owned(),
                origin_ref: primitive.source_relative.clone(),
            },
        )?;
    }
    Ok(())
}

/// `materializeApmProjectPlugin(config, importedGit)`: returns the plugin
/// name.
pub fn materialize_apm_project_plugin(
    ctx: &Ctx,
    host: &dyn ProjectPluginHost,
    config: &ResolvedProjectConfig,
    imported_git: &IndexMap<String, ImportedApmPackage>,
) -> Result<String> {
    let preferred = config
        .config
        .apm_name
        .clone()
        .unwrap_or_else(|| "apm-project".to_owned());
    let name = allocate_apm_project_plugin_name(ctx, &preferred)?;
    let plugin = ensure_project_plugin(
        ctx,
        &name,
        config.config.apm_version.as_deref().unwrap_or("1.0.0"),
        config.config.apm_description.clone().unwrap_or_else(|| {
            format!(
                "Project plugin materialized from {}",
                config.config_path.to_string_lossy()
            )
        }),
    )?;

    for dependency in &config.apm_dependencies {
        if dependency.source_kind == SourceKind::Git || is_filesystem_apm_dependency(dependency) {
            let imported = imported_git
                .get(&git_dependency_key(
                    &dependency.origin_ref,
                    dependency.path.as_deref(),
                ))
                .or_else(|| imported_git.get(&git_dependency_key(&dependency.origin_ref, None)));
            let Some(imported) = imported else {
                return Err(ApmError::new(
                    "Error",
                    format!(
                        "APM dependency {} was not materialized before apply",
                        dependency.origin_ref
                    ),
                ));
            };
            add_dependency(
                ctx,
                &plugin.id,
                &imported.name,
                &AddDependencyOptions {
                    version_constraint: Some(&imported.version),
                    ..AddDependencyOptions::default()
                },
            )?;
            continue;
        }
        add_dependency(
            ctx,
            &plugin.id,
            &dependency.apply_selector,
            &AddDependencyOptions {
                version_constraint: dependency
                    .version_constraint
                    .as_deref()
                    .filter(|v| !v.is_empty()),
                ..AddDependencyOptions::default()
            },
        )?;
    }

    attach_mcp_servers(ctx, host, &plugin.id, config)?;
    attach_overlay_primitives(ctx, &plugin.id, config)?;
    Ok(plugin.name)
}

/// `materializeApmGitDependencies(config, options)`.
pub fn materialize_apm_git_dependencies(
    ctx: &Ctx,
    host: &dyn ProjectPluginHost,
    config: &ResolvedProjectConfig,
    options: MaterializeOptions,
) -> Result<MaterializeApmGraphResult> {
    materialize_apm_dependency_graph(
        ctx,
        host,
        &config.root_path.to_string_lossy(),
        &config.apm_dependencies,
        options,
    )
}

/// `resolvePluginNameFromSelector` (`project-config-use.ts`).
fn resolve_plugin_name_from_selector(ctx: &Ctx, selector: &str) -> Result<String> {
    if let Some(existing) = resolve_plugin_selector(ctx, selector)? {
        return Ok(existing.name);
    }
    Ok(match parse_plugin_selector(selector)? {
        ParsedPluginSelector::Local { name, .. } | ParsedPluginSelector::Published { name, .. } => {
            name
        }
    })
}

/// `resolveExpectedPluginName(config, entry)` (`project-config-use.ts`).
pub fn resolve_expected_plugin_name(
    ctx: &Ctx,
    config: &ResolvedProjectConfig,
    entry: &ProjectProfileEntry,
) -> Result<String> {
    match entry.source {
        ProfileSource::Catalog | ProfileSource::Local => {
            let Some(selector) = entry.selector.as_deref().filter(|s| !s.is_empty()) else {
                return Err(ApmError::new(
                    "Error",
                    format!("Profile {} is missing a plugin selector.", entry.name),
                ));
            };
            resolve_plugin_name_from_selector(ctx, selector)
        }
        ProfileSource::Inline => {
            let Some(plugin_key) = entry.plugin.as_deref().filter(|s| !s.is_empty()) else {
                return Err(ApmError::new(
                    "Error",
                    format!(
                        "Inline profile {} is missing a plugin reference.",
                        entry.name
                    ),
                ));
            };
            // `inlinePlugin?.name ?? pluginKey`: a match has that very name, so
            // this always gives the key; kept as in the original.
            let inline = config
                .config
                .plugins
                .iter()
                .filter_map(|p| p.get("name").and_then(Value::as_str))
                .find(|name| *name == plugin_key);
            Ok(inline.unwrap_or(plugin_key).to_owned())
        }
    }
}

fn has_manifest_installables(config: &ResolvedProjectConfig) -> bool {
    !config.apm_dependencies.is_empty()
        || !config.mcp_dependencies.is_empty()
        || config
            .overlay
            .as_ref()
            .is_some_and(|o| !o.primitives.is_empty())
}

/// `ManifestApplyResolution`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ManifestApplyResolution {
    pub selectors: Vec<String>,
    pub git_locks: Vec<ApmGitLockFields>,
}

/// `resolveApplySelectorsFromProjectManifest`'s options.
#[derive(Clone, Copy, Debug, Default)]
pub struct ManifestApplyOptions<'a> {
    pub dry_run: bool,
    /// `pull ?? true`.
    pub pull: Option<bool>,
    pub account: Option<&'a str>,
    pub base_url: Option<&'a str>,
    pub update: bool,
}

/// `resolveApplySelectorsFromProjectManifest(projectRoot, options)`.
pub fn resolve_apply_selectors_from_project_manifest(
    ctx: &Ctx,
    host: &dyn ProjectPluginHost,
    project_root: &str,
    options: ManifestApplyOptions,
) -> Result<Option<ManifestApplyResolution>> {
    let Some(config) = find_project_config(project_root.as_ref())? else {
        return Ok(None);
    };

    if !options.dry_run {
        host.import_project_config_environments(ctx, &config)?;
    }

    let mut selectors: Vec<String> = Vec::new();
    let mut git_locks = Vec::new();

    if has_manifest_installables(&config) {
        let git = materialize_apm_git_dependencies(
            ctx,
            host,
            &config,
            MaterializeOptions {
                update: options.update,
                harnesstap_dir: None,
            },
        )?;
        git_locks = git.git_locks;
        selectors.push(materialize_apm_project_plugin(
            ctx,
            host,
            &config,
            &git.imported,
        )?);
    }

    if let Some(default_profile) = config.config.default_profile.as_deref() {
        let entry = get_profile_entry(&config.config, default_profile)?;
        if options.dry_run {
            selectors.push(resolve_expected_plugin_name(ctx, &config, entry)?);
        } else {
            let plugin_name = host.resolve_project_profile_plugin_name(
                ctx,
                &config,
                entry,
                ProfilePullOptions {
                    pull: options.pull.unwrap_or(true),
                    account: options.account,
                    base_url: options.base_url,
                },
            )?;
            if !selectors.contains(&plugin_name) {
                if let Some(first) = selectors.first() {
                    if let Some(host_plugin) = get_plugin_by_name(ctx, first, None)? {
                        add_dependency(
                            ctx,
                            &host_plugin.id,
                            &plugin_name,
                            &AddDependencyOptions::default(),
                        )?;
                    }
                } else {
                    selectors.push(plugin_name);
                }
            }
        }
    } else if let [only] = config.config.profiles.as_slice()
        && selectors.is_empty()
    {
        selectors.push(resolve_expected_plugin_name(ctx, &config, only)?);
    }

    if selectors.is_empty() {
        return Ok(None);
    }
    Ok(Some(ManifestApplyResolution {
        selectors,
        git_locks,
    }))
}
