//! `audit` (`handleAuditCommand` in `src/cli/commands/audit.ts`), on `apm_rs::audit`.
//!
//! The outcome is decided before anything is written: `--strip` rewrites only once Rust prints
//! the outcome, and only after every file to rewrite opens for writing. The plugin database is
//! opened only when the lockfile lists plugins and it exists (as `trust.rs`). Handed back to
//! the original: whatever the service holds, a missing database, and a file that does not
//! open for writing.

use apm_rs::audit::{AuditError, AuditOptions, AuditResult, audit_project};
use apm_rs::policy::{Enforcement, Evaluation, LoadStatus, Violation};
use apm_rs::unicode_scan::{
    Severity, UnicodeScanFinding, format_unicode_finding, summarize_unicode_findings,
};
use lockfile_rs::{DeployedHashIssue, IssueKind};
use models_rs::{Ctx as ModelCtx, SystemClock, UlidIds};
use serde_json::{Map, Value, json};

use super::mcp::visible;
use super::{Ctx, Format, Noted, Printed, fail, opt_str, output_format, print_json};
use crate::commander::ActionCall;

/// `formatCount`.
pub(super) fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

fn violation_json(v: &Violation) -> Value {
    let mut o = Map::new();
    o.insert("code".into(), json!(v.code));
    if let Some(subject) = &v.subject {
        o.insert("subject".into(), json!(subject));
    }
    o.insert("message".into(), json!(v.message));
    Value::Object(o)
}

fn policy_json(p: &Evaluation) -> Value {
    let mut v = serde_json::to_value(p).unwrap_or(Value::Null);
    if let Some(o) = v.as_object_mut() {
        o.insert(
            "violations".into(),
            p.violations.iter().map(violation_json).collect(),
        );
    }
    v
}

fn finding_json(f: &UnicodeScanFinding) -> Value {
    json!({
        "file": f.file,
        "line": f.line,
        "column": f.column,
        "codepoint": f.codepoint,
        "severity": f.severity.as_str(),
        "category": f.category,
        "description": f.description,
    })
}

fn issue_json(i: &DeployedHashIssue) -> Value {
    let mut o = Map::new();
    o.insert("kind".into(), json!(i.kind.as_str()));
    o.insert("path".into(), json!(i.path));
    if let Some(e) = &i.expected {
        o.insert("expected".into(), json!(e));
    }
    if let Some(a) = &i.actual {
        o.insert("actual".into(), json!(a));
    }
    Value::Object(o)
}

fn json_result(r: &AuditResult) -> Printed {
    let [critical, warning, info] = summarize_unicode_findings(&r.findings);
    let mut p = print_json(&json!({
        "passed": r.exit_code == 0,
        "summary": { "critical": critical, "warning": warning, "info": info },
        "findings": r.findings.iter().map(finding_json).collect::<Vec<_>>(),
        "integrity": {
            "ok": r.integrity_ok,
            "issues": r.issues.iter().map(issue_json).collect::<Vec<_>>(),
        },
        "policy": policy_json(&r.policy),
        "stripped": r.stripped.iter().map(|(path, removed)| json!({ "path": path, "removed": removed })).collect::<Vec<_>>(),
        "scanned_files": r.scanned_files,
        "exit_code": r.exit_code,
    }));
    p.code = r.exit_code;
    p
}

/// Human output: `ui` lines (themed) and `fail` lines; any `fail` sets the exit code to 1.
struct Out {
    p: Printed,
    failed: bool,
}

impl Out {
    fn fail(&mut self, message: &str) {
        self.p.stderr.push_str(&fail(message, &[]).stderr);
        self.failed = true;
    }
    fn info(&mut self, message: &str) {
        self.p.info(message);
    }
    fn warn(&mut self, message: &str) {
        self.p.warn(message);
    }
    fn success(&mut self, message: &str) {
        self.p.success(message);
    }
}

/// `printPolicy`.
fn print_policy(out: &mut Out, policy: &Evaluation) {
    if policy.status == LoadStatus::Skipped {
        out.info("Policy: skipped (no apm-policy.yml)");
        return;
    }
    let label = policy.source.as_deref().unwrap_or("apm-policy.yml");
    for warning in &policy.warnings {
        out.warn(warning);
    }
    let failed = policy.status == LoadStatus::Failed;
    for v in &policy.violations {
        if policy.enforcement == Enforcement::Block || failed {
            out.fail(&v.message);
        } else {
            out.warn(&v.message);
        }
    }
    if failed {
        out.fail(&format!("Policy {label}: failed"));
        return;
    }
    let enforcement = match policy.enforcement {
        Enforcement::Off => "off",
        Enforcement::Warn => "warn",
        Enforcement::Block => "block",
    };
    if policy.violations.is_empty() {
        out.success(&format!("Policy {label}: ok ({enforcement})"));
        return;
    }
    let summary = format!(
        "Policy {label}: {} ({enforcement})",
        count(policy.violations.len(), "violation")
    );
    if policy.blocks {
        out.fail(&summary);
    } else {
        out.warn(&summary);
    }
}

