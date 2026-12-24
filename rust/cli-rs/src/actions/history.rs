//! `history [path]` (`handleHistoryCommand` in `src/cli/commands/project.ts`). Like the
//! original it opens the database first (which creates it). Hands back: a project to move from its
//! path to its git origin (`migratePathProjectToOrigin` is not ported), a label that is not
//! plain ASCII, and a date the original prints in a local time zone.
//!
//! `revert [snapshot-id]` (`handleRevertCommand`), on `fs_layer_rs::snapshot_revert`. Hands
//! back, before it writes: the id of a plugin folder backup
//! (`restoreHostPluginViewBackup` is not ported) and a revert the dry run cannot plan.
//!
//! Human output writes special characters in labels, paths and warnings as `\u{..}` (ADR-023).
//! A revert stays inside its root (ADR-024).

use std::path::Path;

use fs_layer_rs::snapshot_revert::{
    ResolvedRevert, RevertOptions, execute_revert, resolve_revert_plan, revert_leaves_root,
};
use harness_rs::project_identity::{find_project_for_root, resolve_project_identity};
use models_rs::snapshot::{Snapshot, list_snapshots};
use serde_json::{Value, json};

use super::harness::{ctx as model_ctx, open};
use super::lock::hostile_names;
use super::mcp::visible;
use super::resource::{Clock, parse_iso_ms};
use super::scan::library;
use super::table::render_table;
use super::targets::resolve_user_path;
use super::{Ctx, Format, Noted, Printed, fail, output_format, print_json, uncolored};
use crate::apply_summary::DRY_RUN_NOTHING_CHANGED;
use crate::commander::ActionCall;

const HINT: &str = "Run ht history --show-id to see your snapshots.";

/// `history [path]`.
pub(super) fn history(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    let format = match output_format(call) {
        Ok(f) => f,
        Err(printed) => {
            open(host)?;
            return Some(printed);
        }
    };
    let arg = call.args.first().and_then(Value::as_str).unwrap_or(".");
    let cwd = host.cwd()?;
    let env = |name: &str| host.var(name);
    let home = plugin_model_rs::claude_pins::resolve_home_root(&env);
    let root = resolve_user_path(arg, &home, &cwd);
    if !Path::new(&root).exists() {
        open(host)?;
        return Some(fail(&format!("Directory not found: {arg}."), &[]));
    }
    let identity = resolve_project_identity(&cwd, &root);
    library(ctx, |db| {
        let model = model_ctx(db, &env);
        let project = find_project_for_root(&model, &identity).noted()?;
        let snapshots = match &project {
            Some(p) => list_snapshots(&model, &p.id).noted()?,
            None => Vec::new(),
        };
        let out = match format {
            Format::Json if snapshots.is_empty() => print_json(&json!({ "snapshots": [] })),
            Format::Json => print_json(&Value::Array(
                snapshots
                    .iter()
                    .map(|s| json!({ "id": s.id, "created_at": s.created_at, "label": s.label }))
                    .collect(),
            )),
            Format::Human if project.is_none() => {
                let mut out = Printed::styled();
                out.warn("No project record found. Run `ht scan` first.");
                out
            }
            Format::Human if snapshots.is_empty() => {
                let mut out = Printed::styled();
                out.info("No snapshots found.");
                out
            }
            Format::Human => {
                let show_id = call.opts().get("showId").is_some_and(emit_rs::js::truthy);
                table(&snapshots, show_id, &Clock::now(host)?)?
            }
        };
        ctx.answers(out.themed).then_some(out)
    })
    .or_else(|| match format {
        Format::Json => None,
        Format::Human => hostile_names(ctx),
    })
}

/// The table of snapshots, with special characters in labels shown escaped. `None` for
/// what is not plain ASCII and a date the original prints in a local time zone.
fn table(snapshots: &[Snapshot], show_id: bool, clock: &Clock) -> Option<Printed> {
    let mut rows = Vec::new();
    for s in snapshots {
        let when = parse_iso_ms(&s.created_at)
            .map_or_else(|| visible(&s.created_at), |at| clock.relative(at));
        let label = visible(&s.label);
        rows.push((when, short_id(&s.id), label));
    }
    let summary = match rows.len() {
        1 => "1 snapshot".to_owned(),
        n => format!("{n} snapshots"),
    };
    let text = if show_id {
        let rows: Vec<_> = rows.into_iter().map(|(w, id, l)| [w, id, l]).collect();
        let columns = [("WHEN", 16), ("ID", 14), ("LABEL", 36)];
        render_table(columns, &rows, Some(&summary), "")
    } else {
        let rows: Vec<_> = rows.into_iter().map(|(w, _, l)| [w, l]).collect();
        render_table([("WHEN", 16), ("LABEL", 50)], &rows, Some(&summary), "")
    };
    let mut out = Printed::styled();
    out.stdout.push_str(&text);
    Some(out)
}

