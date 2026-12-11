//! The read-only `profile` subcommands (`src/cli/commands/profile.ts`): `list` (the profile
//! mode of `handlePluginListCommand` in `services/plugin-list.ts`, with
//! `listProfilePluginsCommand`), `show` (`showProfileCommand` in `services/profile-commands.ts`,
//! then `handlePluginShowCommand` with the profile's extras) and `status` where it does not
//! reach the global apply dry run (`detectGlobalProfileStatus` in
//! `services/global-profile-drift.ts`: no active profile, a missing plugin, a plugin not tagged
//! as a profile), and the "Plugin not found" refusal of `publish` (`handleProfilePublishCommand`).
//! Hands back: the remote catalog, wizards and prompts, a TTY or colors for tables, table text
//! other than printable ASCII, what `show` throws past the action (no database, a reserved,
//! unknown, ambiguous or untagged name, an invalid `--format`), what `plugin show` hands back,
//! `status --format json` (the whole status payload), `status` for a profile it would dry-run,
//! `--project`, an invalid `--format`, a full-depth `status` with Claude Code or Cursor files
//! or user data in HOME (live harness reads), and `status --no-color` with `FORCE_COLOR` set (the status
//! worker thread prints Node's `NO_COLOR` warning).

use std::path::Path;

use db_rs::paths::{db_path, posix_join};
use emit_rs::js::{trim, truthy};
use plugin_model_rs::claude_pins::resolve_home_root;
use plugin_model_rs::profile::{active_profile_name, is_profile_plugin, list_profile_plugins};
use plugin_model_rs::resolve_plugin_selector;
use serde_json::{Value, json};

use super::harness::{ctx as model_ctx, open};
use super::plugin::{
    Local, filter_local, find_local, narrow, show_named, strict_format, version_label,
};
use super::resource::wizard;
use super::table::render_table;
use super::{Ctx, Format, Printed, fail, opt_str, output_format, print_json};
use crate::commander::ActionCall;

/// `profile list` (alias `ls`) of local profiles.
pub(super) fn list(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let opts = call.opts();
    let flag = |key: &str| opts.get(key).is_some_and(truthy);
    if flag("remote") || flag("remoteOnly") {
        return None;
    }
    let host = ctx.host;
    // The action opens the database, then parses --format inside its `try`.
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => {
            open(host)?;
            return Some(printed);
        }
    };
    let json = matches!(format, Format::Json);
    if !json && (wizard(ctx, false) || host.stdout_is_tty() || !ctx.answers(true)) {
        return None;
    }
    let db = open(host)?;
    let env = |name: &str| host.var(name);
    let profiles = filter_local(list_profile_plugins(&model_ctx(&db, &env)).ok()?, call);
    let active = active_profile_name(ctx);
    let is_active = |name: &str| active.as_deref() == Some(name);
    if json {
        let rows = profiles
            .iter()
            .map(|p| {
                let mut row = serde_json::to_value(p).ok()?;
                row.as_object_mut()?
                    .insert("active".into(), json!(is_active(&p.name)));
                Some(row)
            })
            .collect::<Option<Vec<Value>>>()?;
        return Some(print_json(&json!({ "profiles": rows })));
    }
    let rows: Vec<[String; 4]> = profiles
        .iter()
        .map(|p| {
            [
                format!("◎ {}", p.name),
                version_label(p),
                if is_active(&p.name) { "yes" } else { "" }.to_owned(),
                p.description.clone(),
            ]
        })
        .collect();
    if rows.iter().flatten().any(|c| !narrow(c)) {
        return None;
    }
    let mut out = Printed::ui();
    out.log(&format!("Local profiles ({})", profiles.len()));
    out.stdout.push_str(&render_table(
        [
            ("NAME", 24),
            ("VERSION", 12),
            ("ACTIVE", 8),
            ("DESCRIPTION", 50),
        ],
        &rows,
        None,
        "No profile plugins found.",
    ));
    Some(out)
}

/// `renderCliError(missingRequiredArg("name", "profile show"))`, after the database opens.
fn missing_name(ctx: &Ctx) -> Option<Printed> {
    open(ctx.host)?;
    Some(fail(
        "missing required argument 'name'",
        &["Run ht profile show --help to see the options."],
    ))
}

