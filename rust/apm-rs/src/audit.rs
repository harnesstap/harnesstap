//! `src/services/audit.ts`: `auditProject`, the hidden-Unicode scan with the lockfile
//! integrity check, the project policy and the required executables.
//!
//! The `--strip` writes are returned in [`AuditResult::writes`] instead of being made, so the
//! caller writes only once it knows it prints the outcome. Everything the port cannot answer
//! exactly comes back as [`AuditError::Held`]: a run that still has to go to the original.

use std::path::Path;

use lockfile_rs::{DeployedFile, DeployedHashIssue, LockError, Lockfile};
use models_rs::Ctx;

use crate::executable_trust::{
    TrustError, build_executable_trust_context_from, find_required_executable_violations,
    installed_trust_reports,
};
use crate::manifest::ManifestError;
use crate::path_containment::{
    PathEscapeError, WalkError, assert_contained_path, list_contained_files, posix_normalize,
    posix_relative, posix_resolve,
};
use crate::policy::{
    AuditPlanInput, Enforcement, Evaluation, LoadOptions, LoadStatus, PolicyError, Violation,
    build_audit_install_plan, evaluation_from_load, load_project_policy, overlay_primitives,
};
use crate::project_config::find_project_config;
use crate::unicode_scan::{
    Severity, UnicodeScanFinding, has_critical_unicode, scan_unicode_buffer, strip_hidden_unicode,
};

const SOURCE_DIRS: [&str; 8] = [
    ".apm/agents",
    ".apm/skills",
    ".apm/commands",
    ".apm/hooks",
    "agents",
    "skills",
    "commands",
    "hooks",
];

const ROOT_CONTEXT_FILES: [&str; 3] = ["AGENTS.md", "CLAUDE.md", "GEMINI.md"];

/// `AuditOptions`; `project_root` is already resolved.
#[derive(Clone, Copy, Debug, Default)]
pub struct AuditOptions<'a> {
    pub project_root: &'a str,
    pub file: Option<&'a str>,
    pub ci: bool,
    pub strip: bool,
    pub dry_run: bool,
    pub policy: Option<&'a str>,
    pub require_policy: bool,
}

/// What `auditProject` throws, as far as the port reproduces it.
#[derive(Debug)]
pub enum AuditError {
    /// `AuditUsageError`.
    Usage(String),
    /// Any other error, with the message the original prints.
    Thrown(String),
    /// The original has to run: an error whose text the port does not reproduce, or input
    /// it does not read the same way.
    Held(String),
}

/// `AuditResult`. `summary` is `[critical, warning, info]`.
#[derive(Debug)]
pub struct AuditResult {
    pub findings: Vec<UnicodeScanFinding>,
    pub integrity_ok: bool,
    pub issues: Vec<DeployedHashIssue>,
    pub policy: Evaluation,
    pub stripped: Vec<(String, usize)>,
    pub scanned_files: Vec<String>,
    pub exit_code: u8,
    /// The files `--strip` rewrites, absolute path then text, in the original's order.
    pub writes: Vec<(String, String)>,
}

type R<T> = Result<T, AuditError>;

fn escape(e: PathEscapeError) -> AuditError {
    AuditError::Thrown(e.message)
}

fn io(e: &std::io::Error) -> AuditError {
    AuditError::Held(format!("file system error: {e}"))
}

fn lock_error(e: LockError) -> AuditError {
    match e {
        LockError::Invalid(m) => AuditError::Thrown(m),
        other => AuditError::Held(format!("lockfile: {other:?}")),
    }
}

/// `existsSync`: follows symlinks, false on any error.
fn exists(path: &str) -> bool {
    std::fs::metadata(path).is_ok()
}

fn is_symlink(path: &str) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// `path.join(root, rel)`: concatenated, then normalized.
fn join(root: &str, rel: &str) -> String {
    posix_normalize(&format!("{root}/{rel}"))
}

fn utf16_sort(paths: &mut Vec<String>) {
    paths.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    paths.dedup();
}

