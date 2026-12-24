//! `plugin edit` (`handlePluginEditCommand` in `src/cli/commands/plugin.ts`, and
//! `handlePluginHideOptions` in `handlers/profile-duplicate.ts`) without its wizard.
//!
//! The original commits each step on its own, so what it wrote before an error stays. Here the
//! steps run in one transaction, committed with an error the services word; any other error
//! drops it. The plugins `--sync` needs are fetched before it.

use agent_rs::host_pins::with_synced;
use emit_rs::js::truthy;
use models_rs::environment::{EnvironmentLookup, resolve_environment_selector};
use models_rs::resource::{LISTABLE_RESOURCE_TYPES, Resource};
use plugin_model_rs::composition::{
    CompositionHost, attachment_type_required_hints, validate_plugin_attachment_type,
};
use plugin_model_rs::edit::{
    ApplyAttachment, EditRow, Scripting, apply_plugin_edit, apply_plugin_edit_scripting,
    build_plugin_edit_candidates, pending_from_apply_spec, plugin_edit_diff,
};
use plugin_model_rs::extends::{list_plugin_excludes, set_plugin_excludes};
use plugin_model_rs::origin::{AuthoredCapability, assert_authored};
use plugin_model_rs::versioning::mark_plugin_dirty;
use plugin_model_rs::{
    Plugin, get_plugin, list_plugins, resolve_plugin_selector, set_plugin_default_environment,
    set_plugin_tags,
};
use serde_json::{Value, json};
use ui_rs::{Token, icons};

use super::harness::ctx as model_ctx;
use super::marketplace::{checked_catalog, plugins_of};
use super::mcp::undriven;
use super::plugin::first_arg;
use super::plugin_write::{danger, fork_hint, label, quoted_name};
use super::resource::wizard;
use super::scan::library;
use super::sidecar::with_service;
use super::{Ctx, Format, Printed, fail, opt_str, output_format, print_json, theme};
use crate::commander::ActionCall;

const PROFILE_TAG: &str = "profile";

/// The marketplace catalogs on disk, and the service that syncs a plugin.
struct Catalogs<'a> {
    sync: &'a dyn CompositionHost,
}

impl CompositionHost for Catalogs<'_> {
    fn marketplace_catalog_warnings(&self, dir: &str, name: &str) -> Result<Vec<String>, String> {
        let stored = checked_catalog(dir, name)?;
        let warnings = stored.as_ref().and_then(|raw| raw.get("warnings"));
        let warnings = warnings.and_then(Value::as_array).into_iter().flatten();
        Ok(warnings
            .filter_map(|w| w.as_str().map(str::to_owned))
            .collect())
    }

    fn catalog_plugin_names(&self, dir: &str, name: &str) -> Result<Vec<String>, String> {
        let stored = checked_catalog(dir, name)?;
        Ok(plugins_of(stored.as_ref())
            .iter()
            .filter_map(|plugin| plugin.get("name")?.as_str().map(str::to_owned))
            .collect())
    }

    fn install_marketplace_pin_into_cache(
        &self,
        reference: &str,
        constraint: &str,
        home: &str,
    ) -> Result<(), String> {
        self.sync
            .install_marketplace_pin_into_cache(reference, constraint, home)
    }

    fn sync_plugin_resource(&self, ctx: &models_rs::Ctx, pin: &Resource) -> Result<(), String> {
        self.sync.sync_plugin_resource(ctx, pin)
    }
}

/// What stops a step.
struct Thrown {
    message: String,
    /// The services word it: what was written before it stays, as in the original.
    known: bool,
}

impl From<String> for Thrown {
    fn from(message: String) -> Self {
        Thrown {
            known: worded(&message),
            message,
        }
    }
}

