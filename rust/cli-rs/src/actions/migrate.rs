//! `migrate export` and `migrate import` (`src/cli/commands/migrate.ts`,
//! `services/migrate-scope.ts`) on [`apm_bundle_rs::migrate`], which the sidecar runs too. What a
//! bare `migrate export` or `migrate import` asks is in `ask.rs`.
//!
//! `migrate resolve-order` (`plugin_model_rs::order_migration`): its overrides are one
//! transaction, committed once the output is known to be printed.

use std::io::ErrorKind;

use apm_bundle_rs::migrate::{
    Diagnostics, ExportRequest, ImportError, Scope, Written, import_plugin, import_scope,
    import_workspace, node_tmpdir, resolve_export,
};
use emit_rs::js::truthy;
use fs_layer_rs::safe_removal::shorten_home_path;
use plugin_model_rs::claude_pins::resolve_home_root;
use plugin_model_rs::order_migration::{OrderMigrationReport, migrate_order_to_overrides};
use serde_json::Value;
use ui_rs::{icons, render_warn};

use super::audit::count;
use super::create::accent;
use super::harness::ctx as model_ctx;
use super::mcp::{shell_safe, undriven, visible};
use super::profile::failed;
use super::resource::wizard;
use super::scan::library;
use super::{Ctx, Format, Noted, Printed, fail, opt_str, output_format, print_json, theme, thrown};
use crate::commander::ActionCall;

const ENVIRONMENT_SCOPE: &str = "Environments are no longer exported on their own: they are machine-local secret references. Use --workspace to back them up with everything else.";
const EXCLUSIVE_SCOPE: &str = "Choose only one of --workspace, --plugin, or --resource.";

pub(super) fn set(call: &ActionCall, key: &str) -> bool {
    call.opts().get(key).is_some_and(truthy)
}

/// `rejectEnvironmentScope` and `assertExclusiveScopeFlags`.
fn scope_error(call: &ActionCall) -> Option<&'static str> {
    if set(call, "environment") {
        return Some(ENVIRONMENT_SCOPE);
    }
    let count = ["workspace", "plugin", "resource"]
        .iter()
        .filter(|k| set(call, k))
        .count();
    (count > 1).then_some(EXCLUSIVE_SCOPE)
}

/// The database as the original opens it; `legacy`: `allowLegacyRead` (export).
fn open(ctx: &Ctx, legacy: bool) -> Option<db_rs::connection::Db> {
    let env = |name: &str| ctx.host.var(name);
    let db = db_rs::connection::open(&env).noted()?;
    let options = db_rs::schema::InitializeSchemaOptions {
        allow_legacy_read: legacy,
    };
    db_rs::schema::initialize_schema(&db.conn, options).noted()?;
    Some(db)
}

