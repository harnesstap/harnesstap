//! `src/services/executable-trust.ts`: the trust gate for executable primitives (hooks,
//! `bin/` folders and self-defined MCP servers) from dependency packages, read from the org
//! policy, the project's `apm.yml` and the user's `~/.harnesstap/config.jsonc`.
//!
//! Ported: the grant matching, the layered decision, the context and the installed-package
//! reports read from the lockfile, the grant writers, and the checks `approve`, `deny`,
//! `policy explain` and `audit` use. The apply-time gate (`applyExecutableTrustGate`,
//! `packageIdentities`, `packageRefFor`, `reportForPlugin`) comes with the apply port.
//!
//! The writers refuse with [`TrustError::Held`], writing nothing, where the original would
//! drop something on its rewrite or write what this port cannot reproduce: an `apm.yml` with
//! a comment, an alias, a possibly non-finite number or a `__proto__` key; a user config that
//! is not plain JSON holding an object (the original drops its comments, or replaces a file it
//! cannot read with only the grant); and a `__proto__` ref.

use std::path::Path;

use emit_rs::js::{ordered_entries, trim, truthy};
use lockfile_rs::{ExecStatus, LockEntry, LockError, Lockfile};
use models_rs::Ctx;
use models_rs::resource::Resource;
use serde_json::{Map, Value, json};

use crate::policy::{
    APM_POLICY_FILENAME, LoadOptions, LoadResult, OrgExecutablePolicy, PolicyError,
    load_project_policy, match_policy_pattern,
};

const APM_MANIFEST_FILENAME: &str = "apm.yml";

/// `EXEC_TYPES`.
pub const EXEC_TYPES: [&str; 3] = ["hooks", "bin", "mcp"];

/// `ExecOutcome`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecOutcome {
    Allowed,
    Denied,
    GatedPendingApproval,
}

impl ExecOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::Denied => "denied",
            Self::GatedPendingApproval => "gated_pending_approval",
        }
    }
}

/// `ExecLayer`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecLayer {
    OrgDenyAll,
    OrgDeny,
    UserDeny,
    ProjectDeny,
    ProjectAllow,
    UserAllow,
    OrgRecommend,
    None,
}

impl ExecLayer {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OrgDenyAll => "org-deny-all",
            Self::OrgDeny => "org-deny",
            Self::UserDeny => "user-deny",
            Self::ProjectDeny => "project-deny",
            Self::ProjectAllow => "project-allow",
            Self::UserAllow => "user-allow",
            Self::OrgRecommend => "org-recommend",
            Self::None => "none",
        }
    }
}

/// What a call failed with, as the original would throw it.
#[derive(Debug)]
pub enum TrustError {
    /// A plain `Error` with this message.
    Thrown(String),
    /// A `PolicyError`, or picomatch's error on a policy pattern.
    Policy(PolicyError),
    /// The `yaml` package's `YAMLParseError`, or YAML this port does not read.
    Yaml(yaml_rs::YamlError),
    /// `readLockfile` failed.
    Lock(LockError),
    /// The plugin model failed to read its database.
    Model(String),
    /// A file system error.
    Io(std::io::Error),
    /// The original would write what this port does not reproduce; nothing was written.
    Held(String),
}

impl std::fmt::Display for TrustError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TrustError::Thrown(m) | TrustError::Model(m) | TrustError::Held(m) => f.write_str(m),
            TrustError::Policy(e) => e.fmt(f),
            TrustError::Yaml(e) => e.fmt(f),
            TrustError::Lock(e) => e.fmt(f),
            TrustError::Io(e) => e.fmt(f),
        }
    }
}

pub type Result<T> = std::result::Result<T, TrustError>;

/// `ExecTypeFlags`, in assignment order.
pub type ExecTypeFlags = Vec<(&'static str, bool)>;

/// `Record<string, ExecTypeFlags>` in `Object.keys` order.
pub type GrantMap = Vec<(String, ExecTypeFlags)>;

/// `ExecGrantMap`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExecGrantMap {
    pub allow: GrantMap,
    pub deny: GrantMap,
}

/// `ProjectExecutables`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectExecutables {
    pub present: bool,
    pub allow: GrantMap,
    pub deny: GrantMap,
}

/// `ExecutableTrustContext`.
#[derive(Clone, Debug, PartialEq)]
pub struct ExecutableTrustContext {
    pub opted_in: bool,
    pub warnings: Vec<String>,
    pub org: Option<OrgExecutablePolicy>,
    pub bin_deploy_deny_all: bool,
    pub bin_deploy_deny: Vec<String>,
    pub project: ProjectExecutables,
    pub user: ExecGrantMap,
}

