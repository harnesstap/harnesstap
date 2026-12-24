//! The two gates an apply runs on its resolution before it writes: `evaluateApplyPolicy`
//! (`src/services/apm-policy.ts`) and `applyExecutableTrustGate` with `packageIdentities`,
//! `packageRefFor`, `reportForPlugin`, `overlappingDeployedHashes` and
//! `executableTrustResponseFields` (`src/services/executable-trust.ts`).

use models_rs::Ctx;
use models_rs::resource::Resource;
use plugin_model_rs::get_plugin_by_id;
use plugin_model_rs::origin_locator::{OriginLocator, recover_origin_locator};
use resolve_rs::types::{ResolutionResult, SelectedPlugin};
use serde_json::{Map, Value, json};

use crate::dependencies::{ParsedApmDependency, ParsedMcpDependency};
use crate::executable_trust::{
    EXEC_TYPES, ExecOutcome, ExecutableTrustContext, PackageTrustReport, Result, TrustError,
    build_executable_trust_context_from, evaluate_executable_type, exec_status_from_decisions,
    gated_type_for_resource, gated_types_for_plugin, owner_repo_from_identity,
};
use crate::git_resolve::canonical_apm_repo_url;
use crate::policy::{
    ApplyPlanInput, Evaluation, LoadOptions, LoadResult, PluginLocator, PolicyPin,
    build_apply_install_plan, evaluation_from_load, load_project_policy,
};
use lockfile_rs::ExecStatus;

/// `evaluateApplyPolicy`'s options.
pub struct ApplyPolicyInput<'a> {
    pub project_root: &'a str,
    pub resolution: &'a ResolutionResult,
    pub resources: &'a [Resource],
    pub apm_dependencies: &'a [ParsedApmDependency],
    pub mcp_dependencies: &'a [ParsedMcpDependency],
    /// `gitLocks`: `(name, repo_url)`.
    pub git_locks: &'a [(String, String)],
    pub pin: Option<PolicyPin>,
}

/// `evaluateApplyPolicy`: the apply's install plan against the project's policy.
pub fn evaluate_apply_policy(ctx: &Ctx, input: ApplyPolicyInput<'_>) -> Result<Evaluation> {
    let mut failed: Option<TrustError> = None;
    // `recoverOriginLocator(getPluginById(id))`.
    let mut locate = |id: &str| -> PluginLocator {
        let located = get_plugin_by_id(ctx, id).and_then(|plugin| match plugin {
            Some(p) => recover_origin_locator(ctx, &p),
            None => Ok(None),
        });
        match located {
            Ok(Some(OriginLocator::Git { url, .. })) => PluginLocator::Git { url },
            Ok(Some(OriginLocator::Catalog { org, catalog, slug })) => {
                PluginLocator::Catalog { org, catalog, slug }
            }
            Ok(Some(OriginLocator::Marketplace { reference })) => {
                PluginLocator::Marketplace { reference }
            }
            Ok(None) => PluginLocator::Other,
            Err(e) => {
                failed.get_or_insert(TrustError::Model(e));
                PluginLocator::Other
            }
        }
    };
    let plan = build_apply_install_plan(ApplyPlanInput {
        selected: &input.resolution.selected,
        decisions: &input.resolution.decisions,
        resources: input.resources,
        apm_dependencies: input.apm_dependencies,
        mcp_dependencies: input.mcp_dependencies,
        git_locks: input.git_locks,
        locate: &mut locate,
    });
    if let Some(e) = failed {
        return Err(e);
    }
    let loaded = load_project_policy(LoadOptions {
        project_root: input.project_root,
        pin: input.pin,
        ..Default::default()
    })
    .map_err(TrustError::Io)?;
    evaluation_from_load(&loaded, &plan).map_err(TrustError::Policy)
}

/// The repository `packageIdentities` and `packageRefFor` read: the first git lock entry named
/// like the plugin, else the stored plugin's `origin_locator`.
fn package_repo(
    ctx: &Ctx,
    plugin: &SelectedPlugin,
    git_locks: &[(String, String)],
) -> Result<String> {
    if let Some((_, repo)) = git_locks.iter().find(|(name, _)| *name == plugin.name) {
        return Ok(repo.clone());
    }
    let stored = get_plugin_by_id(ctx, &plugin.plugin_id).map_err(TrustError::Model)?;
    Ok(stored.and_then(|p| p.origin_locator).unwrap_or_default())
}

fn push_unique(out: &mut Vec<String>, value: String) {
    if !out.contains(&value) {
        out.push(value);
    }
}