/// `migrate export [file]` (`handleMigrateExportCommand`).
pub(super) fn export(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let json = matches!(output_format(call).ok()?, Format::Json);
    if let Some(message) = scope_error(call) {
        return Some(fail(message, &[]));
    }
    let file = opt_str(call, "file").or_else(|| call.args.first().and_then(Value::as_str));
    let output = match file.filter(|f| !f.is_empty()) {
        Some(file) => Some(ctx.resolve(file)?),
        None => None,
    };
    let env = |name: &str| ctx.host.var(name);
    let home = resolve_home_root(&env);
    let request = ExportRequest {
        workspace: set(call, "workspace"),
        plugin: opt_str(call, "plugin"),
        resource: opt_str(call, "resource"),
        output,
        single_file: set(call, "singleFile"),
        archive: set(call, "archive"),
        include_plugins: set(call, "includePlugins") || set(call, "embedPlugins"),
        vendor_home: set(call, "vendorExtensions").then(|| home.clone()),
    };
    let plan = match resolve_export(request, &ctx.resolve(".")?) {
        Ok(plan) => plan,
        Err(message) => return Some(fail(&visible(&message), &[])),
    };
    let db = open(ctx, true)?;
    let dir = db_rs::paths::harnesstap_dir(&env);
    let done = match plan.run(&model_ctx(&db, &env), &dir, &node_tmpdir(&env)) {
        Ok(done) => done,
        Err(message) => return Some(fail(&visible(&message), &[])),
    };
    let mut out = if json {
        print_json(&done.to_value())
    } else {
        let mut out = Printed::styled();
        let output = visible(&shorten_home_path(&done.output, &home));
        let hint = icons::HINT;
        out.success(&match &done.written {
            Written::Workspace(manifest) => {
                let counted = |key: &str, noun: &str| {
                    count(manifest[key].as_u64().unwrap_or(0) as usize, noun)
                };
                format!(
                    "Exported migration archive {hint} {output} {} {}, {}",
                    icons::BULLET,
                    counted("plugin_count", "plugin"),
                    counted("environment_count", "environment"),
                )
            }
            Written::Plugin { name, .. } => {
                let name = accent(&visible(name));
                format!("Exported plugin {name} {hint} {output}")
            }
            Written::Resource { name, .. } => {
                let name = accent(&visible(name));
                format!("Exported resource {name} {hint} {output}")
            }
        });
        out
    };
    for warning in &done.warnings {
        let line = render_warn(&theme(), &undriven(warning), None);
        out.stderr.push_str(&format!("{line}\n"));
    }
    Some(out)
}

/// `migrate import [file]` (`handleMigrateImportCommand`).
pub(super) fn import(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let json = matches!(output_format(call).ok()?, Format::Json);
    let file = call.args.first().and_then(Value::as_str);
    let Some(file) = file.filter(|f| !f.is_empty()) else {
        return Some(fail("Import file path is required.", &[]));
    };
    if let Some(message) = scope_error(call) {
        return Some(thrown(message));
    }
    let resolved = ctx.resolve(file)?;
    if let Err(e) = std::fs::metadata(&resolved) {
        let shown = visible(&resolved);
        return Some(thrown(&match e.kind() {
            ErrorKind::NotFound => format!("File not found: {shown}."),
            _ => format!("Could not read {shown}: {e}"),
        }));
    }
    let forced = ["workspace", "plugin", "resource"]
        .into_iter()
        .find(|scope| set(call, scope));
    let scope = match import_scope(&resolved, forced) {
        Ok(scope) => scope,
        Err(message) => return Some(thrown(&visible(&message))),
    };
    // Scripts and CI fail on skipped files unless they opt out with --no-strict.
    let strict = match call.opts().get("strict") {
        Some(Value::Bool(strict)) => *strict,
        _ => !wizard(ctx, json),
    };
    let env = |name: &str| ctx.host.var(name);
    let db = open(ctx, false)?;
    let model = model_ctx(&db, &env);
    let mut out = Printed::styled();
    match scope {
        Scope::Workspace => {
            let dir = db_rs::paths::harnesstap_dir(&env);
            let done = match import_workspace(&model, &dir, &node_tmpdir(&env), &resolved) {
                Ok(done) => done,
                Err(message) => return Some(thrown(&visible(&message))),
            };
            if json {
                return Some(print_json(&done.to_value()));
            }
            for held in &done.kept {
                out.warn(&format!(
                    "{} is already in the library, which keeps its own.",
                    undriven(held)
                ));
            }
            out.success(&format!(
                "Imported migration archive {} {}, {}",
                icons::BULLET,
                count(done.plugins, "plugin"),
                count(done.environments, "environment"),
            ));
        }
        Scope::Plugin => match import_plugin(&model, &resolved, strict) {
            Err(ImportError::Failed(message)) => return Some(thrown(&visible(&message))),
            Err(ImportError::Skipped(left)) if json => {
                let mut out = print_json(&left.refusal());
                out.code = 1;
                return Some(out);
            }
            Err(ImportError::Skipped(left)) => {
                skipped(&mut out, &left);
                out.info(&format!(
                    "Would import, of discovered: {}",
                    left.counts_line()
                ));
                let refused = format!(
                    "Not imported: {} would be skipped.",
                    count(left.skipped.len(), "file")
                );
                let hint = "Fix the files, or pass --no-strict to import the rest anyway.";
                return Some(failed(out, &refused, &[hint.to_owned()]));
            }
            Ok(done) if json => return Some(print_json(&done.to_value())),
            Ok(done) => {
                let left = &done.diagnostics;
                skipped(&mut out, left);
                out.success(&format!(
                    "Imported plugin {} {} {}",
                    accent(&visible(&done.name)),
                    icons::BULLET,
                    count(done.resources, "resource"),
                ));
                let counts = left.counts_line();
                out.info(&format!("Resources, imported of discovered: {counts}"));
                if !left.skipped.is_empty() {
                    out.warn(&format!(
                        "{} not imported. Fix them and import again; --strict refuses the import instead.",
                        count(left.skipped.len(), "file")
                    ));
                }
            }
        },
    }
    Some(out)
}