/// Whether the services wrote this message; any other error is the database's or the sync's.
fn worded(message: &str) -> bool {
    [
        "--embed is only supported ",
        "--sync is only supported ",
        "--version is only supported ",
        "Ambiguous resource name: ",
        "Attachment type required for selector ",
        "Cannot attach ",
        "Configured plugin not found: ",
        "Environment not found: ",
        "Environment selector is ambiguous: ",
        "Failed to create dependency: ",
        "Invalid --type",
        "Invalid git dependency constraint: ",
        "Invalid version constraint: ",
        "Plugin \"",
        "Plugin dependency ",
        "Resource not found: ",
        "Type mismatch: ",
    ]
    .iter()
    .any(|start| message.starts_with(start))
        || message.ends_with(" is frozen and cannot be marked dirty")
        || message.contains(" HarnessTap keeps one plugin per name, so ")
}

fn list<'a>(call: &'a ActionCall, key: &str) -> Vec<&'a str> {
    call.opts()
        .get(key)
        .and_then(Value::as_array)
        .map(|entries| entries.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

fn text<'a>(call: &'a ActionCall, key: &str) -> Option<&'a str> {
    opt_str(call, key).filter(|s| !s.is_empty())
}

fn flag(call: &ActionCall, key: &str) -> bool {
    call.opts().get(key).is_some_and(truthy)
}

/// `handlePluginHideOptions`: `--hide` and `--unhide` run instead of the edit.
fn hide(call: &ActionCall, ctx: &Ctx, hide: &[&str], unhide: &[&str]) -> Option<Printed> {
    let name = first_arg(call).filter(|n| !n.is_empty());
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    library(ctx, |db| {
        let answer = |out: Printed| ctx.answers(out.themed).then_some(out);
        let Some(name) = name else {
            return answer(danger("Name the profile to edit.", &[]));
        };
        let mctx = model_ctx(db, &env);
        let Some(plugin) = given!(get_plugin(&mctx, name)) else {
            return answer(danger(&format!("Plugin not found: {name}"), &[]));
        };
        let mut next = given!(list_plugin_excludes(&mctx, &plugin.id));
        for entry in hide.iter().map(|e| emit_rs::js::trim(e)) {
            if !next.iter().any(|e| e == entry) {
                next.push(entry.to_owned());
            }
        }
        for entry in unhide.iter().map(|e| emit_rs::js::trim(e)) {
            next.retain(|e| e != entry);
        }
        let tx = given!(db.conn.unchecked_transaction());
        let entries = match set_plugin_excludes(&mctx, &plugin.id, &next) {
            Ok(entries) => entries,
            Err(message) => {
                // All three are thrown before the first write.
                let known = message.starts_with("Invalid hidden item ")
                    || message.starts_with("A profile can hide at most ")
                    || message.ends_with(" so it has nothing to hide.");
                return known
                    .then(|| danger(&undriven(&message), &[]))
                    .and_then(answer);
            }
        };
        // The original parses --format after the write, and keeps the write when it is invalid.
        let out = match output_format(call) {
            Err(printed) => danger(
                printed
                    .stderr
                    .trim_end_matches('\n')
                    .trim_start_matches("Error: "),
                &[],
            ),
            Ok(Format::Json) => print_json(&json!({ "name": plugin.name, "hidden": entries })),
            Ok(Format::Human) => {
                let mut out = Printed::styled();
                out.success(&undriven(&if entries.is_empty() {
                    format!("{} shows every item from its parent", plugin.name)
                } else {
                    format!("{} hides {}", plugin.name, entries.join(", "))
                }));
                out
            }
        };
        let out = answer(out)?;
        given!(tx.commit());
        Some(out)
    })
}

