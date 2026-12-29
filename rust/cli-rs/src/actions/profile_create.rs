//! `profile create <name>` (`handleProfileCreateCommand` in `src/cli/handlers/profile-create.ts`)
//! and `profile delete <name>` (`src/cli/commands/profile.ts`).
//!
//! `--compose`, `--from-home` and `--from-project` are created by the service the sidecar serves,
//! `--from` by `plugin_from_source`, and a name alone makes an empty profile or tags a plugin as
//! one. `--use`, or a yes to the question that follows, applies the profile as `profile use` does.
//! What can be refused is refused before anything is written, and every question of the creation
//! is asked before it.

use apm_rs::targets::assert_supported_harness_targets;
use db_rs::connection::Db;
use emit_rs::js::{trim, truthy};
use models_rs::resource::{
    ListFilters, ResolveMode, ResourceLookup, list_resources, resolve_resource,
};
use plugin_model_rs::profile::{PROFILE_PLUGIN_TAG, is_profile_plugin};
use plugin_model_rs::{
    CreatePluginInput, Plugin, create_plugin, get_plugin, get_plugin_by_name, list_plugins,
    resolve_plugin_selector, set_plugin_tags,
};
use serde_json::{Value, json};
use serializers_rs::global_profile_drift::load_global_drift;

use super::audit::count;
use super::create::{accent, flag, valid_plugin_name};
use super::harness::ctx as model_ctx;
use super::mcp::{undriven, undriven_lines};
use super::pack::shell_quote;
use super::plugin_from_source::from_source;
use super::profile::use_local;
use super::prompt::{Asked, confirm, left, multi_select, show};
use super::resource::{quote_name, wizard};
use super::scan::library;
use super::sidecar::{Reply, call as request, encoded};
use super::{Ctx, Format, Printed, fail, opt_str, output_format, print_json};
use crate::apply_resolve::resolve_apply_conflict_policy;
use crate::commander::ActionCall;

/// `ui.danger(message)` with exit code 1, as `profile create` reports what it throws.
fn danger(message: &str) -> Printed {
    let mut out = Printed::styled();
    out.danger(&undriven_lines(message));
    out.code = 1;
    out
}

/// The strings of a repeatable option, split on commas (`flattenSelectors`).
fn selectors(call: &ActionCall, key: &str) -> Vec<String> {
    let parts: Vec<&str> = match call.opts().get(key) {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(s)) => vec![s.as_str()],
        _ => Vec::new(),
    };
    let parts = parts.iter().flat_map(|p| p.split(',')).map(trim);
    parts.filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

/// `assertCreateSourceFlags`: why the options do not go together.
fn refused_flags(call: &ActionCall) -> Option<String> {
    let compose = flag(call, "compose");
    let selected = ["plugins", "resources"]
        .iter()
        .any(|key| !selectors(call, key).is_empty());
    let from_home = flag(call, "fromHome");
    let from_project = call.opts().get("fromProject").is_some_and(|v| !v.is_null());
    let sources = [flag(call, "from"), compose, from_home, from_project];
    let library_source = compose || from_home || from_project;
    let on_conflict = call.opts().get("onConflict").filter(|v| !v.is_null());
    let preview = flag(call, "preview");
    if sources.iter().filter(|s| **s).count() > 1 {
        Some("Pass only one of --from, --compose, --from-home, or --from-project.".to_owned())
    } else if !compose && selected {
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
    }
}

/// Why `name` cannot name a new profile.
fn refused_name(name: &str) -> Option<String> {
    if trim(name) == "empty" {
        Some(format!(
            "\"{name}\" is a reserved profile name and cannot be created, renamed to, or deleted"
        ))
    } else if !valid_plugin_name(name) {
        Some(format!(
            "{} isn't a valid profile name. Use a non-empty name without /, \\, .. or control characters.",
            quote_name(name)
        ))
    } else {
        None
    }
}

