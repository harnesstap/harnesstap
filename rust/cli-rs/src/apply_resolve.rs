//! The local half of what `handleProjectApplyCommand` (`src/cli/commands/plugin.ts`) runs
//! before it writes: the root selectors and the resolution (`resolveApplyRootSelectors`,
//! `resolveApplyPlugins`), the plugin pins to prepare (`collectPluginPinsForPrepare`,
//! `preparePluginPinsForApply`, `src/services/plugin-pin-apply.ts`), the harness targets
//! (`resolveApplyHarnessTargets`), the conflict policy (`resolveApplyConflictPolicy`,
//! `materialization-conflicts.ts`) and the install scope (`resolvePluginInstallScope`,
//! `plugin-install.ts`). What reaches the network, imports a plugin export or would prompt is
//! held.

use std::path::Path;

use apm_bundle_rs::{BundleError, load_verified_package_files};
use apm_rs::apply_gate::ExecutableTrustApplyResult;
use apm_rs::executable_trust::{
    EXEC_TYPES, ExecOutcome, ExecTypeDecision, evaluate_executable_type,
};
use apm_rs::project_config::find_project_config;
use apm_rs::targets::{
    ResolveCompileTargetsInput, ResolvedCompileTargets, TargetError, resolve_compile_targets,
    unique_harness_targets,
};
use lockfile_rs::ExecStatus;
use models_rs::Ctx;
use models_rs::resource::AttachedResource;
use plugin_model_rs::claude_pins::{
    FsClaudeHost, resolve_claude_enabled_plugin_ref, resolve_home_root,
};
use plugin_model_rs::composition::find_plugin_resource_by_pin;
use plugin_model_rs::dependency::{list_dependencies, parse_dependency_ref};
use plugin_model_rs::origin_locator::{OriginLocator, recover_origin_locator};
use plugin_model_rs::resolve::resolve_composition;
use plugin_model_rs::{Plugin, get_plugin_by_id, merge_plugins_by_id};
use resolve_rs::plugin_constraints::satisfies_constraint;
use resolve_rs::types::{ResolutionResult, ResolveError, SelectedPlugin};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

use crate::plugin_apply_source::{
    Installs, ResolvedApplyPluginSource, SourceError, resolve_apply_plugin_source,
};

/// What the original throws (by error name and message, with a `PluginResolveError`'s hints), or
/// a held case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApplyError {
    Thrown {
        name: String,
        message: String,
        hints: Vec<String>,
    },
    /// `Held: …`: the original goes on to the network, a prompt or code not ported.
    Held(String),
}

impl std::fmt::Display for ApplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            ApplyError::Held(message) | ApplyError::Thrown { message, .. } => f.write_str(message),
        }
    }
}

impl ApplyError {
    pub fn message(&self) -> &str {
        match self {
            ApplyError::Thrown { message, .. } | ApplyError::Held(message) => message,
        }
    }

    /// A plain `Error`, or a hold when the message is one (`Held: …`).
    fn error(message: impl Into<String>) -> Self {
        let message = message.into();
        if message.starts_with("Held: ") {
            return ApplyError::Held(message);
        }
        ApplyError::Thrown {
            name: "Error".into(),
            message,
            hints: Vec::new(),
        }
    }
}

impl From<SourceError> for ApplyError {
    fn from(e: SourceError) -> Self {
        match e {
            SourceError::Resolve { message, hints } => ApplyError::Thrown {
                name: "PluginResolveError".into(),
                message,
                hints,
            },
            SourceError::Thrown(message) => ApplyError::error(message),
            SourceError::Held(message) => ApplyError::Held(message),
        }
    }
}

impl From<ResolveError> for ApplyError {
    fn from(e: ResolveError) -> Self {
        match e {
            ResolveError::Message(message) => ApplyError::error(message),
            ResolveError::Unsatisfiable(e) => ApplyError::Thrown {
                name: e.name.into(),
                message: e.message,
                hints: e.hints,
            },
            ResolveError::SingletonConflict(e) => ApplyError::Thrown {
                name: e.name.into(),
                message: e.message,
                hints: e.hints,
            },
        }
    }
}

