//! `history [path]` (`handleHistoryCommand` in `src/cli/commands/project.ts`). Like the
//! original it opens the database first (which creates it). Hands back: a project to move from its
//! path to its git origin (`migratePathProjectToOrigin` is not ported), a label that is not
//! plain ASCII, and a date the original prints in a local time zone.
//!
//! `revert [snapshot-id]` (`handleRevertCommand`), on `fs_layer_rs::snapshot_revert`. Hands
//! back, before it writes: the id of a plugin folder backup
//! (`restoreHostPluginViewBackup` is not ported) and a revert the dry run cannot plan.
//!
//! Labels, paths and warnings can name what a package holds: human output writes what would
//! be a special character as `\u{..}` (ADR-023).

use std::path::Path;

use fs_layer_rs::snapshot_revert::{
    ResolvedRevert, RevertOptions, execute_revert, resolve_revert_plan,
};
use harness_rs::project_identity::{find_project_for_root, resolve_project_identity};
use models_rs::snapshot::{Snapshot, list_snapshots};
use serde_json::{Value, json};

use super::harness::{ctx as model_ctx, open};
use super::mcp::{drives_terminal, visible};
use super::resource::{Clock, parse_iso_ms};
use super::scan::library;
use super::table::{printable, render_table};
use super::targets::resolve_user_path;
use super::{Ctx, Format, Printed, fail, output_format, print_json, uncolored};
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
        let project = find_project_for_root(&model, &identity)?.ok()?;
        let snapshots = match &project {
            Some(p) => list_snapshots(&model, &p.id).ok()?,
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
}

/// The table of snapshots, with special characters in labels written escaped.
fn table(snapshots: &[Snapshot], show_id: bool, clock: &Clock) -> Option<Printed> {
    let hostile = snapshots.iter().any(|s| drives_terminal(&s.label));
    let mut rows = Vec::new();
    for s in snapshots {
        let when = parse_iso_ms(&s.created_at).and_then(|ms| clock.relative(ms));
        let label = match hostile {
            true => s.label.chars().fold(String::new(), |mut out, c| {
                match printable(c.encode_utf8(&mut [0; 4])) {
                    true => out.push(c),
                    false => out.extend(c.escape_unicode()),
                }
                out
            }),
            false if printable(&s.label) => s.label.clone(),
            false => return None,
        };
        let when = match when {
            Some(when) => when,
            None if hostile => visible(&s.created_at),
            None => return None,
        };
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
        return None;
    }
    Some(
        serde_json::from_str::<Value>(&text)
            .is_ok_and(|file| file.get("backups").is_some_and(|b| b.get(id).is_some())),
    )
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
    // Before the first write: once it wrote, the answer stays here.
    if is_folder_backup(ctx, id)? || !ctx.answers(!json_out && uncolored()) {
        return None;
    }
    let flag = |name: &str| call.opts().get(name).is_some_and(emit_rs::js::truthy);
    let (dry_run, force_remove) = (flag("dryRun"), flag("forceRemove"));
    let env = |name: &str| host.var(name);
    library(ctx, |db| {
        let model = model_ctx(db, &env);
        let plan = match resolve_revert_plan(&model, id).ok()? {
            ResolvedRevert::Plan(plan) => plan,
            ResolvedRevert::Error(message) => return Some(fail(&visible(&message), &[HINT])),
        };
        let options = |dry_run| RevertOptions {
            dry_run,
            force_remove,
            apply_id: None,
        };
        // Reads what the real run reads, and writes nothing.
        let mut result = execute_revert(&model, &plan, &options(true)).ok()?;
        if !dry_run {
            result = match execute_revert(&model, &plan, &options(false)) {
                Ok(result) => result,
                // Held before any write.
                Err(e) if e.starts_with("Held: ") => return None,
                Err(e) => return Some(fail(&visible(&e), &[])),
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
}
