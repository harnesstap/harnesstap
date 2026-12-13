//! The read-only `profile` subcommands (`src/cli/commands/profile.ts`): `list` (the profile
//! mode of `handlePluginListCommand` in `services/plugin-list.ts`, with
//! `listProfilePluginsCommand`), `show` (`showProfileCommand` in `services/profile-commands.ts`,
//! then `handlePluginShowCommand` with the profile's extras) and `status` where it does not
//! reach the global apply dry run (`detectGlobalProfileStatus` in
//! `services/global-profile-drift.ts`: no active profile, a missing plugin, a plugin not tagged
//! as a profile), the "Plugin not found" refusal of `publish` (`handleProfilePublishCommand`),
//! and the refusals of `stash` before its capture (`stashProfileCommand` in
//! `services/profile-stash.ts`: a held lock, no active profile).
//! `list --remote-only` answers as `plugin list --remote-only` does (`plugin::remote_only`).
//! `use` and `switch` answer a profile the library does not hold when `--no-pull` or `--dry-run`
//! stops them, or when the catalog lookup of a bare name is refused before any connection.
//! Hands back: the rest of the remote catalog, wizards and prompts, a TTY for tables, table text
//! other than printable ASCII, what `show` throws past the action (no database, a reserved,
//! unknown, ambiguous or untagged name, an invalid `--format`), what `plugin show` hands back,
//! `status --format json` (the whole status payload), `status` for a profile it would dry-run,
//! `--project`, an invalid `--format`, a full-depth `status` with Claude Code or Cursor files
//! or user data in HOME (live harness reads), and `status --no-color` with `FORCE_COLOR` set (the status
//! worker thread prints Node's `NO_COLOR` warning).

use std::path::Path;

use apm_rs::project_config::find_project_config;
use db_rs::paths::{db_path, harnesstap_dir, posix_join};
use emit_rs::js::{trim, truthy};
use plugin_model_rs::claude_pins::resolve_home_root;
use plugin_model_rs::profile::{active_profile_name, is_profile_plugin, list_profile_plugins};
use plugin_model_rs::resolve_plugin_selector;
use serde_json::{Value, json};

use super::apply::on_conflict_error;
use super::harness::{ctx as model_ctx, open};
use super::plugin::{
    Local, filter_local, find_local, narrow, show_named, strict_format, version_label,
};
use super::resource::wizard;
use super::table::render_table;
use super::{
    Ctx, Format, Printed, fail, opt_str, output_format, print_json, reworded, theme, uncolored,
};
use crate::commander::ActionCall;
use ui_rs::{Token, render_header};

