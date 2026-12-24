//! `plugin publish`, `plugin publish plan` and `profile publish`
//! (`src/cli/handlers/plugin-publish.ts`, `src/services/plugin-publish.ts`).
//!
//! The package is built and checked before `--version` cuts for good and before any request, so
//! a plugin that cannot be published stays as it was. Once a request is sent, whatever happens
//! is the answer.

use apm_bundle_rs::ap_build::plugin_envelope;
use apm_bundle_rs::publish_gate::check_publishable;
use cloud_rs::session::{Failure, Publication, Session};
use emit_rs::js::trim;
use models_rs::Ctx as ModelCtx;
use plugin_model_rs::cloud_error::{CloudApiError, CloudFailure};
use plugin_model_rs::composition::list_attached_plugin_refs;
use plugin_model_rs::dependency::list_dependencies;
use plugin_model_rs::extends::{assert_parent_published, cloud_publish_error_message};
use plugin_model_rs::origin::{AuthoredCapability, assert_authored};
use plugin_model_rs::profile::is_profile_plugin;
use plugin_model_rs::versioning::cut_plugin_version;
use plugin_model_rs::{
    Plugin, get_plugin, get_plugin_resources, resolve_plugin_selector,
    update_plugin_published_identity,
};
use serde_json::{Value, json};

use super::harness::ctx as model_ctx;
use super::mcp::{undriven, undriven_lines};
use super::pack::shell_quote;
use super::plugin::first_arg;
use super::plugin_catalog::publish_targets;
use super::plugin_write::{danger, fork_hint};
use super::remote::{settings, with_run};
use super::scan::library;
use super::{Ctx, Format, Printed, fail, opt_str, output_format, print_json, theme, uncolored};
use crate::catalog_config::{RegisteredCatalog, parse_publish_selector, slug};
use crate::commander::ActionCall;
use emit_rs::js::truthy;
use ui_rs::Token;

/// The longest text of the server that is printed, in characters.
const MAX_SERVER_TEXT: usize = 500;

/// `formatPublishedSelector`.
fn published(target: &RegisteredCatalog, name: &str) -> String {
    let RegisteredCatalog { org, catalog, .. } = target;
    undriven(&match catalog.as_str() {
        "default" => format!("{org}/{name}"),
        _ => format!("{org}/{catalog}/{name}"),
    })
}

fn detach_hint(plugin: &Plugin) -> String {
    format!("ht profile detach {}", undriven(&shell_quote(&plugin.name)))
}

/// `listUnpublishedDependencies`: the local plugins it needs that no catalog holds.
pub fn unpublished(mctx: &ModelCtx, plugin: &Plugin) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for dependency in list_dependencies(mctx, &plugin.id)? {
        if dependency.embed_on_export || dependency.source_kind != "local" {
            continue;
        }
        let selector = match dependency.version_constraint.as_str() {
            Some(range) if !matches!(range, "" | "*") => format!("{}@{range}", dependency.name),
            _ => dependency.name.clone(),
        };
        let local = resolve_plugin_selector(mctx, &selector)?;
        if local.is_some_and(|p| p.org_slug.is_empty() || p.catalog_slug.is_empty())
            && !names.contains(&dependency.name)
        {
            names.push(dependency.name);
        }
    }
    Ok(names)
}

/// `unpublishedDependenciesMessage`.
fn unpublished_message(plugin: &Plugin, names: &[String]) -> String {
    let remove = names.iter().flat_map(|name| {
        let item = shell_quote(&format!("plugin:{name}"));
        ["--remove".to_owned(), item]
    });
    let remove: Vec<String> = remove.collect();
    format!(
        "Cannot publish {}: it depends on local plugins that are not in a catalog: {}. Publish them first, or remove them with ht plugin edit {} {}",
        plugin.name,
        names.join(", "),
        shell_quote(&plugin.name),
        remove.join(" ")
    )
}