/// `packageIdentities`.
pub fn package_identities(
    ctx: &Ctx,
    plugin: &SelectedPlugin,
    git_locks: &[(String, String)],
) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    push_unique(&mut ids, plugin.name.clone());
    push_unique(&mut ids, format!("{}#{}", plugin.name, plugin.version));
    let repo = package_repo(ctx, plugin, git_locks)?;
    if !repo.is_empty() {
        let canonical = canonical_apm_repo_url(&repo);
        let owner_repo = owner_repo_from_identity(&canonical);
        push_unique(&mut ids, canonical);
        push_unique(&mut ids, owner_repo.clone());
        if !plugin.version.is_empty() {
            push_unique(&mut ids, format!("{owner_repo}#{}", plugin.version));
        }
    }
    Ok(ids)
}

/// `packageRefFor`.
pub fn package_ref_for(
    ctx: &Ctx,
    plugin: &SelectedPlugin,
    git_locks: &[(String, String)],
) -> Result<String> {
    let repo = package_repo(ctx, plugin, git_locks)?;
    Ok(if repo.is_empty() {
        plugin.name.clone()
    } else {
        owner_repo_from_identity(&canonical_apm_repo_url(&repo))
    })
}

/// The `&'static str` `evaluateExecutableType` takes, for a gated type it knows.
fn exec_type(gated: &str) -> Result<&'static str> {
    EXEC_TYPES
        .iter()
        .copied()
        .find(|t| *t == gated)
        .ok_or_else(|| {
            TrustError::Held(format!(
                "resource type {gated} is not one the trust gate knows"
            ))
        })
}

fn decisions_for(
    context: &ExecutableTrustContext,
    identities: &[String],
) -> Result<Vec<crate::executable_trust::ExecTypeDecision>> {
    EXEC_TYPES
        .iter()
        .map(|t| evaluate_executable_type(context, identities, t).map_err(TrustError::Policy))
        .collect()
}

/// `reportForPlugin`. `cwd` stands for `process.cwd()`, which a relative `origin_locator` is
/// read against.
pub fn report_for_plugin(
    ctx: &Ctx,
    context: &ExecutableTrustContext,
    plugin: &SelectedPlugin,
    git_locks: &[(String, String)],
    cwd: &str,
) -> Result<PackageTrustReport> {
    let identities = package_identities(ctx, plugin, git_locks)?;
    let gated_types = if plugin.depth == 0.0 {
        Vec::new()
    } else {
        gated_types_for_plugin(ctx, &plugin.plugin_id, cwd)?
    };
    let decisions = decisions_for(context, &identities)?;
    Ok(PackageTrustReport {
        package_ref: package_ref_for(ctx, plugin, git_locks)?,
        name: plugin.name.clone(),
        version: plugin.version.clone(),
        identities,
        exec_status: exec_status_from_decisions(&gated_types, &decisions),
        gated_types,
        decisions,
    })
}

/// `ExecutableTrustApplyResult`. `resources` are indexes into the resources the gate was given,
/// in order.
#[derive(Clone, Debug, PartialEq)]
pub struct ExecutableTrustApplyResult {
    pub opted_in: bool,
    /// What the packages were judged by, for what else an apply enables.
    pub context: ExecutableTrustContext,
    pub warnings: Vec<String>,
    pub resources: Vec<usize>,
    /// `{ ref, types }`, in the order the refs were first parked.
    pub parked: Vec<(String, Vec<&'static str>)>,
    pub reports: Vec<PackageTrustReport>,
    /// `execStatuses`: name to status, in first-seen order (a later report of the same name
    /// overwrites the value).
    pub exec_statuses: Vec<(String, ExecStatus)>,
}

impl ExecutableTrustApplyResult {
    /// The result as the original returns it, with the kept resources given.
    pub fn to_json(&self, resources: &[Value]) -> Value {
        json!({
            "optedIn": self.opted_in,
            "warnings": self.warnings,
            "resources": self.resources.iter().map(|&i| resources[i].clone()).collect::<Vec<_>>(),
            "parked": self.parked_json(),
            "reports": self.reports.iter().map(PackageTrustReport::to_json).collect::<Vec<_>>(),
            "execStatuses": self.exec_statuses_json(),
        })
    }

    fn parked_json(&self) -> Value {
        Value::Array(
            self.parked
                .iter()
                .map(|(r, types)| json!({ "ref": r, "types": types }))
                .collect(),
        )
    }

    fn exec_statuses_json(&self) -> Value {
        Value::Object(
            self.exec_statuses
                .iter()
                .map(|(n, s)| (n.clone(), json!(s.as_str())))
                .collect::<Map<_, _>>(),
        )
    }

