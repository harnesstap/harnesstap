//! The read-only `profile` subcommands (`src/cli/commands/profile.ts`): `list` (the profile
//! mode of `handlePluginListCommand` in `services/plugin-list.ts`, with
//! `listProfilePluginsCommand`), `show` (`showProfileCommand` in `services/profile-commands.ts`,
//! then `handlePluginShowCommand` with the profile's extras) and `status` where it does not
//! reach the global apply dry run (`detectGlobalProfileStatus` in
//! `services/global-profile-drift.ts`: no active profile, a missing plugin, a plugin not tagged
//! as a profile), the "Plugin not found" refusal of `publish` (`handleProfilePublishCommand`),
//! `stash` is in `profile_stash.rs`.
//! `preview` is in `profile_preview.rs`.
//! `list --remote-only` answers as `plugin list --remote-only` does (`plugin::remote_only`).
//! `use` and `switch` pull a profile the library does not hold, unless `--no-pull` or `--dry-run`
//! stops them.
//! `use` installs the marketplace and git plugins a profile pins before it applies it.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use agent_rs::host_pins::Missing;
use apm_rs::project_config::find_project_config;
use db_rs::paths::{db_path, harnesstap_dir};
use emit_rs::js::{trim, truthy};
use fs_layer_rs::profile_apply_lock::ProfileApplyLock;
use plugin_model_rs::profile::{active_profile_name, is_profile_plugin, list_profile_plugins};
use plugin_model_rs::{Plugin, resolve_plugin_selector};
use serde_json::{Value, json};
use serializers_rs::global_profile_drift::{
    DriftChange, GlobalDrift, MissingRow, load_global_drift, missing_harness_rows,
};
use serializers_rs::materialize::ConflictPolicy;
use serializers_rs::profile_apply::{
    ProfileApply, ProfileApplyError, ProfileApplyOptions, apply_profile, dry_run_profile,
};

use super::apply_local::{apply_cancelled_message, explain, explain_value};
use super::config::write_name_file;
use super::harness::{ctx as model_ctx, open};
use super::mcp::{undriven, undriven_lines};
use super::pack::shell_quote;
use super::pins::{self, Consent, Refused};
use super::plugin::{Local, filter_local, find_local, show_named, version_label};
use super::plugin_pull::{Installer, pull_profile};
use super::prompt::{self, Asked, confirm, select};
use super::remote_list::collect;
use super::resource::{quote_name, wizard};
use super::sidecar::{Reply, call as request, encoded, with_service};
use super::table::render_styled;
use super::{
    Ctx, Format, Noted, Printed, fail, opt_str, output_format, print_json, theme, uncolored,
};
use crate::apply_resolve::resolve_apply_conflict_policy;
use crate::apply_summary::{ApplyPayload, HostPluginView, SkippedRemoval, apply_payload};
use crate::commander::ActionCall;
use ui_rs::{Token, render_header, render_warn};

/// `profile list` (alias `ls`) of local profiles.
pub(super) fn list(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let opts = call.opts();
    let flag = |key: &str| opts.get(key).is_some_and(truthy);
    if flag("remoteOnly") {
        return super::plugin::remote_only(call, ctx, Some("profile"));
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
    if !json && !ctx.answers(uncolored()) {
        return None;
    }
    let db = open(host)?;
    let env = |name: &str| host.var(name);
    let profiles = filter_local(list_profile_plugins(&model_ctx(&db, &env)).noted()?, call);
    let active = active_profile_name(ctx)?;
    let is_active = |name: &str| active.as_deref() == Some(name);
    let remote = match flag("remote").then(|| collect(call, ctx, Some("profile"))) {
        Some(Err(message)) => return Some(fail(&undriven_lines(&message), &[])),
        remote => remote.and_then(Result::ok),
    };
    if json {
        let rows = profiles
            .iter()
            .map(|p| {
                let mut row = serde_json::to_value(p).noted()?;
                row.as_object_mut()?
                    .insert("active".into(), json!(is_active(&p.name)));
                Some(row)
            })
            .collect::<Option<Vec<Value>>>()?;
        let mut answer = json!({ "profiles": rows });
        if let Some(remote) = remote {
            answer["remote"] = json!(remote.plugins());
            answer["sources"] = remote.stats();
            answer["timedOut"] = json!(remote.timed_out());
        }
        return Some(print_json(&answer));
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
            .map(|cell| undriven(&cell))
        })
        .collect();
    // formatLocalPluginListName: the profile mark is accented in the cell.
    let theme = theme();
    for (row, p) in rows.iter_mut().zip(&profiles) {
        row[0] = format!("{} {}", theme.style(Token::Accent, "◎"), undriven(&p.name));
    }
    let mut out = Printed::styled();
    out.log(&render_header(
        &theme,
        &format!("Local profiles ({})", profiles.len()),
    ));
    out.stdout.push_str(&render_styled(
        [
            ("NAME", 24, None),
            ("VERSION", 12, None),
            ("ACTIVE", 8, None),
            ("DESCRIPTION", 50, None),
        ],
        &rows,
        None,
        "No profile plugins found.",
    ));
    if let Some(remote) = remote {
        remote.print(ctx, &mut out, Some(profiles.len()));
    }
    Some(out)
}

/// `renderCliError(missingRequiredArg("name", "profile <command>"))`, after the database opens.
pub(super) fn missing_name(ctx: &Ctx, command: &str) -> Option<Printed> {
    open(ctx.host)?;
    Some(fail(
        "missing required argument 'name'",
        &[&format!(
            "Run ht profile {command} --help to see the options."
        )],
    ))
}

/// `profile show [name]`.
pub(super) fn show(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    let name = call.args.first().and_then(Value::as_str);
    // An empty name is not prompted for (`name ?? ...`), and nothing parses --format first.
    if name == Some("") {
        return missing_name(ctx, "show");
    }
    let json = match output_format(call) {
        Ok(format) => matches!(format, Format::Json),
        Err(refused) => return Some(refused),
    };
    let Some(name) = name else {
        // resolvePluginMutationTarget prompts for a missing name.
        if wizard(ctx, json) {
            return None;
        }
        return missing_name(ctx, "show");
    };
    if trim(name) == "empty" {
        let message = format!(
            "\"{name}\" is a reserved profile name and cannot be created, renamed to, or deleted"
        );
        return Some(fail(&message, &[]));
    }
    let not_found = || Some(fail(&format!("Profile not found: {}", undriven(name)), &[]));
    if !Path::new(&db_path(ctx)).exists() {
        return not_found();
    }
    let db = open(host)?;
    let env = |n: &str| host.var(n);
    let mctx = model_ctx(&db, &env);
    let profile = match find_local(&mctx, name, true)? {
        Local::Found(profile) => profile,
        Local::Missing => return not_found(),
        Local::Ambiguous(message, hint) => {
            let hint = hint.replace("ht plugin show", "ht profile show");
            return Some(fail(&undriven_lines(&message), &[&hint]));
        }
    };
    if !is_profile_plugin(&profile) {
        let name = undriven(&profile.name);
        return Some(fail(
            &format!("Plugin \"{name}\" is not tagged as a profile"),
            &[],
        ));
    }
    let active = active_profile_name(ctx)?.is_some_and(|n| n == profile.name);
    let label = format!("{}@{}", profile.name, profile.version);
    show_named(call, ctx, &mctx, &label, json, Some(active))
}

