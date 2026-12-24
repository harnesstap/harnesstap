//! `apply` and `install` (`src/cli/commands/apply.ts`, `handleProjectApplyCommand` in
//! `commands/plugin.ts`) up to the point where a plugin would be resolved: the option checks,
//! the project folder, the destination line and the refusal when there is nothing to apply.
//! Selectors on the command line, and an `apm.yml` that needs only ported code to yield them,
//! go on to `apply_local.rs`; `--global` and any other manifest hand back.
//! The project apply opens the database, which creates it, so the run hands back before
//! that unless Rust prints the outcome.

use std::path::Path;

use apm_rs::mcp_manifest::apm_manifest_path;
use apm_rs::project_config::find_project_config;
use serde_json::Value;

use super::apply_local::{Opts, Selectors, apply_local, manifest_is_local};
use super::harness::open;
use super::prompt::{Asked, left};
use super::resource::wizard;
use super::targets::resolve_user_path;
use super::{Ctx, Format, Printed, fail, opt_str, output_format, uncolored};
use crate::commander::ActionCall;

const NOTHING_TO_APPLY: &str = "Provide at least one plugin name, plugin export path, or URL, or declare dependencies in apm.yml.";

/// `validateApplyOnConflict` (`parseOnConflict` without `merge`).
pub(super) fn on_conflict_error(value: Option<&str>) -> Option<String> {
    match value.filter(|v| !v.is_empty())? {
        "replace" | "skip" | "prompt" | "cancel" | "overwrite" | "ignore" | "fail" => None,
        other => Some(format!(
            "Invalid --on-conflict value: {other}. Use replace, skip, prompt or cancel."
        )),
    }
}

fn flag(call: &ActionCall, key: &str) -> bool {
    call.opts().get(key).is_some_and(emit_rs::js::truthy)
}

/// `resolveUserPath(opts.project, { mustExist: true })`: the root, or the `fail` for a missing
/// folder. `None` when the option is not a string.
fn project_root(call: &ActionCall, ctx: &Ctx) -> Option<Result<String, Printed>> {
    let arg = match call.opts().get("project") {
        Some(Value::String(s)) => s.as_str(),
        _ => return None,
    };
    let env = |name: &str| ctx.host.var(name);
    let home = plugin_model_rs::claude_pins::resolve_home_root(&env);
    let root = resolve_user_path(arg, &home, &ctx.host.cwd()?);
    Some(if Path::new(&root).exists() {
        Ok(root)
    } else {
        Err(fail(&format!("Directory not found: {arg}."), &[]))
    })
}

/// Whether `resolveApplySelectorsFromProjectManifest` returns `null` without writing: no
/// `apm.yml`, or one with no installables, no profile to pick and (unless a dry run) no
/// environment to import. `None` for anything else, a read error included.
fn manifest_has_no_selectors(root: &str, dry_run: bool) -> Option<()> {
    let Some(found) = find_project_config(Path::new(root)).ok()? else {
        return Some(());
    };
    let config = &found.config;
    let installables = !found.apm_dependencies.is_empty()
        || !found.mcp_dependencies.is_empty()
        || found
            .overlay
            .as_ref()
            .is_some_and(|o| !o.primitives.is_empty());
    let default_profile = config
        .default_profile
        .as_deref()
        .is_some_and(|p| !p.is_empty());
    ((dry_run || config.environments.is_empty())
        && !installables
        && !default_profile
        && config.profiles.len() != 1)
        .then_some(())
}

/// `handleApplyCommand(plugins, opts)` for a project, up to plugin resolution.
fn run_apply(call: &ActionCall, ctx: &Ctx, plugins: &[&str]) -> Option<Printed> {
    if let Some(message) = on_conflict_error(opt_str(call, "onConflict")) {
        return Some(fail(&message, &[]));
    }
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => return Some(printed),
    };
    if flag(call, "global") {
        return None;
    }
    let root = match project_root(call, ctx)? {
        Ok(root) => root,
        Err(printed) => return Some(printed),
    };
    let json = matches!(format, Format::Json);
    let mut out = Printed::styled();
    out.themed &= !json;
    if !json {
        out.muted(&format!("→ project {root}"));
    }
    let refusal = if plugins.is_empty() {
        let dry_run = flag(call, "dryRun");
        if manifest_has_no_selectors(&root, dry_run).is_none() {
            // A read error hands back here too (YAML texts differ).
            let config = find_project_config(Path::new(&root)).ok()??;
            if flag(call, "explain") || !manifest_is_local(&config, dry_run) {
                return None;
            }
            let opts = Opts::from(call, format);
            return apply_local(ctx, out, &root, Selectors::Manifest, &opts);
        }
        if wizard(ctx, json) {
            let kind = super::ask::Kind::Plugin;
            match super::ask::pick(ctx, &kind, "Which plugin should be applied?")? {
                Asked::Left => return Some(left()),
                Asked::Answer(Some((_, name))) => {
                    let opts = Opts::from(call, format);
                    return apply_local(ctx, out, &root, Selectors::Given(&[name]), &opts);
                }
                Asked::Answer(None) => {}
            }
        }
        fail(NOTHING_TO_APPLY, &["ht apply <plugin>", "ht config init"])
    } else if flag(call, "strictPluginVersions") && flag(call, "ignorePluginVersions") {
        fail(
            "Choose either --strict-plugin-versions or --ignore-plugin-versions, not both.",
            &[],
        )
    } else {
        // `--explain` goes on: its errors before the resolution are the plain apply's.
        let selectors: Vec<String> = plugins.iter().map(|p| (*p).to_owned()).collect();
        return apply_local(
            ctx,
            out,
            &root,
            Selectors::Given(&selectors),
            &Opts::from(call, format),
        );
    };
    out.stderr = refusal.stderr;
    out.code = refusal.code;
    // The muted destination line and a plain `fail`: styled.
    out.themed = !json && uncolored();
    if !ctx.answers(out.themed) {
        return None;
    }
    open(ctx.host)?;
    Some(out)
}

/// `apply [plugins...]`.
pub(super) fn apply(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let plugins = match call.args.first() {
        Some(Value::Array(items)) => items
            .iter()
            .map(Value::as_str)
            .collect::<Option<Vec<_>>>()?,
        _ => Vec::new(),
    };
    run_apply(call, ctx, &plugins)
}

/// `install` (`handleInstallCommand`): `apply` with no selector, after the `--mcp` manifest
/// check. An `--mcp` id with an `apm.yml` (which the original edits) hands back.
pub(super) fn install(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    if !call.operands.is_empty() {
        return Some(fail(
            "ht install does not take a plugin selector. It reads repo-root apm.yml.",
            &["ht install", "ht apply <plugin>"],
        ));
    }
    let registry_id = opt_str(call, "mcp").map(emit_rs::js::trim).unwrap_or("");
    if !registry_id.is_empty() {
        let root = match project_root(call, ctx)? {
            Ok(root) => root,
            Err(printed) => return Some(printed),
        };
        if std::fs::metadata(apm_manifest_path(Path::new(&root))).is_ok() {
            return None;
        }
        return Some(fail(
            &format!("No apm.yml found under {root}. Run ht config init first."),
            &[],
        ));
    }
    run_apply(call, ctx, &[])
}

/// `compile` (`handleCompileCommand`): `apply` with no selector.
pub(super) fn compile(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    if !call.operands.is_empty() {
        return Some(fail(
            "ht compile does not take a plugin selector. It reads repo-root apm.yml.",
            &["ht compile", "ht apply <plugin>"],
        ));
    }
    run_apply(call, ctx, &[])
}