/// What the `--apply` file gives: its attachments, or why it is refused. `None`: there is no
/// current folder to find it from.
fn read_apply_file(ctx: &Ctx, path: &str) -> Option<Result<Vec<ApplyAttachment>, String>> {
    let bytes = match std::fs::read(ctx.resolve(path)?) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Some(Err(format!(
                "ENOENT: no such file or directory, open '{path}'"
            )));
        }
        Err(error) if error.kind() == std::io::ErrorKind::IsADirectory => {
            return Some(Err("EISDIR: illegal operation on a directory, read".into()));
        }
        Err(error) => return Some(Err(format!("Could not read {path}: {error}"))),
    };
    let raw = String::from_utf8_lossy(&bytes);
    let unread = || Some(Err(format!("Could not read {path} as JSON")));
    let parsed = match js_json_rs::parse_bounded(&raw) {
        None => return unread(),
        Some(Ok(parsed)) => match parsed.to_value() {
            Some(parsed) => parsed,
            None => return unread(),
        },
        // An excerpt of the file is part of the message.
        Some(Err(error)) => return Some(Err(error.message)),
    };
    let of_null = |key: &str| {
        Some(Err(format!(
            "Cannot read properties of null (reading '{key}')"
        )))
    };
    if parsed.is_null() {
        return of_null("attachments");
    }
    let Some(Value::Array(entries)) = parsed.get("attachments") else {
        return Some(Err(
            "Invalid apply file: expected { \"attachments\": [ ... ] }".into(),
        ));
    };
    let mut attachments = Vec::with_capacity(entries.len());
    for entry in entries {
        let flag = |key: &str| entry.get(key).is_some_and(truthy);
        let (embed, sync) = (flag("embed"), flag("sync"));
        let version_constraint = match entry.get("version_constraint") {
            None | Some(Value::Null) => None,
            Some(Value::String(version)) => Some(version.clone()),
            Some(_) => {
                return Some(Err(
                    "Invalid apply file: a version_constraint is not text".into()
                ));
            }
        };
        match entry.get("key") {
            Some(Value::String(key)) => attachments.push(ApplyAttachment {
                key: key.clone(),
                version_constraint,
                embed,
                sync,
            }),
            _ if entry.is_null() => return of_null("key"),
            // Any other key matches no candidate.
            _ => {}
        }
    }
    Some(Ok(attachments))
}

/// `printPluginEditSuccess`.
fn summary(out: &mut Printed, plugin: &Plugin, (added, removed): (usize, usize), dry_run: bool) {
    let (start, end) = if dry_run {
        ("Dry run for plugin", " (no changes written)")
    } else {
        ("Updated plugin", "")
    };
    out.success(&format!(
        "{start} {} {} +{added} added, −{removed} removed{end}",
        label(plugin),
        icons::BULLET
    ));
}

/// `setPluginEnvironmentCommand` (or `unset…` without `environment`): the JSON it prints.
fn change_environment(
    mctx: &models_rs::Ctx,
    selector: &str,
    environment: Option<&str>,
) -> Result<Value, String> {
    let not_found = |s: &str| format!("Configured plugin not found: {s}");
    let plugin = resolve_plugin_selector(mctx, selector)?.ok_or_else(|| not_found(selector))?;
    let environment = match environment {
        None => None,
        Some(wanted) => Some(match resolve_environment_selector(mctx, wanted)? {
            EnvironmentLookup::Found { environment } => environment.id,
            EnvironmentLookup::NotFound => return Err(format!("Environment not found: {wanted}")),
            EnvironmentLookup::Ambiguous { matches } => {
                let ids: Vec<&str> = matches.iter().map(|e| e.id.as_str()).collect();
                return Err(format!(
                    "Environment selector is ambiguous: {wanted} ({})",
                    ids.join(", ")
                ));
            }
        }),
    };
    mark_plugin_dirty(mctx, &plugin.id)?;
    if !set_plugin_default_environment(mctx, &plugin.id, environment.as_deref())? {
        return Err(not_found(&plugin.id));
    }
    Ok(match environment {
        Some(id) => json!({ "configured_plugin_id": plugin.id, "environment_id": id }),
        None => json!({ "configured_plugin_id": plugin.id }),
    })
}