/// `printHuman`.
fn human_result(r: &AuditResult, o: &AuditOptions<'_>) -> Printed {
    let mut out = Out {
        p: Printed::styled(),
        failed: false,
    };
    for f in &r.findings {
        match f.severity {
            Severity::Info => {}
            Severity::Critical => out.fail(&format_unicode_finding(f)),
            Severity::Warning => out.warn(&format_unicode_finding(f)),
        }
    }
    for issue in &r.issues {
        let what = match issue.kind {
            IssueKind::Missing => "missing",
            IssueKind::Extra => "extra",
            IssueKind::Mismatch => "hash mismatch",
            IssueKind::UnsafePath => "unsafe path",
        };
        out.fail(&format!("{what} {}", issue.path));
    }
    if o.strip {
        let verb = if o.dry_run { "Would strip" } else { "Stripped" };
        for (path, removed) in &r.stripped {
            out.info(&format!(
                "{verb} {} from {path}",
                count(*removed, "character")
            ));
        }
        if r.stripped.is_empty() {
            out.info(&format!("{verb} nothing"));
        }
    }
    if o.file.is_none() {
        print_policy(&mut out, &r.policy);
    }
    let [critical, warning, info] = summarize_unicode_findings(&r.findings);
    let mut extras = Vec::new();
    if o.ci {
        extras.push(if r.integrity_ok {
            "integrity ok".to_owned()
        } else {
            count(r.issues.len(), "integrity issue")
        });
    }
    if o.file.is_none() {
        extras.push(if r.policy.status == LoadStatus::Skipped {
            "policy skipped".to_owned()
        } else if r.policy.violations.is_empty() {
            "policy ok".to_owned()
        } else {
            count(r.policy.violations.len(), "policy violation")
        });
    }
    let mut summary = format!(
        "Scanned {}: {critical} critical, {warning} warning, {info} info",
        count(r.scanned_files.len(), "file")
    );
    if !extras.is_empty() {
        summary = format!("{summary}; {}", extras.join("; "));
    }
    match r.exit_code {
        0 => out.success(&summary),
        2 => out.warn(&summary),
        _ => out.fail(&summary),
    }
    let mut p = out.p;
    p.themed &= !p.stdout.is_empty();
    p.code = if out.failed { 1 } else { r.exit_code };
    p
}

/// `audit`.
pub(super) fn audit(call: &ActionCall, ctx: &Ctx<'_>) -> Option<Printed> {
    let format = match output_format(call) {
        Ok(f) => f,
        Err(p) => return Some(p),
    };
    let flag = |k: &str| call.opts().get(k).is_some_and(emit_rs::js::truthy);
    // `options.file ? …`: an empty value is no value.
    let text = |k: &str| opt_str(call, k).filter(|s| !s.is_empty());
    let root = ctx.resolve(opt_str(call, "project").unwrap_or("."))?;
    let options = AuditOptions {
        project_root: &root,
        file: text("file"),
        ci: flag("ci"),
        strip: flag("strip"),
        dry_run: flag("dryRun"),
        policy: text("policy"),
        require_policy: flag("requirePolicy"),
    };
    let cwd = ctx.host.cwd()?;
    let harnesstap_dir = db_rs::paths::harnesstap_dir(ctx);
    // The original opens the database only to read the lock's plugins. Opened here before the
    // scan, it is opened on runs the original stops earlier too; that only sets `journal_mode`
    // to the WAL the original's database already has.
    let plugins = options.file.is_none()
        && apm_rs::executable_trust::read_lockfile(&root)
            .is_ok_and(|l| l.is_some_and(|l| !l.plugins.is_empty()));
    let env = |name: &str| ctx.host.var(name);
    let db = if plugins && std::path::Path::new(&db_rs::paths::db_path(ctx)).exists() {
        Some(db_rs::connection::open(&env).noted()?)
    } else {
        None
    };
    let model = db.as_ref().map(|db| ModelCtx {
        db,
        env: &env,
        clock: &SystemClock,
        ids: &UlidIds,
    });
    let result = match audit_project(&options, &harnesstap_dir, model.as_ref(), &cwd) {
        Ok(r) => r,
        Err(AuditError::Usage(m)) => {
            let mut p = fail(&m, &["ht audit --help"]);
            p.code = 2;
            return Some(p);
        }
        Err(AuditError::Thrown(m)) => return Some(fail(&m, &[])),
        Err(AuditError::Held(m)) => return Some(fail(&m, &[])),
    };
    let printed = match format {
        Format::Json => json_result(&result),
        Format::Human => human_result(&result, &options),
    };
    if result.writes.is_empty() {
        return Some(printed);
    }
    // ponytail: a write that fails after the open check leaves the earlier ones written.
    let opens = |path: &str| std::fs::OpenOptions::new().write(true).open(path).is_ok();
    if let Some((path, _)) = result.writes.iter().find(|(path, _)| !opens(path)) {
        return Some(fail(
            &format!("Could not write {}. Nothing was changed.", visible(path)),
            &[],
        ));
    }
    for (path, text) in &result.writes {
        std::fs::write(path, text).noted()?;
    }
    Some(printed)
}