/// `profile list` (alias `ls`) of local profiles.
pub(super) fn list(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let opts = call.opts();
    let flag = |key: &str| opts.get(key).is_some_and(truthy);
    if flag("remoteOnly") {
        return super::plugin::remote_only(call, ctx, Some("profile"));
    }
    if flag("remote") {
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
    if !json && (wizard(ctx, false) || host.stdout_is_tty() || !ctx.answers(uncolored())) {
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
    let mut rows: Vec<[String; 4]> = profiles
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
    // formatLocalPluginListName: the profile mark is accented in the cell.
    let theme = theme();
    for (row, p) in rows.iter_mut().zip(&profiles) {
        row[0] = format!("{} {}", theme.style(Token::Accent, "◎"), p.name);
    }
    let mut out = Printed::styled();
    out.log(&render_header(
        &theme,
        &format!("Local profiles ({})", profiles.len()),
    ));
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
    if !json && (host.stdout_is_tty() || !ctx.answers(uncolored())) {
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

/// `profile use` (the action in `src/cli/commands/profile.ts`) up to the catalog: without a
/// name, "Pass a profile name." (or the `--profile` refusal) when the original would not
/// prompt or delegate to a project; with a name, [`use_or_switch`]. Hands back an invalid
/// `--format` (thrown past the action), a `--project` the original expands (`~`, spaces) and
/// an `apm.yml` the port cannot read.
pub(super) fn use_profile(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    let json = matches!(output_format(call).ok()?, Format::Json);
    let name = call
        .args
        .first()
        .and_then(Value::as_str)
        .unwrap_or_default();
    if name.is_empty() {
        // resolveProfileUseSelection
        let project = opt_str(call, "project").unwrap_or(".");
        if project.starts_with('~') || trim(project) != project {
            return None;
        }
        let config = find_project_config(Path::new(&ctx.resolve(project)?)).ok()?;
        let profile = opt_str(call, "profile").is_some_and(|p| !p.is_empty());
        let (message, hint) = match (profile, config) {
            (true, Some(_)) => return None,
            (true, None) => (
                "No project config found. Omit --profile to switch a local profile plugin by name.",
                None,
            ),
            (false, _) if wizard(ctx, json) => return None,
            (false, _) => (
                "Pass a profile name.",
                Some("For example: ht profile use \"global default\""),
            ),
        };
        open(host)?;
        return Some(fail(message, hint.as_slice()));
    }
    use_or_switch(call, ctx, false)
}

/// `profile status`, human output, where the original does not dry-run the active profile.
pub(super) fn status(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    // --format is parsed before the `try`; JSON prints the whole status payload, not ported.
    if matches!(output_format(call).ok()?, Format::Json)
        || opt_str(call, "project").is_some()
        || status_not_ported(call, ctx, opt_str(call, "depth") != Some("fast"))
    {
        return None;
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

/// Whether `detectGlobalProfileStatus` may print or read what is not ported, whatever the
/// active profile: `HARNESSTAP_STATUS_CACHE_DEBUG`, `--no-color` with `FORCE_COLOR` (it sets
/// NO_COLOR, and the status worker thread then warns about FORCE_COLOR), and at `full` depth
/// the live Claude Code and Cursor files (installed plugins, MCP servers, Cursor's user data,
/// Cursor's own skills, which may print a collision warning).
pub(super) fn status_not_ported(call: &ActionCall, ctx: &Ctx, full: bool) -> bool {
    let host = ctx.host;
    if host.var("HARNESSTAP_STATUS_CACHE_DEBUG").as_deref() == Some("1") {
        return true;
    }
    if call.opts_with_globals().get("color") == Some(&Value::Bool(false))
        && matches!(
            host.var("FORCE_COLOR").as_deref(),
            Some("" | "1" | "2" | "3" | "true")
        )
    {
        return true;
    }
    if !full {
        return false;
    }
    let home = resolve_home_root(ctx);
    let cursor_data = [".config/Cursor", "Library/Application Support/Cursor"];
    [".claude", ".claude.json", ".cursor"]
        .iter()
        .chain(&cursor_data)
        .any(|p| Path::new(&posix_join(&[&home, p])).exists())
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

/// `pullCommand` (`src/services/profile-use-target.ts`).
fn pull_command(selector: &str) -> String {
    if selector.chars().any(emit_rs::js::is_space) {
        format!("ht profile pull \"{selector}\"")
    } else {
        format!("ht profile pull {selector}")
    }
}

/// `profile use <name>` and `profile switch <name>` up to `resolveProfileUseTarget`'s refusal:
/// a profile the library does not hold, with `--no-pull` or `--dry-run`, or whose bare name's
/// catalog lookup is refused before any connection (`crate::catalog`). `use` reports it with
/// `failCaught` (the hint names `ht profile pull`), `switch` with `fail` (no hint). Hands back a
/// missing name, an invalid `--format` and any `--on-conflict` (both thrown past the action),
/// the `empty` profile, a profile the library holds or that is ambiguous, and everything that
/// would pull.
pub(super) fn use_or_switch(call: &ActionCall, ctx: &Ctx, switch: bool) -> Option<Printed> {
    let name = call
        .args
        .first()
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())?;
    strict_format(call)?;
    if call.opts().get("onConflict").is_some_and(|v| !v.is_null()) || trim(name) == "empty" {
        return None;
    }
    let flag = |key: &str| call.opts().get(key).is_some_and(truthy);
    let stopped = call.opts().get("pull") == Some(&Value::Bool(false)) || flag("dryRun");
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    let catalog = if stopped {
        None
    } else {
        Some(crate::catalog::catalog(
            &env,
            &db_rs::paths::harnesstap_dir(ctx),
            opt_str(call, "baseUrl"),
        )?)
    };
    if !ctx.answers(false) {
        return None;
    }
    super::scan::library(ctx, |db| {
        if !matches!(
            find_local(&model_ctx(db, &env), name, true)?,
            Local::Missing
        ) {
            return None;
        }
        let message = match &catalog {
            None => format!("Profile {name} is not installed locally."),
            Some(catalog) => format!(
                "Profile {name} is not installed locally, and the catalog lookup failed: {}",
                crate::catalog::install_selector_refused(catalog, name)?
            ),
        };
        if switch {
            return Some(fail(&message, &[]));
        }
        if reworded(&message) {
            return None;
        }
        Some(fail(
            &message,
            &[&format!("Pull it first: {}", pull_command(name))],
        ))
    })
}

/// `profile stash` up to `resolveStashableActiveProfile`: the lock another apply holds
/// (`acquireProfileApplyLock`, which opens it with `wx`) and no active profile, each through the
/// action's `fail`. Hands back an invalid `--format` or `--on-conflict` (thrown past the action)
/// and an active profile (the untracked capture and the removals are not ported).
pub(super) fn stash(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    output_format(call).ok()?;
    if on_conflict_error(opt_str(call, "onConflict")).is_some() {
        return None;
    }
    let lock = posix_join(&[&harnesstap_dir(ctx), "profile-apply.lock"]);
    let message = if std::fs::symlink_metadata(&lock).is_ok() {
        format!(
            "Another profile apply or switch is in progress ({lock}). Wait for it to finish, or remove the lock file if no other HarnessTap process is running."
        )
    } else if active_profile_name(ctx).is_none() {
        "No active profile to stash. Set one with profile use <name> first.".to_owned()
    } else {
        return None;
    };
    if reworded(&message) {
        return None;
    }
    open(ctx.host)?;
    Some(fail(&message, &[]))
}
