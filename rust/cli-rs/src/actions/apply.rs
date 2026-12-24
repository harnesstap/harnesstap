//! `apply` and `install` (`src/cli/commands/apply.ts`): the option checks, the destination line
//! and the refusal when there is nothing to apply. A project apply goes on in `apply_local.rs`,
//! `--global` in `profile.rs`; `install --mcp` adds a server to `apm.yml` first.

use std::path::Path;

use apm_rs::manifest::ManifestError;
use apm_rs::mcp_manifest::with_mcp_manifest_append;
use apm_rs::project_config::find_project_config;
use serde_json::Value;

use super::apply_local::{
    BOTH_VERSION_FLAGS, NOTHING_HINTS, NOTHING_TO_APPLY, Opts, Selectors, apply_local,
};
use super::harness::open;
use super::mcp::{undriven, undriven_lines};
use super::profile::apply_home;
use super::prompt::{Asked, left};
use super::resource::wizard;
use super::targets::resolve_user_path;
use super::{Ctx, Format, Printed, fail, opt_str, output_format};
use crate::commander::ActionCall;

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

/// Whether `resolveApplySelectorsFromProjectManifest` yields nothing: no `apm.yml`, or one with
/// no installables, no profile to pick and (unless a dry run) no environment to import.
fn manifest_has_no_selectors(root: &str, dry_run: bool) -> Result<bool, ManifestError> {
    let Some(found) = find_project_config(Path::new(root))? else {
        return Ok(true);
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
    Ok((dry_run || config.environments.is_empty())
        && !installables
        && !default_profile
        && config.profiles.len() != 1)
}

/// `handleApplyCommand(plugins, opts)`.
fn run_apply(call: &ActionCall, ctx: &Ctx, plugins: &[&str]) -> Option<Printed> {
    if let Some(message) = on_conflict_error(opt_str(call, "onConflict")) {
        return Some(fail(&message, &[]));
    }
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => return Some(printed),
    };
    let json = matches!(format, Format::Json);
    let mut out = Printed::styled();
    out.themed &= !json;
    let ended = |mut out: Printed, refusal: Printed| {
        out.stderr.push_str(&refusal.stderr);
        out.code = refusal.code;
        Some(out)
    };
    if flag(call, "global") {
        if !json {
            out.muted("→ machine home");
        }
        let usage = ["ht apply <plugin> --global"];
        return match plugins {
            [plugin] => apply_home(call, ctx, out, plugin),
            [] => ended(
                out,
                fail(
                    "Provide exactly one plugin name for --global apply.",
                    &usage,
                ),
            ),
            _ => ended(
                out,
                fail("Global apply accepts exactly one plugin.", &usage),
            ),
        };
    }
    let root = match project_root(call, ctx)? {
        Ok(root) => root,
        Err(printed) => return Some(printed),
    };
    if !json {
        out.muted(&format!("→ project {}", undriven(&root)));
    }
    let opts = Opts::from(call, format);
    if !plugins.is_empty() {
        if opts.both_version_flags {
            return ended(out, fail(BOTH_VERSION_FLAGS, &[]));
        }
        let selectors: Vec<String> = plugins.iter().map(|p| (*p).to_owned()).collect();
        return apply_local(ctx, out, &root, Selectors::Given(&selectors), &opts);
    }
    match manifest_has_no_selectors(&root, opts.dry_run) {
        Ok(true) => {}
        Ok(false) => return apply_local(ctx, out, &root, Selectors::Manifest, &opts),
        Err(e) => return ended(out, fail(&undriven_lines(&e.message), &[])),
    }
    if wizard(ctx, json) {
        let kind = super::ask::Kind::Plugin;
        match super::ask::pick(ctx, &kind, "Which plugin should be applied?")? {
            Asked::Left => return Some(left()),
            Asked::Answer(Some((_, name))) => {
                return apply_local(ctx, out, &root, Selectors::Given(&[name]), &opts);
            }
            Asked::Answer(None) => {}
        }
    }
    open(ctx.host)?;
    ended(out, fail(NOTHING_TO_APPLY, &NOTHING_HINTS))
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

/// `install` (`handleInstallCommand`): `apply` with no selector, once the server `--mcp` names
/// is in `apm.yml`. The file is put back when the apply fails.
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
        let dry_run = flag(call, "dryRun");
        let mut applied = None;
        let run = || {
            applied = run_apply(call, ctx, &[]);
            Ok(applied.as_ref().map_or(1, |out| i32::from(out.code)))
        };
        let added = with_mcp_manifest_append(Path::new(&root), registry_id, dry_run, run);
        let mut out = applied.unwrap_or_else(Printed::styled);
        let json = matches!(output_format(call), Ok(Format::Json));
        let id = undriven(registry_id);
        match added {
            Ok(true) if json || (out.code != 0 && !dry_run) => {}
            Ok(true) if dry_run => {
                out.info(&format!("Would add \"{id}\" to apm.yml dependencies.mcp."));
            }
            Ok(true) => out.info(&format!("Added \"{id}\" to apm.yml dependencies.mcp.")),
            Ok(false) => {}
            Err(ManifestError { message, .. }) => {
                let refusal = fail(&undriven_lines(&message), &[]);
                out.stderr.push_str(&refusal.stderr);
                out.code = refusal.code;
            }
        }
        return Some(out);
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
