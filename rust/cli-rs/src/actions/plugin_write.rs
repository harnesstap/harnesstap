//! The local `plugin` subcommands that write only the library: `delete`
//! (`src/cli/commands/plugin.ts`), `cut` (`handlePluginCutCommand`), `fork`
//! (`handlers/plugin-fork.ts`) and `rollback` (`handlers/plugin-rollback.ts`). Each runs in one
//! transaction on the library `scan::library` opens, committed only when Rust prints the
//! outcome. Hands back the delete wizard, the rollback prompt, an invalid `--format` the
//! original throws past the action, and an error of the database itself. A name or version the
//! library holds is printed with its control and direction characters written out, where the
//! original sends them to the terminal.

use emit_rs::js::truthy;
use plugin_model_rs::fork::{ForkError, ForkOptions, fork_plugin};
use plugin_model_rs::origin::{AuthoredCapability, assert_authored};
use plugin_model_rs::versioning::{cut_plugin_version, rollback_plugin_version};
use plugin_model_rs::{Plugin, delete_plugin, get_plugin, resolve_plugin_selector};
use serde_json::json;
use ui_rs::{Token, render_danger};

use super::harness::ctx as model_ctx;
use super::mcp::undriven;
use super::pack::shell_quote;
use super::plugin::{first_arg, strict_format, version_label};
use super::resource::wizard;
use super::scan::library;
use super::{Ctx, Format, Printed, fail, opt_str, output_format, print_json, theme};
use crate::commander::ActionCall;

/// `ui.theme.accent(formatPluginLabel(plugin))`.
pub(super) fn label(plugin: &Plugin) -> String {
    theme().style(
        Token::Accent,
        &undriven(&format!("{}@{}", plugin.name, plugin.version)),
    )
}

/// `ui.danger(message, { hints })`, exit code 1.
pub(super) fn danger(message: &str, hints: &[&str]) -> Printed {
    let mut out = Printed::styled();
    let line = render_danger(&theme(), message, None, Some(hints));
    out.stderr.push_str(&format!("{line}\n"));
    out.code = 1;
    out
}

/// A plugin name in single quotes when it holds one of `active`, characters a shell would run
/// or expand where the original writes it (a name may come from a shared package); else as
/// `original` writes it.
fn hint_name(name: &str, active: &str, original: String) -> String {
    if name.contains(|c| active.contains(c)) {
        format!("'{}'", name.replace('\'', "'\\''"))
    } else {
        original
    }
}

/// `formatCommand(["plugin", verb, name])`: the original puts a special name in double quotes.
fn command(verb: &str, name: &str) -> String {
    let name = &undriven(name);
    let name = hint_name(name, "$`!", shell_quote(name));
    format!("ht plugin {verb} {name}")
}

/// A plugin name in a hint where the original does not quote it.
pub(super) fn quoted_name(name: &str) -> String {
    let name = &undriven(name);
    hint_name(name, "$`!;|&<>()'\"\\*?[]{}#~", name.to_owned())
}

/// The hint of the `PluginProvenanceError` `assertAuthored` throws.
pub(super) fn fork_hint(name: &str) -> String {
    format!("ht plugin fork {}", quoted_name(name))
}

/// Whether the plugin services wrote this message; any other error is the database's, whose
/// words are left to the original.
fn worded(message: &str) -> bool {
    [
        "Plugin ",
        "Invalid semver version: ",
        "New version must differ from ",
    ]
    .iter()
    .any(|start| message.starts_with(start))
}

/// `plugin delete <name>`.
pub(super) fn delete(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let name = first_arg(call).filter(|n| !n.is_empty());
    // The format is only parsed for the wizard check; the output is the same in both.
    let refusal = match output_format(call) {
        Err(printed) => Some(printed),
        Ok(format) if name.is_none() => {
            if wizard(ctx, matches!(format, Format::Json)) {
                return None;
            }
            Some(fail(
                "missing required argument 'name'",
                &["Run ht plugin delete --help to see the options."],
            ))
        }
        Ok(_) => None,
    };
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    library(ctx, |db| {
        if let Some(refusal) = refusal {
            return ctx.answers(refusal.themed).then_some(refusal);
        }
        let name = name?;
        let mctx = model_ctx(db, &env);
        let Some(plugin) = get_plugin(&mctx, name).ok()? else {
            return Some(fail(&format!("Plugin not found: {name}"), &[]));
        };
        let mut out = Printed::styled();
        out.success(&format!("Deleted plugin {}", label(&plugin)));
        if !ctx.answers(out.themed) {
            return None;
        }
        let tx = db.conn.unchecked_transaction().ok()?;
        if !delete_plugin(&mctx, &plugin.id).ok()? {
            return None;
        }
        tx.commit().ok()?;
        Some(out)
    })
}

/// `plugin cut <plugin> --version <semver>`.
pub(super) fn cut(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let name = first_arg(call)?;
    let format = strict_format(call)?;
    let version = opt_str(call, "version")?;
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    library(ctx, |db| {
        let mctx = model_ctx(db, &env);
        let Some(plugin) = get_plugin(&mctx, name).ok()? else {
            return Some(fail(&format!("Plugin not found: {name}"), &[]));
        };
        if let Err(message) = assert_authored(&mctx, &plugin.id, AuthoredCapability::Cut) {
            return Some(fail(&undriven(&message), &[&fork_hint(&plugin.name)]));
        }
        let tx = db.conn.unchecked_transaction().ok()?;
        let cut = match cut_plugin_version(&mctx, &plugin.id, version) {
            Ok(cut) => cut,
            Err(message) => return worded(&message).then(|| fail(&undriven(&message), &[])),
        };
        let out = match format {
            Format::Json => print_json(&serde_json::to_value(&cut).ok()?),
            Format::Human => {
                let mut out = Printed::styled();
                out.success(&format!("Cut plugin {}", label(&cut)));
                out
            }
        };
        if !ctx.answers(out.themed) {
            return None;
        }
        tx.commit().ok()?;
        Some(out)
    })
}

