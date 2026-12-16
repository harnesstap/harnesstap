//! `mirror [path]` (`handleProjectSyncCommand` in `src/cli/commands/project.ts`, `syncProject`
//! in `services/project-sync.ts`) up to its refusals: a missing folder, an invalid
//! `--reference`, "No harnesses configured" and a reference with no resources. Before the last
//! two the original records the project (`ensureProjectForRoot`) and, with `--from`, its
//! harnesses; Rust makes the same writes in one transaction once the outcome is known. A
//! reference with resources (the rematerialization), a git-origin project, a scan error and an
//! invalid `--format` (thrown past the action) hand back.

use std::path::Path;

use emit_rs::js::truthy;
use harness_rs::project_identity::{
    Identity, ensure_project_for_root, find_project_for_root, resolve_project_identity,
};
use harness_rs::scanner::detect_platforms;
use models_rs::harness::{
    ProjectHarnessInput, get_harness_preference, get_project_harness_config,
    normalize_registered_harnesses, set_project_harness_config,
};
use serde_json::Value;
use serializers_rs::platform_serializers::get_platform_serializer;
use serializers_rs::scanner::has_plugin_source_layout;

use super::harness::{ctx as model_ctx, open};
use super::scan::library;
use super::targets::resolve_user_path;
use super::{Ctx, Format, Printed, fail, opt_str, output_format};
use crate::commander::ActionCall;

const NO_HARNESSES: &str = "No harnesses configured. Run ht harness project set or ht harness set.";

/// `AGENTS_REFERENCE_PLATFORMS`.
const AGENTS_PLATFORMS: [&str; 14] = [
    "codex",
    "cursor",
    "warp",
    "opencode",
    "copilot-cli",
    "gemini-cli",
    "cline",
    "roo",
    "continue",
    "goose",
    "trae",
    "openhands",
    "kiro",
    "pi",
];

/// `fail` after the database is opened, as the original does first.
fn refuse(ctx: &Ctx, message: &str) -> Option<Printed> {
    if !ctx.answers(false) {
        return None;
    }
    open(ctx.host)?;
    Some(fail(message, &[]))
}

/// Whether `scanPlatform(platform, root)` finds nothing; `None` when it finds something (the
/// resources the original would rematerialize) or fails.
fn empty_scan(platform: &str, root: &str) -> Option<()> {
    let found = get_platform_serializer(platform).ok()?.scan(root).ok()?;
    found.is_empty().then_some(())
}

/// The refusal of `resolveReferenceResources` when it finds no resources.
fn empty_reference(strategy: &str, from: &str, root: &str) -> Option<String> {
    let agents = || {
        let detected = detect_platforms(root);
        AGENTS_PLATFORMS.iter().any(|p| detected.contains(p))
    };
    let empty = format!(
        "Harness \"{from}\" has no on-disk resources in {root}. Try: ht mirror --reference plugin or ht scan . or ht harness project set --harnesses claude-code,cursor"
    );
    match strategy {
        "plugin" if !has_plugin_source_layout(root) => Some(format!(
            "No plugin-source resources found in {root}. Try: harnesstap scan ."
        )),
        "agents" if !agents() => Some(format!(
            "No AGENTS.md instruction resources found in {root}."
        )),
        "disk" => empty_scan(from, root).map(|()| empty),
        "auto" => {
            empty_scan(from, root)?;
            (!has_plugin_source_layout(root) && !agents()).then_some(empty)
        }
        _ => None,
    }
}

/// `mirror [path]`.
pub(super) fn mirror(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    let format = output_format(call).ok()?;
    let dry_run = call.opts().get("dryRun").is_some_and(truthy);
    // `createProgress` starts a spinner on a terminal.
    if matches!(format, Format::Human) && !dry_run && host.stdout_is_tty() {
        return None;
    }
    let arg = call.args.first().and_then(Value::as_str).unwrap_or(".");
    let cwd = host.cwd()?;
    let env = |name: &str| host.var(name);
    let home = plugin_model_rs::claude_pins::resolve_home_root(&env);
    let root = resolve_user_path(arg, &home, &cwd);
    if !Path::new(&root).exists() {
        return refuse(ctx, &format!("Directory not found: {arg}."));
    }
    // `parseReferenceStrategy`.
    let strategy = match opt_str(call, "reference") {
        None | Some("main" | "disk") => "disk",
        Some(s @ ("plugin" | "agents" | "auto")) => s,
        Some(other) => {
            return refuse(
                ctx,
                &format!(
                    "Invalid --reference value: {other}. Expected disk, plugin, agents, auto, or main (deprecated)."
                ),
            );
        }
    };
    // `opts.from ?? opts.forceShiftReference`: an empty one is kept, and refused.
    let from = opt_str(call, "from").or_else(|| opt_str(call, "forceShiftReference"));
    let identity = resolve_project_identity(&cwd, &root);
    if matches!(identity, Identity::Origin { .. }) {
        return None;
    }
    if !ctx.answers(false) {
        return None;
    }
    library(ctx, |db| {
        let model = model_ctx(db, &env);
        let current = match find_project_for_root(&model, &identity)?.ok()? {
            Some(project) => get_project_harness_config(&model, &project.id).ok()?,
            None => None,
        };
        let current_registered = current
            .as_ref()
            .map(|c| c.registered_harnesses.clone())
            .unwrap_or_default();
        // `resolveSyncHarnesses`, after `--from` is recorded.
        let shifted = from.filter(|f| !f.is_empty()).map(|f| {
            let mut list = vec![f.to_owned()];
            list.extend(current_registered.iter().cloned());
            normalize_registered_harnesses(&list)
        });
        let from_harness = match from {
            Some(f) => f.to_owned(),
            None => {
                let registered = match &current {
                    Some(c) => c.registered_harnesses.clone(),
                    None => match get_harness_preference(&model).ok()? {
                        Some(p) => p.registered_harnesses,
                        None => detect_platforms(&root)
                            .into_iter()
                            .map(str::to_owned)
                            .collect(),
                    },
                };
                normalize_registered_harnesses(&registered)
                    .into_iter()
                    .next()
                    .unwrap_or_default()
            }
        };
        let message = if from_harness.is_empty() {
            NO_HARNESSES.to_owned()
        } else {
            empty_reference(strategy, &from_harness, &root)?
        };
        let tx = db.conn.unchecked_transaction().ok()?;
        let project = ensure_project_for_root(&model, &identity)?.ok()?;
        if let Some(registered) = &shifted {
            set_project_harness_config(
                &model,
                &ProjectHarnessInput {
                    project_id: &project.id,
                    registered_harnesses: registered,
                    materialization_strategy: current
                        .as_ref()
                        .map(|c| c.materialization_strategy.as_str()),
                    cursor_skill_mode: current
                        .as_ref()
                        .and_then(|c| c.cursor_skill_mode.as_deref()),
                },
            )
            .ok()?;
        }
        tx.commit().ok()?;
        Some(fail(&message, &[]))
    })
}
