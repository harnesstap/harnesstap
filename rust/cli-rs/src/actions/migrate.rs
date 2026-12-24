//! `migrate export` and `migrate import` (`src/cli/commands/migrate.ts`,
//! `services/migrate-scope.ts`) up to their refusals: the scope checks, "Plugin not found" for
//! a plugin export, and the missing file of an import; and the workspace export of a library
//! with no plugins and no environments (`apm_bundle_rs::migrate_export`, with or without
//! `--include-plugins`). A plugin the library holds, a resource scope, a workspace export
//! `migrate_export` holds (plugins or environments among them), an import file that exists, the
//! wizard and an invalid `--format` (thrown past the action) hand back.
//!
//! `migrate resolve-order` (`plugin_model_rs::order_migration`): its overrides are one
//! transaction, committed once the output is known to be printed.

use std::io::ErrorKind;

use emit_rs::js::truthy;
use plugin_model_rs::get_plugin;
use plugin_model_rs::order_migration::{OrderMigrationReport, migrate_order_to_overrides};
use serde_json::Value;
use ui_rs::icons;

use super::harness::ctx as model_ctx;
use super::mcp::{shell_safe, visible};
use super::resource::wizard;
use super::scan::library;
use super::{Ctx, Format, Printed, fail, opt_str, output_format, print_json, reworded, thrown};
use crate::commander::ActionCall;

const ENVIRONMENT_SCOPE: &str = "Environments are no longer exported on their own: they are machine-local secret references. Use --workspace to back them up with everything else.";
const EXCLUSIVE_SCOPE: &str = "Choose only one of --workspace, --plugin, or --resource.";
const NO_SCOPE: &str =
    "Specify export scope: --workspace, --plugin <name>, or --resource <selector>.";

fn set(call: &ActionCall, key: &str) -> bool {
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
    let db = db_rs::connection::open(&env).ok()?;
    let options = db_rs::schema::InitializeSchemaOptions {
        allow_legacy_read: legacy,
    };
    db_rs::schema::initialize_schema(&db.conn, options).ok()?;
    Some(db)
}

/// `migrate export [file]` (`handleMigrateExportCommand`): `fail` for the refusals.
pub(super) fn export(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let json = matches!(output_format(call).ok()?, Format::Json);
    let file = opt_str(call, "file").or_else(|| call.args.first().and_then(Value::as_str));
    let missing = file.is_none_or(str::is_empty)
        && !["plugin", "resource", "environment", "workspace"]
            .iter()
            .any(|k| set(call, k));
    if missing && wizard(ctx, json) {
        return None;
    }
    let message = if let Some(message) = scope_error(call) {
        message.to_owned()
    } else {
        let explicit = file.filter(|f| !f.is_empty());
        let zip = match explicit {
            Some(f) => ctx.resolve(f)?.to_lowercase().ends_with(".zip"),
            None => false,
        };
        let archive = call.opts().get("archive") == Some(&Value::Bool(true)) || zip;
        if call.opts().get("singleFile") == Some(&Value::Bool(true)) && archive {
            "Choose a package directory, a .zip, or a .ap.json envelope.".to_owned()
        } else if let Some(plugin) = opt_str(call, "plugin") {
            // `resolvePluginOrThrow`: the first comma-separated name.
            if plugin.is_empty() {
                return None;
            }
            let first = emit_rs::js::trim(plugin.split(',').next().unwrap_or(plugin));
            if first.is_empty() {
                return None;
            }
            if !ctx.answers(false) {
                return None;
            }
            let db = open(ctx, true)?;
            let env = |name: &str| ctx.host.var(name);
            if get_plugin(&model_ctx(&db, &env), first).ok()?.is_some() {
                return None;
            }
            return Some(fail(&format!("Plugin not found: {first}"), &[]));
        } else if set(call, "resource") {
            return None;
        } else {
            let workspace = set(call, "workspace");
            match explicit {
                Some(f) => {
                    let output = ctx.resolve(f)?;
                    if workspace || is_workspace_path(&output)? {
                        return workspace_export(call, ctx, &output, json);
                    }
                    NO_SCOPE
                }
                None if workspace => "Output path is required for workspace export.",
                None => NO_SCOPE,
            }
            .to_owned()
        }
    };
    if !ctx.answers(false) {
        return None;
    }
    open(ctx, true)?;
    Some(fail(&message, &[]))
}

