//! `migrate export` and `migrate import` (`src/cli/commands/migrate.ts`,
//! `services/migrate-scope.ts`) up to their refusals: the scope checks, "Plugin not found" for
//! a plugin export, and the missing file of an import. A plugin the library holds, a resource
//! or workspace scope, an import file that exists, the wizard and an invalid `--format`
//! (thrown past the action) hand back.

use std::io::ErrorKind;

use emit_rs::js::truthy;
use plugin_model_rs::get_plugin;
use serde_json::Value;

use super::harness::ctx as model_ctx;
use super::resource::wizard;
use super::{Ctx, Format, Printed, fail, opt_str, output_format, reworded, thrown};
use crate::commander::ActionCall;

const ENVIRONMENT_SCOPE: &str = "Environments are no longer exported on their own: they are machine-local secret references. Use --workspace to back them up with everything else.";
const EXCLUSIVE_SCOPE: &str = "Choose only one of --workspace, --plugin, or --resource.";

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
        } else {
            // `resolvePluginOrThrow`: the first comma-separated name.
            let plugin = opt_str(call, "plugin").filter(|p| !p.is_empty())?;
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
        }
    };
    if !ctx.answers(false) {
        return None;
    }
    open(ctx, true)?;
    Some(fail(&message, &[]))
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