    /// `executableTrustResponseFields`.
    pub fn response_fields(&self) -> Value {
        if !self.opted_in {
            return json!({ "optedIn": false, "warnings": self.warnings, "parked": [], "execStatuses": {} });
        }
        json!({
            "optedIn": true,
            "warnings": self.warnings,
            "parked": self.parked_json(),
            "execStatuses": self.exec_statuses_json(),
        })
    }
}

/// `applyExecutableTrustGate`'s options. `loaded` is the policy already loaded (else it is loaded
/// here), `harnesstap_dir` the folder whose `config.jsonc` holds the user's grants, and `cwd`
/// stands for `process.cwd()`.
pub struct TrustGateInput<'a> {
    pub project_root: &'a str,
    pub resolution: &'a ResolutionResult,
    pub resources: &'a [Resource],
    /// `gitLocks`: `(name, repo_url)`.
    pub git_locks: &'a [(String, String)],
    pub loaded: Option<LoadResult>,
    pub harnesstap_dir: &'a str,
    pub cwd: &'a str,
}

/// `applyExecutableTrustGate`.
pub fn apply_executable_trust_gate(
    ctx: &Ctx,
    input: TrustGateInput<'_>,
) -> Result<ExecutableTrustApplyResult> {
    let TrustGateInput {
        project_root,
        resolution,
        resources,
        git_locks,
        loaded,
        harnesstap_dir,
        cwd,
    } = input;
    let loaded = match loaded {
        Some(l) => l,
        None => load_project_policy(LoadOptions {
            project_root,
            ..Default::default()
        })
        .map_err(TrustError::Io)?,
    };
    let context = build_executable_trust_context_from(project_root, harnesstap_dir, loaded)?;
    // `new Map(selected.map(p => [p.name, p]))`: the last plugin of a name wins.
    let selected_by_name = |name: &str| resolution.selected.iter().rev().find(|p| p.name == name);
    let mut reports = Vec::new();
    for plugin in resolution.selected.iter().filter(|p| p.depth > 0.0) {
        reports.push(report_for_plugin(ctx, &context, plugin, git_locks, cwd)?);
    }
    let mut exec_statuses: Vec<(String, ExecStatus)> = Vec::new();
    for report in &reports {
        let status = if context.opted_in {
            report.exec_status
        } else {
            ExecStatus::Absent
        };
        match exec_statuses.iter_mut().find(|(n, _)| *n == report.name) {
            Some(entry) => entry.1 = status,
            None => exec_statuses.push((report.name.clone(), status)),
        }
    }
    if !context.opted_in {
        return Ok(ExecutableTrustApplyResult {
            opted_in: false,
            warnings: context.warnings.clone(),
            context,
            resources: (0..resources.len()).collect(),
            parked: Vec::new(),
            reports,
            exec_statuses,
        });
    }
    let mut kept = Vec::new();
    let mut parked: Vec<(String, Vec<&'static str>)> = Vec::new();
    for (index, resource) in resources.iter().enumerate() {
        let Some(gated) = gated_type_for_resource(resource)? else {
            kept.push(index);
            continue;
        };
        let key = resolve_rs::resource_resolution::resolution_key(resource).map_err(|_| {
            TrustError::Held(format!(
                "resource {} has null metadata, which the original's resolution key throws on",
                resource.name
            ))
        })?;
        let Some(winner) = resolution
            .decisions
            .iter()
            .find(|d| d.key == key)
            .map(|d| d.winner.plugin_name.as_str())
        else {
            kept.push(index);
            continue;
        };
        let Some(plugin) = selected_by_name(winner).filter(|p| p.depth != 0.0) else {
            kept.push(index);
            continue;
        };
        let exec = exec_type(&gated)?;
        let identities = package_identities(ctx, plugin, git_locks)?;
        let decision =
            evaluate_executable_type(&context, &identities, exec).map_err(TrustError::Policy)?;
        if decision.outcome == ExecOutcome::Allowed {
            kept.push(index);
            continue;
        }
        let package_ref = package_ref_for(ctx, plugin, git_locks)?;
        match parked.iter_mut().find(|(r, _)| *r == package_ref) {
            Some((_, types)) => {
                if !types.contains(&exec) {
                    types.push(exec);
                }
            }
            None => parked.push((package_ref, vec![exec])),
        }
    }
    Ok(ExecutableTrustApplyResult {
        opted_in: true,
        warnings: context.warnings.clone(),
        context,
        resources: kept,
        parked,
        reports,
        exec_statuses,
    })
}

/// `overlappingDeployedHashes`: the expected hashes whose path is among the files, in the
/// expected order.
pub fn overlapping_deployed_hashes(
    expected: &[(String, String)],
    files: &[String],
) -> Vec<(String, String)> {
    expected
        .iter()
        .filter(|(path, _)| files.contains(path))
        .cloned()
        .collect()
}
