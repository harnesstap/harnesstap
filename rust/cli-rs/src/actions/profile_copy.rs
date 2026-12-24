//! `profile duplicate` and `profile detach` (`src/cli/handlers/profile-duplicate.ts`).

use cloud_rs::session::to_slug;
use emit_rs::js::trim;
use plugin_model_rs::cloud_error::CloudFailure;
use plugin_model_rs::extends::{catalog_upstream_base, detach_plugin};
use plugin_model_rs::resolve_plugin_selector;
use serde_json::{Value, json};
use ui_rs::Token;

use super::harness::{ctx as model_ctx, open};
use super::mcp::{undriven, undriven_lines};
use super::plugin::first_arg;
use super::plugin_publish::{cloud_failure, cut, with_session};
use super::plugin_write::{danger, quoted_name};
use super::sidecar::{Reply, call as request, encoded};
use super::{Ctx, Format, Noted, Printed, opt_str, output_format, print_json, theme, uncolored};
use crate::commander::ActionCall;

fn accent(name: &str) -> String {
    theme().style(Token::Accent, &undriven(name))
}

fn is_set(call: &ActionCall, key: &str) -> bool {
    call.opts().get(key) == Some(&Value::Bool(true))
}

/// Why `profile duplicate --to` did not end well (`cloudDuplicateErrorMessage`).
fn cloud_refusal(failure: &CloudFailure, source: &str, to: &str, name: &str, slug: &str) -> String {
    let CloudFailure::Api(error) = failure else {
        return failure.message().to_owned();
    };
    let detail = &error.detail;
    let message = detail.message.as_deref();
    let text = match detail.code.as_deref() {
        Some("invalid_input") => bad_name(name),
        Some("duplicate_slug") => format!(
            "{to} already has a profile with the slug {slug}. Pick another name, e.g. `ht profile duplicate {source} {slug}-2 --to {to}`."
        ),
        Some("not_found") => format!(
            "Cloud cannot find {source}: it is hidden, private, or does not exist. Check the selector, or sign in with an account that can see it."
        ),
        Some("forbidden") => format!(
            "Cloud does not know the organization of {to}, or this account cannot publish there. Check --to {to}."
        ),
        Some("catalog_not_found") => {
            format!("Cloud cannot find the catalog {to}. Check --to <org>/<catalog>.")
        }
        Some("upstream_unpublished") => format!(
            "{} is not published, so it cannot be duplicated.",
            detail.reference.as_deref().unwrap_or(source)
        ),
        _ => match message {
            Some(message) => format!("Cloud could not duplicate {source}: {message}"),
            None => error.message.clone(),
        },
    };
    match &detail.request_id {
        Some(id) => format!("{text} (request {id})"),
        None => text,
    }
}

fn bad_name(name: &str) -> String {
    format!(
        "\"{name}\" cannot be used as a Cloud profile name: it needs letters or digits, and at most 64 characters. Try a name such as planner-copy."
    )
}

/// `profile duplicate --to <org>/<catalog>`: Cloud makes the new profile and publishes it.
fn duplicate_in_cloud(
    call: &ActionCall,
    ctx: &Ctx,
    source: &str,
    to: &str,
) -> Result<Value, String> {
    let mut parts = to.split('/').map(trim);
    let (org, catalog) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    if org.is_empty() || parts.next().is_some() {
        return Err(format!(
            "Invalid --to \"{to}\". Use <org>/<catalog>, e.g. my-org/default."
        ));
    }
    let catalog = if catalog.is_empty() {
        "default"
    } else {
        catalog
    };
    let address = {
        let db = open(ctx.host).ok_or("The library cannot be opened")?;
        let env = |name: &str| ctx.host.var(name);
        match resolve_plugin_selector(&model_ctx(&db, &env), source)? {
            Some(local) => catalog_upstream_base(&local),
            None => Some(source.split('@').next().unwrap_or(source).to_owned()),
        }
    };
    let parts: Vec<&str> = address.as_deref().unwrap_or("").split('/').collect();
    let from = match parts[..] {
        [org, slug] => [org, "default", slug],
        [org, catalog, slug] => [org, catalog, slug],
        _ => ["", "", ""],
    };
    if from.iter().any(|part| part.is_empty()) {
        return Err(format!(
            "{source} is not in a catalog, so Cloud cannot duplicate it. Drop --to to duplicate it in your Library."
        ));
    }
    let given = call.args.get(1).and_then(Value::as_str).map_or("", trim);
    let name = match given {
        "" => format!("{}-copy", from[2]),
        given => given.to_owned(),
    };
    let slug = to_slug(&name);
    if slug.is_empty() || slug.len() > 64 {
        return Err(bad_name(&name));
    }
    let body = json!({
        "mode": if is_set(call, "copy") { "copy" } else { "extends" },
        "name": name, "targetOrg": org, "targetCatalog": catalog,
    });
    let account = opt_str(call, "account").filter(|name| !name.is_empty());
    let answer = with_session(ctx, account, |session| {
        let Some(mut session) = session else {
            let message = "Not signed in to HarnessTap Cloud. Run `ht auth login` first.";
            return Err(message.to_owned().into());
        };
        session.duplicate(from, &body)
    });
    let (from, to) = (from.join("/"), format!("{org}/{catalog}"));
    match answer {
        Ok(Some(answer)) => Ok(answer),
        Ok(None) => Err(
            "This Cloud cannot duplicate profiles yet. Drop --to to duplicate it in your Library."
                .to_owned(),
        ),
        Err(failure) => Err(cut(&cloud_refusal(
            &cloud_failure(failure),
            &from,
            &to,
            &name,
            &slug,
        ))),
    }
}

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
    if let Some(to) = opt_str(call, "to").filter(|to| !to.is_empty()) {
        let answer = match duplicate_in_cloud(call, ctx, source, to) {
            Ok(answer) => answer,
            Err(message) => return Some(danger(&undriven_lines(&message), &[])),
        };
        let upstream = &answer["publishedVersion"]["upstream"];
        if json {
            return Some(print_json(&json!({
                "selector": answer["selector"], "version": answer["version"],
                "mode": answer["mode"], "upstream": upstream, "cloud": true,
            })));
        }
        let text = |key: &str| answer[key].as_str().unwrap_or_default();
        let link = undriven(upstream["ref"].as_str().unwrap_or(source));
        let how = match text("mode") {
            "copy" => "a separate copy of",
            _ => "kept in sync with",
        };
        let (made, version) = (text("selector"), undriven(text("version")));
        let mut out = Printed::styled();
        out.success(&format!(
            "Published {} {version}, {how} {link}",
            accent(made)
        ));
        out.hint(&format!(
            "Get it locally: ht profile pull {}",
            quoted_name(made)
        ));
        return Some(out);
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
    let Some(plugin) = resolve_plugin_selector(&mctx, name).noted()? else {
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