/// Where to publish, and the warning that goes with it.
fn targets_of(
    call: &ActionCall,
    ctx: &Ctx,
    db: &db_rs::connection::Db,
    plugin: &Plugin,
    one_off: bool,
) -> Result<(Vec<RegisteredCatalog>, Option<String>), String> {
    let given = |key| opt_str(call, key).map(trim).filter(|text| !text.is_empty());
    let argument = call.args.get(1).and_then(Value::as_str).map(trim);
    if let Some(selector) = argument.filter(|text| one_off && !text.is_empty()) {
        let mut target = parse_publish_selector(selector)?;
        if let Some(account) = given("account") {
            target.account = Some(account.to_owned());
        }
        return Ok((vec![target], None));
    }
    if let Some(org) = given("org").filter(|_| one_off) {
        let target = RegisteredCatalog {
            org: slug(org),
            catalog: slug(given("catalog").unwrap_or("default")),
            account: given("account").map(str::to_owned),
        };
        return Ok((vec![target], None));
    }
    let config = settings(ctx)?;
    let registered = &config.settings.registered;
    if registered.is_empty() {
        return Err(
            "No publish catalogs registered. Run `ht plugin catalog register org/catalog` first."
                .to_owned(),
        );
    }
    let (targets, skipped) = publish_targets(db, &plugin.id, registered)
        .map_err(|_| "The publish catalogs of this plugin cannot be read")?;
    if targets.is_empty() {
        return Err("No effective publish catalogs for this plugin. Update bindings with `ht plugin catalog bindings <plugin>`.".to_owned());
    }
    let warning = (!skipped.is_empty()).then(|| {
        let skipped = skipped.join(", ");
        format!("Warning: skipping unregistered publish catalogs: {skipped}")
    });
    Ok((targets, warning))
}

/// `planPublish` for one catalog: the account's name when there is one, and the next version.
pub fn next_version(
    ctx: &Ctx,
    asked: Option<&str>,
    target: &RegisteredCatalog,
    plugin: &Plugin,
) -> (Option<String>, Result<String, String>) {
    let mut account = asked.map(str::to_owned);
    let next = with_session(ctx, asked, |session| {
        let Some(mut session) = session else {
            let label = target.selector();
            return Err(format!("No cloud account configured for {label}").into());
        };
        account = Some(session.account().name.clone());
        Ok(session.plan(&target.org, &target.catalog, &plugin.name)?)
    });
    (account, next.map_err(|e| failure_text(plugin, e, "")))
}

/// Publishes `package`, which [`packed`] made of `plugin`, to one catalog: its version there.
pub fn publish_to(
    ctx: &Ctx,
    account: Option<&str>,
    target: &RegisteredCatalog,
    plugin: &Plugin,
    package: &Value,
) -> Result<String, String> {
    let manifest = package["files"]["plugin.json"]["content"].as_str();
    let manifest = manifest.and_then(|text| serde_json::from_str::<Value>(text).ok());
    let summary = manifest.as_ref().and_then(|m| m["description"].as_str());
    let summary = match summary.map(trim).filter(|text| !text.is_empty()) {
        Some(summary) => summary.to_owned(),
        None => format!("Published plugin {}", plugin.name),
    };
    let published = with_session(ctx, account, |session| {
        let Some(mut session) = session else {
            let message = format!(
                "No cloud account configured for {}. Use `auth login` or pass --account.",
                target.selector()
            );
            return Err(message.into());
        };
        session.publish(&Publication {
            org: &target.org,
            catalog: &target.catalog,
            name: &plugin.name,
            summary: &summary,
            package,
        })
    });
    published.map_err(|e| {
        let taken = format!(
            "plugin slug \"{}\" already exists in that catalog.",
            plugin.name
        );
        failure_text(plugin, e, &taken)
    })
}

/// `go` with the session of the account `target` is published with.
pub(super) fn with_session<T>(
    ctx: &Ctx,
    account: Option<&str>,
    go: impl FnOnce(Option<Session>) -> Result<T, Failure>,
) -> Result<T, Failure> {
    let config = settings(ctx)?;
    with_run(ctx, &config, None, |_, accounts, run| {
        go(Session::open(accounts, account, run)?)
    })
}