/// `profile use`: with a name, [`use_or_switch`]; with `--profile`, the profile of that name in
/// the project's `apm.yml`; with neither, the refusal (a terminal was asked before).
pub(super) fn use_profile(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    if call
        .args
        .first()
        .and_then(Value::as_str)
        .is_some_and(|n| !n.is_empty())
    {
        return use_or_switch(call, ctx, false);
    }
    if let Err(refused) = output_format(call) {
        return Some(refused);
    }
    let Some(key) = opt_str(call, "profile").filter(|p| !p.is_empty()) else {
        open(ctx.host)?;
        return Some(fail(
            "Pass a profile name.",
            &["For example: ht profile use \"global default\""],
        ));
    };
    let project = ctx.resolve(opt_str(call, "project").unwrap_or("."))?;
    match find_project_config(Path::new(&project)) {
        Ok(Some(_)) => use_in_project(call, ctx, key, false),
        Ok(None) => Some(fail(
            "No project config found. Omit --profile to switch a local profile plugin by name.",
            &[],
        )),
        Err(e) => Some(fail(&undriven_lines(&e.message), &[])),
    }
}

/// Applies the profile `key` of the project's `apm.yml`, or takes the active profile away when
/// it is the built-in `empty` (`executeProjectUse`), and says what happened
/// (`renderProjectUseHuman`).
pub(super) fn use_in_project(
    call: &ActionCall,
    ctx: &Ctx,
    key: &str,
    switch: bool,
) -> Option<Printed> {
    let json = match output_format(call) {
        Ok(format) => matches!(format, Format::Json),
        Err(refused) => return Some(refused),
    };
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    let policy = resolve_apply_conflict_policy(
        opt_str(call, "onConflict"),
        !wizard(ctx, json),
        &env,
        host.stdin_is_tty(),
        host.stdout_is_tty(),
    );
    let policy = match policy {
        Ok(policy) => policy,
        Err(e) => return Some(fail(e.message(), &[])),
    };
    let flag = |key: &str| call.opts().get(key).is_some_and(truthy);
    let project = ctx.resolve(opt_str(call, "project").unwrap_or("."))?;
    let previous = active_profile_name(ctx).flatten();
    let db = open(host)?;
    let mctx = model_ctx(&db, &env);
    let out = RefCell::new(Printed::styled());
    let stopped = Cell::new(false);
    let mut before_switch = |mctx: &models_rs::Ctx, target: &str| {
        let go_on = sync_before_switch(call, ctx, mctx, target, &mut out.borrow_mut());
        stopped.set(!go_on);
        Ok(go_on)
    };
    let mut on_conflict = |paths: &[String]| ask_conflicts(ctx, &mut out.borrow_mut(), paths);
    let consent = Consent {
        yes: flag("yes"),
        json,
    };
    let refused = Refused::default();
    let mut agree =
        |missing: &[Missing]| consent.agree(ctx, &mut out.borrow_mut(), missing, &refused);
    let mut pull = |mctx: &models_rs::Ctx, selector: &str| {
        let account = opt_str(call, "account");
        match pull_profile(ctx, mctx, selector, account, opt_str(call, "baseUrl")) {
            Ok((plugin, source)) => {
                if !json {
                    out.borrow_mut().info(&pulled_line(&plugin.name, &source));
                }
                Ok(plugin.id)
            }
            Err((step, refusal)) => Err(format!(
                "Profile {selector} is not installed locally, and {step} failed: {}",
                refusal.message
            )),
        }
    };
    let options = agent_rs::ProjectUse {
        harness: opt_str(call, "harness"),
        dry_run: flag("dryRun"),
        force: flag("force"),
        policy: match policy {
            "replace" => ConflictPolicy::Replace,
            "skip" => ConflictPolicy::Skip,
            _ => ConflictPolicy::Cancel,
        },
        before_switch: Some(&mut before_switch),
        on_conflict: if policy == "prompt" {
            Some(&mut on_conflict)
        } else {
            None
        },
        agree: Some(&mut agree),
        pull: if call.opts().get("pull") == Some(&Value::Bool(false)) {
            None
        } else {
            Some(&mut pull)
        },
    };
    let done = with_service(ctx, |service| {
        agent_rs::use_project(service, &mctx, key, &project, options)
    });
    let mut out = out.into_inner();
    let result = match done {
        Ok(result) => result,
        // What stopped it is said already.
        Err(_) if stopped.get() => {
            out.code = 1;
            return Some(out);
        }
        Err(message) => {
            let command = format!("ht {} {}", call.path.join(" "), shell_quote(key));
            let mut out = match refused.ending(out, &command) {
                Ok(ended) => return Some(ended),
                Err(out) => out,
            };
            out.danger(&undriven_lines(&message));
            out.code = 1;
            return Some(out);
        }
    };
    if result["cancelled"] == true {
        out.code = 1;
    }
    if json {
        let answer = if switch {
            json!({
                "ok": true, "cancelled": false, "previous_profile": previous,
                "apply": result, "events": [],
            })
        } else {
            result
        };
        out.stdout.push_str(&print_json(&answer).stdout);
        return Some(out);
    }
    print_project_use(&mut out, &result, flag("dryRun"));
    Some(out)
}

