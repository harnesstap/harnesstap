//! `approve` and `deny` (`src/cli/commands/approve.ts`) and `policy explain`
//! (`src/cli/commands/policy.ts`), on `apm_rs::executable_trust`.
//!
//! Every outcome, refusals included, is decided before anything is written; the plugin
//! database is opened (which creates it) only when the lock lists plugins, and nothing is
//! opened or written unless Rust prints the outcome. Handed back to the original: what the
//! service holds (a lossy rewrite of `apm.yml` or the user config, `__proto__` refs, a policy
//! yaml-rs cannot read), YAML parser and file system messages, and database errors (a missing database among them).

use apm_rs::executable_trust::{
    self as trust, EXEC_TYPES, ExecutableTrustContext, GrantSide, PackageTrustReport, TrustError,
};
use lockfile_rs::LockError;
use models_rs::{Ctx as ModelCtx, SystemClock, UlidIds};
use serde_json::{Map, Value, json};

use super::{Ctx, Format, Printed, fail, opt_str, output_format, print_json, thrown, uncolored};
use crate::commander::ActionCall;

/// What the original prints for an error the service returns, or `None` to hand back.
fn failure(e: TrustError) -> Option<Printed> {
    match e {
        TrustError::Thrown(m) | TrustError::Lock(LockError::Invalid(m)) => Some(thrown(&m)),
        TrustError::Policy(p) if matches!(p.name, "Error" | "PolicyError") => {
            Some(thrown(&p.message))
        }
        _ => None,
    }
}

fn flag(call: &ActionCall, key: &str) -> bool {
    call.opts().get(key).is_some_and(emit_rs::js::truthy)
}

/// The variadic `[PACKAGE_REF...]`.
fn refs_arg(call: &ActionCall) -> Vec<String> {
    call.args
        .first()
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// `buildExecutableTrustContext`, `readLockfile` and `installedTrustReports`. `Err(None)`
/// hands back.
fn load(
    ctx: &Ctx<'_>,
    root: &str,
) -> Result<(ExecutableTrustContext, Vec<PackageTrustReport>), Option<Printed>> {
    let context = trust::build_executable_trust_context(root, &db_rs::paths::harnesstap_dir(ctx))
        .map_err(failure)?;
    let lock = trust::read_lockfile(root).map_err(failure)?;
    let cwd = ctx.host.cwd().ok_or(None)?;
    let reports = match &lock {
        Some(l) if !l.plugins.is_empty() => {
            // A missing database: the original creates it without a schema and fails on
            // `plugins`; handing back before opening it leaves that to the original.
            if !std::path::Path::new(&db_rs::paths::db_path(ctx)).exists() {
                return Err(None);
            }
            let env = |name: &str| ctx.host.var(name);
            let db = db_rs::connection::open(&env).map_err(|_| None)?;
            let model = ModelCtx {
                db: &db,
                env: &env,
                clock: &SystemClock,
                ids: &UlidIds,
            };
            trust::installed_trust_reports(&context, lock.as_ref(), Some(&model), &cwd)
        }
        _ => trust::installed_trust_reports(&context, lock.as_ref(), None, &cwd),
    }
    .map_err(failure)?;
    Ok((context, reports))
}

fn reports_json(reports: &[PackageTrustReport]) -> Value {
    Value::Array(reports.iter().map(PackageTrustReport::to_json).collect())
}

/// `layerLabel`.
fn layer_label(report: &PackageTrustReport) -> &'static str {
    report
        .decisions
        .iter()
        .find(|d| report.gated_types.iter().any(|t| t == d.exec_type))
        .map_or("none", |d| d.layer.as_str())
}

fn grant_file(user: bool) -> &'static str {
    if user {
        "~/.harnesstap/config.jsonc"
    } else {
        "apm.yml"
    }
}