fn account_of<'a>(call: &'a ActionCall, target: &'a RegisteredCatalog) -> Option<&'a str> {
    let given = opt_str(call, "account").filter(|name| !name.is_empty());
    given.or(target.account.as_deref())
}

/// Why a publish failed, as text of ours: what the server says is cut short.
fn failure_text(plugin: &Plugin, failure: Failure, taken: &str) -> String {
    if matches!(failure, Failure::Refused { status: 409, .. }) {
        return taken.to_owned();
    }
    let failure = cloud_failure(failure);
    let text = cloud_publish_error_message(plugin, &failure);
    cut(&text.unwrap_or_else(|| failure.message().to_owned()))
}

pub(super) fn cloud_failure(failure: Failure) -> CloudFailure {
    match failure {
        Failure::Message(message) => CloudFailure::Other(message),
        Failure::Refused {
            action,
            status,
            body,
            request_id,
        } => CloudFailure::Api(Box::new(CloudApiError::new(
            action,
            status,
            body.as_ref(),
            request_id.as_deref(),
        ))),
    }
}

/// `text`, which may quote the server, cut short.
pub(super) fn cut(text: &str) -> String {
    match text.char_indices().nth(MAX_SERVER_TEXT) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_owned(),
    }
}

/// What `plugin publish` got from one catalog.
struct Published {
    target: RegisteredCatalog,
    outcome: Result<String, String>,
}

/// `plugin publish`.
pub(super) fn publish(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    run(call, ctx, false)
}

/// `profile publish`.
pub(super) fn publish_profile(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    run(call, ctx, true)
}

fn run(call: &ActionCall, ctx: &Ctx, profile: bool) -> Option<Printed> {
    let name = first_arg(call)?;
    if !ctx.answers(uncolored()) {
        return None;
    }
    let flag = |key: &str| call.opts().get(key).is_some_and(truthy);
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    library(ctx, |db| {
        let mctx = model_ctx(db, &env);
        let Some(plugin) = given!(get_plugin(&mctx, name)) else {
            let message = format!("Plugin not found: {}", undriven(name));
            return Some(match profile {
                true => fail(&message, &[]),
                false => danger(&message, &[]),
            });
        };
        let format = match output_format(call) {
            Ok(format) => format,
            Err(printed) => return Some(printed),
        };
        let mut out = Printed::styled();
        if profile {
            given!(warn_profile(&mctx, &mut out, &plugin));
        }
        let refused = |mut out: Printed, message: &str, hints: &[&str]| {
            let refusal = danger(&undriven_lines(message), hints);
            out.stderr.push_str(&refusal.stderr);
            out.code = 1;
            Some(out)
        };
        if let Err(message) = assert_authored(&mctx, &plugin.id, AuthoredCapability::Publish) {
            return refused(out, &message, &[&fork_hint(&plugin.name)]);
        }
        if let Err(message) = assert_parent_published(&mctx, &plugin) {
            return refused(out, &message, &[&detach_hint(&plugin)]);
        }
        match unpublished(&mctx, &plugin) {
            Err(message) => return refused(out, &message, &[]),
            Ok(names) if !names.is_empty() => {
                return refused(out, &unpublished_message(&plugin, &names), &[]);
            }
            Ok(_) => {}
        }
        let tx = given!(db.conn.unchecked_transaction());
        let version = opt_str(call, "version").filter(|v| !v.is_empty());
        let plugin = match version {
            Some(version) => match cut_plugin_version(&mctx, &plugin.id, version) {
                Ok(plugin) => plugin,
                Err(message) => return refused(out, &message, &[]),
            },
            None if plugin.dirty => {
                return refused(out, &version_required(&plugin, profile), &[]);
            }
            None => plugin,
        };
        let (targets, warning) = match targets_of(call, ctx, db, &plugin, true) {
            Ok(found) => found,
            Err(message) => return refused(out, &message, &[]),
        };
        let (package, warnings) =
            match packed(&mctx, &plugin, flag("strict"), flag("vendorExtensions")) {
                Ok(packed) => packed,
                Err(message) => return refused(out, &message, &[]),
            };
        let warnings = warnings.iter().map(|w| format!("warning: {w}"));
        for line in warning.into_iter().chain(warnings) {
            out.stderr.push_str(&format!("{}\n", undriven(&line)));
        }
        if let Err(error) = tx.commit() {
            return refused(out, &error.to_string(), &[]);
        }

        let mut results = Vec::new();
        for target in targets {
            let account = account_of(call, &target);
            let outcome = publish_to(ctx, account, &target, &plugin, &package);
            results.push(Published { target, outcome });
        }
        let mut stored = Ok(false);
        if let [
            Published {
                target,
                outcome: Ok(version),
            },
        ] = &results[..]
        {
            let (org, catalog) = (&target.org, &target.catalog);
            stored =
                update_plugin_published_identity(&mctx, &plugin.id, org, catalog, Some(version));
        }
        report(&mut out, &plugin, &results, format);
        if let Err(message) = stored {
            let message =
                format!("The plugin is published, but the library could not note it: {message}");
            return refused(out, &message, &[]);
        }
        Some(out)
    })
}