/// `renderProjectUseHuman`.
fn print_project_use(out: &mut Printed, result: &Value, dry_run: bool) {
    let text = |key: &str| result[key].as_str().map(undriven);
    let texts = |key: &str| -> Vec<String> {
        let list = result[key].as_array().into_iter().flatten();
        list.filter_map(|v| v.as_str().map(str::to_owned)).collect()
    };
    let accent = |name: &str| theme().style(Token::Accent, name);
    let environment = text("environment_name");
    if result["skipped"] == true {
        let with = environment.map_or(String::new(), |name| {
            format!(" with environment {}", accent(&name))
        });
        out.info(&format!(
            "Profile {} ({}) is already active and in sync{with}.",
            accent(&text("profile_key").unwrap_or_default()),
            text("plugin_name").unwrap_or_default()
        ));
        return;
    }
    if result["cancelled"] == true {
        print_cancelled(out, &texts("conflicts"));
        return;
    }
    if result["stashed"] == true {
        out.info(if dry_run {
            "Changes the active profile does not hold would be stashed."
        } else {
            "Stashed the changes the active profile did not hold. Bring them back with: ht profile stash pop"
        });
    }
    if let Some(name) = environment {
        out.info(&format!("Environment: {}", accent(&name)));
    }
    let skipped = result["skipped_removals"].as_array().into_iter().flatten();
    let payload = ApplyPayload {
        profile_name: result["profile_name"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        harness_count: result["harnesses"].as_array().map_or(0, Vec::len),
        file_count: result["files"].as_array().map_or(0, Vec::len),
        written_files: texts("written_files"),
        removed_files: texts("removed_files"),
        skipped_removals: skipped
            .map(|s| SkippedRemoval {
                path: s["path"].as_str().unwrap_or_default().to_owned(),
                reason: s["reason"].as_str().unwrap_or_default().to_owned(),
                message: s["message"].as_str().map(str::to_owned),
                forceable: s["forceable"].as_bool(),
            })
            .collect(),
        snapshot_id: result["snapshot_id"].as_str().map(str::to_owned),
        dry_run,
    };
    super::apply_local::lines(out, apply_payload(&payload, &HostPluginView::default()));
}

/// `reportApplyCancelled(conflicts, "profile")`.
fn print_cancelled(out: &mut Printed, conflicts: &[String]) {
    let hint = if conflicts.len() > 1 {
        "Use --on-conflict replace to replace them."
    } else {
        "Use --on-conflict replace to replace it."
    };
    let message = apply_cancelled_message("Profile apply cancelled.", conflicts);
    out.log(&render_warn(&theme(), &message, Some(hint)));
}

fn pulled_line(plugin: &str, source: &str) -> String {
    let name = theme().style(Token::Accent, &undriven(plugin));
    format!("Pulled profile {name} from {}", undriven(source))
}

/// Asks once what to do with the files that were changed outside HarnessTap, before any is
/// written. Whoever leaves the question, or cannot be asked, keeps everything as it is.
pub(super) fn ask_conflicts(ctx: &Ctx, out: &mut Printed, paths: &[String]) -> ConflictPolicy {
    const SHOWN: usize = 20;
    if !ctx.host.prompts() {
        return ConflictPolicy::Cancel;
    }
    out.warn(&match paths.len() {
        1 => "1 file was changed outside HarnessTap:".to_owned(),
        n => format!("{n} files were changed outside HarnessTap:"),
    });
    for path in paths.iter().take(SHOWN) {
        out.log(&format!("  {}", undriven(path)));
    }
    if paths.len() > SHOWN {
        out.log(&format!("  and {} more", paths.len() - SHOWN));
    }
    prompt::show(out);
    let (replace, keep) = match paths.len() {
        1 => ("Replace it", "Keep it as it is"),
        _ => ("Replace them", "Keep them as they are"),
    };
    let choices = [replace, keep, "Cancel"].map(str::to_owned);
    match select(ctx, "What should HarnessTap do?", &choices) {
        Some(Asked::Answer(0)) => ConflictPolicy::Replace,
        Some(Asked::Answer(1)) => ConflictPolicy::Skip,
        _ => ConflictPolicy::Cancel,
    }
}

/// `profile status`. Nothing is written.
pub(super) fn status(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    let full = opt_str(call, "depth") != Some("fast");
    let json = match output_format(call) {
        Ok(format) => matches!(format, Format::Json),
        Err(printed) => return Some(printed),
    };
    let mut out = Printed::styled();
    if json {
        out = match status_payload(call, ctx, full)? {
            Reply::Ok(payload) => print_json(&payload),
            Reply::Refused { message, .. } => return Some(fail(&undriven(&message), &[])),
        };
    }
    let db = open(host)?;
    let env = |n: &str| host.var(n);
    let mctx = model_ctx(&db, &env);
    let mut warnings = Vec::new();
    let harness = opt_str(call, "harness");
    let drift = load_global_drift(&mctx, harness, &host.cwd()?, &mut warnings).noted()?;
    let missing = if full {
        missing_harness_rows(&mctx, &drift).noted()?
    } else {
        Vec::new()
    };
    for warning in &warnings {
        out.stderr.push_str(&format!("{warning}\n"));
    }
    let in_sync = !drift.has_drift && missing.is_empty();
    match &drift.active_profile {
        _ if json => {}
        Some(active) => print_drift(&mut out, active, &drift, &missing),
        None => out.info("No active profile set."),
    }
    if call.opts().get("check").is_some_and(truthy) && !in_sync {
        out.code = 1;
    }
    Some(out)
}

/// What the sidecar's `/v1/status` answers, without its marks of a switch under way there.
fn status_payload(call: &ActionCall, ctx: &Ctx, full: bool) -> Option<Reply> {
    let mut target = format!("/v1/status?depth={}", if full { "full" } else { "fast" });
    if let Some(harness) = opt_str(call, "harness") {
        target.push_str(&format!("&harness={}", encoded(harness)));
    }
    if let Some(project) = opt_str(call, "project") {
        target.push_str(&format!("&projectPath={}", encoded(&ctx.resolve(project)?)));
    }
    let mut reply = request(ctx, "GET", &target, None);
    if let Some(Reply::Ok(Value::Object(payload))) = &mut reply {
        payload.shift_remove("switching");
    }
    reply
}

/// What `profile status` prints of an active profile.
fn print_drift(out: &mut Printed, active: &str, drift: &GlobalDrift, missing: &[MissingRow]) {
    if let Some(warning) = &drift.warning {
        out.warn(&undriven_lines(warning));
        return;
    }
    let name = theme().style(Token::Accent, &undriven(active));
    let use_command = format!("ht profile use {}", shell_quote(&undriven(active)));
    let files = |count: usize| match count {
        1 => "1 file differs".to_owned(),
        _ => format!("{count} files differ"),
    };
    if !drift.applied {
        out.warn(&format!(
            "Active profile {name} has not been applied globally yet."
        ));
        out.hint(&format!(
            "Run {use_command} to materialize home harness files."
        ));
        return;
    }
    if !drift.has_drift && missing.is_empty() {
        out.success(&format!(
            "Global harness files are in sync with profile {name}."
        ));
        let kept: Vec<_> = drift.changes.iter().filter(|c| c.is_kept()).collect();
        if !kept.is_empty() {
            let them = if kept.len() == 1 {
                "it as it is"
            } else {
                "them as they are"
            };
            out.info(&format!(
                "{} from the profile and apply keeps {them}:",
                files(kept.len())
            ));
        }
        for change in kept {
            print_change(out, change);
        }
        return;
    }
    out.warn(&format!(
        "Global harness files are out of sync with profile {name}."
    ));
    if !drift.stack_in_sync {
        out.info("Profile stack changed since the last global apply.");
    }
    if !drift.changes.is_empty() {
        out.info(&format!("{} on disk.", files(drift.changes.len())));
        for change in &drift.changes {
            print_change(out, change);
        }
    }
    for row in missing {
        let harness = platforms_rs::get_platform(row.harness).map_or(row.harness, |p| p.name);
        let id = undriven(&row.id);
        out.info(&match row.kind {
            "plugin" => format!("Plugin {id} is not installed in {harness}."),
            _ => format!("MCP server {id} is missing or different in {harness}."),
        });
    }
    out.hint(&format!(
        "Run {use_command} to refresh global harness files."
    ));
}

/// A changed file, and why apply keeps it (`keptStatusReason`).
fn print_change(out: &mut Printed, change: &DriftChange) {
    let path = undriven(&change.path);
    out.log(&match change.removal_group {
        None => format!("  {path}"),
        Some("owned_modified") => format!("  {path}   you changed it"),
        Some(_) => format!("  {path}   not made by HarnessTap"),
    });
}

/// A profile the command pulled first, and from where.
pub(super) struct Pulled<'a> {
    plugin_name: &'a str,
    source: &'a str,
}

