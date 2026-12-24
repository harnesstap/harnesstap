//! The read-only `profile` subcommands (`src/cli/commands/profile.ts`): `list` (the profile
//! mode of `handlePluginListCommand` in `services/plugin-list.ts`, with
//! `listProfilePluginsCommand`), `show` (`showProfileCommand` in `services/profile-commands.ts`,
//! then `handlePluginShowCommand` with the profile's extras) and `status` where it does not
//! reach the global apply dry run (`detectGlobalProfileStatus` in
//! `services/global-profile-drift.ts`: no active profile, a missing plugin, a plugin not tagged
//! as a profile), the "Plugin not found" refusal of `publish` (`handleProfilePublishCommand`),
//! `stash` is in `profile_stash.rs`.
//! `preview` (`handleProfilePreviewCommand` in `commands/profile-preview.ts`) answers a profile
//! that is missing or not tagged as one, in the home and project scopes.
//! `list --remote-only` answers as `plugin list --remote-only` does (`plugin::remote_only`).
//! `use` and `switch` pull a profile the library does not hold, unless `--no-pull` or `--dry-run`
//! stops them.
//! `use` applies a profile the library holds, unless it pins host plugins.
//! Hands back: wizards and prompts, what `show` throws past the action (no database, a reserved,
//! unknown, ambiguous or untagged name, an invalid `--format`), what `plugin show` hands back,
//! `status --format json` (the whole status payload),
//! `--project`, an invalid `--format`, a full-depth `status` with Claude Code or Cursor plugins
//! or user data in HOME, or that would record what it finds there, `status --no-color` with
//! `FORCE_COLOR` set (the status worker thread prints Node's `NO_COLOR` warning), and what
//! `preview` lists.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use apm_rs::project_config::find_project_config;
use apm_rs::targets::unique_harness_targets;
use db_rs::paths::{db_path, harnesstap_dir};
use emit_rs::js::{trim, truthy};
use fs_layer_rs::profile_apply_lock::{LockRefused, ProfileApplyLock};
use plugin_model_rs::Plugin;
use plugin_model_rs::claude_pins::resolve_home_root;
use plugin_model_rs::profile::{active_profile_name, is_profile_plugin, list_profile_plugins};
use serde_json::{Value, json};
use serializers_rs::global_profile_drift::{
    DriftChange, GlobalDrift, MissingRow, check_home_scan_records_nothing, live_plugins_in_home,
    load_global_drift, missing_harness_rows,
};
use serializers_rs::materialize::ConflictPolicy;
use serializers_rs::profile_apply::{
    ProfileApply, ProfileApplyError, ProfileApplyOptions, apply_profile, dry_run_profile,
};
use serializers_rs::scanner::resolve_configured_path;

use super::apply_local::apply_cancelled_message;
use super::config::write_name_file;
use super::harness::{ctx as model_ctx, open};
use super::mcp::{shell_safe, undriven, undriven_lines};
use super::pack::shell_quote;
use super::plugin::{Local, filter_local, find_local, show_named, strict_format, version_label};
use super::plugin_pull::pull_profile;
use super::prompt::{self, Asked, confirm, select};
use super::remote_list::collect;
use super::resource::{quote_name, wizard};
use super::sidecar::{Reply, call as request, encoded, with_service};
use super::table::render_table;
use super::{
    Ctx, Format, Printed, fail, opt_str, output_format, print_json, reworded, theme, thrown,
    uncolored,
};
use crate::apply_resolve::resolve_apply_conflict_policy;
use crate::apply_summary::{ApplyPayload, HostPluginView, SkippedRemoval, apply_payload};
use crate::commander::ActionCall;
use ui_rs::{Token, render_header, render_subheader, render_warn};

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
    if !json && (super::plugin::browses(call, ctx) || !ctx.answers(uncolored())) {
        return None;
    }
    let db = open(host)?;
    let env = |name: &str| host.var(name);
    let profiles = filter_local(list_profile_plugins(&model_ctx(&db, &env)).ok()?, call);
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
                let mut row = serde_json::to_value(p).ok()?;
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
    if let Some(remote) = remote {
        remote.print(ctx, &mut out, Some(profiles.len()));
    }
    Some(out)
}