/// `profile create <name>`.
pub(super) fn profile_create(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    // parseOutputFormat throws before getDb, into the action's `ui.danger`.
    let json = match output_format(call) {
        Ok(format) => matches!(format, Format::Json),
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
    library(ctx, |db| {
        Some(create(call, ctx, db, name, json).unwrap_or_else(|ended| ended))
    })
}

/// A profile that was made or found.
struct Made {
    plugin: Plugin,
    /// What was printed so far (nothing for JSON).
    out: Printed,
    /// What `--format json` prints of it.
    json: Value,
}

/// `Err`: what a run that ends early prints.
fn create(
    call: &ActionCall,
    ctx: &Ctx,
    db: &Db,
    name: &str,
    json: bool,
) -> Result<Printed, Printed> {
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    let mctx = model_ctx(db, &env);
    let error = |message: String| danger(&message);
    if let Some(message) = refused_flags(call).or_else(|| refused_name(name)) {
        return Err(danger(&message));
    }
    let policy = resolve_apply_conflict_policy(
        opt_str(call, "onConflictUse"),
        json || ctx.args.iter().any(|a| a == "--no-interactive"),
        &env,
        host.stdin_is_tty(),
        host.stdout_is_tty(),
    )
    .map_err(|e| danger(e.message()))?;
    if let Some(harnesses) = super::add::list(call, "harness") {
        assert_supported_harness_targets(&harnesses).map_err(|e| danger(e.message()))?;
    }
    let cwd = host.cwd().unwrap_or_default();

    let library_source = flag(call, "compose")
        || flag(call, "fromHome")
        || call.opts().get("fromProject").is_some_and(|v| !v.is_null());
    let made = if library_source {
        from_library(call, ctx, &mctx, name, json)?
    } else if flag(call, "from") {
        from_package(call, ctx, db, json)?
    } else {
        by_name(call, db, &mctx, name).map_err(error)?
    };
    let Made {
        plugin,
        mut out,
        json: value,
    } = made;
    if flag(call, "use") {
        if json {
            out = Printed::styled();
        }
        let mut out = use_local(out, call, ctx, &mctx, &plugin, None, policy, None, &cwd);
        if let Some(payload) = Some(&*out.stdout)
            .filter(|_| json)
            .and_then(|text| serde_json::from_str::<Value>(text).ok())
        {
            out.stdout = print_json(&json!({ "apply": payload })).stdout;
        }
        return Ok(out);
    }
    if json {
        return Ok(print_json(&value));
    }

    // `maybePromptProfileEnable`. The profile exists by now: a status that cannot be read only
    // changes the hint.
    let status = load_global_drift(&mctx, opt_str(call, "harness"), &cwd, &mut Vec::new()).ok();
    let active = status.as_ref().and_then(|s| s.active_profile.as_deref()) == Some(&plugin.name);
    if active && status.as_ref().is_some_and(|s| !s.has_drift) {
        out.success(&format!(
            "Profile {} is already active and in sync globally.",
            accent(&undriven(&plugin.name))
        ));
        return Ok(out);
    }
    let shown = shell_quote(&plugin.name);
    if flag(call, "yes") || !wizard(ctx, json) || !host.prompts() {
        out.hint(&match active {
            true => format!("Run ht profile use {shown} to apply globally."),
            false => format!("Switch to it with ht profile use {shown} or ht {shown}"),
        });
        return Ok(out);
    }
    show(&mut out);
    let question = match active {
        true => format!(
            "Apply profile {} to your global harness files now?",
            plugin.name
        ),
        false => format!(
            "Enable profile {} globally and set it as active?",
            plugin.name
        ),
    };
    match confirm(ctx, &question, true) {
        Some(Asked::Answer(true)) => Ok(use_local(
            out, call, ctx, &mctx, &plugin, None, policy, None, &cwd,
        )),
        Some(Asked::Answer(false)) => {
            out.hint(&format!(
                "Switch later with ht profile use {shown} or ht {shown}"
            ));
            Ok(out)
        }
        Some(Asked::Left) | None => Ok(left()),
    }
}

/// `createProfileCommand`: an empty profile, or the plugin of that name tagged as one.
fn by_name(call: &ActionCall, db: &Db, mctx: &models_rs::Ctx, name: &str) -> Result<Made, String> {
    let version = opt_str(call, "version").filter(|v| !v.is_empty());
    let existing = get_plugin_by_name(mctx, name, version)?;
    if let (None, Some(version)) = (&existing, version)
        && let Some(other) = get_plugin_by_name(mctx, name, None)?
    {
        return Err(format!(
            "Plugin {name} already exists at version {}; it cannot also be created at {version}.",
            other.version
        ));
    }
    let tx = db.conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let (plugin, created, promoted) = match existing {
        Some(existing) if is_profile_plugin(&existing) => (existing, false, false),
        Some(existing) => {
            let mut tags = existing.tags.clone();
            tags.push(PROFILE_PLUGIN_TAG.to_owned());
            set_plugin_tags(mctx, &existing.id, &tags)?;
            let tagged = get_plugin(mctx, &existing.id)?;
            let tagged = tagged.ok_or_else(|| format!("Plugin not found: {name}"))?;
            (tagged, false, true)
        }
        None => {
            let input = CreatePluginInput {
                name: name.to_owned(),
                version: Some(version.unwrap_or("1.0.0").to_owned()),
                description: opt_str(call, "description").map(str::to_owned),
                tags: Some(vec![PROFILE_PLUGIN_TAG.to_owned()]),
                ..Default::default()
            };
            (create_plugin(mctx, &input)?, true, true)
        }
    };
    tx.commit().map_err(|e| e.to_string())?;
    let mut out = Printed::styled();
    let label = accent(&undriven(&plugin.name));
    if created {
        out.success(&format!("Created profile {label}"));
    } else if promoted {
        out.success(&format!("Tagged plugin {label} as profile"));
    } else {
        out.info(&format!("Profile {label} already exists"));
    }
    let json = json!({ "plugin": plugin, "created": created, "promoted": promoted });
    Ok(Made { plugin, out, json })
}

/// `--from <source>`: a profile of the skills of a package.
fn from_package(call: &ActionCall, ctx: &Ctx, db: &Db, json: bool) -> Result<Made, Printed> {
    let dry_run = flag(call, "dryRun");
    let created = from_source(call, ctx, db, json)?;
    let namespace = undriven(&created.namespace);
    let skills = count(created.attached.len(), "skill");
    let value = json!({
        "plugin": match &created.plugin {
            Some(plugin) => json!(plugin),
            None => json!({
                "name": created.name,
                "version": created.version,
                "tags": [PROFILE_PLUGIN_TAG],
            }),
        },
        "created": true,
        "promoted": true,
        "namespace": created.namespace,
        "attached_skills": created.attached,
    });
    let label = accent(&undriven(&created.name));
    let mut out = Printed::styled();
    match created.plugin {
        Some(plugin) if !dry_run => {
            out.success(&format!(
                "Created profile {label} • {skills} attached from {namespace}"
            ));
            Ok(Made {
                plugin,
                out,
                json: value,
            })
        }
        // Nothing is made, so there is nothing `--use` could apply.
        _ if json => Err(print_json(&value)),
        _ => {
            out.success(&format!(
                "Dry run › would create profile {label} with {skills} from {namespace}"
            ));
            Err(out)
        }
    }
}

/// `--compose`, `--from-home` or `--from-project`. A dry run without `--use` is a preview.
fn from_library(
    call: &ActionCall,
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    name: &str,
    json: bool,
) -> Result<Made, Printed> {
    let mut body = json!({ "name": name });
    if let Some(description) = opt_str(call, "description") {
        body["description"] = description.into();
    }
    if flag(call, "compose") {
        let (plugins, resources) = compose_ids(call, ctx, mctx, json)?;
        body["source"] = "compose".into();
        body["pluginIds"] = json!(plugins);
        body["resourceIds"] = json!(resources);
    } else {
        body["conflictPolicy"] = match opt_str(call, "onConflict") {
            Some("replace" | "overwrite") => "overwrite".into(),
            _ => "skip".into(),
        };
        body["source"] = "home".into();
        if let Some(path) = opt_str(call, "fromProject") {
            let path = ctx.resolve(path);
            body["source"] = "project".into();
            body["projectPath"] = json!(path);
        }
    }
    let preview = flag(call, "preview") || (flag(call, "dryRun") && !flag(call, "use"));
    let target = match preview {
        true => "/v1/profiles/preview",
        false => "/v1/profiles",
    };
    let answer = match request(ctx, "POST", target, Some(&body)) {
        Some(Reply::Ok(answer)) => answer,
        Some(Reply::Refused { message, .. }) => return Err(danger(&message)),
        None => return Err(danger("The profile could not be created.")),
    };
    if preview {
        return Err(match json {
            true => print_json(&answer),
            false => previewed(&answer),
        });
    }
    let id = answer["profile"]["id"].as_str().unwrap_or_default();
    let plugin = get_plugin(mctx, id)
        .map_err(|e| danger(&e))?
        .ok_or_else(|| danger(&format!("Profile not found: {name}")))?;
    let mut out = Printed::styled();
    out.success(&format!(
        "Created profile {} • {} imported",
        accent(&undriven(&plugin.name)),
        answer["imported_count"]
    ));
    if let Some(warnings) = answer["warnings"].as_array() {
        for warning in warnings {
            if let Some(text) = warning.as_str() {
                out.warn(&undriven(text));
            }
        }
    }
    Ok(Made {
        plugin,
        out,
        json: answer,
    })
}

/// `printHumanPreview`.
fn previewed(preview: &Value) -> Printed {
    let text = |value: &Value| undriven(value.as_str().unwrap_or_default());
    let rows = |key: &str| preview[key].as_array().cloned().unwrap_or_default();
    let (conflicts, warnings) = (rows("conflicts"), rows("warnings"));
    let mut out = Printed::styled();
    out.success(&format!(
        "Would create profile {} from {}",
        accent(&text(&preview["name"])),
        text(&preview["source"])
    ));
    out.kv("Imports", &preview["totalImports"].to_string());
    out.kv("Conflicts", &conflicts.len().to_string());
    out.kv("Warnings", &warnings.len().to_string());
    for conflict in &conflicts {
        // A project conflict holds the library's resource.
        let row = match &conflict["existingResource"] {
            Value::Object(_) => &conflict["existingResource"],
            _ => conflict,
        };
        out.info(&format!("{}: {}", text(&row["type"]), text(&row["name"])));
    }
    for warning in &warnings {
        out.warn(&text(warning));
    }
    out.hint(
        "Re-run without --preview to create. Use --on-conflict replace to replace library copies.",
    );
    out
}

/// `resolveComposeIds`: the plugins and resources named, else picked on a terminal.
fn compose_ids(
    call: &ActionCall,
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    json: bool,
) -> Result<(Vec<String>, Vec<String>), Printed> {
    let error = |message: String| danger(&message);
    let (plugins, resources) = (selectors(call, "plugins"), selectors(call, "resources"));
    if !(plugins.is_empty() && resources.is_empty()) {
        let mut ids = (Vec::new(), Vec::new());
        for selector in plugins {
            let found = resolve_plugin_selector(mctx, &selector).map_err(error)?;
            let found = found.ok_or_else(|| danger(&format!("Plugin not found: {selector}")))?;
            ids.0.push(found.id);
        }
        for selector in resources {
            match resolve_resource(mctx, &selector, ResolveMode::Display).map_err(error)? {
                ResourceLookup::Found { resource } => ids.1.push(resource.id),
                ResourceLookup::NotFound => {
                    return Err(danger(&format!("Resource not found: {selector}")));
                }
                ResourceLookup::Ambiguous { .. } => {
                    return Err(danger(&format!(
                        "{} matches more than one resource. Use its id.",
                        quote_name(&selector)
                    )));
                }
            }
        }
        return Ok(ids);
    }
    let none = "A composed profile requires at least one plugin or resource selection";
    if flag(call, "yes") || !wizard(ctx, json) || !ctx.host.prompts() {
        return Err(danger(none));
    }
    let pick = |message: &str, choices: Vec<(String, String)>| {
        if choices.is_empty() {
            return Ok(Vec::new());
        }
        let labels: Vec<String> = choices.iter().map(|(label, _)| label.clone()).collect();
        match multi_select(ctx, message, &labels, &[]) {
            Some(Asked::Answer(places)) => {
                Ok(places.iter().map(|i| choices[*i].1.clone()).collect())
            }
            Some(Asked::Left) | None => Err(left()),
        }
    };
    let plugins = list_plugins(mctx).map_err(error)?;
    let plugins = plugins
        .into_iter()
        .map(|p| (format!("{}@{}", p.name, p.version), p.id));
    let resources = list_resources(mctx, &ListFilters::default()).map_err(error)?;
    let resources = resources
        .into_iter()
        .map(|r| (format!("{}: {}", r.resource_type, r.name), r.id));
    let picked = (
        pick("Plugins to attach", plugins.collect())?,
        pick("Resources to add", resources.collect())?,
    );
    if picked.0.is_empty() && picked.1.is_empty() {
        return Err(danger(none));
    }
    Ok(picked)
}

/// `profile delete <name>`: the profile becomes a plain plugin again, and with `--plugin` or a
/// yes on a terminal the plugin goes too.
pub(super) fn profile_delete(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let name = call.args.first().and_then(Value::as_str)?;
    let json = match output_format(call) {
        Ok(format) => matches!(format, Format::Json),
        Err(refused) => return Some(refused),
    };
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    library(ctx, |db| {
        if trim(name) == "empty" {
            let message = "\"empty\" is a reserved profile name and cannot be created, renamed to, or deleted";
            return Some(fail(message, &[]));
        }
        let plugin = match resolve_plugin_selector(&model_ctx(db, &env), name) {
            Ok(Some(plugin)) if is_profile_plugin(&plugin) => plugin,
            Ok(Some(plugin)) => {
                let shown = undriven(&plugin.name);
                let message = format!("Plugin \"{shown}\" is not tagged as a profile");
                return Some(fail(&message, &[]));
            }
            Ok(None) => {
                return Some(fail(&format!("Profile not found: {}", undriven(name)), &[]));
            }
            Err(message) => return Some(fail(&undriven_lines(&message), &[])),
        };
        let mut also = flag(call, "plugin");
        if !also && !flag(call, "yes") && wizard(ctx, json) && host.prompts() {
            also = match confirm(ctx, &format!("Also delete plugin {}?", plugin.name), false) {
                Some(Asked::Answer(yes)) => yes,
                Some(Asked::Left) | None => return Some(left()),
            };
        }
        // By its id: the profile that was found, whatever its name reads like.
        let target = format!("/v1/profiles/{}", encoded(&plugin.id));
        let body = json!({ "deletePlugin": also });
        let answer = match request(ctx, "DELETE", &target, Some(&body)) {
            Some(Reply::Ok(answer)) => answer,
            Some(Reply::Refused { message, .. }) => {
                return Some(fail(&undriven_lines(&message), &[]));
            }
            None => return Some(fail("The profile could not be deleted.", &[])),
        };
        if json {
            return Some(print_json(&answer));
        }
        let mut out = Printed::styled();
        let label = accent(&undriven(&plugin.name));
        out.success(&format!("Demoted profile {label}"));
        if answer["was_active"] == true {
            out.info("Cleared active profile pointer.");
        }
        if also {
            out.success(&format!("Deleted plugin {label}"));
        } else {
            out.hint(&format!(
                "Plugin {} was kept. Delete with ht plugin delete {}",
                undriven(&plugin.name),
                shell_quote(&plugin.name)
            ));
        }
        Some(out)
    })
}