/// The paths `resolveExportScope` exports the workspace to without `--workspace`: a `.tar.gz`,
/// or a `.json` (`extname`, any case) that is not a `.ap.json` envelope. `None` holds a name
/// starting with a dot, whose `extname` Rust does not work out.
fn is_workspace_path(resolved: &str) -> Option<bool> {
    let lower = resolved.to_lowercase();
    let base = &lower[lower.rfind('/').map_or(0, |i| i + 1)..];
    if base.starts_with('.') {
        return None;
    }
    let json = base.rfind('.').is_some_and(|i| &base[i..] == ".json");
    Some(lower.ends_with(".tar.gz") || (json && !apm_bundle_rs::is_ap_envelope_path(resolved)))
}

/// `exportMigrationState` to `output` (resolved), printed as `handleMigrateExportCommand` does.
/// `library` removes a database this run made when the plan or the write hands back; a database
/// older than v22, which only `allowLegacyRead` opens, hands back too.
fn workspace_export(call: &ActionCall, ctx: &Ctx, output: &str, json: bool) -> Option<Printed> {
    use apm_bundle_rs::migrate_export::{node_tmpdir, prepare};
    let env = |name: &str| ctx.host.var(name);
    let dir = db_rs::paths::harnesstap_dir(&env);
    let prepared = prepare(output, &node_tmpdir(&env), &dir)?;
    let printed = |manifest: &Value| -> Option<Printed> {
        if json {
            let mut result = manifest.as_object()?.clone();
            result.insert("output".into(), Value::from(output));
            result.insert("scope".into(), Value::from("workspace"));
            return Some(print_json(&Value::Object(result)));
        }
        let count = |key: &str, noun: &str| {
            super::audit::count(manifest[key].as_u64().unwrap_or(0) as usize, noun)
        };
        let home = plugin_model_rs::claude_pins::resolve_home_root(&env);
        let mut out = Printed::styled();
        out.success(&format!(
            "Exported migration archive {} {} {} {}, {}",
            icons::HINT,
            fs_layer_rs::safe_removal::shorten_home_path(output, &home),
            icons::BULLET,
            count("plugin_count", "plugin"),
            count("environment_count", "environment"),
        ));
        Some(out)
    };
    if !ctx.answers(!json && super::uncolored()) {
        return None;
    }
    library(ctx, |db| {
        let include = set(call, "includePlugins") || set(call, "embedPlugins");
        let export = prepared.plan(&model_ctx(db, &env), &dir, include)?;
        let out = printed(&export.manifest)?;
        export.write()?;
        Some(out)
    })
}

/// `migrate import [file]` (`handleMigrateImportCommand`): the missing path, the scope checks
/// and a file `statSync` does not find (`failCaught` of its `ENOENT`).
pub(super) fn import(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let json = matches!(output_format(call).ok()?, Format::Json);
    let file = call
        .args
        .first()
        .and_then(Value::as_str)
        .filter(|f| !f.is_empty());
    let out = match file {
        None if wizard(ctx, json) => return None,
        None => fail("Import file path is required.", &[]),
        Some(file) => match scope_error(call) {
            Some(message) => thrown(message),
            None => {
                let resolved = ctx.resolve(file)?;
                match std::fs::metadata(&resolved) {
                    Err(e) if e.kind() == ErrorKind::NotFound => {
                        thrown(&format!("File not found: {resolved}."))
                    }
                    _ => return None,
                }
            }
        },
    };
    if reworded(&out.stderr) || !ctx.answers(false) {
        return None;
    }
    open(ctx, false)?;
    Some(out)
}

/// `migrate resolve-order` (`handleMigrateResolveOrderCommand`).
pub(super) fn resolve_order(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let json = matches!(output_format(call).ok()?, Format::Json);
    let dry_run = call.opts().get("dryRun") == Some(&Value::Bool(true));
    let env = |name: &str| ctx.host.var(name);
    library(ctx, |db| {
        let tx = db.conn.unchecked_transaction().ok()?;
        let report = migrate_order_to_overrides(&model_ctx(db, &env), dry_run).ok()?;
        let out = if json {
            print_json(&serde_json::to_value(&report).ok()?)
        } else {
            resolve_order_lines(&report, dry_run)
        };
        if !ctx.answers(out.themed) {
            return None;
        }
        tx.commit().ok()?;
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
            super::audit::count(overrides, "override"),
            super::audit::count(projects, "project"),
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