/// The scripting flags of a run on a plugin found.
struct Script<'a> {
    call: &'a ActionCall,
    mctx: &'a models_rs::Ctx<'a>,
    format: Format,
    selector: &'a str,
    plugin: &'a Plugin,
    candidates: &'a [EditRow],
    /// The rows of the `--apply` file.
    applied: Option<Result<Vec<EditRow>, String>>,
}

impl Script<'_> {
    /// The plugins to fetch before the steps run: those added with `sync`, and their version.
    fn synced(&self) -> Vec<(String, Option<String>)> {
        let call = self.call;
        if flag(call, "dryRun") {
            return Vec::new();
        }
        match &self.applied {
            Some(Ok(pending)) => plugin_edit_diff(self.candidates, pending)
                .0
                .into_iter()
                .filter(|row| row.sync && row.resource_type == "plugin")
                .map(|row| (row.selector(), row.version_constraint.clone()))
                .collect(),
            Some(Err(_)) => Vec::new(),
            None if !flag(call, "sync") => Vec::new(),
            None => {
                let typed = opt_str(call, "type").is_some_and(|t| t.starts_with("plugin"));
                let prefixed = |s: &str| s.starts_with("plugin:") || s.starts_with("plugin_pin:");
                list(call, "add")
                    .into_iter()
                    .filter(|selector| typed || prefixed(selector))
                    .map(|selector| {
                        let version = opt_str(call, "version").map(str::to_owned);
                        (selector.to_owned(), version)
                    })
                    .collect()
            }
        }
    }

    /// Runs the steps in the original's order, printing to `out`. `Err` is what it throws.
    fn run(&self, host: &dyn CompositionHost, out: &mut Printed) -> Result<(), Thrown> {
        let (call, mctx, plugin) = (self.call, self.mctx, self.plugin);
        let dry_run = flag(call, "dryRun");
        let json = matches!(self.format, Format::Json);
        let bare_label = undriven(&format!("{}@{}", plugin.name, plugin.version));

        if let Some(add) = call.opts().get("profile").and_then(Value::as_bool) {
            if dry_run {
                let verb = if add { "add" } else { "remove" };
                out.info(&format!("Would {verb} profile tag on {bare_label}"));
            } else {
                let mut tags: Vec<&str> = Vec::new();
                for tag in plugin.tags.iter().map(String::as_str) {
                    // Adding goes through a Set; removing only filters.
                    if (add && !tags.contains(&tag)) || (!add && tag != PROFILE_TAG) {
                        tags.push(tag);
                    }
                }
                if add && !tags.contains(&PROFILE_TAG) {
                    tags.push(PROFILE_TAG);
                }
                set_plugin_tags(mctx, &plugin.id, &tags)?;
                if json {
                    let printed =
                        print_json(&json!({ "plugin": plugin.name, "tags": tags, "profile": add }));
                    out.stdout.push_str(&printed.stdout);
                } else if add {
                    out.success(&format!("Tagged {} as a profile", label(plugin)));
                } else {
                    out.success(&format!("Removed profile tag from {}", label(plugin)));
                }
            }
        }

        let environment = text(call, "environment");
        if environment.is_some() || flag(call, "clearEnvironment") {
            if dry_run {
                let action = environment.map_or_else(
                    || "clear default environment".to_owned(),
                    |name| format!("set default environment to {name}"),
                );
                out.info(&format!("Would {action} on {bare_label}"));
            } else {
                let result = change_environment(mctx, self.selector, environment)?;
                if json {
                    out.stdout.push_str(&print_json(&result).stdout);
                } else {
                    let verb = if environment.is_some() {
                        "Set"
                    } else {
                        "Cleared"
                    };
                    out.success(&format!("{verb} default environment on {}", label(plugin)));
                }
            }
        }

        if let Some(applied) = &self.applied {
            let pending = applied.as_ref().map_err(|message| Thrown {
                message: message.clone(),
                known: true,
            })?;
            let counts = apply_plugin_edit(mctx, host, plugin, self.candidates, pending, dry_run)?;
            summary(out, plugin, counts, dry_run);
            return Ok(());
        }
        let (adds, removes) = (list(call, "add"), list(call, "remove"));
        if adds.is_empty() && removes.is_empty() {
            return Ok(());
        }
        let resource_type = validate_plugin_attachment_type(opt_str(call, "type"))?;
        if dry_run {
            summary(out, plugin, (adds.len(), removes.len()), true);
            return Ok(());
        }
        let messages = apply_plugin_edit_scripting(
            mctx,
            host,
            plugin,
            &Scripting {
                adds,
                removes,
                resource_type: resource_type.as_deref(),
                version: opt_str(call, "version"),
                embed: flag(call, "embed"),
                sync: flag(call, "sync"),
            },
        )?;
        // Printed for --format json as well.
        for message in messages {
            out.success(&theme().style(Token::Accent, &undriven(&message)));
        }
        Ok(())
    }
}