/// `renderCliError(missingRequiredArg("name", "profile <command>"))`, after the database opens.
fn missing_name(ctx: &Ctx, command: &str) -> Option<Printed> {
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
    let json = matches!(strict_format(call)?, Format::Json);
    let Some(name) = name else {
        // resolvePluginMutationTarget prompts for a missing name.
        if wizard(ctx, json) {
            return None;
        }
        return missing_name(ctx, "show");
    };
    // showProfileCommand throws past the action for a reserved name, and without a database
    // for any name.
    if !Path::new(&db_path(ctx)).exists() || trim(name) == "empty" {
        return None;
    }
    if !json && !ctx.answers(uncolored()) {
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
    let active = active_profile_name(ctx)?.is_some_and(|n| n == profile.name);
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

/// `profile status`, human output. Nothing is written: a full status that would record what it
/// finds in HOME is handed back.
pub(super) fn status(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    let full = opt_str(call, "depth") != Some("fast");
    // --format is parsed before the `try`; JSON prints the whole status payload, not ported.
    if matches!(output_format(call).ok()?, Format::Json)
        || opt_str(call, "project").is_some()
        || status_not_ported(call, ctx, full)
    {
        return None;
    }
    let mut out = Printed::styled();
    if !ctx.answers(out.themed) {
        return None;
    }
    let db = open(host)?;
    let env = |n: &str| host.var(n);
    let mctx = model_ctx(&db, &env);
    let mut warnings = Vec::new();
    let harness = opt_str(call, "harness");
    let drift = load_global_drift(&mctx, harness, &host.cwd()?, &mut warnings).ok()?;
    let missing = if full {
        check_home_scan_records_nothing(&mctx, &drift).ok()?;
        missing_harness_rows(&mctx, &drift).ok()?
    } else {
        Vec::new()
    };
    for warning in &warnings {
        out.stderr.push_str(&format!("{warning}\n"));
    }
    let in_sync = !drift.has_drift && missing.is_empty();
    if let Some(active) = &drift.active_profile {
        print_drift(&mut out, active, &drift, &missing);
    } else {
        out.info("No active profile set.");
    }
    if call.opts().get("check").is_some_and(truthy) && !in_sync {
        out.code = 1;
    }
    Some(out)
}

/// What `profile status` prints of an active profile.
fn print_drift(out: &mut Printed, active: &str, drift: &GlobalDrift, missing: &[MissingRow]) {
    if let Some(warning) = &drift.warning {
        out.warn(&undriven_lines(warning));
        return;
    }
    let name = theme().style(Token::Accent, active);
    let use_command = format!("ht profile use {}", shell_quote(active));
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
        let id = &row.id;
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
    out.log(&match change.removal_group {
        None => format!("  {}", change.path),
        Some("owned_modified") => format!("  {}   you changed it", change.path),
        Some(_) => format!("  {}   not made by HarnessTap", change.path),
    });
}

/// Whether `detectGlobalProfileStatus` may print or read what is not ported, whatever the
/// active profile: `HARNESSTAP_STATUS_CACHE_DEBUG`, `--no-color` with `FORCE_COLOR` (it sets
/// NO_COLOR, and the status worker thread then warns about FORCE_COLOR), and at `full` depth
/// Claude Code's and Cursor's plugins, Cursor's user data and its own skills, which may print a
/// collision warning.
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
    full && live_plugins_in_home(&resolve_home_root(ctx))
}

/// `profile preview [name]` (`previewProfileApply`) for a profile the library does not hold, or
/// holds without the `profile` tag: no contents, no expected files and nothing not staged, so
/// each scope prints the warning (and, untagged, the recovery). Hands back a tagged profile
/// (its contents, the not-staged scan and the apply dry run), `empty`
/// (`clearGlobalProfileApply`), no name and no active profile when the original may prompt, the
/// home scope with Cursor's own skills folder in HOME (`buildHostManagedStatus`), and the human
/// output of an untagged plugin once harnesses are registered (`printPortableMcpTips` merges
/// its stack).
pub(super) fn preview(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let refuse = |printed: Printed| open(ctx.host).map(|_| printed);
    let json = match output_format(call) {
        Ok(format) => matches!(format, Format::Json),
        // `failCaught`; the other refusals are `CliUsageError`s, which it does not reword.
        Err(printed) if reworded(&printed.stderr) => return None,
        Err(printed) => return refuse(printed),
    };
    let scopes: &[&str] = match opt_str(call, "scope").unwrap_or("home") {
        "home" => &["home"],
        "project" => &["project"],
        "both" => &["home", "project"],
        other => {
            return refuse(thrown(&format!(
                "Invalid --scope value: {other}. Use home, project, or both."
            )));
        }
    };
    let project = trim(opt_str(call, "project").unwrap_or("."));
    if scopes.contains(&"project") && project.is_empty() {
        return refuse(thrown("projectPath is required for project scope"));
    }
    let project = ctx.resolve(project)?;
    let active = active_profile_name(ctx)?;
    let name = call.args.first().and_then(Value::as_str).map(trim);
    let Some(profile) = name.filter(|n| !n.is_empty()).or(active.as_deref()) else {
        // `resolvePluginMutationTarget` may prompt for it.
        return if wizard(ctx, json) {
            None
        } else {
            missing_name(ctx, "preview")
        };
    };
    let profile = trim(profile);
    if profile == "empty" {
        return None;
    }
    let home = resolve_home_root(ctx);
    let cursor_skills = platforms_rs::get_platform("cursor")?
        .host_managed_paths?
        .skills?;
    if scopes.contains(&"home")
        && Path::new(&resolve_configured_path(&home, cursor_skills))
            .symlink_metadata()
            .is_ok()
    {
        return None;
    }
    let mut out = Printed::styled();
    if !ctx.answers(!json && out.themed) {
        return None;
    }
    // A database made here holds no plugin, so nothing below hands back after making one.
    let db = open(ctx.host)?;
    let env = |n: &str| ctx.host.var(n);
    let model = model_ctx(&db, &env);
    let plugin = plugin_model_rs::resolve_plugin_selector(&model, profile).ok()?;
    let registered = models_rs::harness::get_harness_preference(&model)
        .ok()?
        .map(|pref| unique_harness_targets(&pref.registered_harnesses))
        .unwrap_or_default();
    if plugin
        .as_ref()
        .is_some_and(|p| is_profile_plugin(p) || (!json && !registered.is_empty()))
    {
        return None;
    }
    let untagged = plugin.as_ref().map(|p| p.name.as_str());
    let warning = match untagged {
        Some(name) => format!("plugin \"{name}\" is not tagged as a profile"),
        None => format!("missing plugin \"{profile}\""),
    };
    let recovery = untagged.map(|name| format!("Tag {name} as a profile"));
    let relative_to_active = active.as_deref() == Some(profile);
    let root = |scope: &str| if scope == "home" { &home } else { &project };
    if json {
        let harness = opt_str(call, "harness").is_some_and(|h| !trim(h).is_empty());
        let preview = |scope: &str| {
            let mut files = json!({ "expected_count": 0, "changes": [], "root_path": root(scope) });
            if scope == "project" {
                files["owned_resources"] = json!([]);
            }
            let mut preview = json!({
                "profile": profile,
                "scope": scope,
                "contents": null,
                "not_staged": [],
                "untracked_resources": [],
                "files": files,
                "removals": { "owned_unmodified": [], "owned_modified": [], "unmanaged": [] },
                "relative_to_active": relative_to_active,
            });
            if scope == "home" {
                preview["host_managed"] = json!({ "cursor": { "skills": [], "collisions": [] } });
            }
            preview["warning"] = json!(warning);
            if let Some(label) = &recovery {
                preview["recovery_actions"] =
                    json!([{ "id": "tag-as-profile", "label": label, "pluginName": untagged }]);
            }
            if registered.is_empty() && !harness {
                preview["not_set_up"] = json!(true);
            }
            preview
        };
        return Some(print_json(&match scopes {
            [scope] => preview(scope),
            _ => json!({ "home": preview("home"), "project": preview("project") }),
        }));
    }
    for scope in scopes {
        if scopes.len() > 1 {
            let title = if *scope == "home" { "Home" } else { "Project" };
            out.log(&render_header(&theme(), title));
        }
        out.info(&format!(
            "Profile {profile}  scope={scope}  root={}",
            root(scope)
        ));
        if relative_to_active {
            out.info("already active");
        }
        out.warn(&warning);
        out.log(&render_subheader(&theme(), "Contents"));
        out.hint("Add plugins or resources from your library.");
        out.log(&render_subheader(&theme(), "Files"));
        out.info("0 would change \u{b7} 0 managed");
        out.hint("No file changes.");
        if let Some(label) = &recovery {
            out.log(&render_subheader(&theme(), "Recovery"));
            out.warn(&format!("tag-as-profile  {label}"));
            out.hint("Recovery stays interactive on apply; preview does not run these.");
            out.hint("File adopt/restore is a separate command.");
        }
    }
    Some(out)
}

/// A profile the command pulled first, and from where.
struct Pulled<'a> {
    plugin_name: &'a str,
    source: &'a str,
}

