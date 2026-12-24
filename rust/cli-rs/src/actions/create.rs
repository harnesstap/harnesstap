//! `plugin create <name>` without `--from` (`handlePluginCreateCommand` in
//! `src/cli/commands/plugin.ts`), `profile create <name>` without a source
//! (`handleProfileCreateCommand` in `src/cli/handlers/profile-create.ts`, `createProfileCommand`
//! in `services/profile-commands.ts`, then the hint of `maybePromptProfileEnable`) and the
//! refusals of `profile delete` (`deleteProfileCommand`). The writes run in one transaction on
//! the library `scan::library` opens, committed only when Rust prints the outcome.
//! `--from` goes to `add::plugin_create_from`. Hands back: `--compose`, `--from-home`, `--from-project` and `--use`, a `profile create` that may
//! prompt, has `--harness`, reads what `profile status` does not port, or whose active
//! profile after the write is this one or a profile the status would dry-run, and `profile delete` of a profile it finds or with an
//! invalid `--format` (thrown past the action).
//! `plugin from-project <name>` (`handlePluginFromProjectCommand`, `createPluginFromProject` in
//! `services/plugin-from-project.ts`): a new plugin, and the refusal of an existing one;
//! the conflict prompt and the name wizard hand back.

use emit_rs::js::{trim, truthy};
use models_rs::resource::ConflictPolicy;
use plugin_model_rs::profile::{active_profile_name, is_profile_plugin};
use plugin_model_rs::{
    CreatePluginInput, add_resource_to_plugin, create_plugin, delete_plugin, get_plugin,
    get_plugin_by_name, get_plugin_resources, resolve_plugin_selector, set_plugin_tags,
};
use serde_json::{Value, json};
use serializers_rs::scan_persist::{PersistScanOptions, persist_merged_project_scan};
use serializers_rs::scanner::scan_project_with_plugin_source;
use ui_rs::Token;

use super::audit::count;
use super::harness::{ctx as model_ctx, open};
use super::pack::shell_quote;
use super::profile::status_not_ported;
use super::resource::{quote_name, wizard};
use super::scan::library;
use super::targets::resolve_user_path;
use super::{
    Ctx, Format, Printed, fail, opt_str, output_format, print_json, theme, thrown, uncolored,
};
use crate::commander::ActionCall;

const PROFILE_TAG: &str = "profile";

fn flag(call: &ActionCall, key: &str) -> bool {
    call.opts().get(key).is_some_and(truthy)
}

fn accent(text: &str) -> String {
    theme().style(Token::Accent, text)
}

/// `isValidPluginDisplayName` (`services/plugin-display-name.ts`).
fn valid_plugin_name(name: &str) -> bool {
    !trim(name).is_empty()
        && !name.contains(['/', '\\'])
        && !name.contains("..")
        && !name.chars().any(|c| (c as u32) < 32)
}