/// `fail(message, { hints })` of a step.
fn step_error(message: &str, plugin_name: &str) -> Printed {
    let selector = message
        .strip_prefix("Attachment type required for selector \"")
        .and_then(|rest| rest.strip_suffix('"'));
    let hints = selector.map_or_else(Vec::new, |selector| {
        attachment_type_required_hints(selector, Some(&quoted_name(plugin_name)))
    });
    let hints: Vec<&str> = hints.iter().map(String::as_str).collect();
    // An ambiguous name lists its matches on lines of their own.
    let lines: Vec<String> = if message.starts_with("Ambiguous resource name: ") {
        message.split('\n').map(undriven).collect()
    } else {
        vec![undriven(message)]
    };
    fail(&lines.join("\n"), &hints)
}

/// `printPluginEditJsonSnapshot`.
fn snapshot(plugin: &Plugin, candidates: &[EditRow]) -> Printed {
    let attachments: Vec<Value> = candidates
        .iter()
        .filter(|row| row.checked)
        .map(|row| {
            json!({
                "key": row.key(),
                "type": row.resource_type,
                "id": row.id,
                "version_constraint": row.version_constraint,
            })
        })
        .collect();
    print_json(&json!({
        "plugin": { "id": plugin.id, "name": plugin.name, "version": plugin.version },
        "attachments": attachments,
    }))
}

/// What `--type` is refused with.
fn type_refusal(call: &ActionCall, scripting: bool) -> Option<Printed> {
    let wanted = text(call, "type")?;
    if scripting {
        let message = validate_plugin_attachment_type(Some(wanted)).err()?;
        return Some(fail(&message, &[]));
    }
    (wanted != "plugin_pin" && !LISTABLE_RESOURCE_TYPES.contains(&wanted)).then(|| {
        fail(
            &format!(
                "Invalid type. Valid: {}",
                LISTABLE_RESOURCE_TYPES.join(", ")
            ),
            &[],
        )
    })
}