/// The answer to a run that pulled its profile and could not go on.
fn not_applied(pulled: &Pulled, switch: bool) -> Printed {
    let name = undriven(pulled.plugin_name);
    let message = format!(
        "Pulled profile {name} from {}, but did not apply it.",
        undriven(pulled.source)
    );
    let verb = if switch { "switch" } else { "use" };
    let next = format!("Run it again: ht profile {verb} {name}");
    let hints: Vec<&str> = Some(next.as_str())
        .filter(|_| shell_safe(pulled.plugin_name))
        .into_iter()
        .collect();
    fail(&message, &hints)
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
/// catalog lookup fails in a way `crate::catalog` answers. `use` reports it with `failCaught`
/// (the lookup's hints, else one that names `ht profile pull`), `switch` with `fail` (no hint).
/// Hands back a missing name, an invalid `--format` or `--on-conflict` (both thrown past the
/// action), the `empty` profile, an ambiguous one, and everything that would pull. A profile the
/// library holds goes to [`use_local`].
pub(super) fn use_or_switch(call: &ActionCall, ctx: &Ctx, switch: bool) -> Option<Printed> {
    let name = call
        .args
        .first()
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())?;
    strict_format(call)?;
    let flag = |key: &str| call.opts().get(key).is_some_and(truthy);
    if trim(name) == "empty" {
        return None;
    }
    let stopped = call.opts().get("pull") == Some(&Value::Bool(false)) || flag("dryRun");
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    // Thrown past the action when it is not valid.
    let policy = resolve_apply_conflict_policy(
        opt_str(call, "onConflict"),
        matches!(output_format(call).ok()?, Format::Json),
        &env,
        host.stdin_is_tty(),
        host.stdout_is_tty(),
    )
    .ok()?;
    if !ctx.answers(false) {
        return None;
    }
    super::scan::library(ctx, |db| {
        let mctx = model_ctx(db, &env);
        match find_local(&mctx, name, true)? {
            Local::Missing => {}
            Local::Found(profile) => {
                let switch_to = switch.then_some(name);
                return use_local(call, ctx, &mctx, &profile, switch_to, policy, None);
            }
            _ => return None,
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
                    let used =
                        use_local(call, ctx, &mctx, &profile, switch_to, policy, Some(&pulled));
                    // The library holds it from here on: a run this port cannot finish says so.
                    return used.or_else(|| Some(not_applied(&pulled, switch)));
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

/// What `maybeSyncActiveProfileBeforeSwitch` decided.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Synced {
    /// Go on; nothing was written.
    Go,
    /// Go on; changes were saved or stashed, so the run is no longer handed back.
    Wrote,
    /// Stop with exit code 1.
    Stop,
}

/// `maybeSyncActiveProfileBeforeSwitch`: what becomes of the unsaved changes of the active
/// profile, what to print added to `out`. A change that cannot be saved stops the switch, which
/// would replace the file (ADR-033). Hands back what [`load_global_drift`] holds or throws.
fn sync_before_switch(
    call: &ActionCall,
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    target: &str,
    out: &mut Printed,
) -> Option<Synced> {
    // The full status also reads Claude Code's installed plugins, and throws on odd records.
    if status_not_ported(call, ctx, false) || !claude_installs_readable(&resolve_home_root(ctx)) {
        return None;
    }
    let mut warnings = Vec::new();
    let drift = load_global_drift(
        mctx,
        opt_str(call, "harness"),
        &ctx.host.cwd()?,
        &mut warnings,
    );
    for warning in &warnings {
        out.stderr.push_str(&format!("{warning}\n"));
    }
    // The original's status worker prints the stack of what it throws.
    let drift = drift.ok()?;
    let changes: Vec<&DriftChange> = drift
        .changes
        .iter()
        .filter(|c| !agent_rs::is_host_plugin_view(&c.path))
        .collect();
    let count = changes.len();
    let Some(active) = drift.active_profile.filter(|a| a != target && count > 0) else {
        return Some(Synced::Go);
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
            return Some(Synced::Stop);
        }
        None if wizard(ctx, matches!(output_format(call).ok()?, Format::Json)) => {
            if !ctx.host.prompts() {
                return None;
            }
            out.warn(&unsaved);
            prompt::show(out);
            let choices = [
                format!("Save them to \"{}\"", undriven(&active)),
                "Stash them".to_owned(),
                "Discard them".to_owned(),
                "Cancel".to_owned(),
            ];
            match select(ctx, "What should HarnessTap do with them?", &choices)? {
                Asked::Answer(0) => "save",
                Asked::Answer(1) => "stash",
                Asked::Answer(2) => {
                    let question =
                        format!("Discard {count} change{plural}? A snapshot keeps a copy.");
                    match confirm(ctx, &question, false)? {
                        Asked::Answer(true) => "discard",
                        Asked::Answer(false) | Asked::Left => return Some(Synced::Stop),
                    }
                }
                Asked::Answer(_) | Asked::Left => return Some(Synced::Stop),
            }
        }
        None => {
            out.danger(&format!("Error: {unsaved}"));
            out.hint("Run again with --changes save, stash or discard.");
            return Some(Synced::Stop);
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
                return Some(Synced::Stop);
            }
            out.success(&format!(
                "Saved {count} change{plural} to {}.",
                quote_name(&active)
            ));
            Some(Synced::Wrote)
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
                        return Some(Synced::Stop);
                    }
                    let them = if count == 1 { "it" } else { "them" };
                    out.success(&format!(
                        "Stashed {count} change{plural}. Bring {them} back with: ht profile stash pop"
                    ));
                    Some(Synced::Wrote)
                }
                Err(failure) => {
                    out.danger(&format!("Error: {}", undriven_lines(failure.message())));
                    Some(Synced::Stop)
                }
            }
        }
        _ => {
            out.success(&format!("Discarded {count} change{plural}."));
            Some(Synced::Go)
        }
    }
}