/// `{ selectors, rootPluginIds }`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RootSelectors {
    pub selectors: Vec<String>,
    pub root_plugin_ids: Vec<String>,
}

/// `inspectPluginExportFile(path)` when `loadVerifiedPackageFiles` throws a plain `Error` the port
/// words like the original (a file it cannot read, a path it cannot tell): that error. `None`
/// when it reads the package (the import is not ported) or throws anything else.
fn export_error(path: &str, cwd: &str) -> Option<ApplyError> {
    let resolved = db_rs::paths::posix_resolve(cwd, path);
    match load_verified_package_files(&resolved) {
        // `node_error` words errnos it does not list as `EIO`: only the listed ones match Node.
        Err(BundleError::Error(message))
            if !message.contains("(os error ") && !message.starts_with("EIO: ") =>
        {
            Some(ApplyError::error(message))
        }
        _ => None,
    }
}

/// `resolveApplyRootSelectors`, one selector after the other: the first error ends it. `cwd`
/// (`process.cwd()`) answers a plugin export path the original fails to read; without it every
/// plugin export is held. `catalog` imports the package of the one export or URL given.
pub fn resolve_apply_root_selectors(
    ctx: &Ctx,
    plugin_names: &[String],
    can_prompt: bool,
    mut catalog: Option<&mut dyn Installs>,
    cwd: Option<&str>,
) -> Result<RootSelectors, ApplyError> {
    let mut sources = Vec::new();
    for selector in plugin_names {
        let catalog: Option<&mut dyn Installs> = match &mut catalog {
            Some(catalog) => Some(&mut **catalog),
            None => None,
        };
        sources.push(resolve_apply_plugin_source(
            ctx, selector, can_prompt, catalog,
        )?);
    }
    let root = |id: &str, roots: &mut RootSelectors| {
        let plugin = get_plugin_by_id(ctx, id)
            .map_err(ApplyError::error)?
            .ok_or_else(|| ApplyError::error(format!("Plugin not found: {id}")))?;
        let selector = format!("{}@{}", plugin.name, plugin.version);
        roots.selectors.push(selector);
        roots.root_plugin_ids.push(plugin.id);
        Ok::<(), ApplyError>(())
    };
    let mut roots = RootSelectors::default();
    for source in &sources {
        match source {
            ResolvedApplyPluginSource::PluginExport { .. } if sources.len() > 1 => {
                return Err(ApplyError::error(
                    "Plugin export paths and URLs cannot be mixed with plugin selectors.",
                ));
            }
            ResolvedApplyPluginSource::PluginExport { path } if catalog.is_some() => {
                let catalog = catalog.as_mut().expect("a catalog");
                let id = catalog.import(path).map_err(SourceError::from)?;
                root(&id, &mut roots)?;
            }
            ResolvedApplyPluginSource::PluginExport { path } => {
                return Err(cwd
                    .and_then(|cwd| export_error(path, cwd))
                    .unwrap_or_else(|| {
                        ApplyError::Held(format!(
                            "Held: applying {path} inspects and imports the plugin export"
                        ))
                    }));
            }
            ResolvedApplyPluginSource::Local { plugin_id } => {
                root(plugin_id, &mut roots)?;
            }
        }
    }
    Ok(roots)
}

/// What `resolveApplyPlugins` returns.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyPlugins {
    pub plugins: Vec<Plugin>,
    pub resources: Vec<AttachedResource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claude: Option<Value>,
    pub configured_plugin_ids: Vec<String>,
    pub primary_configured_plugin_id: String,
    pub resolution: ResolutionResult,
    pub root_plugin_ids: Vec<String>,
}

