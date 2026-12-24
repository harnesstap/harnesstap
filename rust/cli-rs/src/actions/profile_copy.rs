//! `profile duplicate` and `profile detach` (`src/cli/handlers/profile-duplicate.ts`).

use plugin_model_rs::extends::detach_plugin;
use plugin_model_rs::resolve_plugin_selector;
use serde_json::{Value, json};
use ui_rs::Token;

use super::harness::{ctx as model_ctx, open};
use super::mcp::undriven;
use super::plugin::first_arg;
use super::plugin_write::{danger, quoted_name};
use super::sidecar::{Reply, call as request, encoded};
use super::{Ctx, Format, Printed, opt_str, output_format, print_json, theme, uncolored};
use crate::commander::ActionCall;

fn accent(name: &str) -> String {
    theme().style(Token::Accent, &undriven(name))
}

fn is_set(call: &ActionCall, key: &str) -> bool {
    call.opts().get(key) == Some(&Value::Bool(true))
}

/// Hands back `--to`, which duplicates in Cloud.
pub(super) fn duplicate(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let source = first_arg(call)?;
    open(ctx.host)?;
    let json = match output_format(call) {
        Ok(format) => matches!(format, Format::Json),
        Err(printed) => return Some(printed),
    };
    if is_set(call, "copy") && is_set(call, "inherit") {
        return Some(danger(
            "Choose one of --inherit (include as a resource of a new profile) or --copy (separate copy).",
            &[],
        ));
    }
    if opt_str(call, "to").is_some_and(|to| !to.is_empty()) || !ctx.answers(!json && uncolored()) {
        return None;
    }
    if matches!(source, "." | "..") {
        return Some(danger(&format!("Plugin not found: {source}"), &[]));
    }
    let mut body = json!({ "mode": if is_set(call, "copy") { "copy" } else { "inherit" } });
    if let Some(name) = call.args.get(1).and_then(Value::as_str)
        && !name.is_empty()
    {
        body["name"] = name.into();
    }
    let target = format!("/v1/library/plugins/{}/duplicate", encoded(source));
    let answer = match request(ctx, "POST", &target, Some(&body))? {
        Reply::Ok(answer) => answer,
        Reply::Refused { code, message } => {
            let again = format!("ht profile duplicate {} <name>", quoted_name(source));
            let hints: &[&str] = match code.as_str() {
                "plugin_exists" => &[&again],
                _ => &[],
            };
            return Some(danger(&undriven(&message), hints));
        }
    };
    if json {
        return Some(print_json(&answer));
    }
    let text = |key: &str| answer[key].as_str().unwrap_or_default();
    let (name, linked_to) = (text("name"), undriven(text("linked_to")));
    let edit = format!("ht plugin edit {}", quoted_name(name));
    let mut out = Printed::styled();
    if text("mode") == "inherit" {
        out.success(&format!(
            "Created {}, kept in sync with {linked_to}",
            accent(name)
        ));
        out.hint(&format!(
            "Parent updates show up here. Hide an item: {edit} --hide skill:<name>"
        ));
    } else {
        out.success(&format!(
            "Created {}, a separate copy of {linked_to}",
            accent(name)
        ));
        out.hint(&edit);
    }
    Some(out)
}

pub(super) fn detach(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let name = first_arg(call)?;
    let db = open(ctx.host)?;
    let json = match output_format(call) {
        Ok(format) => matches!(format, Format::Json),
        Err(printed) => return Some(printed),
    };
    if !ctx.answers(!json && uncolored()) {
        return None;
    }
    let env = |name: &str| ctx.host.var(name);
    let mctx = model_ctx(&db, &env);
    let Some(plugin) = resolve_plugin_selector(&mctx, name).ok()? else {
        return Some(danger(&undriven(&format!("Plugin not found: {name}")), &[]));
    };
    let detached = match detach_plugin(&mctx, &plugin) {
        Ok(detached) => detached,
        Err(message) => return Some(danger(&undriven(&message), &[])),
    };
    let (plugin, n) = (&detached.plugin, detached.added.len());
    if json {
        return Some(print_json(&json!({
            "name": plugin.name,
            "upstream": plugin.upstream,
            "materialized": n,
            "hidden_cleared": detached.hidden,
        })));
    }
    let mut out = Printed::styled();
    out.success(&format!(
        "Detached {}: {n} inherited {} now its own. Nothing was deleted.",
        accent(&plugin.name),
        if n == 1 { "item is" } else { "items are" }
    ));
    if !detached.hidden.is_empty() {
        out.info(&undriven(&format!(
            "Hidden items no longer apply and stay out of the copy: {}",
            detached.hidden.join(", ")
        )));
    }
    out.hint(&format!(
        "Not applied yet. Run ht profile use {} to apply it.",
        quoted_name(&plugin.name)
    ));
    Some(out)
}