/// Whether `loadInstalled` reads `installed_plugins.json` without throwing: no file, no
/// `plugins`, or lists of records with text fields.
fn claude_installs_readable(home: &str) -> bool {
    let Ok(text) =
        std::fs::read_to_string(format!("{home}/.claude/plugins/installed_plugins.json"))
    else {
        return true;
    };
    let Ok(file) = serde_json::from_str::<Value>(&text) else {
        return false;
    };
    let text_or_none = |v: Option<&Value>| v.is_none_or(Value::is_string);
    file.get("plugins").is_none_or(|plugins| {
        plugins.as_object().is_some_and(|plugins| {
            plugins.values().all(|records| {
                records.as_array().is_some_and(|records| {
                    records.iter().all(|r| {
                        r.is_object()
                            && text_or_none(r.get("installPath"))
                            && text_or_none(r.get("version"))
                    })
                })
            })
        })
    })
}

/// `profile use <name>` of a profile the library holds, or `profile switch` with the name typed
/// as `switch_to`: for a real run, `maybeSyncActiveProfileBeforeSwitch`; then
/// `useProfileCommand` or `switchProfile` under the apply lock, and its payload. Hands back,
/// before any write, a conflict to prompt for, names `failCaught` may reword, and what
/// [`dry_run_profile`] and [`apply_profile`] hold (host plugin pins, a dependency to pull).
#[allow(clippy::too_many_arguments)]
fn use_local(
    call: &ActionCall,
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    profile: &Plugin,
    switch_to: Option<&str>,
    policy: &str,
    pulled: Option<&Pulled>,
) -> Option<Printed> {
    // Asks about a conflict only: applied as a cancel, which writes nothing and hands back.
    let prompts = policy == "prompt";
    let flag = |key: &str| call.opts().get(key).is_some_and(truthy);
    let dry_run = flag("dryRun");
    let mut out = Printed::styled();
    // Before any write.
    if !ctx.answers(out.themed) || (switch_to.is_none() && reworded(&profile.name)) {
        return None;
    }
    let options = ProfileApplyOptions {
        harness: opt_str(call, "harness"),
        conflict_policy: match policy {
            "replace" => ConflictPolicy::Replace,
            "skip" => ConflictPolicy::Skip,
            "cancel" | "prompt" => ConflictPolicy::Cancel,
            _ => return None,
        },
        pull: Some(call.opts().get("pull") != Some(&Value::Bool(false))),
        any_plugin: false,
        force_unicode: false,
        force_remove: flag("forceRemove"),
        pin_skill_emits: None,
        merge_live_skill_markdown: None,
        plan_plugin_folders: dry_run,
        cwd: &ctx.host.cwd()?,
    };
    let json = matches!(output_format(call).ok()?, Format::Json);
    if let Some(pulled) = pulled.filter(|_| !json) {
        let name = theme().style(Token::Accent, &undriven(pulled.plugin_name));
        out.info(&format!(
            "Pulled profile {name} from {}",
            undriven(pulled.source)
        ));
    }
    let synced = if dry_run {
        Synced::Go
    } else {
        sync_before_switch(call, ctx, mctx, &profile.name, &mut out)?
    };
    match synced {
        Synced::Stop => {
            out.code = 1;
            Some(out)
        }
        Synced::Go => apply_use(
            ctx, mctx, profile, switch_to, prompts, json, pulled, &options, out,
        ),
        Synced::Wrote => {
            let mut said = Printed::styled();
            std::mem::swap(&mut said, &mut out);
            let (stdout, stderr) = (said.stdout.to_string(), said.stderr.to_string());
            let run = apply_use(
                ctx, mctx, profile, switch_to, prompts, json, pulled, &options, said,
            );
            Some(run.unwrap_or_else(|| {
                out.stdout.push_str(&stdout);
                out.stderr.push_str(&stderr);
                let message = format!(
                    "Couldn't switch to {}. Run the command again to go on.",
                    quote_name(&profile.name)
                );
                failed(out, &message, &[])
            }))
        }
    }
}