/// `resolveApplyPlugins` given its roots (`resolveApplyRootSelectors`, or `resolvedRoots`).
pub fn resolve_apply_plugins(
    ctx: &Ctx,
    roots: RootSelectors,
    locked_versions: Option<&HashMap<String, String>>,
) -> Result<ApplyPlugins, ApplyError> {
    let resolution = resolve_composition(ctx, &roots.selectors, locked_versions)?;
    let ephemeral = resolution.root.ephemeral;
    let mut plugins = Vec::new();
    for selected in &resolution.selected {
        if selected.depth == 0.0 && ephemeral {
            continue;
        }
        if let Some(plugin) =
            get_plugin_by_id(ctx, &selected.plugin_id).map_err(ApplyError::error)?
        {
            plugins.push(plugin);
        }
    }
    let claude = merge_claude_configs_for_resolution(ctx, &resolution, |_| true)?;
    let configured_plugin_ids: Vec<String> = plugins.iter().map(|p| p.id.clone()).collect();
    let primary_configured_plugin_id = if ephemeral {
        configured_plugin_ids.last().cloned().unwrap_or_default()
    } else {
        resolution.root.plugin_id.clone()
    };
    Ok(ApplyPlugins {
        plugins,
        resources: resolution.resources.clone(),
        claude,
        configured_plugin_ids,
        primary_configured_plugin_id,
        resolution,
        root_plugin_ids: roots.root_plugin_ids,
    })
}

