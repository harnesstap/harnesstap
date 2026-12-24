//! `profile stash` and its `list`, `pop` and `apply` (`src/cli/commands/profile.ts`). The work is
//! `agent_rs::stash`, which the sidecar's routes share.
//!
//! The original hands every option of a subcommand to `stash` itself, which has the same ones, so
//! `stash pop --dry-run` writes there. Here an option counts wherever it is typed (ADR-033).

use agent_rs::stash::{self as service, Failure};
use serde_json::{Value, json};
use ui_rs::Token;

use super::apply::on_conflict_error;
use super::harness::open;
use super::mcp::{undriven, undriven_lines};
use super::plugin::count;
use super::sidecar::with_service;
use super::{
    Ctx, Format, Printed, fail, opt_str, output_format, print_json, theme, thrown, uncolored,
};
use crate::apply_summary::apply_dry_run;
use crate::commander::ActionCall;

struct Opts {
    json: bool,
    dry_run: bool,
    harness: Option<String>,
}

/// The options, those `stash` took from its subcommand included.
fn options(call: &ActionCall) -> Result<Opts, Printed> {
    let all = ActionCall {
        path: call.path.clone(),
        args: Vec::new(),
        opts: vec![call.opts_with_globals()],
        operands: Vec::new(),
    };
    let json = matches!(output_format(&all)?, Format::Json);
    if let Some(message) = on_conflict_error(opt_str(&all, "onConflict")) {
        return Err(thrown(&message));
    }
    Ok(Opts {
        json,
        dry_run: all.opts().get("dryRun").is_some_and(emit_rs::js::truthy),
        harness: opt_str(&all, "harness").map(str::to_owned),
    })
}

fn accent(name: &Value) -> String {
    theme().style(Token::Accent, &undriven(name.as_str().unwrap_or_default()))
}

fn paths(list: &Value) -> Vec<String> {
    let list = list.as_array().into_iter().flatten();
    list.filter_map(Value::as_str).map(undriven).collect()
}

/// Runs the service once the output is known to be printable, then prints its result.
fn run(
    call: &ActionCall,
    ctx: &Ctx,
    service: impl FnOnce(&agent_rs::Ctx, &Opts) -> Result<Value, Failure>,
    print: impl FnOnce(&mut Printed, &Value),
) -> Option<Printed> {
    let opts = match options(call) {
        Ok(opts) => opts,
        Err(printed) => return Some(printed),
    };
    open(ctx.host)?;
    if !ctx.answers(!opts.json && uncolored()) {
        return None;
    }
    Some(match with_service(ctx, |ctx| service(ctx, &opts)) {
        Ok(result) if opts.json => print_json(&result),
        Ok(result) => {
            let mut out = Printed::styled();
            print(&mut out, &result);
            out
        }
        Err(failure) => fail(&undriven_lines(failure.message()), &[]),
    })
}

pub(super) fn push(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    run(
        call,
        ctx,
        |ctx, opts| service::push(ctx, opts.harness.as_deref(), opts.dry_run),
        |out, result| {
            let resources = result["entry"]["contents"]["resources"].as_array();
            let stashed = resources.map_or(0, Vec::len);
            let name = &result["entry"]["profile_name"];
            let removed = paths(&result["cleared"]["removed_files"]);
            if result["cleared"]["dry_run"] == true {
                out.log(&format!(
                    "Dry run. Would stash {} from \"{}\".",
                    count(stashed, "change"),
                    undriven(name.as_str().unwrap_or_default())
                ));
                super::apply_local::lines(out, apply_dry_run(&[], &removed, &[], 0, None));
                return;
            }
            out.success(&format!(
                "Stashed {} for profile {}.",
                count(stashed, "untracked resource"),
                accent(name)
            ));
            if !removed.is_empty() {
                let line = format!("Removed {}.", count(removed.len(), "managed file"));
                out.log(&theme().style(Token::Muted, &line));
            }
            out.hint("Restore with ht profile stash pop.");
        },
    )
}

pub(super) fn list(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    run(
        call,
        ctx,
        |ctx, _| Ok(json!({ "entries": service::entries(ctx) })),
        |out, result| {
            let entries = result["entries"].as_array().map_or(&[][..], Vec::as_slice);
            if entries.is_empty() {
                out.info("No stashed profiles.");
            }
            for (index, entry) in entries.iter().enumerate() {
                out.info(&format!(
                    "stash@{{{index}}}: {} ({})",
                    accent(&entry["profile_name"]),
                    undriven(entry["id"].as_str().unwrap_or_default())
                ));
            }
        },
    )
}

/// `pop`, and with `remove` false `apply`.
pub(super) fn restore(call: &ActionCall, ctx: &Ctx, remove: bool) -> Option<Printed> {
    run(
        call,
        ctx,
        |ctx, opts| service::restore(ctx, remove, opts.dry_run),
        |out, result| {
            let restored = &result["restored"];
            if restored["dry_run"] == true {
                let files = paths(&restored["restored_files"]);
                let header = "Dry run. Nothing was changed.";
                super::apply_local::lines(out, apply_dry_run(&files, &[], &[], 0, Some(header)));
                return;
            }
            let done = if remove { "Restored" } else { "Applied" };
            out.success(&format!(
                "{done} stashed profile {}.",
                accent(&result["entry"]["profile_name"])
            ));
        },
    )
}