/// `pullCommand` (`src/services/profile-use-target.ts`).
fn pull_command(selector: &str) -> String {
    if selector.chars().any(emit_rs::js::is_space) {
        format!("ht profile pull \"{selector}\"")
    } else {
        format!("ht profile pull {selector}")
    }
}

/// `profile use <name>` and `profile switch <name>`: a profile the library does not hold is pulled
/// first, unless `--no-pull` or `--dry-run` stops that. `use` reports a refusal with the lookup's
/// hints, else one that names `ht profile pull`; `switch` with none. `empty` takes the active
/// profile away.
pub(super) fn use_or_switch(call: &ActionCall, ctx: &Ctx, switch: bool) -> Option<Printed> {
    let name = call
        .args
        .first()
        .and_then(Value::as_str)
        .unwrap_or_default();
    if name.is_empty() {
        return missing_name(ctx, if switch { "switch" } else { "use" });
    }
    let json = match output_format(call) {
        Ok(format) => matches!(format, Format::Json),
        Err(refused) => return Some(refused),
    };
    if trim(name) == "empty" {
        return use_in_project(call, ctx, "empty", switch);
    }
    let flag = |key: &str| call.opts().get(key).is_some_and(truthy);
    let stopped = call.opts().get("pull") == Some(&Value::Bool(false)) || flag("dryRun");
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    let policy = resolve_apply_conflict_policy(
        opt_str(call, "onConflict"),
        json || ctx.args.iter().any(|a| a == "--no-interactive"),
        &env,
        host.stdin_is_tty(),
        host.stdout_is_tty(),
    );
    let policy = match policy {
        Ok(policy) => policy,
        Err(e) => return Some(fail(e.message(), &[])),
    };
    let cwd = host.cwd()?;
    super::scan::library(ctx, |db| {
        let mctx = model_ctx(db, &env);
        match find_local(&mctx, name, true)? {
            Local::Missing => {}
            Local::Found(profile) => {
                let switch_to = switch.then_some(name);
                return Some(use_local(
                    Printed::styled(),
                    call,
                    ctx,
                    &mctx,
                    &profile,
                    switch_to,
                    policy,
                    None,
                    &cwd,
                ));
            }
            Local::Ambiguous(message, hint) => {
                let verb = if switch { "switch" } else { "use" };
                let hint = hint.replace("ht plugin show", &format!("ht profile {verb}"));
                return Some(fail(&undriven_lines(&message), &[&hint]));
            }
        }
        let mut hints = Vec::new();
        let message = if stopped {
            format!("Profile {name} is not installed locally.")
        } else {
            let account = opt_str(call, "account");
            match pull_profile(ctx, &mctx, name, account, opt_str(call, "baseUrl")) {
                Ok((profile, source)) => {
                    let switch_to = switch.then_some(profile.name.as_str());
                    let pulled = Pulled {
                        plugin_name: &profile.name,
                        source: &source,
                    };
                    let pulled = Some(&pulled);
                    return Some(use_local(
                        Printed::styled(),
                        call,
                        ctx,
                        &mctx,
                        &profile,
                        switch_to,
                        policy,
                        pulled,
                        &cwd,
                    ));
                }
                Err((step, refusal)) => {
                    hints = refusal.hints.iter().map(|h| undriven_lines(h)).collect();
                    let reason = undriven_lines(&refusal.message);
                    format!("Profile {name} is not installed locally, and {step} failed: {reason}")
                }
            }
        };
        if switch {
            return Some(fail(&message, &[]));
        }
        if hints.is_empty() {
            hints.push(format!("Pull it first: {}", pull_command(name)));
        }
        let hints: Vec<&str> = hints.iter().map(String::as_str).collect();
        Some(fail(&message, &hints))
    })
}