/// `mergeClaudeConfigsForResolution` of the plugins `of` keeps: deeper plugins first, so nearer
/// ones win.
fn merge_claude_configs_for_resolution(
    ctx: &Ctx,
    resolution: &ResolutionResult,
    of: impl Fn(&SelectedPlugin) -> bool,
) -> Result<Option<Value>, ApplyError> {
    let mut ordered: Vec<_> = resolution.selected.iter().filter(|p| of(p)).collect();
    // `b.depth - a.depth || b.declarationIndex - a.declarationIndex`
    ordered.sort_by(|a, b| {
        (b.depth - a.depth)
            .partial_cmp(&0.0)
            .filter(|o| o.is_ne())
            .or_else(|| (b.declaration_index - a.declaration_index).partial_cmp(&0.0))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut ids = Vec::new();
    for selected in ordered {
        if let Some(plugin) =
            get_plugin_by_id(ctx, &selected.plugin_id).map_err(ApplyError::error)?
        {
            ids.push(plugin.id);
        }
    }
    Ok(merge_plugins_by_id(ctx, &ids)
        .map_err(ApplyError::error)?
        .claude)
}

/// The Claude settings `bundle` may write into the project. A Claude plugin can run code, so a
/// project that approves its executables gets only: the settings of the applied plugins, and of
/// the dependencies approved for every executable type; and in them, only the Claude plugins that
/// are the exact origin of a package the trust gate cleared, or, when no package is, that the
/// project approves by their full id or an applied plugin names and nothing denies. What is left
/// out is added to the warnings of `trust`.
pub fn approved_claude(
    ctx: &Ctx,
    bundle: &ApplyPlugins,
    trust: &mut ExecutableTrustApplyResult,
) -> Result<Option<Value>, ApplyError> {
    if !trust.opted_in || bundle.claude.is_none() {
        return Ok(bundle.claude.clone());
    }
    let resolution = &bundle.resolution;
    let every = |decisions: &[ExecTypeDecision], outcome: ExecOutcome| {
        decisions.iter().all(|d| d.outcome == outcome)
    };
    let denied =
        |decisions: &[ExecTypeDecision]| decisions.iter().any(|d| d.outcome == ExecOutcome::Denied);
    // The gate reports on the dependencies in this order.
    let dependencies = resolution.selected.iter().filter(|p| p.depth > 0.0);
    let mut trusted: HashSet<&str> = HashSet::new();
    let mut origins: Vec<(String, bool)> = Vec::new();
    for (plugin, report) in dependencies.zip(&trust.reports) {
        if every(&report.decisions, ExecOutcome::Allowed) {
            trusted.insert(&plugin.plugin_id);
        }
        let cleared = matches!(
            report.exec_status,
            ExecStatus::Deployed | ExecStatus::Absent
        ) && !denied(&report.decisions);
        let origin = match get_plugin_by_id(ctx, &plugin.plugin_id).map_err(ApplyError::error)? {
            Some(stored) => recover_origin_locator(ctx, &stored).map_err(ApplyError::error)?,
            None => None,
        };
        if let Some(OriginLocator::Marketplace { reference }) = origin {
            origins.push((reference, cleared));
        }
    }
    let own = merge_claude_configs_for_resolution(ctx, resolution, |p| p.depth == 0.0)?;
    let kept = merge_claude_configs_for_resolution(ctx, resolution, |p| {
        p.depth == 0.0 || trusted.contains(p.plugin_id.as_str())
    })?;
    let home = resolve_home_root(ctx.env);
    let mut approved = HashSet::new();
    for id in enabled(kept.as_ref()) {
        let packages: Vec<bool> = origins
            .iter()
            .filter(|(origin, _)| origin == id)
            .map(|(_, cleared)| *cleared)
            .collect();
        let name = id.split('@').next().unwrap_or(id);
        let judged = |ids: &[&str]| -> Result<Vec<ExecTypeDecision>, ApplyError> {
            let judge = |t: &&'static str| evaluate_executable_type(&trust.context, ids, t);
            let decisions: Result<_, _> = EXEC_TYPES.iter().map(judge).collect();
            decisions.map_err(|e| ApplyError::error(e.to_string()))
        };
        // What the settings will name: the one that is installed under another marketplace.
        let written = resolve_claude_enabled_plugin_ref(&FsClaudeHost, id, &home)
            .map_err(ApplyError::error)?;
        let named = enabled(own.as_ref()).any(|own| own == id);
        // A denial of the bare name counts; an approval has to name the marketplace too. A package
        // that was looked at speaks for the plugin only under its own id.
        let accepted = !denied(&judged(&[id, &written, name])?)
            && packages.iter().all(|cleared| *cleared)
            && (every(&judged(&[&written])?, ExecOutcome::Allowed)
                || if packages.is_empty() {
                    named
                } else {
                    written == id
                });
        if accepted {
            approved.insert(id.to_owned());
        }
    }
    let (claude, left_out) =
        only_approved(bundle.claude.as_ref(), kept, |id| approved.contains(id));
    trust.warnings.extend(
        left_out.iter().map(|what| {
            format!("Left out {what}: the package it comes from is not approved here.")
        }),
    );
    Ok(claude)
}

fn enabled(claude: Option<&Value>) -> impl Iterator<Item = &str> {
    let plugins = claude.and_then(|c| c["plugins"].as_array());
    plugins
        .into_iter()
        .flatten()
        .filter_map(|p| p["id"].as_str())
}

/// `kept` with only the plugins that are `approved`, without the marketplaces that only the others
/// need; and what of `all` is not in it.
fn only_approved(
    all: Option<&Value>,
    kept: Option<Value>,
    approved: impl Fn(&str) -> bool,
) -> (Option<Value>, Vec<String>) {
    let mut kept = kept.unwrap_or_default();
    if let Some(plugins) = kept.get_mut("plugins").and_then(Value::as_array_mut) {
        plugins.retain(|p| p["id"].as_str().is_some_and(&approved));
    }
    let plugins: Vec<&str> = enabled(all)
        .filter(|id| !enabled(Some(&kept)).any(|k| k == *id))
        .collect();
    let market = |id: &str| id.split_once('@').map(|(_, market)| market.to_owned());
    let needed: HashSet<String> = enabled(Some(&kept)).filter_map(market).collect();
    let explained: HashSet<String> = plugins.iter().filter_map(|id| market(id)).collect();
    if let Some(markets) = kept.get_mut("marketplaces").and_then(Value::as_object_mut) {
        markets.retain(|name, _| needed.contains(name) || !explained.contains(name));
    }
    let mut left_out: Vec<String> = plugins
        .iter()
        .map(|id| format!("the Claude plugin {id}"))
        .collect();
    let markets = all.and_then(|all| all["marketplaces"].as_object());
    for name in markets.into_iter().flat_map(|m| m.keys()) {
        if kept["marketplaces"].get(name).is_none() && !explained.contains(name) {
            left_out.push(format!("the Claude marketplace {name}"));
        }
    }
    let empty = |key: &str| match &kept[key] {
        Value::Array(items) => items.is_empty(),
        Value::Object(items) => items.is_empty(),
        _ => true,
    };
    let nothing = empty("plugins") && empty("marketplaces");
    ((!nothing).then_some(kept), left_out)
}

/// `PluginConstraintPin`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PluginConstraintPin {
    #[serde(rename = "ref")]
    pub reference: String,
    pub version_constraint: String,
}

/// `collectPluginPinsForPrepare`: the marketplace and git dependencies of the given plugins,
/// one per ref (a later one keeps the first one's place).
pub fn collect_plugin_pins_for_prepare(
    ctx: &Ctx,
    plugin_ids: &[String],
) -> Result<Vec<PluginConstraintPin>, ApplyError> {
    let mut pins: Vec<PluginConstraintPin> = Vec::new();
    for plugin_id in plugin_ids {
        for dependency in list_dependencies(ctx, plugin_id).map_err(ApplyError::error)? {
            if !matches!(dependency.source_kind.as_str(), Some("marketplace" | "git")) {
                continue;
            }
            let Some(constraint) = dependency.version_constraint.as_str() else {
                return Err(ApplyError::Held(format!(
                    "Held: the dependency {} has a version constraint that is not a string",
                    dependency.reference
                )));
            };
            let pin = PluginConstraintPin {
                reference: dependency.reference.clone(),
                version_constraint: constraint.to_owned(),
            };
            match pins.iter_mut().find(|p| p.reference == pin.reference) {
                Some(existing) => *existing = pin,
                None => pins.push(pin),
            }
        }
    }
    Ok(pins)
}

/// `PluginValidationIssue`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PluginValidationIssue {
    #[serde(rename = "ref")]
    pub reference: String,
    pub constraint: String,
    pub installed: String,
    pub message: String,
}

