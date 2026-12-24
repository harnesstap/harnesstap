//! `scan` (`handleScanCommand` in `src/cli/commands/project.ts`), on the `serializers_rs`
//! scanner: `scanPluginSource` with `persistPluginSourceScanResults`, and
//! `scanProjectWithPluginSource` with `persistMergedProjectScan`, then the project link.
//!
//! Every database write runs in one transaction, committed only once the output is built: a
//! hold or an error rolls it back. `--global` no longer installs a plugin source: it names the
//! command that does (ADR-033).

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use db_rs::connection::Db;

use emit_rs::js::truthy;
use harness_rs::project_identity::{
    ensure_project_for_root, find_project_for_root, move_to_origin, resolve_project_identity,
};
use harness_rs::scanner::detect_platforms;
use models_rs::SystemClock;
use models_rs::resource::ConflictPolicy;
use serde_json::{Map, Value, json};
use serializers_rs::plugin_source::{refusal, scan_plugin_source};
use serializers_rs::scan_persist::{
    PersistScanOptions, ScanConflict, persist_merged_project_scan,
    persist_plugin_source_scan_results,
};
use serializers_rs::scanner::{
    ScanResult, drop_harness_skills_duplicating_plugin_source, has_shared_project_resource_files,
    is_plugin_source_path, scan_project_with_plugin_source,
};

use super::audit::count;
use super::harness::{ctx as model_ctx, open};
use super::mcp::visible;
use super::pack::shell_quote;
use super::prompt::{self, Asked};
use super::targets::resolve_user_path;
use super::{
    Ctx, Format, Noted, Printed, fail, opt_str, output_format, print_json, theme, thrown, uncolored,
};
use crate::commander::ActionCall;
use ui_rs::Token;

/// `  · <type> <name>` for each resource (muted).
fn resource_lines(out: &mut Printed, resources: &[Value]) -> Option<()> {
    for r in resources {
        let field = |k: &str| r.get(k).and_then(Value::as_str);
        out.muted(&format!("  · {} {}", field("type")?, field("name")?));
    }
    Some(())
}

/// `theme.muted("[dry run] ")` (when dry) and `theme.success("✓ <name> · <n> resources")`.
fn verdict(out: &mut Printed, dry_run: bool, name: &str, n: usize) {
    let theme = theme();
    let prefix = if dry_run {
        theme.style(Token::Muted, "[dry run] ")
    } else {
        String::new()
    };
    out.log(&format!(
        "{prefix}{}",
        theme.style(
            Token::Success,
            &format!("✓ {name} · {}", count(n, "resource"))
        )
    ));
}

/// `printPluginScanDryRun` and the plugin lines after a persist (`ui.success`).
fn plugin_lines(out: &mut Printed, imports: &[Value], dry_run: bool) -> Option<()> {
    for import in imports {
        let resources = import.get("resources")?.as_array()?;
        let name = import.get("plugin_name")?.as_str()?;
        verdict(out, dry_run, name, resources.len());
        resource_lines(out, resources)?;
    }
    Some(())
}

/// `printProjectScanResults`.
fn project_lines(out: &mut Printed, results: &[ScanResult], counts: Option<&[(String, usize)]>) {
    for result in results.iter().filter(|r| !r.resources.is_empty()) {
        let n = match counts {
            None => result.resources.len(),
            Some(counts) => counts
                .iter()
                .find(|(id, _)| *id == result.platform_id)
                .map_or(result.resources.len(), |(_, n)| *n),
        };
        verdict(out, counts.is_none(), &result.platform_id, n);
        // Every resource the scan returned has a string type and name.
        let _ = resource_lines(out, &result.resources);
    }
}

fn values<T: serde::Serialize>(items: &[T]) -> Option<Value> {
    serde_json::to_value(items).ok()
}

/// `scan [path]`. A run that would be handed back ends with an error when a plugin source in the
/// folder leads out of its own folder (ADR-028).
pub(super) fn scan(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let arg = call.args.first().and_then(Value::as_str).unwrap_or(".");
    answer(call, ctx).or_else(|| source_refusal(ctx, arg))
}

/// The error of a run not answered whose folder `arg` holds a plugin source that leads out of its
/// own folder (ADR-028).
pub(super) fn source_refusal(ctx: &Ctx, arg: &str) -> Option<Printed> {
    let home = plugin_model_rs::claude_pins::resolve_home_root(&|name: &str| ctx.host.var(name));
    let root = resolve_user_path(arg, &home, &ctx.host.cwd()?);
    Some(thrown(&visible(&refusal(&root)?)))
}