/// `maybeSyncActiveProfileBeforeSwitch`: what becomes of the unsaved changes of the active
/// profile, what to print added to `out`. `false`: stop. A change that cannot be saved stops the
/// switch, which would replace the file (ADR-033).
fn sync_before_switch(
    call: &ActionCall,
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    target: &str,
    out: &mut Printed,
) -> bool {
    let mut warnings = Vec::new();
    let cwd = ctx.host.cwd().unwrap_or_default();
    let drift = load_global_drift(mctx, opt_str(call, "harness"), &cwd, &mut warnings);
    for warning in &warnings {
        out.stderr.push_str(&format!("{warning}\n"));
    }
    let drift = match drift {
        Ok(drift) => drift,
        Err(e) => {
            let reason = undriven_lines(&agent_rs::apply_error(e));
            out.danger(&format!("Error: {reason}"));
            return false;
        }
    };
    let changes: Vec<&DriftChange> = drift
        .changes
        .iter()
        .filter(|c| !agent_rs::is_host_plugin_view(&c.path))
        .collect();
    let count = changes.len();
    let Some(active) = drift.active_profile.filter(|a| a != target && count > 0) else {
        return true;
    };
    let plural = if count == 1 { "" } else { "s" };
    let unsaved = format!(
        "{} has {count} unsaved change{plural}.",
        quote_name(&active)
    );
    let typed = opt_str(call, "changes").filter(|c| !c.is_empty());
    let action = match typed {
        Some(action @ ("save" | "stash" | "discard")) => action,
        Some(_) => {
            out.danger("Error: Invalid --changes. Use save, stash or discard.");
            return false;
        }
        None if wizard(ctx, matches!(output_format(call), Ok(Format::Json)))
            && ctx.host.prompts() =>
        {
            out.warn(&unsaved);
            prompt::show(out);
            let choices = [
                format!("Save them to \"{}\"", undriven(&active)),
                "Stash them".to_owned(),
                "Discard them".to_owned(),
                "Cancel".to_owned(),
            ];
            match select(ctx, "What should HarnessTap do with them?", &choices)
                .unwrap_or(Asked::Left)
            {
                Asked::Answer(0) => "save",
                Asked::Answer(1) => "stash",
                Asked::Answer(2) => {
                    let question =
                        format!("Discard {count} change{plural}? A snapshot keeps a copy.");
                    match confirm(ctx, &question, false).unwrap_or(Asked::Left) {
                        Asked::Answer(true) => "discard",
                        Asked::Answer(false) | Asked::Left => return false,
                    }
                }
                Asked::Answer(_) | Asked::Left => return false,
            }
        }
        None => {
            out.danger(&format!("Error: {unsaved}"));
            // `ht use` and `profile create` have no `--changes`.
            out.hint(if call.path[0] == "profile" && call.path[1] != "create" {
                "Run again with --changes save, stash or discard."
            } else {
                "Stash them first with: ht profile stash"
            });
            return false;
        }
    };
    match action {
        "save" => {
            let target = format!("/v1/profiles/{}/commit-resource", encoded(&active));
            let lost: Vec<String> = changes
                .iter()
                .filter(|change| {
                    let mut body = json!({ "path": change.path, "scope": "home" });
                    if let Some(harness) = opt_str(call, "harness").filter(|h| !h.is_empty()) {
                        body["harness"] = harness.into();
                    }
                    let saved = request(ctx, "POST", &target, Some(&body));
                    // Apply leaves a kept file as it is.
                    !matches!(saved, Some(Reply::Ok(_))) && !change.is_kept()
                })
                .map(|change| undriven(&change.path))
                .collect();
            if !lost.is_empty() {
                out.danger(&format!(
                    "Error: Couldn't save to {}: {}.",
                    quote_name(&active),
                    lost.join(", ")
                ));
                out.hint(
                    "The profile was not switched. Run again with --changes stash or discard.",
                );
                return false;
            }
            out.success(&format!(
                "Saved {count} change{plural} to {}.",
                quote_name(&active)
            ));
            true
        }
        "stash" => {
            let paths: Vec<String> = changes.iter().map(|c| c.path.clone()).collect();
            match with_service(ctx, |ctx| agent_rs::stash::stash_changes(ctx, &paths)) {
                Ok(result) => {
                    let stashed = result["entry"]["stashed_files"].as_array();
                    let left: Vec<String> = changes
                        .iter()
                        .filter(|c| c.kind != "deleted" && !c.is_kept())
                        .filter(|c| !stashed.is_some_and(|s| s.iter().any(|f| f["path"] == c.path)))
                        .map(|c| undriven(&c.path))
                        .collect();
                    if !left.is_empty() {
                        out.danger(&format!("Error: Couldn't stash {}.", left.join(", ")));
                        out.hint("The other changes are stashed and the profile was not switched.");
                        return false;
                    }
                    let them = if count == 1 { "it" } else { "them" };
                    out.success(&format!(
                        "Stashed {count} change{plural}. Bring {them} back with: ht profile stash pop"
                    ));
                    true
                }
                Err(failure) => {
                    out.danger(&format!("Error: {}", undriven_lines(failure.message())));
                    false
                }
            }
        }
        _ => {
            out.success(&format!("Discarded {count} change{plural}."));
            true
        }
    }
}

/// `profile use <name>` of a profile the library holds, or `profile switch` with the name typed
/// as `switch_to`: what becomes of unsaved changes and of files changed outside HarnessTap is
/// settled first, then `useProfileCommand` or `switchProfile` runs under the apply lock.
/// `out` holds what the run printed before.
#[allow(clippy::too_many_arguments)]
pub(super) fn use_local(
    mut out: Printed,
    call: &ActionCall,
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    profile: &Plugin,
    switch_to: Option<&str>,
    policy: &str,
    pulled: Option<&Pulled>,
    cwd: &str,
) -> Printed {
    let flag = |key: &str| call.opts().get(key).is_some_and(truthy);
    let dry_run = flag("dryRun");
    let mut options = ProfileApplyOptions {
        harness: opt_str(call, "harness"),
        conflict_policy: match policy {
            "replace" => ConflictPolicy::Replace,
            "skip" => ConflictPolicy::Skip,
            _ => ConflictPolicy::Cancel,
        },
        pull: Some(call.opts().get("pull") != Some(&Value::Bool(false))),
        any_plugin: false,
        force_unicode: false,
        force_remove: flag("forceRemove"),
        pin_skill_emits: None,
        merge_live_skill_markdown: None,
        plan_plugin_folders: dry_run,
        cwd,
    };
    let json = matches!(output_format(call), Ok(Format::Json));
    if let Some(pulled) = pulled.filter(|_| !json) {
        out.info(&pulled_line(pulled.plugin_name, pulled.source));
    }
    // What a dry run plans to install is taken back when it ends.
    let mut _planned = None;
    if dry_run {
        match mctx.db.conn.unchecked_transaction() {
            Ok(tx) => _planned = Some(tx),
            Err(e) => return failed(out, &e.to_string(), &[]),
        }
    }
    if is_profile_plugin(profile) {
        let command = format!("ht profile use {}", shell_quote(&profile.name));
        if let Err(refused) = ready_dependencies(call, ctx, mctx, &mut out, profile, &command) {
            return refused;
        }
    }
    if !dry_run && !sync_before_switch(call, ctx, mctx, &profile.name, &mut out) {
        out.code = 1;
        return out;
    }
    let sigint = switch_to.map(|_| Sigint::watch());
    if switch_to.is_some() && !argv_requests_json(ctx.args) {
        out.hint(
            "Ctrl-C cancels before apply starts; it is ignored while files are being written.",
        );
    }
    let _lock = match ProfileApplyLock::acquire(mctx.env) {
        Ok(lock) => lock,
        Err(refused) => return failed(out, &agent_rs::lock_error(refused), &[]),
    };
    if policy == "prompt" && !dry_run {
        let check = options;
        options.conflict_policy = asked_policy(ctx, mctx, &mut out, &profile.id, &check);
    }
    if let (Some(selector), Some(sigint)) = (switch_to, sigint) {
        let target = Target {
            id: &profile.id,
            shown: selector,
            asks: policy == "prompt" && !dry_run,
        };
        return switch_local(ctx, mctx, out, &target, &options, json, &sigint);
    }
    let mut warnings = Vec::new();
    let run = apply_or_dry_run(mctx, &profile.id, &options, &mut warnings);
    for warning in &warnings {
        out.stderr.push_str(&format!("{warning}\n"));
    }
    report_use(ctx, out, run, &options, dry_run, json, pulled)
}