/// The package of `plugin`, once it may be published, and what to warn about.
pub fn packed(
    mctx: &ModelCtx,
    plugin: &Plugin,
    strict: bool,
    vendor: bool,
) -> Result<(Value, Vec<String>), String> {
    let built = plugin_envelope(mctx, plugin, vendor)
        .map_err(|reason| format!("Plugin {} cannot be packaged: {reason}", plugin.name))?;
    let package: Value = serde_json::from_str(&built.text?).map_err(|e| e.to_string())?;
    let found = check_publishable(&package, &built.warnings, strict)?;
    Ok((package, found))
}

/// `renderPublishResults`, or the results as JSON.
fn report(out: &mut Printed, plugin: &Plugin, results: &[Published], format: Format) {
    if results.iter().any(|result| result.outcome.is_err()) {
        out.code = 1;
    }
    if matches!(format, Format::Json) {
        let rows = results.iter().map(|result| {
            let mut row = result.target.to_value();
            row["ok"] = json!(result.outcome.is_ok());
            match &result.outcome {
                Ok(version) => row["version"] = json!(version),
                Err(message) => row["error"] = json!(message),
            }
            row
        });
        let rows: Vec<Value> = rows.collect();
        let payload = json!({ "plugin": plugin.name, "results": rows });
        out.stdout.push_str(&print_json(&payload).stdout);
        return;
    }
    let name = undriven(&plugin.name);
    for Published { target, outcome } in results {
        let label = published(target, &plugin.name);
        match outcome {
            Ok(version) => out.success(&format!("Published {name} to {label}@{version}")),
            Err(message) => {
                out.danger(&format!("Failed {label}: {}", undriven_lines(message)));
            }
        }
    }
}

/// `publishVersionRequiredMessage`.
fn version_required(plugin: &Plugin, profile: bool) -> String {
    let Plugin { name, version, .. } = plugin;
    let (reason, quoted) = (
        format!("Plugin {name}@{version} has unpublished edits."),
        shell_quote(name),
    );
    if profile {
        return format!(
            "{reason} Cut a version first, then publish. For example: ht plugin cut {quoted} --version 1.1.0"
        );
    }
    format!(
        "{reason} Pass --version <semver> to cut a new plugin version before publishing (e.g. `ht plugin publish {quoted} --version 1.1.0`)."
    )
}

/// What `profile publish` says of a plugin that makes a poor profile.
fn warn_profile(mctx: &ModelCtx, out: &mut Printed, plugin: &Plugin) -> Result<(), String> {
    let name = undriven(&plugin.name);
    if !is_profile_plugin(plugin) {
        out.warn(&format!("Plugin \"{name}\" is not tagged as a profile."));
    }
    let resources = get_plugin_resources(mctx, &plugin.id)?;
    if list_attached_plugin_refs(mctx, &plugin.id)?.is_empty()
        && resources
            .iter()
            .all(|r| r.resource.resource_type == "plugin")
    {
        out.warn(&format!(
            "Profile {} has no plugin references and no material resources.",
            theme().style(Token::Accent, &name)
        ));
    }
    Ok(())
}