/// `profile show [name]`.
pub(super) fn show(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    let name = call.args.first().and_then(Value::as_str);
    // An empty name is not prompted for (`name ?? ...`), and nothing parses --format first.
    if name == Some("") {
        return missing_name(ctx);
    }
    let json = matches!(strict_format(call)?, Format::Json);
    let Some(name) = name else {
        // resolvePluginMutationTarget prompts for a missing name.
        if wizard(ctx, json) {
            return None;
        }
        return missing_name(ctx);
    };
    // showProfileCommand throws past the action for a reserved name, and without a database
    // for any name.
    if !Path::new(&db_path(ctx)).exists() || trim(name) == "empty" {
        return None;
    }
    if !json && (host.stdout_is_tty() || !ctx.answers(true)) {
        return None;
    }
    let db = open(host)?;
    let env = |n: &str| host.var(n);
    let mctx = model_ctx(&db, &env);
    // Not found and ambiguous are thrown too, and so is a plugin that is not a profile.
    let Local::Found(profile) = find_local(&mctx, name, true)? else {
        return None;
    };
    if !is_profile_plugin(&profile) {
        return None;
    }
    let active = active_profile_name(ctx).is_some_and(|n| n == profile.name);
    let label = format!("{}@{}", profile.name, profile.version);
    show_named(call, ctx, &mctx, &label, json, Some(active))
}

/// `profile status`, human output, where the original does not dry-run the active profile.
pub(super) fn status(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    // --format is parsed before the `try`; JSON prints the whole status payload, not ported.
    if matches!(output_format(call).ok()?, Format::Json)
        || opt_str(call, "project").is_some()
        || host.var("HARNESSTAP_STATUS_CACHE_DEBUG").as_deref() == Some("1")
    {
        return None;
    }
    // `--no-color` sets NO_COLOR, and the status worker thread then warns about FORCE_COLOR.
    if call.opts_with_globals().get("color") == Some(&Value::Bool(false))
        && matches!(
            host.var("FORCE_COLOR").as_deref(),
            Some("" | "1" | "2" | "3" | "true")
        )
    {
        return None;
    }
    // A full status reads the live Claude Code and Cursor files (installed plugins, MCP
    // servers, Cursor's user data, Cursor's own skills, which may print a collision warning):
    // not ported.
    if opt_str(call, "depth") != Some("fast") {
        let home = resolve_home_root(ctx);
        let cursor_data = [".config/Cursor", "Library/Application Support/Cursor"];
        if [".claude", ".claude.json", ".cursor"]
            .iter()
            .chain(&cursor_data)
            .any(|p| Path::new(&posix_join(&[&home, p])).exists())
        {
            return None;
        }
    }
    let mut out = Printed::styled();
    if !ctx.answers(out.themed) {
        return None;
    }
    let db = open(host)?;
    let Some(active) = active_profile_name(ctx) else {
        out.info("No active profile set.");
        return Some(out);
    };
    let env = |n: &str| host.var(n);
    let warning = match resolve_plugin_selector(&model_ctx(&db, &env), &active).ok()? {
        None => format!("missing plugin \"{active}\""),
        Some(p) if !is_profile_plugin(&p) => {
            format!("plugin \"{}\" is not tagged as a profile", p.name)
        }
        // The global apply dry run that compares files is not ported.
        Some(_) => return None,
    };
    out.warn(&warning);
    if call.opts().get("check").is_some_and(truthy) {
        out.code = 1;
    }
    Some(out)
}

/// `profile publish <name>` (`handleProfilePublishCommand`) for a plugin not in the library.
pub(super) fn publish(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let name = call.args.first().and_then(Value::as_str)?;
    let host = ctx.host;
    let db = open(host)?;
    let env = |n: &str| host.var(n);
    if plugin_model_rs::get_plugin(&model_ctx(&db, &env), name)
        .ok()?
        .is_some()
    {
        return None;
    }
    Some(fail(&format!("Plugin not found: {name}"), &[]))
}