/// `ExecTypeDecision`.
#[derive(Clone, Debug, PartialEq)]
pub struct ExecTypeDecision {
    pub exec_type: &'static str,
    pub outcome: ExecOutcome,
    pub layer: ExecLayer,
    pub shadowed: Vec<(ExecLayer, ExecOutcome)>,
}

/// `PackageTrustReport`. `gated_types` holds strings: the original's exhaustive switch
/// returns a resource type it does not know as is.
#[derive(Clone, Debug, PartialEq)]
pub struct PackageTrustReport {
    pub package_ref: String,
    pub name: String,
    pub version: String,
    pub identities: Vec<String>,
    pub gated_types: Vec<String>,
    pub decisions: Vec<ExecTypeDecision>,
    pub exec_status: ExecStatus,
}

impl ExecTypeDecision {
    pub fn to_json(&self) -> Value {
        json!({
            "type": self.exec_type,
            "outcome": self.outcome.as_str(),
            "layer": self.layer.as_str(),
            "shadowed": self.shadowed.iter().map(|(l, o)| json!({
                "layer": l.as_str(),
                "outcome": o.as_str(),
            })).collect::<Vec<_>>(),
        })
    }
}

impl PackageTrustReport {
    pub fn to_json(&self) -> Value {
        json!({
            "ref": self.package_ref,
            "name": self.name,
            "version": self.version,
            "identities": self.identities,
            "gatedTypes": self.gated_types,
            "decisions": self.decisions.iter().map(ExecTypeDecision::to_json).collect::<Vec<_>>(),
            "execStatus": self.exec_status.as_str(),
        })
    }
}

fn js_lower(s: &str) -> String {
    s.to_lowercase()
}

/// `grantKeyBase`.
pub fn grant_key_base(value: &str) -> String {
    let base = match value.rfind('#') {
        Some(hash) if hash > 0 => &value[..hash],
        _ => value,
    };
    trim(base).to_owned()
}

/// `ownerRepoFromIdentity`.
pub fn owner_repo_from_identity(identity: &str) -> String {
    let full = grant_key_base(identity);
    let base = strip_git_suffix(&full);
    let parts: Vec<&str> = base.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() >= 3 && (parts[0].contains('.') || parts[0] == "localhost") {
        return format!("{}/{}", parts[1], parts[2]);
    }
    if parts.len() >= 2 {
        return format!("{}/{}", parts[parts.len() - 2], parts[parts.len() - 1]);
    }
    base.to_owned()
}

/// `.replace(/\.git$/i, "")`: without the `u` flag, `/i` never maps a non-ASCII letter to
/// an ASCII one, so this is an ASCII case-insensitive suffix.
fn strip_git_suffix(value: &str) -> &str {
    let b = value.as_bytes();
    if b.len() >= 4 && b[b.len() - 4..].eq_ignore_ascii_case(b".git") {
        &value[..value.len() - 4]
    } else {
        value
    }
}

fn identity_bases(identity: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for entry in [
        js_lower(&grant_key_base(identity)),
        js_lower(&owner_repo_from_identity(identity)),
    ] {
        if !entry.is_empty() && !out.contains(&entry) {
            out.push(entry);
        }
    }
    out
}

/// `exactGrantMatch`.
pub fn exact_grant_match<S: AsRef<str>>(grant_key: &str, identities: &[S]) -> bool {
    let grant_bases = identity_bases(grant_key);
    identities.iter().any(|identity| {
        identity_bases(identity.as_ref())
            .iter()
            .any(|base| grant_bases.contains(base))
    })
}

/// `globGrantMatch`.
pub fn glob_grant_match<S: AsRef<str>>(
    pattern: &str,
    identities: &[S],
) -> std::result::Result<bool, PolicyError> {
    let mut candidates: Vec<String> = Vec::new();
    for identity in identities {
        for base in identity_bases(identity.as_ref()) {
            if !candidates.contains(&base) {
                candidates.push(base);
            }
        }
    }
    Ok(match_policy_pattern(pattern, &candidates)? || match_policy_pattern(pattern, identities)?)
}