/// `writeUserExecutableGrant` or `writeProjectExecutableGrant`, then the outcome.
fn write_grant(
    ctx: &Ctx<'_>,
    format: Format,
    root: &str,
    user: bool,
    side: GrantSide,
    refs: &[String],
) -> Option<Printed> {
    let written = if user {
        trust::write_user_executable_grant(&db_rs::paths::harnesstap_dir(ctx), side, refs, None)
    } else {
        trust::write_project_executable_grant(root, side, refs, None)
    };
    if let Err(e) = written {
        return failure(e);
    }
    if let Format::Json = format {
        return Some(print_json(&json!({
            "written": if user { "user" } else { "project" },
            "side": side.as_str(),
            "refs": refs,
        })));
    }
    let verb = match side {
        GrantSide::Allow => "Approved",
        GrantSide::Deny => "Denied",
    };
    let mut p = Printed::styled();
    p.success(&format!(
        "{verb} {} in {}",
        refs.join(", "),
        grant_file(user)
    ));
    Some(p)
}

/// `approve`.
pub(super) fn approve(call: &ActionCall, ctx: &Ctx<'_>) -> Option<Printed> {
    let format = match output_format(call) {
        Ok(f) => f,
        Err(p) => return Some(p),
    };
    let root = ctx.resolve(opt_str(call, "project").unwrap_or("."))?;
    let flags: Vec<&str> = [
        ("pending", "--pending"),
        ("all", "--all"),
        ("recommended", "--recommended"),
        ("list", "--list"),
    ]
    .into_iter()
    .filter(|(k, _)| flag(call, k))
    .map(|(_, f)| f)
    .collect();
    if flags.len() > 1 {
        return Some(fail(&format!("Use only one of {}", flags.join(", ")), &[]));
    }
    let human = matches!(format, Format::Human);
    if !ctx.answers(human && uncolored()) {
        return None;
    }
    let (context, reports) = match load(ctx, &root) {
        Ok(loaded) => loaded,
        Err(printed) => return printed,
    };

    if flag(call, "list") {
        if !human {
            return Some(print_json(&json!({ "packages": reports_json(&reports) })));
        }
        let mut p = Printed::styled();
        if reports.is_empty() {
            p.info("No installed dependency packages");
        }
        for r in &reports {
            let types = if r.gated_types.is_empty() {
                "none".to_owned()
            } else {
                r.gated_types.join(", ")
            };
            p.info(&format!(
                "{}  {}  {types}  layer {}",
                r.package_ref,
                r.exec_status.as_str(),
                layer_label(r)
            ));
        }
        return Some(p);
    }

    if flag(call, "pending") {
        let pending: Vec<&PackageTrustReport> = reports
            .iter()
            .filter(|r| r.exec_status == lockfile_rs::ExecStatus::GatedPendingApproval)
            .collect();
        let refs: Vec<String> = pending.iter().map(|r| r.package_ref.clone()).collect();
        if !human {
            return Some(print_json(&json!({ "pending": refs })));
        }
        let mut p = Printed::styled();
        if pending.is_empty() {
            p.success("No packages awaiting approval");
            return Some(p);
        }
        for r in &pending {
            p.info(&format!("{}  {}", r.package_ref, r.gated_types.join(", ")));
        }
        p.hint(&trust::format_approve_remedy(&refs));
        return Some(p);
    }

    let mut targets = refs_arg(call);
    if flag(call, "all") {
        targets = trust::pending_refs(&reports);
        if targets.is_empty() {
            let mut p = Printed::styled();
            p.success("No packages awaiting approval");
            return Some(p);
        }
    } else if flag(call, "recommended") {
        targets = trust::recommend_refs(context.org.as_ref());
        if targets.is_empty() {
            let mut p = Printed::styled();
            p.info("No org-recommended packages");
            return Some(p);
        }
    }
    if targets.is_empty() {
        return Some(fail(
            "Provide a package ref, or use --pending, --all, --recommended, or --list",
            &["ht approve --pending", "ht approve owner/repo"],
        ));
    }
    write_grant(
        ctx,
        format,
        &root,
        flag(call, "user"),
        GrantSide::Allow,
        &targets,
    )
}

/// `deny`. Its options leave out `--pending`, `--all`, `--recommended` and `--list`, so the
/// original's check for them cannot fire.
pub(super) fn deny(call: &ActionCall, ctx: &Ctx<'_>) -> Option<Printed> {
    let format = match output_format(call) {
        Ok(f) => f,
        Err(p) => return Some(p),
    };
    let root = ctx.resolve(opt_str(call, "project").unwrap_or("."))?;
    let refs = refs_arg(call);
    if refs.is_empty() {
        return Some(fail(
            "Provide one or more package refs to deny",
            &["ht deny owner/repo", "ht deny --user owner/repo"],
        ));
    }
    if !ctx.answers(matches!(format, Format::Human) && uncolored()) {
        return None;
    }
    write_grant(
        ctx,
        format,
        &root,
        flag(call, "user"),
        GrantSide::Deny,
        &refs,
    )
}