fn collect_source_targets(project_root: &str) -> R<Vec<String>> {
    let mut files = Vec::new();
    for dir in SOURCE_DIRS {
        let absolute = join(project_root, dir);
        if !exists(&absolute) {
            continue;
        }
        if is_symlink(&absolute) {
            return Err(AuditError::Thrown(format!(
                "Path escapes the package root: {dir} (root: {project_root})"
            )));
        }
        let children = list_contained_files(&absolute).map_err(|e| match e {
            WalkError::Escape(e) => escape(e),
            WalkError::Io(e) => io(&e),
        })?;
        files.extend(children.into_iter().map(|child| format!("{dir}/{child}")));
    }
    for name in ROOT_CONTEXT_FILES {
        if exists(&join(project_root, name)) {
            files.push(name.to_owned());
        }
    }
    Ok(files)
}

fn resolve_file_target(project_root: &str, file: &str) -> R<String> {
    let resolved = if file.starts_with('/') {
        posix_resolve(&[file])
    } else {
        posix_resolve(&[project_root, file])
    };
    let rel = posix_relative(project_root, &resolved);
    assert_contained_path(project_root, &rel).map_err(escape)?;
    if !exists(&resolved) {
        return Err(AuditError::Usage(format!("File not found: {file}")));
    }
    Ok(rel)
}

fn scan_relative_file(project_root: &str, relative_path: &str) -> R<Vec<UnicodeScanFinding>> {
    assert_contained_path(project_root, relative_path).map_err(escape)?;
    let absolute = join(project_root, relative_path);
    if !exists(&absolute) {
        return Ok(Vec::new());
    }
    if is_symlink(&absolute) {
        return Err(AuditError::Thrown(format!(
            "Path escapes the package root: {relative_path} (root: {project_root})"
        )));
    }
    let bytes = std::fs::read(&absolute).map_err(|e| io(&e))?;
    Ok(scan_unicode_buffer(&bytes, relative_path))
}