fn as_record(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

/// `parseTypeFlags`.
fn parse_type_flags(value: &Value, field: &str) -> Result<ExecTypeFlags> {
    let Some(record) = as_record(value) else {
        return Err(TrustError::Thrown(format!(
            "{field} must be a mapping of executable types"
        )));
    };
    Ok(EXEC_TYPES
        .iter()
        .filter_map(|t| record.get(*t).and_then(Value::as_bool).map(|b| (*t, b)))
        .collect())
}

/// `grants[key] = flags`: a later key wins in the earlier one's place.
fn assign(grants: &mut GrantMap, key: String, flags: ExecTypeFlags) {
    match grants.iter_mut().find(|(k, _)| *k == key) {
        Some(slot) => slot.1 = flags,
        None => grants.push((key, flags)),
    }
}

/// `parseGrantMap`.
fn parse_grant_map(value: Option<&Value>, field: &str) -> Result<GrantMap> {
    let value = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(v) => v,
    };
    let Some(record) = as_record(value) else {
        return Err(TrustError::Thrown(format!("{field} must be a mapping")));
    };
    let mut grants = Vec::new();
    for (key, entry) in ordered_entries(record) {
        let trimmed = trim(key);
        if trimmed.is_empty() {
            continue;
        }
        if trimmed == "__proto__" {
            return Err(TrustError::Held(format!("{field} has a __proto__ key")));
        }
        let flags = parse_type_flags(entry, &format!("{field}.{key}"))?;
        assign(&mut grants, trimmed.to_owned(), flags);
    }
    Ok(grants)
}

/// `parseProjectExecutables`; `None` is `undefined`.
pub fn parse_project_executables(value: Option<&Value>) -> Result<ProjectExecutables> {
    let value = match value {
        None => return Ok(ProjectExecutables::default()),
        Some(Value::Null) => {
            return Ok(ProjectExecutables {
                present: true,
                ..Default::default()
            });
        }
        Some(v) => v,
    };
    let Some(record) = as_record(value) else {
        return Err(TrustError::Thrown("executables must be a mapping".into()));
    };
    Ok(ProjectExecutables {
        present: true,
        allow: parse_grant_map(record.get("allow"), "executables.allow")?,
        deny: parse_grant_map(record.get("deny"), "executables.deny")?,
    })
}

/// `parseUserExecutables`.
pub fn parse_user_executables(value: Option<&Value>) -> Result<ExecGrantMap> {
    let Some(record) = value.and_then(as_record) else {
        return Ok(ExecGrantMap::default());
    };
    Ok(ExecGrantMap {
        allow: parse_grant_map(record.get("allow"), "executables.allow")?,
        deny: parse_grant_map(record.get("deny"), "executables.deny")?,
    })
}

fn join(dir: &str, name: &str) -> String {
    format!("{}/{name}", dir.trim_end_matches('/'))
}

fn exists(path: &str) -> bool {
    Path::new(path).exists()
}

/// `userConfigPath`.
pub fn user_config_path(harnesstap_dir: &str) -> String {
    let jsonc = join(harnesstap_dir, "config.jsonc");
    let json = join(harnesstap_dir, "config.json");
    if exists(&jsonc) || !exists(&json) {
        jsonc
    } else {
        json
    }
}