/// `validatePluginPinsAgainstInventory`.
pub fn validate_plugin_pins_against_inventory(
    ctx: &Ctx,
    pins: &[PluginConstraintPin],
) -> Result<Vec<PluginValidationIssue>, ApplyError> {
    let mut issues = Vec::new();
    for pin in pins {
        if pin.version_constraint.is_empty() {
            continue;
        }
        let resource =
            find_plugin_resource_by_pin(ctx, &pin.reference, Some(&pin.version_constraint))
                .map_err(ApplyError::error)?;
        let resolved = resource
            .as_ref()
            .and_then(|r| r.metadata.get("resolved_version"));
        // `if (!resolved)`: a missing, `null` or empty version was never synced. Any other value
        // that is not a string (`0`, `false`, a number) is held rather than read as JavaScript.
        let resolved = match resolved {
            None | Some(Value::Null) => "",
            Some(Value::String(s)) => s.as_str(),
            Some(other) => {
                return Err(ApplyError::Held(format!(
                    "Held: the plugin pin {} has a resolved version that is not a string: {other}",
                    pin.reference
                )));
            }
        };
        if resolved.is_empty() {
            issues.push(PluginValidationIssue {
                reference: pin.reference.clone(),
                constraint: pin.version_constraint.clone(),
                installed: "never_synced".into(),
                message: format!(
                    "Plugin pin {} has no resolved version. Run: ht resource sync plugin_pin:{}",
                    pin.reference, pin.reference
                ),
            });
            continue;
        }
        // A git dependency's constraint was enforced by the fetch.
        if parse_dependency_ref(&pin.reference).source_kind == "git" {
            continue;
        }
        if satisfies_constraint(&pin.version_constraint, resolved).map_err(ApplyError::error)? {
            continue;
        }
        issues.push(PluginValidationIssue {
            reference: pin.reference.clone(),
            constraint: pin.version_constraint.clone(),
            installed: resolved.to_owned(),
            message: format!(
                "Plugin pin version mismatch: {} requires {}, library has {resolved}. Run: ht resource sync plugin_pin:{}",
                pin.reference, pin.version_constraint, pin.reference
            ),
        });
    }
    Ok(issues)
}

/// `preparePluginPinsForApply`, where it neither installs nor syncs: with `skip_sync`, or no
/// pins and no Claude config. Its result is then the base resources as they are, nothing
/// installed or synced, and these validation issues. The rest registers marketplaces, runs the
/// harnesses' own CLIs and installs from the network: held.
pub fn prepare_plugin_pins_for_apply(
    ctx: &Ctx,
    pins: &[PluginConstraintPin],
    claude_config: Option<&Value>,
    skip_sync: bool,
) -> Result<Vec<PluginValidationIssue>, ApplyError> {
    if !skip_sync && (claude_config.is_some() || !pins.is_empty()) {
        return Err(ApplyError::Held(
            "Held: preparing the plugin pins registers marketplaces and installs or syncs plugins"
                .into(),
        ));
    }
    validate_plugin_pins_against_inventory(ctx, pins)
}