fn answer(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    // The original opens the database first, so before each error it prints.
    let format = match output_format(call) {
        Ok(f) => f,
        Err(printed) => {
            open(host)?;
            return Some(printed);
        }
    };
    let opts = call.opts();
    let flag = |k: &str| opts.get(k).is_some_and(truthy);
    let (dry_run, global) = (flag("dryRun"), flag("global"));
    let harness = opt_str(call, "harness").filter(|s| !s.is_empty());
    let json = matches!(format, Format::Json);
    let arg = call.args.first().and_then(Value::as_str).unwrap_or(".");
    let cwd = host.cwd()?;
    let env = |name: &str| host.var(name);
    let home = plugin_model_rs::claude_pins::resolve_home_root(&env);
    let root = resolve_user_path(arg, &home, &cwd);
    if !Path::new(&root).exists() {
        open(host)?;
        return Some(fail(&format!("Directory not found: {arg}."), &[]));
    }
    let has_harness_signals =
        !detect_platforms(&root).is_empty() || has_shared_project_resource_files(&root).noted()?;
    let plugin_source = !has_harness_signals && is_plugin_source_path(&root);
    let error = if plugin_source && harness.is_some() && !global {
        Some("--harness without --global is not supported when scanning a plugin source")
    } else if !plugin_source && global {
        Some("--global is only supported when scanning a plugin source")
    } else {
        None
    };
    if let Some(message) = error {
        open(host)?;
        return Some(thrown(message));
    }
    if plugin_source {
        if dry_run {
            return plugin_dry_run(ctx, &root, json, global);
        }
        if global {
            let target =
                harness.map_or_else(String::new, |h| format!(" --harness {}", shell_quote(h)));
            return Some(fail(
                "A scan does not install into your global harness folders.",
                &[&format!(
                    "Run ht apply {} --global{target} to install it.",
                    shell_quote(arg)
                )],
            ));
        }
        return persist_plugin_source(ctx, &root, json);
    }
    if !has_harness_signals {
        open(host)?;
        let mut out = Printed::styled();
        out.warn(&format!(
            "No harness resources found in this directory ({root})."
        ));
        out.hint("If you need to scan your global harness configuration, use `ht init`.");
        return Some(out);
    }
    // JSON returns before the project link.
    let identity = (!dry_run && !json).then(|| resolve_project_identity(&cwd, &root));
    let namespace = opt_str(call, "namespace").unwrap_or("project");
    library(ctx, |db| {
        let model = model_ctx(db, &env);
        if dry_run {
            let (raw, plugin) = scan_project_with_plugin_source(&model, &root, harness).noted()?;
            let harness = drop_harness_skills_duplicating_plugin_source(raw, &plugin).noted()?;
            if json {
                return Some(print_json(
                    &json!({ "dry_run": true, "harness": values(&harness)?, "plugin": plugin }),
                ));
            }
            let mut out = Printed::styled();
            project_lines(&mut out, &harness, None);
            plugin_lines(&mut out, &plugin, true)?;
            return Some(out);
        }
        let policy = if flag("overwrite") {
            ConflictPolicy::Overwrite
        } else if flag("skipExisting") {
            ConflictPolicy::Skip
        } else {
            ConflictPolicy::Fail
        };
        // Before the transaction, inside which the library cannot be copied. A move that fails
        // leaves the project on its path, where it is found.
        if let Some(identity) = &identity {
            let _ = move_to_origin(&model, identity);
        }
        let persist = |policy| {
            persist_merged_project_scan(
                &model,
                &root,
                harness,
                PersistScanOptions {
                    conflict_policy: Some(policy),
                    namespace: Some(namespace),
                    origin_ref: Some(&root),
                },
            )
        };
        // Rolled back when dropped: on a hold or an error.
        let mut tx = db.conn.unchecked_transaction().noted()?;
        let mut merged = persist(policy).noted()?;
        if !json && !merged.harness.conflicts.is_empty() && matches!(policy, ConflictPolicy::Fail) {
            match conflict_choice(ctx, &merged.harness.conflicts) {
                None => {}
                Some(None) => {
                    return Some(thrown("Scan cancelled due to resource conflicts."));
                }
                Some(Some(policy)) => {
                    tx.rollback().noted()?;
                    tx = db.conn.unchecked_transaction().noted()?;
                    merged = persist(policy).noted()?;
                }
            }
        }
        let persisted = &merged.harness;
        let printed = if !persisted.conflicts.is_empty() {
            thrown(&format!(
                "{}. Use --overwrite or --skip-existing.",
                count(persisted.conflicts.len(), "resource conflict")
            ))
        } else if json {
            let counts: Map<String, Value> = persisted
                .imported_counts
                .iter()
                .map(|(id, n)| (id.clone(), json!(n)))
                .collect();
            print_json(&json!({
                "harness": {
                    "resources": values(&persisted.resources)?,
                    "resolved": values(&persisted.resolved)?,
                    "importedCounts": counts,
                    "conflicts": [],
                },
                "plugin": merged.scan_plugin,
            }))
        } else {
            let mut out = Printed::styled();
            project_lines(
                &mut out,
                &merged.scan_harness,
                Some(&persisted.imported_counts),
            );
            plugin_lines(&mut out, &merged.scan_plugin, false)?;
            let identity = identity.as_ref()?;
            let existing = find_project_for_root(&model, identity).noted()?;
            let name = ensure_project_for_root(&model, identity).noted()?.name;
            match existing {
                None => {
                    out.log("");
                    out.success(&format!("Project linked: {name}"));
                    out.hint("Enables apply snapshots, drift checks (status --check), history, and revert for this folder.");
                }
                Some(p) if db_rs::paths::posix_resolve(&cwd, &p.local_path) != root => {
                    out.hint(&format!("Updated local path for {name}."));
                }
                Some(_) => {}
            }
            out
        };
        tx.commit().noted()?;
        Some(Printed::after_progress(ctx, "Scanning...", printed))
    })
}