/// `plugin publish plan`.
pub(super) fn plan(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    // `publish` has the same options, and takes what is typed after `plan`.
    let mut asked = call.clone();
    *asked.opts.last_mut()? = call.opts_with_globals();
    let call = &asked;
    let name = first_arg(call)?;
    if !ctx.answers(uncolored()) {
        return None;
    }
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    library(ctx, |db| {
        let mctx = model_ctx(db, &env);
        let Some(plugin) = given!(get_plugin(&mctx, name)) else {
            return Some(danger(
                &format!("Plugin not found: {}", undriven(name)),
                &[],
            ));
        };
        let format = match output_format(call) {
            Ok(format) => format,
            Err(printed) => return Some(printed),
        };
        let refused = |message: &str, hints: &[&str]| Some(danger(&undriven_lines(message), hints));
        if let Err(message) = assert_authored(&mctx, &plugin.id, AuthoredCapability::Publish) {
            return refused(&message, &[&fork_hint(&plugin.name)]);
        }
        let (targets, warning) = match targets_of(call, ctx, db, &plugin, false) {
            Ok(found) => found,
            Err(message) => return refused(&message, &[]),
        };
        let parent = assert_parent_published(&mctx, &plugin).err();
        let names = match unpublished(&mctx, &plugin) {
            Ok(names) => names,
            Err(message) => return refused(&message, &[]),
        };
        let mut out = Printed::styled();
        if let Some(warning) = warning {
            out.stderr.push_str(&format!("{}\n", undriven(&warning)));
        }
        let missing = (!names.is_empty()).then(|| unpublished_message(&plugin, &names));
        if missing.is_some() {
            out.code = 1;
        }

        // The account's name when there is one, and the next version.
        let mut plans = Vec::new();
        for target in &targets {
            let (account, next) = next_version(ctx, account_of(call, target), target, &plugin);
            plans.push((target, account, next));
        }
        if matches!(format, Format::Json) {
            let mut blockers = Vec::new();
            if let Some(message) = &parent {
                let reference = plugin.upstream.as_ref().map(|u| &u.reference);
                blockers.push(json!({
                    "code": "upstream_unpublished", "ref": reference, "message": message,
                }));
            }
            if let Some(message) = &missing {
                blockers.push(json!({
                    "code": "unpublished_dependencies", "message": message, "dependencies": names,
                }));
            }
            let plans = plans.iter().map(|(target, account, next)| {
                let mut row = json!({ "target": target.to_value() });
                if let Some(account) = account {
                    row["account"] = json!(account);
                }
                if let Ok(version) = next {
                    row["nextVersion"] = json!(version);
                }
                row["ok"] = json!(next.is_ok());
                if let Err(message) = next {
                    row["error"] = json!(message);
                }
                row
            });
            let plans: Vec<Value> = plans.collect();
            let mut payload = json!({ "plugin": plugin.name });
            if !blockers.is_empty() {
                payload["blockers"] = json!(blockers);
            }
            payload["plans"] = json!(plans);
            out.stdout.push_str(&print_json(&payload).stdout);
            return Some(out);
        }
        if let Some(message) = parent {
            let line = danger(&undriven_lines(&message), &[&detach_hint(&plugin)]);
            out.stderr.push_str(&line.stderr);
        }
        if let Some(message) = missing {
            out.danger(&undriven_lines(&message));
        }
        for (target, account, next) in &plans {
            let label = published(target, &plugin.name);
            match next {
                Ok(version) => {
                    let account = account.as_deref().map(undriven).unwrap_or_default();
                    out.log(&format!("{label} (account: {account}) → {version}"));
                }
                Err(message) => {
                    out.danger(&format!("{label}: {}", undriven_lines(message)));
                    out.code = 1;
                }
            }
        }
        Some(out)
    })
}