/// `resolveApplyHarnessTargets`: `resolveProjectCompileTargets` with the apply flags. The
/// warnings are returned for the caller to print (`ui.warn`), in order.
pub fn resolve_apply_harness_targets(
    ctx: &Ctx,
    cwd: &str,
    project_root: &str,
    target: Option<&str>,
    all: bool,
    harness: Option<&str>,
) -> Result<(Vec<String>, Vec<String>), ApplyError> {
    let manifest = match find_project_config(Path::new(project_root)) {
        Ok(m) => m,
        Err(e) if crate::actions::faithful_manifest_error(&e) => {
            return Err(ApplyError::Thrown {
                name: e.name,
                message: e.message,
                hints: Vec::new(),
            });
        }
        Err(e) => {
            return Err(ApplyError::Held(format!(
                "Held: could not read the project manifest: {}",
                e.message
            )));
        }
    };
    let preference =
        crate::actions::preference_harnesses(ctx, cwd, project_root).map_err(ApplyError::error)?;
    let fallback: Vec<String> = harness_rs::scanner::detect_platforms(project_root)
        .into_iter()
        .map(str::to_owned)
        .collect();
    let resolved: ResolvedCompileTargets = resolve_compile_targets(&ResolveCompileTargetsInput {
        project_root: project_root.to_owned(),
        cli_target: target.map(str::to_owned),
        cli_all: all,
        cli_harness: harness.map(str::to_owned),
        manifest_harness_targets: manifest
            .map(|m| m.harness_targets)
            .filter(|t| !t.is_empty()),
        preference_harnesses: Some(preference),
        fallback_harnesses: Some(unique_harness_targets(&fallback)),
    })
    .map_err(|e| match e {
        // `TargetFlagError` (a `CliUsageError` that exits 2).
        TargetError::Flag(message) => ApplyError::Thrown {
            name: "TargetFlagError".into(),
            message,
            hints: Vec::new(),
        },
        TargetError::Unsupported(m) => ApplyError::error(m),
    })?;
    Ok((resolved.harness_targets, resolved.warnings))
}

/// `resolveApplyConflictPolicy`. `env` reads the process environment; the two flags say whether
/// stdin and stdout are terminals.
pub fn resolve_apply_conflict_policy(
    on_conflict: Option<&str>,
    no_interactive: bool,
    env: &dyn Fn(&str) -> Option<String>,
    stdin_is_tty: bool,
    stdout_is_tty: bool,
) -> Result<&'static str, ApplyError> {
    if let Some(value) = on_conflict.filter(|v| !v.is_empty()) {
        // `parseOnConflict` without `merge`.
        let mapped = match value {
            "overwrite" => "replace",
            "ignore" => "skip",
            "fail" => "cancel",
            other => other,
        };
        return match mapped {
            "replace" => Ok("replace"),
            "skip" => Ok("skip"),
            "prompt" => Ok("prompt"),
            "cancel" => Ok("cancel"),
            _ => Err(ApplyError::error(format!(
                "Invalid --on-conflict value: {value}. Use replace, skip, prompt or cancel."
            ))),
        };
    }
    if no_interactive
        || env("CI").as_deref() == Some("true")
        || env("HARNESSTAP_NO_INTERACTIVE").as_deref() == Some("1")
        || !stdin_is_tty
        || !stdout_is_tty
    {
        return Ok("cancel");
    }
    Ok("prompt")
}

/// `resolvePluginInstallScope`.
pub fn resolve_plugin_install_scope(project_root: &str, has_git_origin: bool) -> &'static str {
    if has_git_origin || !project_root.is_empty() {
        "project"
    } else {
        "user"
    }
}

/// What an error of the ported services says: `Held: what` names something not done here.
pub fn told(message: &str) -> String {
    match message.strip_prefix("Held: ") {
        Some(what) => format!("This cannot be done: {what}"),
        None => message.to_owned(),
    }
}