/// `reportForRef`.
fn report_for_ref(
    package_ref: &str,
    installed: Vec<PackageTrustReport>,
    context: &ExecutableTrustContext,
) -> Result<PackageTrustReport, TrustError> {
    if let Some(found) = installed.into_iter().find(|r| {
        let mut ids = vec![r.package_ref.clone(), r.name.clone()];
        ids.extend(r.identities.iter().cloned());
        trust::exact_grant_match(package_ref, &ids)
    }) {
        return Ok(found);
    }
    let identities = vec![package_ref.to_owned()];
    let decisions = EXEC_TYPES
        .iter()
        .map(|t| trust::evaluate_executable_type(context, &identities, t))
        .collect::<Result<Vec<_>, _>>()
        .map_err(TrustError::Policy)?;
    let gated: Vec<String> = EXEC_TYPES.iter().map(|t| (*t).to_owned()).collect();
    let exec_status = trust::exec_status_from_decisions(&gated, &decisions);
    Ok(PackageTrustReport {
        package_ref: package_ref.to_owned(),
        name: package_ref.to_owned(),
        version: String::new(),
        identities,
        gated_types: gated,
        decisions,
        exec_status,
    })
}

/// `policy explain`.
pub(super) fn explain(call: &ActionCall, ctx: &Ctx<'_>) -> Option<Printed> {
    let format = match output_format(call) {
        Ok(f) => f,
        Err(p) => return Some(p),
    };
    let package_ref = call.args.first().and_then(Value::as_str)?;
    let root = ctx.resolve(opt_str(call, "project").unwrap_or("."))?;
    let human = matches!(format, Format::Human);
    if !ctx.answers(human && uncolored()) {
        return None;
    }
    let (context, installed) = match load(ctx, &root) {
        Ok(loaded) => loaded,
        Err(printed) => return printed,
    };
    let report = match report_for_ref(package_ref, installed, &context) {
        Ok(r) => r,
        Err(e) => return failure(e),
    };

    if !human {
        let mut out = Map::new();
        out.insert("ref".into(), json!(report.package_ref));
        out.insert("name".into(), json!(report.name));
        out.insert("version".into(), json!(report.version));
        out.insert("exec_status".into(), json!(report.exec_status.as_str()));
        out.insert("opted_in".into(), json!(context.opted_in));
        if let Some(first) = report.decisions.first() {
            out.insert("deciding_layer".into(), json!(first.layer.as_str()));
        }
        out.insert(
            "decisions".into(),
            Value::Array(report.decisions.iter().map(|d| d.to_json()).collect()),
        );
        out.insert("warnings".into(), json!(context.warnings));
        return Some(print_json(&Value::Object(out)));
    }
    let mut p = Printed::styled();
    for warning in &context.warnings {
        p.warn(warning);
    }
    if !context.opted_in {
        p.info(&format!("{}  gate off", report.package_ref));
        return Some(p);
    }
    p.info(&format!(
        "{}  {}",
        report.package_ref,
        report.exec_status.as_str()
    ));
    let types: Vec<&str> = if report.gated_types.is_empty() {
        EXEC_TYPES.to_vec()
    } else {
        report.gated_types.iter().map(String::as_str).collect()
    };
    for t in types {
        let Some(d) = report.decisions.iter().find(|d| d.exec_type == t) else {
            continue;
        };
        let shadowed = if d.shadowed.is_empty() {
            "none".to_owned()
        } else {
            d.shadowed
                .iter()
                .map(|(l, o)| format!("{} ({})", l.as_str(), o.as_str()))
                .collect::<Vec<_>>()
                .join(", ")
        };
        p.info(&format!(
            "  {t}  {}  layer {}  shadowed {shadowed}",
            d.outcome.as_str(),
            d.layer.as_str()
        ));
    }
    Some(p)
}