/// Brings what `profile` takes from a catalog, a marketplace or a git repository into the
/// library, or says what a dry run would install. `Err`: what the run ends with.
fn ready_dependencies(
    call: &ActionCall,
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    out: &mut Printed,
    profile: &Plugin,
    command: &str,
) -> Result<(), Printed> {
    let flag = |key: &str| call.opts().get(key).is_some_and(truthy);
    let dry_run = flag("dryRun");
    let json = matches!(output_format(call), Ok(Format::Json));
    if !dry_run && call.opts().get("pull") != Some(&Value::Bool(false)) {
        let mut catalog = Installer::new(ctx, mctx);
        let pulled = catalog.dependencies(std::slice::from_ref(&profile.id));
        for line in &catalog.left_out {
            out.warn(&undriven(line));
        }
        if !json {
            for label in &catalog.fetched {
                out.info(&format!("Installed {}", undriven(label)));
            }
        }
        if let Err(message) = pulled {
            return Err(failed(
                std::mem::replace(out, Printed::styled()),
                &message,
                &[],
            ));
        }
    }
    let consent = Consent {
        yes: flag("yes"),
        json,
    };
    pins::ready(ctx, mctx, out, &profile.id, consent, dry_run, command)
}

/// `apply <plugin> --global` (`handleGlobalApplyCommand`): any plugin of the library, written into
/// the home. Only a profile becomes the active one.
pub(super) fn apply_home(
    call: &ActionCall,
    ctx: &Ctx,
    mut out: Printed,
    selector: &str,
) -> Option<Printed> {
    let host = ctx.host;
    let env = |name: &str| host.var(name);
    let flag = |key: &str| call.opts().get(key).is_some_and(truthy);
    let json = matches!(output_format(call), Ok(Format::Json));
    let dry_run = flag("dryRun");
    let policy = match resolve_apply_conflict_policy(
        opt_str(call, "onConflict"),
        !wizard(ctx, json),
        &env,
        host.stdin_is_tty(),
        host.stdout_is_tty(),
    ) {
        Ok(policy) => policy,
        Err(e) => return Some(failed(out, e.message(), &[])),
    };
    let cwd = host.cwd()?;
    let db = open(host)?;
    let mctx = model_ctx(&db, &env);
    let plugin = match resolve_plugin_selector(&mctx, selector) {
        Ok(Some(plugin)) => plugin,
        Ok(None) => return Some(failed(out, &format!("Plugin not found: {selector}"), &[])),
        Err(e) => return Some(failed(out, &e.to_string(), &[])),
    };
    let is_profile = is_profile_plugin(&plugin);
    let mut options = ProfileApplyOptions {
        harness: opt_str(call, "harness"),
        conflict_policy: match policy {
            "replace" => ConflictPolicy::Replace,
            "skip" => ConflictPolicy::Skip,
            _ => ConflictPolicy::Cancel,
        },
        pull: Some(true),
        any_plugin: !is_profile,
        force_unicode: flag("force"),
        force_remove: flag("forceRemove"),
        pin_skill_emits: None,
        merge_live_skill_markdown: None,
        plan_plugin_folders: dry_run,
        cwd: &cwd,
    };
    // What a dry run plans to install is taken back when it ends.
    let mut _planned = None;
    if dry_run {
        match mctx.db.conn.unchecked_transaction() {
            Ok(tx) => _planned = Some(tx),
            Err(e) => return Some(failed(out, &e.to_string(), &[])),
        }
    }
    let command = format!("ht apply {} --global", shell_quote(selector));
    if let Err(refused) = ready_dependencies(call, ctx, &mctx, &mut out, &plugin, &command) {
        return Some(refused);
    }
    let _lock = match ProfileApplyLock::acquire(mctx.env) {
        Ok(lock) => lock,
        Err(refused) => return Some(failed(out, &agent_rs::lock_error(refused), &[])),
    };
    if policy == "prompt" && !dry_run {
        let check = options;
        options.conflict_policy = asked_policy(ctx, &mctx, &mut out, &plugin.id, &check);
    }
    let mut warnings = Vec::new();
    let run = apply_or_dry_run(&mctx, &plugin.id, &options, &mut warnings);
    for warning in &warnings {
        out.stderr.push_str(&format!("{warning}\n"));
    }
    let run = match run {
        Ok(run) => run,
        Err(ProfileApplyError::Thrown { message, hints, .. }) => {
            return Some(failed(out, &message, &hints));
        }
        Err(e) => return Some(failed(out, &agent_rs::apply_error(e), &[])),
    };
    if is_profile {
        if let Err(e) = record_use(ctx, &mut out, &run, dry_run) {
            return Some(failed(out, &agent_rs::apply_error(e), &[]));
        }
    } else if !run.cancelled && !dry_run {
        let message = undriven(&format!(
            "Applied to machine home, but no active profile was recorded because {} is not a profile plugin.",
            plugin.name
        ));
        let line = render_warn(&theme(), &message, None);
        out.stderr.push_str(&format!("{line}\n"));
    }
    if run.cancelled {
        out.code = 1;
    }
    if json {
        let mut payload = json!({ "scope": "global" });
        if let (Value::Object(payload), Value::Object(fields)) =
            (&mut payload, run.to_value(dry_run))
        {
            payload.extend(fields);
            payload.remove("resolution");
        }
        if flag("explain") {
            payload["explain"] = explain_value(&run.resolution);
        }
        out.stdout.push_str(&print_json(&payload).stdout);
        return Some(out);
    }
    if run.cancelled {
        let hint = match run.conflicts.len() {
            1 => "Use --on-conflict replace to replace it.",
            _ => "Use --on-conflict replace to replace them.",
        };
        let message = apply_cancelled_message("Apply cancelled.", &run.conflicts);
        return Some(failed(out, &message, &[hint.to_owned()]));
    }
    if flag("explain") {
        explain(&mut out, &run.resolution);
    }
    print_payload(&mut out, &run, &options, dry_run);
    Some(out)
}