/// `readFileSync(path, "utf8")`.
fn read_text(path: &str) -> std::io::Result<String> {
    std::fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// `loadUserExecutables`: any failure reads as no grants.
/// `loadUserExecutables`. The original swallows every error into empty grants; a held key is
/// passed on instead, since the original keeps the user's other grants (their denies among
/// them) where empty grants would drop them.
pub fn load_user_executables(harnesstap_dir: &str) -> Result<ExecGrantMap> {
    let path = user_config_path(harnesstap_dir);
    if !exists(&path) {
        return Ok(ExecGrantMap::default());
    }
    let Ok(text) = read_text(&path) else {
        return Ok(ExecGrantMap::default());
    };
    match settings_rs::parse_jsonc(&text) {
        Ok(Value::Object(parsed)) => match parse_user_executables(parsed.get("executables")) {
            Err(held @ TrustError::Held(_)) => Err(held),
            parsed => Ok(parsed.unwrap_or_default()),
        },
        _ => Ok(ExecGrantMap::default()),
    }
}

/// `loadProjectExecutables`.
pub fn load_project_executables(project_root: &str) -> Result<ProjectExecutables> {
    let path = join(project_root, APM_MANIFEST_FILENAME);
    if !exists(&path) {
        return Ok(ProjectExecutables::default());
    }
    let text = read_text(&path).map_err(TrustError::Io)?;
    match yaml_rs::parse(&text).map_err(TrustError::Yaml)? {
        Value::Object(parsed) => match parsed.get("executables") {
            None => Ok(ProjectExecutables::default()),
            Some(v) => parse_project_executables(Some(v)),
        },
        _ => Ok(ProjectExecutables::default()),
    }
}

/// `buildExecutableTrustContext({ projectRoot })`.
pub fn build_executable_trust_context(
    project_root: &str,
    harnesstap_dir: &str,
) -> Result<ExecutableTrustContext> {
    let loaded = load_project_policy(LoadOptions {
        project_root,
        ..Default::default()
    })
    .map_err(TrustError::Io)?;
    build_executable_trust_context_from(project_root, harnesstap_dir, loaded)
}

/// `buildExecutableTrustContext({ projectRoot, loaded })`: the policy already loaded.
pub fn build_executable_trust_context_from(
    project_root: &str,
    harnesstap_dir: &str,
    loaded: LoadResult,
) -> Result<ExecutableTrustContext> {
    // A policy the original reads may be YAML yaml-rs refuses: the gate would then run with
    // no org policy where the original applies one.
    if loaded
        .violations
        .iter()
        .any(|v| v.message.starts_with("Invalid YAML in "))
    {
        return Err(TrustError::Held(format!(
            "{APM_POLICY_FILENAME} is not valid YAML"
        )));
    }
    let project = load_project_executables(project_root)?;
    let user = load_user_executables(harnesstap_dir)?;
    let policy = loaded.policy;
    let mut warnings = loaded.warnings;
    if let Some(p) = &policy {
        warnings.extend(p.warnings.iter().cloned());
        warnings.extend(p.executables.warnings.iter().cloned());
    }
    let opted_in = project.present
        || policy
            .as_ref()
            .is_some_and(|p| p.executables.non_empty || p.bin_deploy_non_empty);
    Ok(ExecutableTrustContext {
        opted_in,
        warnings,
        bin_deploy_deny_all: policy.as_ref().is_some_and(|p| p.bin_deploy_deny_all),
        bin_deploy_deny: policy
            .as_ref()
            .map(|p| p.bin_deploy_deny.clone())
            .unwrap_or_default(),
        org: policy.map(|p| p.executables),
        project,
        user,
    })
}

fn grant_hits_type<S: AsRef<str>>(grants: &GrantMap, identities: &[S], exec_type: &str) -> bool {
    grants.iter().any(|(key, flags)| {
        flags.iter().any(|(t, on)| *t == exec_type && *on) && exact_grant_match(key, identities)
    })
}

fn org_list_hits<S: AsRef<str>>(
    patterns: &[String],
    identities: &[S],
    glob: bool,
) -> std::result::Result<bool, PolicyError> {
    for pattern in patterns {
        let hit = if glob {
            glob_grant_match(pattern, identities)?
        } else {
            exact_grant_match(pattern, identities)
        };
        if hit {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `evaluateExecutableType`.
pub fn evaluate_executable_type<S: AsRef<str>>(
    context: &ExecutableTrustContext,
    identities: &[S],
    exec_type: &'static str,
) -> std::result::Result<ExecTypeDecision, PolicyError> {
    use ExecLayer as L;
    use ExecOutcome as O;
    let mut hits: Vec<(ExecLayer, ExecOutcome)> = Vec::new();
    let org = context.org.as_ref();
    if org.is_some_and(|o| o.deny_all) {
        hits.push((L::OrgDenyAll, O::Denied));
    } else if let Some(o) = org
        && org_list_hits(&o.deny, identities, true)?
    {
        hits.push((L::OrgDeny, O::Denied));
    }
    if exec_type == "bin"
        && (context.bin_deploy_deny_all
            || org_list_hits(&context.bin_deploy_deny, identities, true)?)
    {
        hits.push((L::OrgDeny, O::Denied));
    }
    if grant_hits_type(&context.user.deny, identities, exec_type) {
        hits.push((L::UserDeny, O::Denied));
    }
    if grant_hits_type(&context.project.deny, identities, exec_type) {
        hits.push((L::ProjectDeny, O::Denied));
    }
    if grant_hits_type(&context.project.allow, identities, exec_type) {
        hits.push((L::ProjectAllow, O::Allowed));
    }
    if grant_hits_type(&context.user.allow, identities, exec_type) {
        hits.push((L::UserAllow, O::Allowed));
    }
    if let Some(o) = org
        && org_list_hits(&o.recommend, identities, false)?
    {
        hits.push((L::OrgRecommend, O::Allowed));
    }
    let mut hits = hits.into_iter();
    Ok(match hits.next() {
        None => ExecTypeDecision {
            exec_type,
            outcome: O::GatedPendingApproval,
            layer: L::None,
            shadowed: Vec::new(),
        },
        Some((layer, outcome)) => ExecTypeDecision {
            exec_type,
            outcome,
            layer,
            shadowed: hits.collect(),
        },
    })
}

/// `execStatusFromDecisions`.
pub fn exec_status_from_decisions(
    gated_types: &[String],
    decisions: &[ExecTypeDecision],
) -> ExecStatus {
    if gated_types.is_empty() {
        return ExecStatus::Absent;
    }
    let relevant: Vec<&ExecTypeDecision> = decisions
        .iter()
        .filter(|d| gated_types.iter().any(|t| t == d.exec_type))
        .collect();
    if relevant.iter().any(|d| d.outcome == ExecOutcome::Denied) {
        return ExecStatus::Denied;
    }
    if relevant
        .iter()
        .any(|d| d.outcome == ExecOutcome::GatedPendingApproval)
    {
        return ExecStatus::GatedPendingApproval;
    }
    ExecStatus::Deployed
}

/// `gatedTypeForResource`. A type the original's switch does not know comes back as is.
pub fn gated_type_for_resource(resource: &Resource) -> Result<Option<String>> {
    Ok(match resource.resource_type.as_str() {
        "hook" => Some("hooks".into()),
        "mcp_server" => {
            // `metadata.command` throws a `TypeError` on `null` and reads `undefined` on
            // any other value that is not an object.
            if resource.metadata.is_null() {
                return Err(TrustError::Held(format!(
                    "mcp_server resource {} has no metadata",
                    resource.name
                )));
            }
            let set = |k: &str| resource.metadata.get(k).is_some_and(truthy);
            (set("command") || set("url")).then(|| "mcp".into())
        }
        "instruction" | "skill" | "rule" | "permission" | "agent" | "command" | "env_var"
        | "model_config" | "plugin" => None,
        other => Some(other.to_owned()),
    })
}

fn push_unique(out: &mut Vec<String>, value: String) {
    if !out.contains(&value) {
        out.push(value);
    }
}

/// `gatedTypesForPlugin`. A relative `origin_locator` is read against `cwd`, as `existsSync`
/// reads it against `process.cwd()`.
pub fn gated_types_for_plugin(ctx: &Ctx, plugin_id: &str, cwd: &str) -> Result<Vec<String>> {
    let resources =
        plugin_model_rs::get_plugin_resources(ctx, plugin_id).map_err(TrustError::Model)?;
    let mut types = Vec::new();
    for attached in &resources {
        if let Some(t) = gated_type_for_resource(&attached.resource)? {
            push_unique(&mut types, t);
        }
    }
    let plugin = plugin_model_rs::get_plugin_by_id(ctx, plugin_id).map_err(TrustError::Model)?;
    let locator = plugin.and_then(|p| p.origin_locator).unwrap_or_default();
    if (os_rs::is_absolute(&locator) || locator.starts_with("./") || locator.starts_with("../"))
        && exists(&db_rs::paths::posix_resolve(cwd, &format!("{locator}/bin")))
    {
        push_unique(&mut types, "bin".into());
    }
    Ok(types)
}

fn decisions_for<S: AsRef<str>>(
    context: &ExecutableTrustContext,
    identities: &[S],
) -> Result<Vec<ExecTypeDecision>> {
    EXEC_TYPES
        .iter()
        .map(|t| evaluate_executable_type(context, identities, t).map_err(TrustError::Policy))
        .collect()
}

fn present(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|v| !v.is_empty())
}

/// `reportFromLockEntry`.
fn report_from_lock_entry(
    context: &ExecutableTrustContext,
    model: &Ctx,
    entry: &LockEntry,
    cwd: &str,
) -> Result<PackageTrustReport> {
    let mut identities = vec![
        entry.name.clone(),
        format!("{}#{}", entry.name, entry.version),
    ];
    if let Some(repo) = present(&entry.repo_url) {
        identities.push(repo.to_owned());
        identities.push(owner_repo_from_identity(repo));
    }
    let by_version = if entry.version.is_empty() {
        None
    } else {
        plugin_model_rs::get_plugin_by_name(model, &entry.name, Some(&entry.version))
            .map_err(TrustError::Model)?
    };
    let library = match by_version {
        Some(p) => Some(p),
        None => plugin_model_rs::get_plugin_by_name(model, &entry.name, None)
            .map_err(TrustError::Model)?,
    };
    let gated_types = match library {
        Some(p) => gated_types_for_plugin(model, &p.id, cwd)?,
        None => Vec::new(),
    };
    let decisions = decisions_for(context, &identities)?;
    let computed = exec_status_from_decisions(&gated_types, &decisions);
    Ok(PackageTrustReport {
        package_ref: present(&entry.repo_url)
            .map_or_else(|| entry.name.clone(), owner_repo_from_identity),
        name: entry.name.clone(),
        version: entry.version.clone(),
        identities,
        gated_types,
        decisions,
        exec_status: if context.opted_in {
            entry.exec_status.unwrap_or(computed)
        } else {
            ExecStatus::Absent
        },
    })
}

/// `installedTrustReports(context, { lock })`. `model` is the plugin database, which the
/// original opens only when a lock entry needs it: a lock with plugins and no `model` holds.
pub fn installed_trust_reports(
    context: &ExecutableTrustContext,
    lock: Option<&Lockfile>,
    model: Option<&Ctx>,
    cwd: &str,
) -> Result<Vec<PackageTrustReport>> {
    let Some(lock) = lock else {
        return Ok(Vec::new());
    };
    if lock.plugins.is_empty() {
        return Ok(Vec::new());
    }
    let Some(model) = model else {
        return Err(TrustError::Held(
            "The lockfile has plugins, and there is no HarnessTap library yet. Run ht init".into(),
        ));
    };
    lock.plugins
        .iter()
        .map(|entry| report_from_lock_entry(context, model, entry, cwd))
        .collect()
}

/// `readLockfile(projectRoot)`.
pub fn read_lockfile(project_root: &str) -> Result<Option<Lockfile>> {
    lockfile_rs::read_lockfile(project_root).map_err(TrustError::Lock)
}

/// One `findRequiredExecutableViolations` entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequiredViolation {
    pub code: &'static str,
    pub message: String,
    pub subject: String,
}

/// `findRequiredExecutableViolations`.
pub fn find_required_executable_violations(
    require: &[String],
    lock: Option<&Lockfile>,
    reports: &[PackageTrustReport],
) -> Vec<RequiredViolation> {
    let mut violations = Vec::new();
    for package_ref in require {
        let report = reports.iter().find(|r| {
            let mut ids = vec![r.package_ref.clone(), r.name.clone()];
            ids.extend(r.identities.iter().cloned());
            exact_grant_match(package_ref, &ids)
        });
        let lock_entry = lock.and_then(|l| {
            l.plugins.iter().find(|e| {
                let mut ids = vec![e.name.clone()];
                if let Some(repo) = present(&e.repo_url) {
                    ids.push(repo.to_owned());
                    ids.push(owner_repo_from_identity(repo));
                }
                exact_grant_match(package_ref, &ids)
            })
        });
        let status = lock_entry
            .and_then(|e| e.exec_status)
            .or(report.map(|r| r.exec_status));
        let is_present = lock_entry.is_some() || report.is_some();
        if !is_present
            || matches!(
                status,
                Some(ExecStatus::Denied | ExecStatus::GatedPendingApproval)
            )
        {
            let detail = if is_present {
                format!(
                    "has untrusted executables ({})",
                    status.map_or("undefined", ExecStatus::as_str)
                )
            } else {
                "is not installed".to_owned()
            };
            violations.push(RequiredViolation {
                code: "required-executable-untrusted",
                message: format!("Required package {package_ref} {detail}"),
                subject: package_ref.clone(),
            });
        }
    }
    violations
}

/// `recommendRefs`.
pub fn recommend_refs(org: Option<&OrgExecutablePolicy>) -> Vec<String> {
    org.map(|o| o.recommend.clone()).unwrap_or_default()
}

/// `pendingRefs`.
pub fn pending_refs(reports: &[PackageTrustReport]) -> Vec<String> {
    reports
        .iter()
        .filter(|r| r.exec_status == ExecStatus::GatedPendingApproval)
        .map(|r| r.package_ref.clone())
        .collect()
}

/// `quoteCliArg` (`src/copy/cli.ts`).
pub fn quote_cli_arg(value: &str) -> String {
    if value.is_empty() {
        return "\"\"".into();
    }
    if value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"_./:@+=-".contains(&b))
    {
        return value.to_owned();
    }
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn remedy(verb: &str, refs: &[String]) -> String {
    if refs.is_empty() {
        return format!("ht {verb} <PACKAGE_REF>");
    }
    let quoted: Vec<String> = refs.iter().map(|r| quote_cli_arg(r)).collect();
    trim(&format!("ht {verb} {}", quoted.join(" "))).to_owned()
}

/// `formatApproveRemedy`.
pub fn format_approve_remedy(refs: &[String]) -> String {
    remedy("approve", refs)
}

/// `formatDenyRemedy`.
pub fn format_deny_remedy(refs: &[String]) -> String {
    remedy("deny", refs)
}

/// `"allow"` or `"deny"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrantSide {
    Allow,
    Deny,
}

impl GrantSide {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
        }
    }
}

