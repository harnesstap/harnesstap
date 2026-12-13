//! `targets` (`handleTargetsCommand` in `src/cli/commands/compile.ts`), on
//! `apm_rs::targets` with `resolveProjectCompileTargets` (`services/compile-apm.ts`) and
//! `collectApplyPreferenceHarnesses` (`services/harness-targets.ts`) inline. Opening the
//! database creates it, so the run hands back before that unless Rust prints the outcome.
//! A human table on a TTY is sized to the terminal: the original prints it.

use std::path::Path;

use apm_rs::project_config::find_project_config;
use apm_rs::targets::{
    ResolveCompileTargetsInput, TargetError, assert_supported_harness_targets, preview_apm_targets,
    resolve_compile_targets, unique_harness_targets,
};
use models_rs::harness::{
    get_harness_preference, get_project_harness_config, normalize_registered_harnesses,
};
use models_rs::project::get_project_by_local_path;
use models_rs::{Ctx, SystemClock, UlidIds};
use serde_json::{Value, json};

use super::table::render_table;
use super::{Format, Printed, Shown, fail, opt_str, output_format, print_json, thrown, uncolored};
use crate::Host;
use crate::commander::ActionCall;

/// `resolveUserPath(arg, { mustExist: true })` against `cwd`.
pub(super) fn resolve_user_path(arg: &str, home: &str, cwd: &str) -> String {
    let trimmed = emit_rs::js::trim(arg);
    let expanded = if trimmed == "~" {
        home.to_owned()
    } else if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        // `join(home, rest)`: a `rest` that starts with `/` stays under HOME (`~//tmp`).
        format!("{home}/{rest}")
    } else {
        trimmed.to_owned()
    };
    db_rs::paths::posix_resolve(cwd, &expanded)
}

/// `collectApplyPreferenceHarnesses`: the project's harnesses, else the global preference.
pub(crate) fn preference_harnesses(
    ctx: &Ctx,
    cwd: &str,
    root: &str,
) -> Result<Vec<String>, String> {
    let config = match get_project_by_local_path(ctx, cwd, root)? {
        Some(project) => get_project_harness_config(ctx, &project.id)?,
        None => None,
    };
    let registered = match config {
        Some(c) => c.registered_harnesses,
        None => match get_harness_preference(ctx)? {
            Some(p) => p.registered_harnesses,
            None => return Ok(Vec::new()),
        },
    };
    let registered = normalize_registered_harnesses(&registered);
    assert_supported_harness_targets(&registered).map_err(|e| e.message().to_owned())?;
    Ok(registered)
}

/// `targets`.
pub(super) fn targets(call: &ActionCall, host: &dyn Host, shown: Shown) -> Option<Printed> {
    let cwd = host.cwd()?;
    let env = |name: &str| host.var(name);
    let arg = opt_str(call, "project").unwrap_or(".");
    let home = plugin_model_rs::claude_pins::resolve_home_root(&env);
    let root = resolve_user_path(arg, &home, &cwd);
    if !Path::new(&root).exists() {
        return Some(fail(&format!("Directory not found: {arg}."), &[]));
    }
    let json_flag = call.opts().get("json").is_some_and(emit_rs::js::truthy);
    let format = if json_flag {
        Format::Json
    } else {
        match output_format(call) {
            Ok(f) => f,
            Err(printed) => return Some(printed),
        }
    };
    let human = matches!(format, Format::Human);
    if (human && host.stdout_is_tty()) || !shown(0, human && uncolored()) {
        return None;
    }

    let manifest = match find_project_config(Path::new(&root)) {
        Ok(m) => m,
        Err(e) => return super::config::faithful(&e).then(|| thrown(&e.message)),
    };
    let db = db_rs::connection::open(&env).ok()?;
    let ctx = Ctx {
        db: &db,
        env: &env,
        clock: &SystemClock,
        ids: &UlidIds,
    };
    let preference = match preference_harnesses(&ctx, &cwd, &root) {
        Ok(p) => p,
        Err(message) => return Some(thrown(&message)),
    };
    let fallback: Vec<String> = harness_rs::scanner::detect_platforms(&root)
        .into_iter()
        .map(str::to_owned)
        .collect();
    let resolved = match resolve_compile_targets(&ResolveCompileTargetsInput {
        project_root: root,
        manifest_harness_targets: manifest
            .map(|m| m.harness_targets)
            .filter(|t| !t.is_empty()),
        preference_harnesses: Some(preference),
        fallback_harnesses: Some(unique_harness_targets(&fallback)),
        ..Default::default()
    }) {
        Ok(r) => r,
        Err(TargetError::Flag(m)) => {
            let mut printed = thrown(&m);
            printed.code = 2;
            return Some(printed);
        }
        Err(TargetError::Unsupported(m)) => return Some(thrown(&m)),
    };
    let rows = preview_apm_targets(
        &resolved,
        call.opts().get("all").is_some_and(emit_rs::js::truthy),
    );

    if let Format::Json = format {
        return Some(print_json(&json!({
            "source": resolved.source,
            "resolved": resolved.canonical_targets,
            "harnesses": resolved.harness_targets,
            "warnings": resolved.warnings,
            "targets": serde_json::to_value(&rows).unwrap_or(Value::Null),
        })));
    }
    let mut out = Printed::styled();
    for warning in &resolved.warnings {
        out.warn(warning);
    }
    let cells: Vec<[String; 4]> = rows
        .into_iter()
        .map(|r| [r.target, r.status.to_owned(), r.source, r.deploy_dir])
        .collect();
    out.stdout.push_str(&render_table(
        [
            ("TARGET", 14),
            ("STATUS", 10),
            ("SOURCE", 36),
            ("DEPLOY DIR", 12),
        ],
        &cells,
        None,
        "",
    ));
    if matches!(resolved.source, apm_rs::targets::Source::Empty) {
        out.info(
            "No target is active. Declare targets: in apm.yml or add a harness config directory.",
        );
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::resolve_user_path;

    #[test]
    fn tilde_paths_join_home_like_node() {
        let r = |a: &str| resolve_user_path(a, "/home/u", "/w");
        assert_eq!(r("~"), "/home/u");
        assert_eq!(r("~/"), "/home/u");
        assert_eq!(r("~/a/../b"), "/home/u/b");
        assert_eq!(r("~//tmp"), "/home/u/tmp");
        assert_eq!(r("~\\x"), "/home/u/x");
        assert_eq!(r("/abs"), "/abs");
        assert_eq!(r("rel"), "/w/rel");
    }
}