fn skipped(out: &mut Printed, left: &Diagnostics) {
    for line in left.skipped_lines() {
        out.warn(&format!("skipped {}", undriven(&line)));
    }
}

/// `migrate resolve-order` (`handleMigrateResolveOrderCommand`).
pub(super) fn resolve_order(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let json = matches!(output_format(call).ok()?, Format::Json);
    let dry_run = call.opts().get("dryRun") == Some(&Value::Bool(true));
    let env = |name: &str| ctx.host.var(name);
    library(ctx, |db| {
        let tx = db.conn.unchecked_transaction().noted()?;
        let report = migrate_order_to_overrides(&model_ctx(db, &env), dry_run).noted()?;
        let out = if json {
            print_json(&serde_json::to_value(&report).noted()?)
        } else {
            resolve_order_lines(&report, dry_run)
        };
        if !ctx.answers(out.themed) {
            return None;
        }
        tx.commit().noted()?;
        Some(out)
    })
}

/// `printMigrateResolveOrderHuman`.
fn resolve_order_lines(report: &OrderMigrationReport, dry_run: bool) -> Printed {
    let suffix = if dry_run {
        format!(" {} dry-run", icons::BULLET)
    } else {
        String::new()
    };
    let verdict = match (
        report.overrides_written.len(),
        report.projects_with_snapshot,
    ) {
        (0, 0) => "No apply snapshots to compare. No overrides to write".to_owned(),
        (0, _) => "Last applied winners already match current resolution. No overrides to write"
            .to_owned(),
        (overrides, projects) => format!(
            "{} {} across {}",
            if dry_run { "Would write" } else { "Wrote" },
            count(overrides, "override"),
            count(projects, "project"),
        ),
    };
    let mut out = Printed::styled();
    out.success(&format!("{verdict}{suffix}"));
    for warning in &report.warnings {
        // A plugin name that needs quotes gets no command to paste.
        let whole = warning
            .explain
            .as_ref()
            .is_none_or(|(_, plugin)| shell_safe(plugin));
        let text = if whole {
            warning.to_string()
        } else {
            warning.about.clone()
        };
        out.warn(&visible(&text));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_model_rs::order_migration::OrderWarning;

    #[test]
    fn suggests_no_command_for_a_name_that_needs_quotes() {
        let shown = |project: &str, plugin: &str| {
            let report = OrderMigrationReport {
                warnings: vec![OrderWarning {
                    about: format!("{project}: {plugin} no longer resolves"),
                    explain: Some(("; run", plugin.to_owned())),
                }],
                ..Default::default()
            };
            let out = resolve_order_lines(&report, true);
            format!("{}{}", out.stdout.text, out.stderr.text)
        };
        let plain = shown("proj", "demo");
        assert!(
            plain.contains("run `ht plugin apply demo --explain`"),
            "{plain}"
        );
        let hostile = shown("pr\u{1b}[2Joj", "a;b");
        assert!(hostile.contains("pr\\u{1b}[2Joj: a;b no longer resolves"));
        assert!(!hostile.contains("plugin apply"));
    }
}
