//! `plugin check [name]` and `plugin update [name]`
//! (`src/cli/handlers/plugin-origin-update.ts`) for plugins without an origin to ask and links
//! to a parent in the library. Hands back, before any write, what reaches a marketplace, a git
//! remote or a catalog, an update another process holds the lock of, the prompts, and a table
//! on a terminal or with text other than printable ASCII.

use emit_rs::js::truthy;
use plugin_model_rs::origin_check::{Checked, check_origins, update_origins};
use plugin_model_rs::upstream_check::{UpstreamCheckRow, run_local_upstream_check};
use serde_json::json;

use super::harness::ctx as model_ctx;
use super::mcp::undriven;
use super::plugin::{count, first_arg, strict_format};
use super::plugin_write::danger;
use super::scan::library;
use super::table::{printable, render_table};
use super::{Ctx, Format, Printed, fail, print_json};
use crate::commander::ActionCall;

/// `confirmMode` of `plugin update --all` without `--yes`: it refuses, or prompts.
fn requires_yes(ctx: &Ctx) -> bool {
    let host = ctx.host;
    ctx.args.iter().any(|a| a == "--no-interactive")
        || host.var("HARNESSTAP_NO_INTERACTIVE").as_deref() == Some("1")
        || !(host.stdin_is_tty() && host.stdout_is_tty())
}

/// `ui.table.print`, or `None` where the table is the original's to print.
fn table<const N: usize>(
    ctx: &Ctx,
    columns: [(&str, usize); N],
    rows: &[[String; N]],
    summary: &str,
    empty: &str,
) -> Option<String> {
    if !rows.is_empty() && ctx.host.stdout_is_tty()
        || !rows.iter().flatten().all(|cell| printable(cell))
    {
        return None;
    }
    Some(render_table(columns, rows, Some(summary), empty))
}

/// `upstreamAvailable`.
fn available(row: &UpstreamCheckRow) -> String {
    match row.status.as_str() {
        "update" => row.latest_in_range.clone(),
        "major" => format!("{} (major)", row.latest_major),
        "unreachable" | "unpublished" => row.message.clone(),
        _ => String::new(),
    }
}

/// `plugin check [name]`.
pub(super) fn check(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let json = matches!(strict_format(call)?, Format::Json);
    let name = first_arg(call).filter(|n| !n.is_empty());
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    library(ctx, |db| {
        let mctx = model_ctx(db, &env);
        let results = match check_origins(&mctx, name).ok()? {
            Checked::Remote => return None,
            Checked::NotFound => {
                let out = fail(
                    &format!("Plugin not found: {}", undriven(name.unwrap_or_default())),
                    &[],
                );
                return ctx.answers(out.themed).then_some(out);
            }
            Checked::Rows(rows) => rows,
        };
        let tx = db.conn.unchecked_transaction().ok()?;
        let upstream = run_local_upstream_check(&mctx, name).ok()??;
        let out = if json {
            print_json(&json!({ "results": results, "upstream": upstream }))
        } else {
            let mut out = Printed::styled();
            let rows: Vec<[String; 5]> = results
                .iter()
                .map(|r| {
                    [
                        r.name.clone(),
                        r.origin_locator.clone(),
                        r.status.to_owned(),
                        r.local_version.clone(),
                        String::new(),
                    ]
                })
                .collect();
            out.stdout.push_str(&table(
                ctx,
                [
                    ("NAME", 22),
                    ("ORIGIN", 28),
                    ("STATUS", 12),
                    ("LOCAL", 12),
                    ("ORIGIN REF", 16),
                ],
                &rows,
                &count(rows.len(), "plugin"),
                "No syncable working heads.",
            )?);
            if !upstream.is_empty() {
                let rows: Vec<[String; 5]> = upstream
                    .iter()
                    .map(|r| {
                        [
                            r.plugin_name.clone(),
                            r.reference.clone(),
                            r.status.clone(),
                            r.local_version.clone(),
                            available(r),
                        ]
                    })
                    .collect();
                let mut summary = count(rows.len(), "upstream link");
                if upstream.iter().any(|r| r.status == "major") {
                    summary.push_str(". A major version is never installed automatically.");
                }
                out.stdout.push_str(&table(
                    ctx,
                    [
                        ("NAME", 18),
                        ("UPSTREAM", 30),
                        ("STATUS", 11),
                        ("LOCAL", 8),
                        ("AVAILABLE", 16),
                    ],
                    &rows,
                    &summary,
                    "",
                )?);
            }
            out
        };
        if !ctx.answers(out.themed) {
            return None;
        }
        tx.commit().ok()?;
        Some(out)
    })
}

/// `plugin update [name]`. Nothing here writes, so the lock is only looked at.
pub(super) fn update(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let json = matches!(strict_format(call)?, Format::Json);
    let name = first_arg(call).filter(|n| !n.is_empty());
    let opts = call.opts();
    let set = |key: &str| opts.get(key).is_some_and(truthy);
    let all = set("all");
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    library(ctx, |db| {
        let answer = |out: Printed| ctx.answers(out.themed).then_some(out);
        match (name, all) {
            (None, false) => return answer(danger("pass a name or --all", &[])),
            (Some(_), true) => return answer(danger("pass a name or --all, not both", &[])),
            _ => {}
        }
        if all && !set("yes") {
            if !requires_yes(ctx) {
                return None;
            }
            return answer(danger("Pass --yes to update without a prompt.", &[]));
        }
        let dir = db_rs::paths::harnesstap_dir(ctx);
        let lock = db_rs::paths::posix_join(&[&dir, "upstream-update.lock"]);
        if std::fs::symlink_metadata(lock).is_ok() {
            return None;
        }
        let rows = match update_origins(&model_ctx(db, &env), name).ok()? {
            Checked::Remote => return None,
            Checked::NotFound => {
                let name = undriven(name.unwrap_or_default());
                return answer(danger(&format!("Plugin not found: {name}"), &[]));
            }
            Checked::Rows(rows) => rows,
        };
        if json {
            let summary = json!({ "updated": 0, "skipped": rows.len(), "failed": 0 });
            return Some(print_json(&json!({ "results": rows, "summary": summary })));
        }
        // `maybePromptKeepUpToDate` asks once, on a terminal.
        if all && !requires_yes(ctx) && !settings_rs::load_update_settings(&dir).prompted {
            return None;
        }
        let cells: Vec<[String; 4]> = rows
            .iter()
            .map(|r| {
                [
                    r.name.clone(),
                    r.status.to_owned(),
                    r.local_version.clone(),
                    r.message.unwrap_or_default().to_owned(),
                ]
            })
            .collect();
        let mut out = Printed::styled();
        out.stdout.push_str(&table(
            ctx,
            [("NAME", 22), ("STATUS", 12), ("LOCAL", 12), ("MESSAGE", 40)],
            &cells,
            &count(rows.len(), "plugin"),
            "No plugins updated.",
        )?);
        out.info(&format!("0 updated · {} skipped · 0 failed", rows.len()));
        answer(out)
    })
}