/// `readRelativeText`: the UTF-8 reading, invalid sequences replaced.
fn read_relative_text(project_root: &str, relative_path: &str) -> R<Option<String>> {
    let absolute = join(project_root, relative_path);
    if !exists(&absolute) {
        return Ok(None);
    }
    if is_symlink(&absolute) {
        return Err(AuditError::Thrown(format!(
            "Path escapes the package root: {relative_path} (root: {project_root})"
        )));
    }
    let bytes = std::fs::read(&absolute).map_err(|e| io(&e))?;
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

fn integrity_for_lock(
    project_root: &str,
    lock: Option<&Lockfile>,
) -> R<(bool, Vec<DeployedHashIssue>)> {
    let Some(expected) = lock
        .and_then(|l| l.deployed_file_hashes.as_ref())
        .filter(|e| !e.is_empty())
    else {
        return Ok((true, Vec::new()));
    };
    let mut keys: Vec<String> = expected.iter().map(|(k, _)| k.clone()).collect();
    utf16_sort(&mut keys);
    let mut files = Vec::new();
    for path in keys {
        if let Some(content) = read_relative_text(project_root, &path)? {
            files.push(DeployedFile {
                path,
                content,
                managed_keys: None,
            });
        }
    }
    let issues =
        lockfile_rs::diff_deployed_file_hashes(expected, &files, None, None).map_err(lock_error)?;
    Ok((issues.is_empty(), issues))
}

fn skipped_policy() -> Evaluation {
    Evaluation {
        status: LoadStatus::Skipped,
        skipped_reason: Some("no-policy"),
        source: None,
        name: None,
        enforcement: Enforcement::Off,
        warnings: Vec::new(),
        violations: Vec::new(),
        blocks: false,
    }
}

/// The `catch (error instanceof PolicyError)` of `evaluateAuditPolicy`.
fn policy_failed(message: String) -> R<Evaluation> {
    // yaml-rs words its own parse errors: the original's text differs.
    if message.starts_with("Invalid YAML in ") {
        return Err(AuditError::Held(message));
    }
    Ok(Evaluation {
        status: LoadStatus::Failed,
        skipped_reason: None,
        source: None,
        name: None,
        enforcement: Enforcement::Block,
        warnings: Vec::new(),
        violations: vec![Violation {
            code: "policy-parse".into(),
            message,
            subject: None,
        }],
        blocks: true,
    })
}

/// The evaluation fails only on a glob picomatch refuses (`SyntaxError`, `TypeError`), which
/// the original lets through; held, as `approve` holds it.
fn glob_error(e: PolicyError) -> R<Evaluation> {
    Err(AuditError::Held(e.to_string()))
}

fn manifest_error(e: ManifestError) -> R<Evaluation> {
    match e.name.as_str() {
        "PolicyError" => policy_failed(e.message),
        "Error" | "BundleSymlinkError"
            if !e.message.starts_with("Invalid YAML in ")
                && !e
                    .message
                    .starts_with("Invalid project local overrides TOML: ")
                && !e.message.contains("(os error ") =>
        {
            Err(AuditError::Thrown(e.message))
        }
        _ => Err(AuditError::Held(format!("{}: {}", e.name, e.message))),
    }
}

fn trust_error(e: TrustError) -> R<Evaluation> {
    match e {
        TrustError::Thrown(m) => Err(AuditError::Thrown(m)),
        TrustError::Policy(p) => glob_error(p),
        TrustError::Lock(l) => Err(lock_error(l)),
        TrustError::Held(m) => Err(AuditError::Held(m)),
        other => Err(AuditError::Held(format!("{other:?}"))),
    }
}

/// `evaluateAuditPolicy`.
fn evaluate_audit_policy(
    options: &AuditOptions<'_>,
    lock: Option<&Lockfile>,
    harnesstap_dir: &str,
    model: Option<&Ctx>,
    cwd: &str,
) -> R<Evaluation> {
    let root = options.project_root;
    let manifest = match find_project_config(Path::new(root)) {
        Ok(m) => m,
        Err(e) => return manifest_error(e),
    };
    // ponytail: reads the overlay twice, once to see whether the port could read it at all.
    if let Err(e) = crate::overlay::inspect_apm_overlay(Path::new(root), &[])
        && e.name == "Unsupported"
    {
        return Err(AuditError::Held(e.message));
    }
    let primitives = overlay_primitives(Path::new(root));
    let plan = build_audit_install_plan(AuditPlanInput {
        overlay_primitives: &primitives,
        apm_dependencies: manifest.as_ref().map_or(&[], |m| &m.apm_dependencies),
        mcp_dependencies: manifest.as_ref().map_or(&[], |m| &m.mcp_dependencies),
        lock_plugins: lock.map_or(&[], |l| &l.plugins),
        lock_mcp_servers: lock.and_then(|l| l.mcp_servers.as_deref()),
    });
    let loaded = load_project_policy(LoadOptions {
        project_root: root,
        policy_path: options.policy,
        pin: manifest.as_ref().and_then(|m| m.policy_pin.clone()),
        require_policy: options.ci && options.require_policy,
    })
    .map_err(|e| io(&e))?;
    let evaluation = match evaluation_from_load(&loaded, &plan) {
        Ok(e) => e,
        Err(e) => return glob_error(e),
    };
    let require = loaded
        .policy
        .as_ref()
        .map(|p| p.executables.require.clone())
        .unwrap_or_default();
    let trust = match build_executable_trust_context_from(root, harnesstap_dir, loaded) {
        Ok(t) => t,
        Err(e) => return trust_error(e),
    };
    let reports = match installed_trust_reports(&trust, lock, model, cwd) {
        Ok(r) => r,
        Err(e) => return trust_error(e),
    };
    let required = find_required_executable_violations(&require, lock, &reports);
    if required.is_empty() {
        return Ok(evaluation);
    }
    let mut out = evaluation;
    out.violations
        .extend(required.into_iter().map(|v| Violation {
            code: v.code.into(),
            message: v.message,
            subject: Some(v.subject),
        }));
    out.blocks = out.blocks || options.ci;
    Ok(out)
}

/// `exitCodeFor`.
fn exit_code_for(
    options: &AuditOptions<'_>,
    findings: &[UnicodeScanFinding],
    integrity_ok: bool,
    policy_blocks: bool,
) -> u8 {
    if policy_blocks {
        return 1;
    }
    if options.ci {
        return u8::from(has_critical_unicode(findings) || !integrity_ok);
    }
    if options.strip && !options.dry_run {
        return 0;
    }
    if has_critical_unicode(findings) {
        return 1;
    }
    if findings.iter().any(|f| f.severity == Severity::Warning) {
        return 2;
    }
    0
}

/// `auditProject(options)`. `harnesstap_dir` is the user's `~/.harnesstap`; `model` is the
/// plugin database, needed when the lockfile has plugins; `cwd` is `process.cwd()`.
pub fn audit_project(
    options: &AuditOptions<'_>,
    harnesstap_dir: &str,
    model: Option<&Ctx>,
    cwd: &str,
) -> R<AuditResult> {
    let usage = |m: &str| Err(AuditError::Usage(m.to_owned()));
    let o = options;
    if o.ci && o.strip {
        return usage("--ci cannot be combined with --strip");
    }
    if o.ci && o.file.is_some() {
        return usage("--ci cannot be combined with --file");
    }
    if o.ci && o.dry_run {
        return usage("--ci cannot be combined with --dry-run");
    }
    if o.dry_run && !o.strip {
        return usage("--dry-run requires --strip");
    }
    if o.require_policy && !o.ci {
        return usage("--require-policy requires --ci");
    }
    if o.require_policy && o.file.is_some() {
        return usage("--require-policy cannot be combined with --file");
    }
    if o.require_policy && o.strip {
        return usage("--require-policy cannot be combined with --strip");
    }

    let root = o.project_root;
    // The original reads the lockfile for the targets, the integrity check and the policy;
    // with `--file` it reads none of them.
    let lock = match o.file {
        Some(_) => None,
        None => lockfile_rs::read_lockfile(root).map_err(lock_error)?,
    };
    let scanned_files = match o.file {
        Some(file) => vec![resolve_file_target(root, file)?],
        None => {
            let mut targets: Vec<String> = lock
                .as_ref()
                .and_then(|l| l.deployed_file_hashes.as_ref())
                .map(|h| h.iter().map(|(k, _)| k.clone()).collect())
                .unwrap_or_default();
            utf16_sort(&mut targets);
            targets.retain(|rel| exists(&join(root, rel)));
            for t in &mut targets {
                *t = t.replace('\\', "/");
            }
            targets.extend(collect_source_targets(root)?);
            utf16_sort(&mut targets);
            targets
        }
    };

    let mut findings = Vec::new();
    for rel in &scanned_files {
        findings.extend(scan_relative_file(root, rel)?);
    }

    let (integrity_ok, issues) = if o.ci {
        integrity_for_lock(root, lock.as_ref())?
    } else {
        (true, Vec::new())
    };

    let policy = match o.file {
        Some(_) => skipped_policy(),
        None => evaluate_audit_policy(o, lock.as_ref(), harnesstap_dir, model, cwd)?,
    };

    let mut stripped = Vec::new();
    let mut writes = Vec::new();
    if o.strip && !policy.blocks {
        for rel in &scanned_files {
            let Some(text) = read_relative_text(root, rel)? else {
                continue;
            };
            let (out, removed) = strip_hidden_unicode(&text);
            if removed == 0 {
                continue;
            }
            stripped.push((rel.clone(), removed));
            if !o.dry_run {
                // The original writes the UTF-8 reading back, replacement characters and all.
                writes.push((join(root, rel), out));
            }
        }
    }

    let exit_code = exit_code_for(o, &findings, integrity_ok, policy.blocks);
    Ok(AuditResult {
        findings,
        integrity_ok,
        issues,
        policy,
        stripped,
        scanned_files,
        exit_code,
        writes,
    })
}