/// The apply of [`use_local`], once the changes of the profile before are dealt with.
#[allow(clippy::too_many_arguments)]
fn apply_use(
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    profile: &Plugin,
    switch_to: Option<&str>,
    prompts: bool,
    json: bool,
    pulled: Option<&Pulled>,
    options: &ProfileApplyOptions,
    mut out: Printed,
) -> Option<Printed> {
    let dry_run = options.plan_plugin_folders;
    let sigint = switch_to.map(|_| Sigint::watch());
    if switch_to.is_some() && !argv_requests_json(ctx.args) {
        out.hint(
            "Ctrl-C cancels before apply starts; it is ignored while files are being written.",
        );
    }
    let _lock = match ProfileApplyLock::acquire(mctx.env) {
        Ok(lock) => lock,
        // A dry run wrote nothing: the original can still say it.
        Err(LockRefused::Busy(message)) if switch_to.is_none() && dry_run && reworded(&message) => {
            return None;
        }
        Err(LockRefused::Busy(message)) => return Some(failed(out, &message, &[])),
        Err(LockRefused::Io(_)) => return None,
    };
    if let (Some(selector), Some(sigint)) = (switch_to, sigint) {
        return switch_local(ctx, mctx, out, selector, options, prompts, json, &sigint);
    }
    let mut warnings = Vec::new();
    let run = apply_or_dry_run(mctx, &profile.id, options, &mut warnings);
    // The only ways back to the original: nothing is written by a held apply or a dry run.
    let run = match run {
        Err(ProfileApplyError::Held(_)) => return None,
        Ok(run) if prompts && has_conflict(&run, dry_run) => return None,
        Err(ProfileApplyError::Thrown { message, .. }) if dry_run && reworded(&message) => {
            return None;
        }
        run => run,
    };
    for warning in &warnings {
        out.stderr.push_str(&format!("{warning}\n"));
    }
    Some(report_use(ctx, out, run, options, dry_run, json, pulled))
}