/// `plugin edit [name]`.
pub(super) fn edit(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let (hidden, shown) = (list(call, "hide"), list(call, "unhide"));
    if !hidden.is_empty() || !shown.is_empty() {
        return hide(call, ctx, &hidden, &shown);
    }
    let environment = text(call, "environment").is_some();
    let clear = flag(call, "clearEnvironment");
    let scripting = !list(call, "add").is_empty()
        || !list(call, "remove").is_empty()
        || text(call, "apply").is_some()
        || environment
        || clear
        || call.opts().get("profile").is_some_and(Value::is_boolean);
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    library(ctx, |db| {
        let format = match output_format(call) {
            Ok(format) => format,
            Err(printed) => return Some(printed),
        };
        if environment && clear {
            return Some(fail(
                "cannot use --environment together with --clear-environment",
                &[],
            ));
        }
        if let Some(refusal) = type_refusal(call, scripting) {
            return Some(refusal);
        }
        let json = matches!(format, Format::Json);
        let mctx = model_ctx(db, &env);
        // An empty name is not prompted for.
        let selector = first_arg(call);
        if selector.is_none() && !scripting && wizard(ctx, json) {
            return None;
        }
        let Some(selector) = selector.filter(|n| !n.is_empty()) else {
            return Some(if scripting || !given!(list_plugins(&mctx)).is_empty() {
                fail("missing required argument 'name'", &[])
            } else {
                fail(
                    "No plugins found. Create one with `ht plugin create <name>` first.",
                    &[],
                )
            });
        };
        let Some(plugin) = given!(get_plugin(&mctx, selector)) else {
            return Some(fail(&format!("Plugin not found: {selector}"), &[]));
        };
        if let Err(message) = assert_authored(&mctx, &plugin.id, AuthoredCapability::Edit) {
            let hint = fork_hint(&plugin.name);
            let other = message.contains(" plugin and cannot be ");
            let hints: &[&str] = if other { &[&hint] } else { &[] };
            return Some(fail(&undriven(&message), hints));
        }
        let candidates = given!(build_plugin_edit_candidates(&mctx, &plugin));
        if !scripting && json {
            return Some(snapshot(&plugin, &candidates));
        }
        let asked = if scripting {
            None
        } else if wizard(ctx, false) {
            match super::ask::plugin_edits(call, ctx, &candidates)? {
                Ok(filled) => Some(filled),
                Err(printed) => return Some(printed),
            }
        } else {
            return Some(fail(
                "plugin edit requires an interactive terminal, or use `ht plugin edit <name> --add <selector> --type <type>`, `--remove`, `--apply <file>`, `--environment <name>`, or `--clear-environment` for scripting.",
                &[],
            ));
        };
        let call = asked.as_ref().unwrap_or(call);

        let applied = match text(call, "apply") {
            Some(path) => Some(
                read_apply_file(ctx, path)?
                    .map(|attachments| pending_from_apply_spec(&candidates, &attachments)),
            ),
            None => None,
        };
        let script = Script {
            call,
            mctx: &mctx,
            format,
            selector,
            plugin: &plugin,
            candidates: &candidates,
            applied,
        };
        let synced = script.synced();
        // Nothing is fetched for a run whose answer cannot be printed.
        if !synced.is_empty() && !ctx.answers(true) {
            return None;
        }
        with_service(ctx, |service| {
            with_synced(service, &mctx, &synced, |sync, unfetched| {
                let mut out = Printed::styled();
                let tx = given!(db.conn.unchecked_transaction());
                match script.run(&Catalogs { sync }, &mut out) {
                    Ok(()) => {
                        for line in unfetched {
                            out.warn(&undriven(line));
                        }
                    }
                    Err(Thrown { message, known }) => {
                        let error = step_error(&message, &plugin.name);
                        if !known {
                            return Some(error);
                        }
                        out.stderr.push_str(&error.stderr);
                        out.code = error.code;
                    }
                }
                // Nothing colored in what a refusal or a JSON run prints.
                out.themed = out.themed && !out.stdout.is_empty();
                if !ctx.answers(out.themed) {
                    return None;
                }
                given!(tx.commit());
                Some(out)
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::step_error;

    #[test]
    fn a_stored_name_neither_expands_nor_drives_the_terminal() {
        let hint = |name: &str| {
            step_error("Attachment type required for selector \"x\"", name)
                .stderr
                .lines()
                .nth(1)
                .map(str::to_owned)
                .unwrap()
        };
        assert_eq!(hint("kit"), "ht plugin edit kit --add x --type skill");
        assert_eq!(hint("$(id)"), "ht plugin edit '$(id)' --add x --type skill");
        let frozen = "Plugin \u{1b}]0;x\u{7}@1.0.0 is frozen and cannot be marked dirty";
        assert_eq!(
            &*step_error(frozen, "kit").stderr,
            "Error: Plugin \\u{1b}]0;x\\u{7}@1.0.0 is frozen and cannot be marked dirty.\n"
        );
    }
}