/// `plugin create <name>` without `--from`.
pub(super) fn plugin_create(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    // parseOutputFormat throws before getDb.
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => return Some(printed),
    };
    let raw = call.args.first().and_then(Value::as_str)?;
    let name = trim(raw);
    let from = flag(call, "from");
    let version = opt_str(call, "version")?;
    if from && !name.is_empty() && valid_plugin_name(name) {
        return super::add::plugin_create_from(call, ctx, matches!(format, Format::Json));
    }
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    library(ctx, |db| {
        if name.is_empty() {
            return answer(ctx, fail("Pass a plugin name.", &[]));
        }
        if !valid_plugin_name(name) {
            let message = format!(
                "{} isn't a valid plugin name. Use a non-empty name without /, \\, .. or control characters.",
                quote_name(raw)
            );
            return answer(ctx, fail(&message, &[]));
        }
        let mctx = model_ctx(db, &env);
        let mut tags: Vec<String> = opt_str(call, "tags")
            .map(|t| {
                t.split(',')
                    .map(trim)
                    .filter(|t| !t.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if flag(call, "profile") {
            tags.push(PROFILE_TAG.to_owned());
        }
        // getPluginByName(name, "") reads the latest version, as it does here.
        let existing = get_plugin_by_name(&mctx, name, Some(version)).ok()?;
        let on_conflict = opt_str(call, "onConflict").filter(|v| !v.is_empty());
        if existing.is_some() && !matches!(on_conflict, Some("replace" | "overwrite")) {
            let out = match on_conflict {
                None | Some("skip" | "ignore" | "prompt" | "cancel" | "fail" | "merge") => fail(
                    &format!("A plugin named {} already exists.", quote_name(name)),
                    &["Use --on-conflict replace to replace it."],
                ),
                Some(value) => fail(
                    &format!(
                        "Invalid --on-conflict value: {value}. Use replace, skip, prompt, cancel or merge."
                    ),
                    &[],
                ),
            };
            return answer(ctx, out);
        }
        // One transaction: when the creation fails, the plugin it replaces stays.
        let tx = db.conn.unchecked_transaction().ok()?;
        if let Some(existing) = existing {
            delete_plugin(&mctx, &existing.id).ok()?;
        }
        let plugin = create_plugin(
            &mctx,
            &CreatePluginInput {
                name: name.to_owned(),
                version: Some(version.to_owned()),
                description: opt_str(call, "description").map(str::to_owned),
                tags: Some(tags),
                ..Default::default()
            },
        )
        .ok()?;
        let out = match format {
            Format::Json => print_json(&serde_json::to_value(&plugin).ok()?),
            Format::Human => {
                let mut out = Printed::styled();
                out.success(&format!(
                    "Created plugin {}",
                    accent(&format!("{}@{}", plugin.name, plugin.version))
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

/// `plugin from-project [name]` of a plugin the library does not hold. A run that would be handed
/// back ends with an error when a plugin source leads out of its folder (ADR-028).
pub(super) fn plugin_from_project(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    from_project(call, ctx).or_else(|| super::scan::source_refusal(ctx, opt_str(call, "project")?))
}

fn from_project(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    let name = call.args.first().and_then(Value::as_str);
    // `--format` is only parsed for the name wizard (caught, so `fail`ed).
    if name.is_none() {
        let json = match output_format(call) {
            Ok(format) => matches!(format, Format::Json),
            Err(printed) => {
                open(host)?;
                return Some(printed);
            }
        };
        if wizard(ctx, json) {
            return None;
        }
    }
    let Some(name) = name.filter(|n| !n.is_empty()) else {
        open(host)?;
        return Some(fail("error: missing required argument 'name'", &[]));
    };
    let arg = opt_str(call, "project")?;
    let cwd = host.cwd()?;
    let env = |n: &str| host.var(n);
    let home = plugin_model_rs::claude_pins::resolve_home_root(&env);
    let root = resolve_user_path(arg, &home, &cwd);
    if !std::path::Path::new(&root).exists() {
        open(host)?;
        return Some(fail(&format!("Directory not found: {arg}."), &[]));
    }
    let harness = opt_str(call, "harness").filter(|s| !s.is_empty());
    library(ctx, |db| {
        let mctx = model_ctx(db, &env);
        if let Some(existing) = get_plugin(&mctx, name).ok()? {
            // `previewPluginFromProject`; its prompt is not ported.
            let (harness, plugin) = match scan_project_with_plugin_source(&mctx, &root, harness) {
                Ok(scan) => scan,
                Err(error) => return answer(ctx, unknown_harness(harness, &error)?),
            };
            let mut scanned: Vec<&Value> = harness.iter().flat_map(|r| &r.resources).collect();
            for result in &plugin {
                scanned.extend(result.get("resources")?.as_array()?);
            }
            let held = get_plugin_resources(&mctx, &existing.id).ok()?;
            let (mut conflicts, mut new) = (0, 0);
            for one in scanned {
                let field = |key: &str| one.get(key).and_then(Value::as_str);
                let (kind, title, content) = (field("type")?, field("name")?, field("content")?);
                match held
                    .iter()
                    .find(|r| r.resource.name == title && r.resource.resource_type == kind)
                {
                    Some(held) if held.resource.content != content => conflicts += 1,
                    Some(_) => {}
                    None => new += 1,
                }
            }
            if conflicts + new == 0 {
                return answer(ctx, thrown(&format!("Plugin already exists: {name}")));
            }
            let format = match output_format(call) {
                Ok(format) => format,
                Err(printed) => return answer(ctx, printed),
            };
            if wizard(ctx, matches!(format, Format::Json)) {
                return None;
            }
            let parts: Vec<String> = [(conflicts, "conflicting resource"), (new, "new resource")]
                .into_iter()
                .filter(|(n, _)| *n > 0)
                .map(|(n, what)| count(n, what))
                .collect();
            let message = format!(
                "Plugin \"{name}\" already exists with {}. Use --interactive to resolve conflicts.",
                parts.join(" and ")
            );
            return answer(ctx, fail(&message, &[]));
        }
        // The success line is `ui` only: a colored run Rust cannot style hands back unwritten.
        if !ctx.answers(uncolored()) {
            return None;
        }
        let tx = db.conn.unchecked_transaction().ok()?;
        let persisted = persist_merged_project_scan(
            &mctx,
            &root,
            harness,
            PersistScanOptions {
                conflict_policy: Some(ConflictPolicy::Overwrite),
                namespace: Some(name),
                origin_ref: Some(&root),
            },
        );
        let resources = match persisted {
            Ok(persisted) => persisted.resources,
            Err(error) => return unknown_harness(harness, &error.to_string()),
        };
        let description = opt_str(call, "description")
            .map_or_else(|| format!("Inferred from {root}"), str::to_owned);
        let plugin = create_plugin(
            &mctx,
            &CreatePluginInput {
                name: name.to_owned(),
                description: Some(description),
                ..Default::default()
            },
        )
        .ok()?;
        for resource in &resources {
            add_resource_to_plugin(&mctx, &plugin.id, &resource.id, None).ok()?;
        }
        let mut out = Printed::styled();
        out.success(&format!(
            "Created plugin {} · {}",
            accent(&plugin.name),
            count(resources.len(), "resource")
        ));
        tx.commit().ok()?;
        Some(out)
    })
}

/// What a scan for a `--harness` the registry lacks throws; other scan errors hand back.
fn unknown_harness(harness: Option<&str>, error: &str) -> Option<Printed> {
    let message = format!("{} platform not found in registry", harness?);
    (error == format!("Error: {message}")).then(|| thrown(&message))
}

/// The output, when Rust prints it; `None` rolls back and removes a database this run made.
fn answer(ctx: &Ctx, out: Printed) -> Option<Printed> {
    ctx.answers(out.themed).then_some(out)
}

/// `ui.danger(message)` with exit code 1, as `profile create`'s action reports what it throws.
fn danger(message: &str) -> Printed {
    let mut out = Printed::styled();
    out.danger(message);
    out.code = 1;
    out
}

/// The strings of a repeatable option, split on commas (`flattenSelectors`).
fn selectors(call: &ActionCall, key: &str) -> usize {
    let parts: Vec<&str> = match call.opts().get(key) {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(s)) => vec![s.as_str()],
        _ => Vec::new(),
    };
    parts
        .iter()
        .flat_map(|p| p.split(','))
        .filter(|s| !trim(s).is_empty())
        .count()
}

/// `assertCreateSourceFlags`: the message it throws, and whether a source was named.
fn source_flags(call: &ActionCall) -> (Option<String>, bool) {
    let compose = flag(call, "compose");
    let from_home = flag(call, "fromHome");
    let from_project = call.opts().get("fromProject").is_some_and(|v| !v.is_null());
    let sources = [flag(call, "from"), compose, from_home, from_project];
    let library_source = compose || from_home || from_project;
    let on_conflict = call.opts().get("onConflict").filter(|v| !v.is_null());
    let preview = flag(call, "preview");
    let message = if sources.iter().filter(|s| **s).count() > 1 {
        Some("Pass only one of --from, --compose, --from-home, or --from-project.".to_owned())
    } else if !compose && selectors(call, "plugins") + selectors(call, "resources") > 0 {
        Some("--plugins and --resources are only valid with --compose.".to_owned())
    } else if compose && on_conflict.is_some() {
        Some("--on-conflict is only valid with --from, --from-home, or --from-project.".to_owned())
    } else if preview && (flag(call, "use") || flag(call, "dryRun")) {
        Some("Do not combine --preview with --use or --dry-run.".to_owned())
    } else if preview && !library_source {
        Some("--preview applies to --compose, --from-home, and --from-project. Skill-package create uses --dry-run.".to_owned())
    } else if (from_home || from_project) && on_conflict.is_some_and(truthy) {
        let value = on_conflict.and_then(Value::as_str).unwrap_or_default();
        match value {
            "replace" | "overwrite" | "skip" | "ignore" => None,
            "prompt" | "cancel" | "fail" => Some(format!(
                "Invalid --on-conflict value: {value}. Use skip or replace."
            )),
            _ => Some(format!(
                "Invalid --on-conflict value: {value}. Use replace, skip, prompt or cancel."
            )),
        }
    } else {
        None
    };
    (message, sources.iter().any(|s| *s))
}

/// `shouldPromptProfileEnable` for human output.
fn may_prompt(call: &ActionCall, ctx: &Ctx) -> bool {
    let host = ctx.host;
    let ci = host
        .var("CI")
        .map(|v| trim(&v).to_lowercase())
        .is_some_and(|v| !v.is_empty() && v != "0" && v != "false" && v != "no");
    !flag(call, "yes")
        && !ctx.args.iter().any(|a| a == "--no-interactive")
        && host.var("HARNESSTAP_NO_INTERACTIVE").as_deref() != Some("1")
        && !ci
        && (host.var("HARNESSTAP_FORCE_WIZARD").as_deref() == Some("1")
            || (host.stdin_is_tty() && host.stdout_is_tty()))
}

/// `profile create <name>` without a source and without `--use`.
pub(super) fn profile_create(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    // parseOutputFormat throws before getDb, into the action's `ui.danger`.
    let format = match output_format(call) {
        Ok(format) => format,
        Err(_) => {
            let value = call.opts().get("format")?;
            let shown = value
                .as_str()
                .map_or_else(|| emit_rs::js::to_string(value), str::to_owned);
            return Some(danger(&format!(
                "Invalid --format value: {shown}. Use human or json."
            )));
        }
    };
    let name = call.args.first().and_then(Value::as_str)?;
    let (refusal, sourced) = source_flags(call);
    if refusal.is_none() && (sourced || flag(call, "use")) {
        return None;
    }
    let json = matches!(format, Format::Json);
    // maybePromptProfileEnable runs only for `--format human` (not an empty one).
    let enable = !json && opt_str(call, "format") == Some("human");
    if refusal.is_none()
        && enable
        && (opt_str(call, "harness").is_some()
            || may_prompt(call, ctx)
            || status_not_ported(call, ctx, true))
    {
        return None;
    }
    let version = opt_str(call, "version").filter(|v| !v.is_empty());
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    library(ctx, |db| {
        if let Some(message) = refusal {
            return answer(ctx, danger(&message));
        }
        if trim(name) == "empty" {
            let message = format!(
                "\"{name}\" is a reserved profile name and cannot be created, renamed to, or deleted"
            );
            return answer(ctx, danger(&message));
        }
        let mctx = model_ctx(db, &env);
        let existing = get_plugin_by_name(&mctx, name, version).ok()?;
        if let (None, Some(version)) = (&existing, version)
            && let Some(other) = get_plugin_by_name(&mctx, name, None).ok()?
        {
            let message = format!(
                "Plugin {name} already exists at version {}; it cannot also be created at {version}.",
                other.version
            );
            return answer(ctx, danger(&message));
        }
        let tx = db.conn.unchecked_transaction().ok()?;
        let (plugin, created, promoted) = match existing {
            Some(existing) if is_profile_plugin(&existing) => (existing, false, false),
            Some(existing) => {
                let mut tags = existing.tags.clone();
                tags.push(PROFILE_TAG.to_owned());
                set_plugin_tags(&mctx, &existing.id, &tags).ok()?;
                (
                    resolve_plugin_selector(&mctx, &existing.name).ok()??,
                    false,
                    true,
                )
            }
            None => {
                let plugin = create_plugin(
                    &mctx,
                    &CreatePluginInput {
                        name: name.to_owned(),
                        version: Some(version.unwrap_or("1.0.0").to_owned()),
                        description: opt_str(call, "description").map(str::to_owned),
                        tags: Some(vec![PROFILE_TAG.to_owned()]),
                        ..Default::default()
                    },
                )
                .ok()?;
                (plugin, true, true)
            }
        };
        let out = if json {
            print_json(&json!({
                "plugin": serde_json::to_value(&plugin).ok()?,
                "created": created,
                "promoted": promoted,
            }))
        } else {
            // maybePromptProfileEnable: the status of an active profile that is this one, or
            // that is a profile it dry-runs, is not ported.
            if enable && let Some(active) = active_profile_name(ctx)? {
                if active == name {
                    return None;
                }
                if resolve_plugin_selector(&mctx, &active)
                    .ok()?
                    .is_some_and(|p| is_profile_plugin(&p))
                {
                    return None;
                }
            }
            let mut out = Printed::styled();
            let label = accent(&plugin.name);
            if created {
                out.success(&format!("Created profile {label}"));
            } else if promoted {
                out.success(&format!("Tagged plugin {label} as profile"));
            } else {
                out.info(&format!("Profile {label} already exists"));
            }
            if enable {
                out.hint(&format!(
                    "Switch to it with ht profile use {} or ht {}",
                    shell_quote(name),
                    shell_quote(name)
                ));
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

/// `profile delete <name>`: the refusals of `deleteProfileCommand` (a reserved name, a profile
/// the library does not hold, a plugin not tagged as a profile).
pub(super) fn profile_delete(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let name = call.args.first().and_then(Value::as_str)?;
    // getDb runs first, then parseOutputFormat throws past the action's `try`.
    output_format(call).ok()?;
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    library(ctx, |db| {
        let message = if trim(name) == "empty" {
            "\"empty\" is a reserved profile name and cannot be created, renamed to, or deleted"
                .to_owned()
        } else {
            match resolve_plugin_selector(&model_ctx(db, &env), name).ok()? {
                None => format!("Profile not found: {name}"),
                Some(p) if !is_profile_plugin(&p) => {
                    format!("Plugin \"{}\" is not tagged as a profile", p.name)
                }
                Some(_) => return None,
            }
        };
        answer(ctx, fail(&message, &[]))
    })
}
