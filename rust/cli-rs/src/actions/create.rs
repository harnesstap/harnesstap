//! `plugin create <name>` without `--from` (`handlePluginCreateCommand` in
//! `src/cli/commands/plugin.ts`); `--from` goes to `plugin_from_source`. `profile create` is in
//! `profile_create.rs`.
//! `plugin from-project <name>` (`handlePluginFromProjectCommand`, `createPluginFromProject` in
//! `services/plugin-from-project.ts`): a new plugin, and the refusal of an existing one.

use emit_rs::js::{trim, truthy};
use models_rs::resource::ConflictPolicy;
use plugin_model_rs::profile::PROFILE_PLUGIN_TAG;
use plugin_model_rs::{
    CreatePluginInput, add_resource_to_plugin, create_plugin, delete_plugin, get_plugin,
    get_plugin_by_name, get_plugin_resources,
};
use serde_json::Value;
use serializers_rs::scan_persist::{PersistScanOptions, persist_merged_project_scan};
use serializers_rs::scanner::scan_project_with_plugin_source;
use ui_rs::Token;

use super::audit::count;
use super::harness::{ctx as model_ctx, open};
use super::mcp::undriven_lines;
use super::resource::{quote_name, wizard};
use super::scan::library;
use super::targets::resolve_user_path;
use super::{
    Ctx, Format, Printed, fail, opt_str, output_format, print_json, theme, thrown, uncolored,
};
use crate::commander::ActionCall;

pub(super) fn flag(call: &ActionCall, key: &str) -> bool {
    call.opts().get(key).is_some_and(truthy)
}

pub(super) fn accent(text: &str) -> String {
    theme().style(Token::Accent, text)
}

/// `isValidPluginDisplayName` (`services/plugin-display-name.ts`).
pub(super) fn valid_plugin_name(name: &str) -> bool {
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
        return super::plugin_from_source::plugin_create_from(
            call,
            ctx,
            matches!(format, Format::Json),
        );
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
            tags.push(PROFILE_PLUGIN_TAG.to_owned());
        }
        // getPluginByName(name, "") reads the latest version, as it does here.
        let existing = given!(get_plugin_by_name(&mctx, name, Some(version)));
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
        let tx = given!(db.conn.unchecked_transaction());
        if let Some(existing) = existing {
            given!(delete_plugin(&mctx, &existing.id));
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
        given!(tx.commit());
        Some(out)
    })
}

/// `plugin from-project [name]` of a plugin the library does not hold. A run that would be handed
/// back ends with an error when a plugin source leads out of its folder (ADR-028).
pub(super) fn plugin_from_project(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    from_project(call, ctx).or_else(|| super::scan::source_refusal(ctx, opt_str(call, "project")?))
}

/// Why the project could not be read.
fn unread(ctx: &Ctx, call: &ActionCall, error: &str) -> Printed {
    let refusal = opt_str(call, "project").and_then(|p| super::scan::source_refusal(ctx, p));
    refusal.unwrap_or_else(|| {
        thrown(&undriven_lines(
            error.strip_prefix("Error: ").unwrap_or(error),
        ))
    })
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
        if let Some(existing) = given!(get_plugin(&mctx, name)) {
            // `previewPluginFromProject`; a plugin that is there is changed with `plugin edit`.
            let (harness, plugin) = match scan_project_with_plugin_source(&mctx, &root, harness) {
                Ok(scan) => scan,
                Err(error) => return answer(ctx, unread(ctx, call, &error)),
            };
            let mut scanned: Vec<&Value> = harness.iter().flat_map(|r| &r.resources).collect();
            for result in &plugin {
                scanned.extend(result.get("resources")?.as_array()?);
            }
            let held = given!(get_plugin_resources(&mctx, &existing.id));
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
            let parts: Vec<String> = [(conflicts, "conflicting resource"), (new, "new resource")]
                .into_iter()
                .filter(|(n, _)| *n > 0)
                .map(|(n, what)| count(n, what))
                .collect();
            let message = format!(
                "Plugin \"{name}\" already exists with {}.",
                parts.join(" and ")
            );
            let edit = format!(
                "Change it with ht plugin edit {}",
                super::plugin_write::quoted_name(name)
            );
            return answer(ctx, fail(&message, &[&edit]));
        }
        // The success line is `ui` only: a colored run Rust cannot style hands back unwritten.
        if !ctx.answers(uncolored()) {
            return None;
        }
        let tx = given!(db.conn.unchecked_transaction());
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
            Err(error) => return Some(unread(ctx, call, &error.to_string())),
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
            given!(add_resource_to_plugin(
                &mctx,
                &plugin.id,
                &resource.id,
                None
            ));
        }
        let mut out = Printed::styled();
        out.success(&format!(
            "Created plugin {} · {}",
            accent(&plugin.name),
            count(resources.len(), "resource")
        ));
        given!(tx.commit());
        Some(out)
    })
}

/// The output, when Rust prints it; `None` rolls back and removes a database this run made.
fn answer(ctx: &Ctx, out: Printed) -> Option<Printed> {
    ctx.answers(out.themed).then_some(out)
}