/// What to do with the files `profile` would replace that were changed outside HarnessTap: asked
/// when there are any. What the plan throws, the apply throws too.
fn asked_policy(
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    out: &mut Printed,
    profile: &str,
    options: &ProfileApplyOptions,
) -> ConflictPolicy {
    let check = ProfileApplyOptions {
        plan_plugin_folders: true,
        conflict_policy: ConflictPolicy::Cancel,
        ..*options
    };
    match dry_run_profile(mctx, profile, &check, &mut Vec::new()) {
        Ok(planned) if !planned.conflicts.is_empty() => ask_conflicts(ctx, out, &planned.conflicts),
        _ => ConflictPolicy::Cancel,
    }
}

/// The profile `profile switch` applies.
struct Target<'a> {
    id: &'a str,
    /// The name it was typed with.
    shown: &'a str,
    /// Whether files changed outside HarnessTap are asked about.
    asks: bool,
}

/// `applyProfilePlugin`: `plan_plugin_folders` is what a dry run of the CLI asks for.
fn apply_or_dry_run(
    mctx: &models_rs::Ctx,
    selector: &str,
    options: &ProfileApplyOptions,
    warnings: &mut Vec<String>,
) -> Result<ProfileApply, ProfileApplyError> {
    if options.plan_plugin_folders {
        dry_run_profile(mctx, selector, options, warnings)
    } else {
        apply_profile(mctx, selector, options, warnings)
    }
}

/// `fail(message, { hints })` after what the run already printed.
pub(super) fn failed(out: Printed, message: &str, hints: &[String]) -> Printed {
    let hints: Vec<String> = hints.iter().map(|hint| undriven_lines(hint)).collect();
    failed_as_is(out, &undriven_lines(message), &hints)
}

/// [`failed`] with a text that is already safe to print.
fn failed_as_is(mut out: Printed, message: &str, hints: &[String]) -> Printed {
    let hints: Vec<&str> = hints.iter().map(String::as_str).collect();
    let failed = fail(message, &hints);
    out.stderr.push_str(&failed.stderr);
    out.code = failed.code;
    out
}

/// `cliArgvRequestsJson`.
fn argv_requests_json(args: &[String]) -> bool {
    match args.iter().position(|a| a == "--format" || a == "-f") {
        Some(i) => args.get(i + 1).is_some_and(|v| v.to_lowercase() == "json"),
        None => args.iter().any(|a| a == "--format=json" || a == "-f=json"),
    }
}

/// `installProfileSwitchSigint`: Ctrl-C during a switch sets a flag instead of ending the
/// process. Once dropped, Ctrl-C ends the process again.
struct Sigint;

static SIGINT_WATCH: OnceLock<Option<(Arc<AtomicBool>, Arc<AtomicBool>)>> = OnceLock::new();

impl Sigint {
    /// The flags: Ctrl-C was pressed, and Ctrl-C ends the process.
    fn flags() -> Option<&'static (Arc<AtomicBool>, Arc<AtomicBool>)> {
        SIGINT_WATCH
            .get_or_init(|| {
                use signal_hook::{consts::SIGINT, flag};
                let pressed = Arc::new(AtomicBool::new(false));
                let ends = Arc::new(AtomicBool::new(false));
                flag::register_conditional_default(SIGINT, ends.clone()).noted()?;
                flag::register(SIGINT, pressed.clone()).noted()?;
                Some((pressed, ends))
            })
            .as_ref()
    }

    fn watch() -> Sigint {
        if let Some((pressed, ends)) = Self::flags() {
            pressed.store(false, Ordering::SeqCst);
            ends.store(false, Ordering::SeqCst);
        }
        Sigint
    }

    /// Whether Ctrl-C was pressed since the last call.
    fn take(&self) -> bool {
        Self::flags().is_some_and(|(pressed, _)| pressed.swap(false, Ordering::SeqCst))
    }
}

impl Drop for Sigint {
    fn drop(&mut self) {
        if let Some((_, ends)) = Self::flags() {
            ends.store(true, Ordering::SeqCst);
        }
    }
}

/// `useProfileCommandUnlocked`: the apply, its notices, and the active profile it records.
fn use_unlocked(
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    out: &mut Printed,
    selector: &str,
    options: &ProfileApplyOptions,
) -> Result<ProfileApply, ProfileApplyError> {
    let mut warnings = Vec::new();
    let run = apply_or_dry_run(mctx, selector, options, &mut warnings);
    for warning in &warnings {
        out.stderr.push_str(&format!("{warning}\n"));
    }
    let run = run?;
    record_use(ctx, out, &run, options.plan_plugin_folders)?;
    Ok(run)
}

/// The removal notice of a real apply, and `setActiveProfileName`.
fn record_use(
    ctx: &Ctx,
    out: &mut Printed,
    run: &ProfileApply,
    dry_run: bool,
) -> Result<(), ProfileApplyError> {
    if let Some(notice) = &run.removal_notice {
        out.info(&undriven_lines(notice));
    }
    if dry_run || run.cancelled {
        return Ok(());
    }
    write_name_file(
        &harnesstap_dir(ctx),
        "active-profile.json",
        &run.profile_name,
    )
    .map_err(|e| ProfileApplyError::Thrown {
        name: "Error".to_owned(),
        message: e.to_string(),
        hints: Vec::new(),
    })
}