/// What to do with resources the library holds with other content: `None` when nobody can be
/// asked, `Some(None)` when the scan is cancelled.
fn conflict_choice(ctx: &Ctx, conflicts: &[ScanConflict]) -> Option<Option<ConflictPolicy>> {
    let names: Vec<String> = conflicts
        .iter()
        .map(|c| visible(&format!("{} {}", c.existing.resource_type, c.existing.name)))
        .collect();
    let question = format!(
        "The library has another version of {}. How should HarnessTap handle these conflicts?",
        names.join(", ")
    );
    let choices = [
        "Replace library copies",
        "Keep existing library copies",
        "Cancel scan",
    ];
    Some(
        match prompt::select(ctx, &question, &choices.map(String::from))? {
            Asked::Answer(0) => Some(ConflictPolicy::Overwrite),
            Asked::Answer(1) => Some(ConflictPolicy::Skip),
            _ => None,
        },
    )
}

/// Paths under `dir` (and `dir`), without following links.
fn entries(dir: &Path, out: &mut HashSet<PathBuf>) {
    if fs::symlink_metadata(dir).is_err() {
        return;
    }
    out.insert(dir.to_path_buf());
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            entries(&path, out);
        } else {
            out.insert(path);
        }
    }
}

/// Runs `work` on the opened library. A run it hands back (`None`) leaves the library as it
/// found it: the transaction `work` opens rolls back, and this removes the blobs
/// `upsertResource` wrote outside it, and the database (and its folder) when this run made it.
pub(super) fn library(ctx: &Ctx, work: impl FnOnce(&Db) -> Option<Printed>) -> Option<Printed> {
    let dir = PathBuf::from(db_rs::paths::harnesstap_dir(ctx));
    let db_path = db_rs::paths::db_path(ctx);
    let (had_dir, had_db) = (dir.exists(), Path::new(&db_path).exists());
    let blobs = dir.join("blobs");
    let mut before = HashSet::new();
    entries(&blobs, &mut before);
    let printed = open(ctx.host).and_then(|db| work(&db));
    if printed.is_none() {
        let mut after = HashSet::new();
        entries(&blobs, &mut after);
        let mut added: Vec<_> = after.difference(&before).collect();
        // Deepest first: a folder after what it holds.
        added.sort_by(|a, b| b.cmp(a));
        for path in added {
            let _ = fs::remove_file(path).or_else(|_| fs::remove_dir(path));
        }
        if !had_db {
            for suffix in ["", "-wal", "-shm", "-journal"] {
                let _ = fs::remove_file(format!("{db_path}{suffix}"));
            }
        }
        if !had_dir {
            let _ = fs::remove_dir(&dir);
        }
    }
    printed
}

/// `scan --dry-run` of a plugin source: `scanPluginSource`, nothing stored.
fn plugin_dry_run(ctx: &Ctx, root: &str, json: bool, global: bool) -> Option<Printed> {
    let imports = scan_plugin_source(root, &SystemClock).noted()?;
    open(ctx.host)?;
    let mut out = Printed::styled();
    if global {
        out.warn("--global is ignored with --dry-run");
    }
    if json {
        out.stdout
            .push_str(&print_json(&json!({ "dry_run": true, "imports": imports })).stdout);
        out.themed = global && uncolored();
    } else {
        plugin_lines(&mut out, &imports, true)?;
    }
    Some(out)
}

/// `scanAndPersistPluginSource` and its output.
fn persist_plugin_source(ctx: &Ctx, root: &str, json: bool) -> Option<Printed> {
    let imports = scan_plugin_source(root, &SystemClock).noted()?;
    let env = |name: &str| ctx.host.var(name);
    library(ctx, |db| {
        let tx = db.conn.unchecked_transaction().noted()?;
        let persisted =
            persist_plugin_source_scan_results(&model_ctx(db, &env), &imports).noted()?;
        let printed = if json {
            print_json(&json!({
                "imports": imports,
                "resources": values(&persisted.resources)?,
                "snapshots": values(&persisted.snapshots)?,
            }))
        } else {
            let mut out = Printed::styled();
            plugin_lines(&mut out, &imports, false)?;
            out
        };
        tx.commit().noted()?;
        Some(Printed::after_progress(ctx, "Scanning...", printed))
    })
}