/// `mergeGrantFlags`.
fn merge_grant_flags(existing: Option<ExecTypeFlags>, types: Option<&[&'static str]>) -> Value {
    let flags: ExecTypeFlags = match types {
        None | Some([]) => EXEC_TYPES.iter().map(|t| (*t, true)).collect(),
        Some(types) => {
            let mut next = existing.unwrap_or_default();
            for t in types {
                match next.iter_mut().find(|(k, _)| k == t) {
                    Some(slot) => slot.1 = true,
                    None => next.push((t, true)),
                }
            }
            next
        }
    };
    Value::Object(
        flags
            .into_iter()
            .map(|(k, v)| (k.to_owned(), Value::Bool(v)))
            .collect(),
    )
}

/// The grant written into `document.executables[side]`, as the writers do it.
fn merge_grant(
    document: &mut Map<String, Value>,
    side: GrantSide,
    refs: &[String],
    types: Option<&[&'static str]>,
) -> Result<()> {
    let mut current = document
        .get("executables")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut grants = current
        .get(side.as_str())
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for package_ref in refs {
        if package_ref == "__proto__" {
            return Err(TrustError::Held("__proto__ is not a package name".into()));
        }
        let field = format!("executables.{}.{package_ref}", side.as_str());
        let existing = match grants.get(package_ref) {
            Some(v) if v.is_object() => Some(parse_type_flags(v, &field)?),
            _ => None,
        };
        grants.insert(package_ref.clone(), merge_grant_flags(existing, types));
    }
    current.insert(side.as_str().into(), Value::Object(grants));
    document.insert("executables".into(), Value::Object(current));
    Ok(())
}

/// A YAML comment starts at a line start or after whitespace; a `#` after any other ASCII
/// graphic character (`tools#1.0.0`) is part of a scalar.
fn may_hold_comment(text: &str) -> bool {
    let bytes = text.as_bytes();
    text.match_indices('#')
        .any(|(i, _)| i == 0 || !bytes[i - 1].is_ascii_graphic())
}

/// `writeProjectExecutableGrant`.
pub fn write_project_executable_grant(
    project_root: &str,
    side: GrantSide,
    refs: &[String],
    types: Option<&[&'static str]>,
) -> Result<()> {
    let path = join(project_root, APM_MANIFEST_FILENAME);
    // The text whose comments the rewrite keeps.
    let mut commented = None;
    let mut document = if exists(&path) {
        let text = read_text(&path).map_err(TrustError::Io)?;
        let parsed = yaml_rs::parse(&text).map_err(TrustError::Yaml)?;
        let Value::Object(map) = parsed else {
            return Err(TrustError::Thrown(format!("{path} must be a YAML mapping")));
        };
        if yaml_rs::has_alias(&text) {
            return Err(TrustError::Held(format!(
                "{APM_MANIFEST_FILENAME} uses YAML aliases"
            )));
        }
        if yaml_rs::may_hold_non_finite(&text) {
            return Err(TrustError::Held(format!(
                "{APM_MANIFEST_FILENAME} may hold a number HarnessTap cannot read"
            )));
        }
        if text.contains("__proto__") {
            return Err(TrustError::Held(format!(
                "{APM_MANIFEST_FILENAME} has a __proto__ key"
            )));
        }
        commented = may_hold_comment(&text).then_some(text);
        map
    } else {
        let mut map = Map::new();
        map.insert("name".into(), "project".into());
        map.insert("version".into(), "1.0.0".into());
        map
    };
    merge_grant(&mut document, side, refs, types)?;
    let document = Value::Object(document);
    let text = match commented {
        None => yaml_rs::stringify(&document),
        Some(source) => {
            let lost = std::cell::Cell::new(false);
            let text = yaml_rs::edit_yaml_preserving_comments(
                &source,
                &document,
                &yaml_rs::stringify,
                &|| {
                    lost.set(true);
                    String::new()
                },
            )
            .map_err(TrustError::Yaml)?;
            if lost.get() {
                return Err(TrustError::Held(format!(
                    "{APM_MANIFEST_FILENAME} has comments this change would remove. Edit its executables section by hand"
                )));
            }
            text
        }
    };
    std::fs::write(&path, text).map_err(TrustError::Io)
}

/// `writeUserExecutableGrant`.
pub fn write_user_executable_grant(
    harnesstap_dir: &str,
    side: GrantSide,
    refs: &[String],
    types: Option<&[&'static str]>,
) -> Result<()> {
    let path = user_config_path(harnesstap_dir);
    let mut document = if exists(&path) {
        let text = read_text(&path).map_err(TrustError::Io)?;
        let held = |why: &str| TrustError::Held(format!("{path} {why}"));
        let parsed = js_json_rs::parse_bounded(&text)
            .ok_or_else(|| held("is nested too deep to read"))?
            .map_err(|_| held("is not plain JSON. Remove its comments first"))?;
        let Some(Value::Object(map)) = parsed.to_value() else {
            return Err(held("does not hold a JSON object"));
        };
        if text.contains("__proto__") {
            return Err(held("has a __proto__ key"));
        }
        map
    } else {
        Map::new()
    };
    merge_grant(&mut document, side, refs, types)?;
    std::fs::create_dir_all(harnesstap_dir).map_err(TrustError::Io)?;
    std::fs::write(
        user_config_path(harnesstap_dir),
        format!(
            "{}\n",
            emit_rs::json::stringify(&Value::Object(document), "  ")
        ),
    )
    .map_err(TrustError::Io)
}

/// The context as the original's object reads, for recordings.
pub fn context_json(context: &ExecutableTrustContext) -> Value {
    let flags = |f: &ExecTypeFlags| {
        Value::Object(
            f.iter()
                .map(|(k, v)| ((*k).to_owned(), Value::Bool(*v)))
                .collect(),
        )
    };
    let grants =
        |g: &GrantMap| Value::Object(g.iter().map(|(k, f)| (k.clone(), flags(f))).collect());
    let mut out = Map::new();
    out.insert("optedIn".into(), context.opted_in.into());
    out.insert("warnings".into(), json!(context.warnings));
    if let Some(org) = &context.org {
        out.insert(
            "org".into(),
            serde_json::to_value(org).unwrap_or(Value::Null),
        );
    }
    out.insert(
        "binDeployDenyAll".into(),
        context.bin_deploy_deny_all.into(),
    );
    out.insert("binDeployDeny".into(), json!(context.bin_deploy_deny));
    out.insert(
        "project".into(),
        json!({
            "present": context.project.present,
            "allow": grants(&context.project.allow),
            "deny": grants(&context.project.deny),
        }),
    );
    out.insert(
        "user".into(),
        json!({ "allow": grants(&context.user.allow), "deny": grants(&context.user.deny) }),
    );
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_user_grant_key_keeps_the_user_denies() {
        let dir = std::env::temp_dir().join(format!("et-proto-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir_s = dir.to_string_lossy().into_owned();
        let write = |text: &str| std::fs::write(dir.join("config.json"), text).unwrap();
        write(
            r#"{"executables":{"deny":{"acme/tools":{"bin":true}},"allow":{"__proto__":{"bin":true}}}}"#,
        );
        assert!(matches!(
            load_user_executables(&dir_s),
            Err(TrustError::Held(_))
        ));
        write(r#"{"executables":{"deny":{"acme/tools":{"bin":true}}}}"#);
        assert_eq!(load_user_executables(&dir_s).unwrap().deny.len(), 1);
        // Errors the original swallows still give empty grants.
        write(r#"{"executables":{"deny":{"acme/tools":5}}}"#);
        assert!(load_user_executables(&dir_s).unwrap().deny.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn comments_need_a_separator() {
        assert!(may_hold_comment("# a"));
        assert!(may_hold_comment("a: 1 # b"));
        assert!(may_hold_comment("a: 1\t#b"));
        assert!(may_hold_comment("\u{feff}# a"));
        assert!(!may_hold_comment("tools#1.0.0: {}"));
        assert!(!may_hold_comment("a: \"x#y\""));
    }

    #[test]
    fn quote_cli_arg_matches_copy_cli() {
        assert_eq!(quote_cli_arg(""), "\"\"");
        assert_eq!(quote_cli_arg("acme/tools"), "acme/tools");
        assert_eq!(quote_cli_arg("a b"), "\"a b\"");
        assert_eq!(quote_cli_arg("x\"y\\z"), "\"x\\\"y\\\\z\"");
        assert_eq!(format_approve_remedy(&[]), "ht approve <PACKAGE_REF>");
        assert_eq!(
            format_deny_remedy(&["a/b".into(), "c d".into()]),
            "ht deny a/b \"c d\""
        );
    }
}