/// `switchProfile` under the apply lock, and what `profile switch` prints of it: the target
/// is the plugin that was found and asked about, and the profile active before is applied again
/// when that fails.
fn switch_local(
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    mut out: Printed,
    target: &Target,
    options: &ProfileApplyOptions,
    json: bool,
    sigint: &Sigint,
) -> Printed {
    let selector = target.shown;
    let dry_run = options.plan_plugin_folders;
    let previous = active_profile_name(ctx).flatten();
    let back_to = previous.as_deref().filter(|p| *p != selector);
    let mut events = vec![
        json!({ "step": "validate_baseline", "status": "started" }),
        json!({ "step": "validate_baseline", "status": "completed" }),
    ];
    let cancelled = |mut out: Printed, events: Vec<Value>| {
        if json {
            let result = json!({
                "ok": false, "cancelled": true, "previous_profile": previous, "events": events,
            });
            out.stdout.push_str(&print_json(&result).stdout);
        } else {
            out.code = 1;
            out.warn("Profile switch cancelled.");
        }
        out
    };
    if sigint.take() {
        events.push(json!({ "step": "apply_home", "status": "cancelled" }));
        return cancelled(out, events);
    }
    events.push(json!({ "step": "apply_home", "status": "started", "profile_name": selector }));
    let ignored_sigint = |out: &mut Printed| {
        if sigint.take() {
            out.stderr
                .push_str("Cancel is disabled while an apply step is running\n");
        }
    };
    let applied = use_unlocked(ctx, mctx, &mut out, target.id, options);
    // Nothing is written yet, so there is nothing to restore.
    if let Err(e @ ProfileApplyError::Held(_)) = applied {
        return failed(out, &agent_rs::apply_error(e), &[]);
    }
    ignored_sigint(&mut out);
    let error = match applied {
        Ok(run) if run.cancelled => {
            events.push(
                json!({ "step": "apply_home", "status": "cancelled", "profile_name": selector }),
            );
            return cancelled(out, events);
        }
        Ok(run) => {
            events.extend(["apply_home", "complete"].map(
                |step| json!({ "step": step, "status": "completed", "profile_name": selector }),
            ));
            if json {
                let result = json!({
                    "ok": true, "cancelled": false, "previous_profile": previous,
                    "apply": run.to_value(dry_run), "events": events,
                });
                out.stdout.push_str(&print_json(&result).stdout);
                return out;
            }
            if let Some(name) = run.default_environment_name.as_ref().filter(|_| !dry_run) {
                out.info(&format!("Default environment: {}", undriven(name)));
            }
            print_payload(&mut out, &run, options, dry_run);
            return out;
        }
        Err(e) => agent_rs::apply_error(e),
    };
    events.push(json!({
        "step": "apply_home", "status": "failed", "profile_name": selector, "error": error,
    }));
    let Some(back_to) = back_to else {
        return failed(out, &error, &[]);
    };
    events
        .push(json!({ "step": "restore_previous", "status": "started", "profile_name": back_to }));
    // The answer given for the other profile's files says nothing of these.
    let conflict_policy = if target.asks {
        asked_policy(ctx, mctx, &mut out, back_to, options)
    } else {
        options.conflict_policy
    };
    let options = &ProfileApplyOptions {
        conflict_policy,
        ..*options
    };
    let restored = use_unlocked(ctx, mctx, &mut out, back_to, options);
    ignored_sigint(&mut out);
    let restored = match restored {
        Ok(run) if !run.cancelled => run,
        _ => {
            let message = format!(
                "Failed to switch to profile \"{selector}\" and could not restore \"{back_to}\"."
            );
            return failed(out, &message, &[]);
        }
    };
    events.push(
        json!({ "step": "restore_previous", "status": "completed", "profile_name": back_to }),
    );
    if json {
        let result = json!({
            "ok": false, "cancelled": false, "previous_profile": previous,
            "apply_error": error, "restored": restored.to_value(dry_run), "events": events,
        });
        out.stdout.push_str(&print_json(&result).stdout);
        return out;
    }
    let mut out = failed_as_is(
        out,
        &format!(
            "Failed to switch to profile {}: {}",
            theme().style(Token::Accent, &undriven(selector)),
            undriven_lines(&error)
        ),
        &[],
    );
    out.info(&format!(
        "Restored previous profile {}.",
        theme().style(Token::Accent, &restored.profile_name)
    ));
    out
}

/// What `profile use` prints once its apply ran, the active profile recorded first. Files may be
/// written by now, so this always answers: it has no way to hand back.
fn report_use(
    ctx: &Ctx,
    mut out: Printed,
    run: Result<ProfileApply, ProfileApplyError>,
    options: &ProfileApplyOptions,
    dry_run: bool,
    json: bool,
    pulled: Option<&Pulled>,
) -> Printed {
    let run = match run {
        Ok(run) => run,
        Err(e @ ProfileApplyError::Held(_)) => {
            return failed(out, &agent_rs::apply_error(e), &[]);
        }
        Err(ProfileApplyError::Thrown { message, hints, .. }) => {
            return failed(out, &message, &hints);
        }
    };
    if let Err(e) = record_use(ctx, &mut out, &run, dry_run) {
        return failed(out, &agent_rs::apply_error(e), &[]);
    }
    if run.cancelled {
        out.code = 1;
    }
    if json {
        let mut payload = run.to_value(dry_run);
        if let Some(pulled) = pulled {
            payload["pulled_profile"] =
                json!({ "plugin_name": pulled.plugin_name, "source": pulled.source });
        }
        out.stdout.push_str(&print_json(&payload).stdout);
        return out;
    }
    if run.cancelled {
        print_cancelled(&mut out, &run.conflicts);
        return out;
    }
    if let Some(name) = &run.default_environment_name {
        out.info(&format!("Default environment: {}", undriven(name)));
    }
    print_payload(&mut out, &run, options, dry_run);
    out
}

/// `printApplyPayload` of an apply that was not cancelled.
fn print_payload(
    out: &mut Printed,
    run: &ProfileApply,
    options: &ProfileApplyOptions,
    dry_run: bool,
) {
    let (removed_files, skipped) = run
        .removal
        .as_ref()
        .map(|r| (r.removed_files.clone(), r.skipped_removals.as_slice()))
        .unwrap_or_default();
    let payload = ApplyPayload {
        profile_name: run.profile_name.clone(),
        harness_count: run.harnesses.len(),
        file_count: run.files.len(),
        written_files: run.written_files.clone(),
        removed_files,
        skipped_removals: skipped
            .iter()
            .map(|s| SkippedRemoval {
                path: s.path.clone(),
                reason: s.reason.as_str().to_owned(),
                message: Some(s.message.clone()),
                forceable: s.forceable,
            })
            .collect(),
        snapshot_id: run.snapshot_id.clone(),
        dry_run,
    };
    let view = HostPluginView {
        // `hostPluginViewForceReplace`: `--force-remove` is in effect.
        force_replace: options.force_remove,
        ..HostPluginView::default()
    };
    super::apply_local::lines(out, apply_payload(&payload, &view));
}

#[cfg(test)]
mod tests {
    use super::Sigint;

    /// Ctrl-C during a switch is seen once and does not end the process (this test would die).
    #[test]
    fn ctrl_c_during_a_switch_is_flagged() {
        let sigint = Sigint::watch();
        assert!(!sigint.take());
        signal_hook::low_level::raise(signal_hook::consts::SIGINT).unwrap();
        assert!(sigint.take());
        assert!(!sigint.take());
        signal_hook::low_level::raise(signal_hook::consts::SIGINT).unwrap();
        // A press before the next switch is not one of its own.
        assert!(!Sigint::watch().take());
    }
}