/// Whether an apply that cancels on conflicts met one, and so wrote nothing: a real one says it
/// was cancelled, a dry run only lists them.
fn has_conflict(run: &ProfileApply, dry_run: bool) -> bool {
    run.cancelled || (dry_run && !run.conflicts.is_empty())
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
fn failed(out: Printed, message: &str, hints: &[String]) -> Printed {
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
                flag::register_conditional_default(SIGINT, ends.clone()).ok()?;
                flag::register(SIGINT, pressed.clone()).ok()?;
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

fn apply_error_message(e: ProfileApplyError) -> String {
    match e {
        ProfileApplyError::Held(message) | ProfileApplyError::Thrown { message, .. } => message,
    }
}

/// `switchProfile` under the apply lock, and what `profile switch` prints of it: the target
/// is applied by the name typed, as the original does (which refuses a shared profile it finds by
/// its short name), and the profile active before is applied again when that fails. Hands back
/// only before the first write: when the target is held or has a conflict to prompt for, or when
/// the profile to go back to would, which a dry run finds out first. A Ctrl-C pressed by then cancels instead: the original
/// would never hear of it.
#[allow(clippy::too_many_arguments)]
fn switch_local(
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    mut out: Printed,
    selector: &str,
    options: &ProfileApplyOptions,
    prompts: bool,
    json: bool,
    sigint: &Sigint,
) -> Option<Printed> {
    let dry_run = options.plan_plugin_folders;
    let previous = active_profile_name(ctx)?;
    let back_to = previous.as_deref().filter(|p| *p != selector);
    // What only the original can go on with, nothing being written.
    let hands_back = |run: &Result<ProfileApply, ProfileApplyError>, dry_run: bool| match run {
        Err(ProfileApplyError::Held(_)) => true,
        Ok(run) => prompts && has_conflict(run, dry_run),
        Err(ProfileApplyError::Thrown { .. }) => false,
    };
    let back_to_is_held = back_to.filter(|_| !dry_run).is_some_and(|back_to| {
        let check = ProfileApplyOptions {
            plan_plugin_folders: true,
            ..*options
        };
        hands_back(
            &dry_run_profile(mctx, back_to, &check, &mut Vec::new()),
            true,
        )
    });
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
        Some(out)
    };
    if sigint.take() {
        events.push(json!({ "step": "apply_home", "status": "cancelled" }));
        return cancelled(out, events);
    }
    if back_to_is_held {
        return None;
    }
    events.push(json!({ "step": "apply_home", "status": "started", "profile_name": selector }));
    let ignored_sigint = |out: &mut Printed| {
        if sigint.take() {
            out.stderr
                .push_str("Cancel is disabled while an apply step is running\n");
        }
    };
    let applied = use_unlocked(ctx, mctx, &mut out, selector, options);
    if hands_back(&applied, dry_run) {
        // Nothing is written yet, so it can still be cancelled.
        if sigint.take() {
            events.push(
                json!({ "step": "apply_home", "status": "cancelled", "profile_name": selector }),
            );
            return cancelled(out, events);
        }
        return None;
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
                return Some(out);
            }
            if let Some(name) = run.default_environment_name.as_ref().filter(|_| !dry_run) {
                out.info(&format!("Default environment: {}", undriven(name)));
            }
            print_payload(&mut out, &run, options, dry_run);
            return Some(out);
        }
        Err(e) => apply_error_message(e),
    };
    events.push(json!({
        "step": "apply_home", "status": "failed", "profile_name": selector, "error": error,
    }));
    let Some(back_to) = back_to else {
        return Some(failed(out, &error, &[]));
    };
    events
        .push(json!({ "step": "restore_previous", "status": "started", "profile_name": back_to }));
    let restored = use_unlocked(ctx, mctx, &mut out, back_to, options);
    ignored_sigint(&mut out);
    let restored = match restored {
        // A dry run wrote nothing, so the original can still answer. After a real one, a conflict
        // the failed apply itself made is not asked about: the restore fails.
        restored if dry_run && hands_back(&restored, true) => return None,
        Ok(run) if !run.cancelled => run,
        _ => {
            let message = format!(
                "Failed to switch to profile \"{selector}\" and could not restore \"{back_to}\"."
            );
            return Some(failed(out, &message, &[]));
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
        return Some(out);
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
    Some(out)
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
        Err(ProfileApplyError::Held(message)) => return failed(out, &message, &[]),
        Err(ProfileApplyError::Thrown { message, hints, .. }) => {
            return failed(out, &message, &hints);
        }
    };
    if let Err(e) = record_use(ctx, &mut out, &run, dry_run) {
        return failed(out, &apply_error_message(e), &[]);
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
        // `reportApplyCancelled(conflicts, "profile")`.
        let hint = if run.conflicts.len() > 1 {
            "Use --on-conflict replace to replace them."
        } else {
            "Use --on-conflict replace to replace it."
        };
        let message = apply_cancelled_message("Profile apply cancelled.", &run.conflicts);
        out.log(&render_warn(&theme(), &message, Some(hint)));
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