/// `plugin fork <plugin> [--as <name>]`.
pub(super) fn fork(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let selector = first_arg(call)?;
    let format = strict_format(call)?;
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    library(ctx, |db| {
        let mctx = model_ctx(db, &env);
        let tx = db.conn.unchecked_transaction().ok()?;
        let forked = fork_plugin(
            &mctx,
            selector,
            opt_str(call, "as"),
            &ForkOptions::default(),
        );
        let result = match forked {
            Ok(result) => result,
            Err(error) => {
                let out = match error {
                    ForkError::NotFound(message) => danger(&message, &[]),
                    ForkError::AlreadyAuthored { message, source } => {
                        danger(&undriven(&message), &[&command("edit", &source)])
                    }
                    ForkError::PluginExists { message, source } => danger(
                        &undriven(&message),
                        &[&format!("{} --as <name>", command("fork", &source))],
                    ),
                    ForkError::Database(_) => return None,
                };
                return ctx.answers(out.themed).then_some(out);
            }
        };
        let plugin = &result.plugin;
        let out = match format {
            Format::Json => print_json(&json!({
                "name": plugin.name,
                "version": plugin.version,
                "origin": "authored",
                "forked_from": result.forked_from,
                "upstream": result.upstream,
            })),
            Format::Human => {
                let mut out = Printed::styled();
                out.success(&format!(
                    "Forked {} into {}",
                    undriven(&format!("{}@{}", result.source.name, result.source.version)),
                    theme().style(Token::Accent, &undriven(&plugin.name))
                ));
                out.hint(&command("edit", &plugin.name));
                out
            }
        };
        if !ctx.answers(out.themed) {
            return None;
        }
        tx.commit().ok()?;
        Some(out)
    })
}

/// `rollbackConfirmMode` without `--yes`: whether the original refuses to go on without it.
/// Otherwise it prompts.
fn requires_yes(ctx: &Ctx) -> bool {
    let host = ctx.host;
    let ci = host
        .var("CI")
        .map(|v| emit_rs::js::trim(&v).to_lowercase())
        .is_some_and(|v| !matches!(v.as_str(), "" | "0" | "false" | "no"));
    ctx.args.iter().any(|a| a == "--no-interactive")
        || host.var("HARNESSTAP_NO_INTERACTIVE").as_deref() == Some("1")
        || ci
        || !(host.stdin_is_tty() && host.stdout_is_tty())
}

/// `plugin rollback <plugin> --to <version>`.
pub(super) fn rollback(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let selector = first_arg(call)?;
    let format = strict_format(call)?;
    let to = opt_str(call, "to")?;
    let yes = call.opts().get("yes").is_some_and(truthy);
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    library(ctx, |db| {
        let answer = |out: Printed| ctx.answers(out.themed).then_some(out);
        let mctx = model_ctx(db, &env);
        let Some(head) = resolve_plugin_selector(&mctx, selector).ok()? else {
            return answer(danger(&format!("Plugin not found: {selector}"), &[]));
        };
        if !yes {
            if !requires_yes(ctx) {
                return None;
            }
            return answer(danger("Pass --yes to restore without a prompt.", &[]));
        }
        let tx = db.conn.unchecked_transaction().ok()?;
        let rolled = match rollback_plugin_version(&mctx, selector, to) {
            Ok(rolled) => rolled,
            Err(message) => {
                if assert_authored(&mctx, &head.id, AuthoredCapability::Edit)
                    .is_err_and(|refusal| refusal == message)
                {
                    return answer(danger(&undriven(&message), &[&fork_hint(&head.name)]));
                }
                return worded(&message)
                    .then(|| danger(&undriven(&message), &[]))
                    .and_then(answer);
            }
        };
        let out = match format {
            Format::Json => print_json(&serde_json::to_value(&rolled).ok()?),
            Format::Human => {
                let mut out = Printed::styled();
                out.success(&format!(
                    "Restored {} onto {}",
                    undriven(&format!("{}@{to}", rolled.name)),
                    undriven(&version_label(&rolled))
                ));
                out
            }
        };
        if !ctx.answers(out.themed) {
            return None;
        }
        tx.commit().ok()?;
        Some(out)
    })
}

#[cfg(test)]
mod tests {
    use super::{command, fork_hint};

    #[test]
    fn a_name_never_expands_in_a_suggested_command() {
        assert_eq!(command("edit", "kit"), "ht plugin edit kit");
        assert_eq!(
            command("edit", "my \"kit\""),
            r#"ht plugin edit "my \"kit\"""#
        );
        assert_eq!(command("fork", "$(id)"), "ht plugin fork '$(id)'");
        assert_eq!(command("fork", "a'`id`"), r"ht plugin fork 'a'\''`id`'");
        assert_eq!(fork_hint("My Tools"), "ht plugin fork My Tools");
        assert_eq!(fork_hint("x; id"), "ht plugin fork 'x; id'");
        assert_eq!(fork_hint("x\nid"), r"ht plugin fork 'x\u{a}id'");
        assert_eq!(
            command("edit", "\u{1b}]0;x\u{7}"),
            r#"ht plugin edit "\\u{1b}]0;x\\u{7}""#
        );
    }
}