/// `shortenId`. An id is a ULID.
fn short_id(id: &str) -> String {
    match (id.get(..4), id.get(id.len().saturating_sub(4)..)) {
        (Some(head), Some(tail)) if id.len() > 10 => format!("{head}...{tail}"),
        _ => id.to_owned(),
    }
}

/// `isHostPluginViewBackupId`. `None` when the file holds what only `JSON.parse` reads.
fn is_folder_backup(ctx: &Ctx, id: &str) -> Option<bool> {
    let path = format!(
        "{}/cache/host-plugin-view-backups.json",
        db_rs::paths::harnesstap_dir(ctx)
    );
    let Ok(bytes) = std::fs::read(path) else {
        return Some(false);
    };
    let text = String::from_utf8_lossy(&bytes);
    if js_json_rs::only_json_parse_reads(&text) {
        Err::<(), _>("cache/host-plugin-view-backups.json could not be read").noted()?;
    }
    Some(
        serde_json::from_str::<Value>(&text)
            .is_ok_and(|file| file.get("backups").is_some_and(|b| b.get(id).is_some())),
    )
}

/// The error of a revert that is not answered here and is not handed back either: its paths are
/// not all inside the root (ADR-024), it cannot be read, or a name holds special characters
/// (ADR-023).
fn refusal(ctx: &Ctx, id: &str, json_out: bool) -> Option<Printed> {
    if !Path::new(&db_rs::paths::db_path(ctx)).exists() {
        return None;
    }
    let env = |name: &str| ctx.host.var(name);
    let outside = library(ctx, |db| {
        match resolve_revert_plan(&model_ctx(db, &env), id) {
            // The original stops there too, before it writes.
            Err(e) if e.starts_with("Cannot convert undefined") => None,
            // Unread, so its paths are unchecked.
            Err(_) => Some(fail(
                &format!(
                    "Cannot revert {}: its stored state cannot be read.",
                    visible(id)
                ),
                &[],
            )),
            Ok(ResolvedRevert::Plan(plan)) if revert_leaves_root(&plan) => Some(fail(
                &format!(
                    "Cannot revert {}: a link in {} leads out of that folder.",
                    plan.id,
                    visible(&plan.root_path)
                ),
                &[],
            )),
            _ => None,
        }
    });
    outside.or_else(|| (!json_out).then(|| hostile_names(ctx)).flatten())
}

/// `revert [snapshot-id]`.
pub(super) fn revert(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    let format = match output_format(call) {
        Ok(f) => f,
        Err(printed) => {
            open(host)?;
            return Some(printed);
        }
    };
    let id = call.args.first().and_then(Value::as_str).unwrap_or("");
    if id.is_empty() {
        open(host)?;
        return Some(fail("Pass a snapshot id.", &[HINT]));
    }
    let json_out = matches!(format, Format::Json);
    let held = || refusal(ctx, id, json_out);
    // Before the first write: once it wrote, the answer stays here.
    if is_folder_backup(ctx, id) != Some(false) || !ctx.answers(!json_out && uncolored()) {
        return held();
    }
    let flag = |name: &str| call.opts().get(name).is_some_and(emit_rs::js::truthy);
    let (dry_run, force_remove) = (flag("dryRun"), flag("forceRemove"));
    let env = |name: &str| host.var(name);
    library(ctx, |db| {
        let model = model_ctx(db, &env);
        let plan = match resolve_revert_plan(&model, id).noted()? {
            ResolvedRevert::Plan(plan) => plan,
            ResolvedRevert::Error(message) => return Some(fail(&visible(&message), &[HINT])),
        };
        let options = |dry_run| RevertOptions {
            dry_run,
            force_remove,
            apply_id: None,
        };
        // Reads what the real run reads, and writes nothing.
        let mut result = execute_revert(&model, &plan, &options(true)).noted()?;
        if !dry_run {
            result = match execute_revert(&model, &plan, &options(false)) {
                Ok(result) => result,
                // A hold comes before any write.
                Err(e) => {
                    let e = e.strip_prefix("Held: ").unwrap_or(&e);
                    return Some(fail(&visible(e), &[]));
                }
            };
        }
        if json_out {
            return Some(print_json(&json!({
                "dry_run": dry_run,
                "snapshot_id": plan.id,
                "kind": plan.kind.as_str(),
                "restored": result.restored,
                "removed": result.removed,
                "skipped": result.skipped.iter().map(|s| s.to_value()).collect::<Vec<_>>(),
            })));
        }
        let mut out = Printed::styled();
        if dry_run {
            out.log(DRY_RUN_NOTHING_CHANGED);
        }
        for warning in &result.warnings {
            out.warn(&visible(warning));
        }
        let (restored, removed) = (result.restored.len(), result.removed.len());
        if dry_run {
            out.log(&format!(
                "Would restore {restored}, would remove {removed}."
            ));
        } else {
            out.success(&format!("Restored {restored}, removed {removed}."));
        }
        Some(out)
    })
    .or_else(held)
}