/// The Claude configuration with each plugin under the name Claude Code has it installed as.
pub fn resolved_claude(env: &dyn db_rs::paths::Env, config: &Value) -> Result<Value, String> {
    let mut config = config.clone();
    let home = resolve_home_root(env);
    let plugins = config.get_mut("plugins").and_then(Value::as_array_mut);
    for plugin in plugins.into_iter().flatten() {
        if let Some(id) = plugin["id"].as_str() {
            plugin["id"] = resolve_claude_enabled_plugin_ref(&FsClaudeHost, id, &home)?.into();
        }
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_approved_claude_plugins_are_enabled() {
        let market = |name: &str| serde_json::json!({ "source": { "path": name } });
        let all = serde_json::json!({
            "marketplaces": { "good": market("g"), "bad": market("b"), "both": market("x") },
            "plugins": [{ "id": "a@good" }, { "id": "b@bad" }, { "id": "c@both" }, { "id": "d@both" }],
        });
        let approved = |id: &str| id != "b@bad" && id != "d@both";
        let (left, out) = only_approved(Some(&all), Some(all.clone()), approved);
        assert_eq!(out, ["the Claude plugin b@bad", "the Claude plugin d@both"]);
        let left = left.unwrap();
        assert_eq!(
            enabled(Some(&left)).collect::<Vec<_>>(),
            ["a@good", "c@both"]
        );
        let markets = left["marketplaces"].as_object().unwrap();
        assert_eq!(markets.keys().collect::<Vec<_>>(), ["good", "both"]);
        // A package that was left out whole.
        let (left, out) = only_approved(Some(&all), None, |_| true);
        assert_eq!((left, out.len()), (None, 4));
        // A marketplace no plugin needs is named too.
        let alone = serde_json::json!({ "marketplaces": { "m": market("m") }, "plugins": [] });
        let (left, out) = only_approved(Some(&alone), None, |_| true);
        assert_eq!(
            (left, out),
            (None, vec!["the Claude marketplace m".to_owned()])
        );
    }

    #[test]
    fn a_held_message_is_a_hold() {
        let held = "Held: would read x, which only JSON.parse reads";
        assert_eq!(ApplyError::error(held), ApplyError::Held(held.into()));
        assert!(matches!(
            ApplyError::error("boom"),
            ApplyError::Thrown { .. }
        ));
    }

    #[test]
    fn conflict_policy_reads_the_flag_then_the_terminal() {
        let none = |_: &str| None;
        let ci = |k: &str| (k == "CI").then(|| "true".to_owned());
        let p = |v, ni, env: &dyn Fn(&str) -> Option<String>, i, o| {
            resolve_apply_conflict_policy(v, ni, env, i, o)
        };
        assert_eq!(
            p(Some("overwrite"), true, &none, false, false),
            Ok("replace")
        );
        assert_eq!(p(Some("ignore"), false, &none, true, true), Ok("skip"));
        assert_eq!(p(Some("fail"), false, &none, true, true), Ok("cancel"));
        assert_eq!(p(Some("prompt"), true, &none, false, false), Ok("prompt"));
        assert!(matches!(
            p(Some("merge"), false, &none, true, true),
            Err(ApplyError::Thrown { .. })
        ));
        assert_eq!(p(Some(""), false, &none, true, true), Ok("prompt"));
        assert_eq!(p(None, false, &none, true, true), Ok("prompt"));
        assert_eq!(p(None, true, &none, true, true), Ok("cancel"));
        assert_eq!(p(None, false, &ci, true, true), Ok("cancel"));
        let ni = |k: &str| (k == "HARNESSTAP_NO_INTERACTIVE").then(|| "1".to_owned());
        assert_eq!(p(None, false, &ni, true, true), Ok("cancel"));
        let ci_one = |k: &str| (k == "CI").then(|| "1".to_owned());
        assert_eq!(p(None, false, &ci_one, true, true), Ok("prompt"));
        assert_eq!(p(None, false, &none, false, true), Ok("cancel"));
        assert_eq!(p(None, false, &none, true, false), Ok("cancel"));
    }

    #[test]
    fn install_scope() {
        assert_eq!(resolve_plugin_install_scope("", true), "project");
        assert_eq!(resolve_plugin_install_scope("/p", false), "project");
        assert_eq!(resolve_plugin_install_scope("", false), "user");
    }
}
