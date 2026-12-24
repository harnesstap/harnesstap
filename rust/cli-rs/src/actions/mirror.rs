//! `mirror [path]` (`handleProjectSyncCommand` in `src/cli/commands/project.ts`, `syncProject`
//! in `services/project-sync.ts`): the reference harness's files on disk, read into resources
//! and written again for the other registered harnesses, as links or copies.
//!
//! The database rows (project, `--from`, snapshot) are one transaction, rolled back when the run
//! hands back; [`serializers_rs::mirror`] checks every file before it commits, and nothing hands
//! back once a file may be written. A scan error, a project to move to its git origin, a refusal
//! the original leaves its spinner running for, and an invalid `--format` (thrown past the
//! action) hand back, unless a path leads out of the project: that ends with an error (ADR-027).

use std::cell::Cell;
use std::fs;
use std::path::Path;

use emit_rs::js::truthy;
use fs_layer_rs::capture::{
    CaptureInput, Encoding, GeneratedFile, GeneratedPlatform, capture_managed_snapshot_state,
};
use harness_rs::project_identity::{
    ensure_project_for_root, move_to_origin, resolve_project_identity,
};
use harness_rs::resource_union::{main_scan_lacks_plugin_skills, merge_reference_resource_inputs};
use harness_rs::scanner::detect_platforms;
use models_rs::SystemClock;
use models_rs::harness::{
    ProjectHarnessInput, get_harness_preference, get_project_harness_config,
    normalize_registered_harnesses, set_project_harness_config,
};
use models_rs::snapshot::create_snapshot;
use serde_json::{Map, Value, json};
use serializers_rs::HELD_PREFIX;
use serializers_rs::applier::{ApplyResult, GenerateFilesOptions, generate_files};
use serializers_rs::mirror::{
    AliasPlan, harness_path_outside, plan_alias_writes, read_from_outside, write_alias_files,
};
use serializers_rs::plugin_source::{is_refused, scan_plugin_source_for_merge};
use serializers_rs::scanner::{has_plugin_source_layout, scan_platform};
use ui_rs::theme::Token;

use super::audit::count;
use super::harness::{ctx as model_ctx, open};
use super::mcp::visible;
use super::scan::library;
use super::targets::resolve_user_path;
use super::{Ctx, Format, Printed, fail, opt_str, output_format, print_json, theme, uncolored};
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

/// What a step found, or the message to fail with.
type Found<T> = Result<T, String>;

/// `toSyncResources`.
fn sync_resources(inputs: Vec<Value>) -> Option<Vec<Value>> {
    let or_default = |r: &Map<String, Value>, key: &str, default: &str| match r.get(key) {
        None | Some(Value::Null) => json!(default),
        Some(value) => value.clone(),
    };
    inputs
        .into_iter()
        .map(|input| {
            let Value::Object(mut r) = input else {
                return None;
            };
            let id = format!(
                "sync:{}:{}",
                r.get("type")?.as_str()?,
                r.get("name")?.as_str()?
            );
            r.insert("id".into(), json!(id));
            for (key, default) in [
                ("namespace", ""),
                ("origin_kind", "manual"),
                ("origin_ref", ""),
                ("content_hash", ""),
                ("content_blob_ref", ""),
            ] {
                let value = or_default(&r, key, default);
                r.insert(key.into(), value);
            }
            r.insert("created_at".into(), json!(""));
            r.insert("updated_at".into(), json!(""));
            Some(Value::Object(r))
        })
        .collect()
}

/// What a scan found; `None` on an error, noted in `held` when it is a hold or a refusal: files that are not
/// read, as when they lead out of the project.
fn scanned<T>(result: Result<T, String>, held: &Cell<bool>) -> Option<T> {
    result
        .map_err(|message| {
            held.set(held.get() || message.starts_with(HELD_PREFIX) || is_refused(&message))
        })
        .ok()
}

/// `scanPluginReferenceResources`; `None` on an error.
fn plugin_resources(root: &str, held: &Cell<bool>) -> Option<Vec<Value>> {
    if !has_plugin_source_layout(root) {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    for import in scanned(scan_plugin_source_for_merge(root, &SystemClock), held)? {
        out.extend(import.get("resources")?.as_array()?.iter().cloned());
    }
    Some(out)
}

/// `scanAgentsReferenceResources`; `None` on an error.
fn agents_resources(model: &models_rs::Ctx, root: &str, held: &Cell<bool>) -> Option<Vec<Value>> {
    let detected = detect_platforms(root);
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for platform in AGENTS_PLATFORMS.iter().filter(|p| detected.contains(p)) {
        for resource in scanned(scan_platform(model, platform, root), held)?.resources {
            let field = |key: &str| resource.get(key).and_then(Value::as_str).unwrap_or("");
            let key = format!("{}:{}:{}", field("type"), field("name"), field("namespace"));
            if seen.insert(key) {
                out.push(resource);
            }
        }
    }
    Some(out)
}

/// `resolveReferenceResources`: the resources, or the message when there are none. `None` when a
/// scan fails.
fn reference_resources(
    model: &models_rs::Ctx,
    strategy: &str,
    from: &str,
    root: &str,
    held: &Cell<bool>,
) -> Option<Found<Vec<Value>>> {
    let or_empty = |found: Vec<Value>, message: String| -> Option<Found<Vec<Value>>> {
        match found.is_empty() {
            true => Some(Err(message)),
            false => sync_resources(found).map(Ok),
        }
    };
    match strategy {
        "plugin" => {
            return or_empty(
                plugin_resources(root, held)?,
                format!("No plugin-source resources found in {root}. Try: harnesstap scan ."),
            );
        }
        "agents" => {
            return or_empty(
                agents_resources(model, root, held)?,
                format!("No AGENTS.md instruction resources found in {root}."),
            );
        }
        _ => {}
    }
    let mut found = scanned(scan_platform(model, from, root), held)?.resources;
    if strategy == "auto" {
        if found.is_empty() {
            found = plugin_resources(root, held)?;
            if found.is_empty() {
                found = agents_resources(model, root, held)?;
            }
        } else {
            let plugin = plugin_resources(root, held)?;
            if main_scan_lacks_plugin_skills(&found, &plugin) {
                found = merge_reference_resource_inputs(&found, &plugin);
            }
        }
    }
    or_empty(
        found,
        format!(
            "Harness \"{from}\" has no on-disk resources in {root}. Try: ht mirror --reference plugin or ht scan . or ht harness project set --harnesses claude-code,cursor"
        ),
    )
}

/// A file only one harness reads: (harness, path, category, message).
type Surface = (&'static str, String, &'static str, &'static str);

/// `readdirSync(dir)`, or nothing.
fn file_names(dir: &str) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .map(|entries| entries.flatten().map(|e| e.file_name()).collect())
        .unwrap_or_default();
    names.sort();
    names
        .iter()
        .map(|n| n.to_string_lossy().into_owned())
        .collect()
}

/// `detectHarnessSurfaces`; `None` on an `opencode.json` only `JSON.parse` reads.
fn harness_surfaces(root: &str) -> Option<Vec<Surface>> {
    const OPENCODE: &str =
        "OpenCode server plugins must stay registered in opencode.json on OpenCode.";
    let opencode = |path: String| ("opencode", path, "opencode-server-plugin", OPENCODE);
    let is_plugin_file = |name: &str| name.ends_with(".mjs") || name.ends_with(".js");
    let mut surfaces: Vec<Surface> = file_names(&format!("{root}/.opencode/plugins"))
        .into_iter()
        .filter(|name| is_plugin_file(name))
        .map(|name| opencode(format!(".opencode/plugins/{name}")))
        .collect();
    if let Ok(bytes) = fs::read(format!("{root}/opencode.json")) {
        let text = String::from_utf8_lossy(&bytes);
        if js_json_rs::only_json_parse_reads(&text) {
            return None;
        }
        let config: Value = serde_json::from_str(&text).unwrap_or_default();
        for entry in config["plugin"].as_array().into_iter().flatten() {
            let Some(entry) = entry.as_str() else {
                continue;
            };
            if !(is_plugin_file(entry)
                || entry.contains('@')
                || entry.contains("git+")
                || entry.starts_with('.'))
            {
                continue;
            }
            let path = entry.strip_prefix("./").unwrap_or(entry);
            if !surfaces.iter().any(|s| s.1 == path) {
                surfaces.push(opencode(path.to_owned()));
            }
        }
    }
    if Path::new(&format!("{root}/pi-extension")).exists() {
        surfaces.push((
            "pi",
            "pi-extension/".to_owned(),
            "pi-extension",
            "Pi extensions install through the Pi CLI, not mirror.",
        ));
    }
    if Path::new(&format!("{root}/gemini-extension.json")).exists() {
        surfaces.push((
            "gemini-cli",
            "gemini-extension.json".to_owned(),
            "gemini-extension",
            "Gemini extension manifests apply to Gemini CLI and Antigravity only.",
        ));
    }
    for name in file_names(&format!("{root}/hooks")) {
        if name.contains("statusline") {
            surfaces.push((
                "claude-code",
                format!("hooks/{name}"),
                "statusline-hook",
                "Statusline hooks are host-specific terminal integrations.",
            ));
        }
    }
    Some(surfaces)
}

/// `mirrorSurfaceWarnings`: each warning as JSON, and its line.
fn surface_warnings(surfaces: &[Surface], aliases: &[String]) -> Vec<(Value, String)> {
    surfaces
        .iter()
        .filter_map(|(harness, path, category, message)| {
            let missing: Vec<&str> = aliases
                .iter()
                .map(String::as_str)
                .filter(|a| a != harness)
                .collect();
            if missing.is_empty() {
                return None;
            }
            let line = format!(
                "{harness} surface {} is not rematerialized to {}: {message}",
                visible(path),
                visible(&missing.join(", "))
            );
            let value = json!({
                "harness": harness,
                "path": path,
                "category": category,
                "message": message,
                "alias_harnesses": missing,
            });
            Some((value, line))
        })
        .collect()
}

fn generated_platform(result: &ApplyResult) -> Option<GeneratedPlatform> {
    let files = result.files.iter().map(|f| {
        Some(GeneratedFile {
            path: f.get("path")?.as_str()?.to_owned(),
            content: f.get("content").and_then(Value::as_str).map(str::to_owned),
            encoding: match f.get("encoding").and_then(Value::as_str) {
                None => None,
                Some("utf8" | "utf-8") => Some(Encoding::Utf8),
                Some("base64") => Some(Encoding::Base64),
                Some(_) => return None,
            },
        })
    });
    Some(GeneratedPlatform {
        platform_id: result.platform_id.clone(),
        files: files.collect::<Option<_>>()?,
    })
}

/// The project folder: as given, and resolved.
fn project_root<'a>(call: &'a ActionCall, ctx: &Ctx) -> Option<(&'a str, String)> {
    let arg = call.args.first().and_then(Value::as_str).unwrap_or(".");
    let home = plugin_model_rs::claude_pins::resolve_home_root(&|name: &str| ctx.host.var(name));
    Some((arg, resolve_user_path(arg, &home, &ctx.host.cwd()?)))
}

/// `mirror [path]`. A run that cannot be answered ends with an error, not a hand-back, when a
/// path leads out of the project (ADR-027).
pub(super) fn mirror(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    // An invalid format ends the original before it reads the project.
    let json_out = matches!(output_format(call).ok()?, Format::Json);
    let checks = Checks::default();
    let printed = answer(call, ctx, json_out, &checks);
    if printed.is_some() || checks.ends_without_writing.get() {
        return printed;
    }
    let (_, root) = project_root(call, ctx)?;
    let message = match harness_path_outside(&root) {
        Some(path) => format!("Cannot mirror: {path} leads outside the project."),
        None => {
            // A run held before its scan has not noted anything yet.
            if matches!(opt_str(call, "reference"), Some("plugin" | "auto")) {
                let _ = plugin_resources(&root, &checks.held);
            }
            if !checks.held.get() {
                return None;
            }
            "Cannot mirror: a harness file cannot be read, or leads outside the project.".to_owned()
        }
    };
    let dry_run = call.opts().get("dryRun").is_some_and(truthy);
    let plain = json_out || dry_run || !ctx.draws_progress() || !ctx.answers(uncolored());
    Some(failed(ctx, plain, &message))
}

/// What [`answer`] notes for the run it hands back.
#[derive(Default)]
struct Checks {
    /// A scan was held.
    held: Cell<bool>,
    /// The original refuses this run too.
    ends_without_writing: Cell<bool>,
}

fn answer(call: &ActionCall, ctx: &Ctx, json_out: bool, checks: &Checks) -> Option<Printed> {
    let host = ctx.host;
    let dry_run = call.opts().get("dryRun").is_some_and(truthy);
    let cwd = host.cwd()?;
    let env = |name: &str| host.var(name);
    let (arg, root) = project_root(call, ctx)?;
    if !Path::new(&root).exists() {
        checks.ends_without_writing.set(true);
        return refuse(ctx, &format!("Directory not found: {arg}."));
    }
    // `parseReferenceStrategy`.
    let strategy = match opt_str(call, "reference") {
        None | Some("main" | "disk") => "disk",
        Some(s @ ("plugin" | "agents" | "auto")) => s,
        Some(other) => {
            checks.ends_without_writing.set(true);
            return refuse(
                ctx,
                &format!(
                    "Invalid --reference value: {other}. Expected disk, plugin, agents, auto, or main (deprecated)."
                ),
            );
        }
    };
    // `createProgress` starts a spinner on a terminal.
    let spins = !json_out && !dry_run && host.stdout_is_tty();
    if spins && !ctx.draws_progress() {
        return None;
    }
    // `opts.from ?? opts.forceShiftReference`: an empty one is kept, and refused.
    let from = opt_str(call, "from").or_else(|| opt_str(call, "forceShiftReference"));
    let identity = resolve_project_identity(&cwd, &root);
    if !ctx.answers(false) {
        return None;
    }
    library(ctx, |db| {
        let model = model_ctx(db, &env);
        // A move that fails leaves the project on its path, where it is found.
        let _ = move_to_origin(&model, &identity);
        // Rolled back when this returns before the commit.
        let tx = db.conn.unchecked_transaction().ok()?;
        let project = ensure_project_for_root(&model, &identity).ok()?;
        if let Some(from) = from.filter(|f| !f.is_empty()) {
            let current = get_project_harness_config(&model, &project.id).ok()?;
            let mut registered = vec![from.to_owned()];
            registered.extend(
                current
                    .iter()
                    .flat_map(|c| c.registered_harnesses.iter().cloned()),
            );
            set_project_harness_config(
                &model,
                &ProjectHarnessInput {
                    project_id: &project.id,
                    registered_harnesses: &normalize_registered_harnesses(&registered),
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
        // A refusal the original also gives; on a terminal it leaves its spinner running.
        let refused = |message: &str| {
            if spins {
                checks.ends_without_writing.set(true);
                return None;
            }
            Some(fail(message, &[]))
        };

        // `resolveSyncHarnesses`.
        let config = get_project_harness_config(&model, &project.id).ok()?;
        let detected = || -> Vec<String> {
            detect_platforms(&root)
                .into_iter()
                .map(str::to_owned)
                .collect()
        };
        let mut registered: Vec<String> = from
            .filter(|f| !f.is_empty())
            .map(str::to_owned)
            .into_iter()
            .collect();
        registered.extend(match &config {
            Some(c) => c.registered_harnesses.clone(),
            None => match get_harness_preference(&model).ok()? {
                Some(p) => p.registered_harnesses,
                None => detected(),
            },
        });
        let mut registered = normalize_registered_harnesses(&registered);
        let from_harness = from
            .map(str::to_owned)
            .or_else(|| registered.first().cloned())
            .unwrap_or_default();
        if from_harness.is_empty() {
            let printed = refused(NO_HARNESSES)?;
            tx.commit().ok()?;
            return Some(printed);
        }
        if registered.is_empty() {
            registered.push(from_harness.clone());
        }

        let resources =
            match reference_resources(&model, strategy, &from_harness, &root, &checks.held)? {
                Ok(resources) => resources,
                Err(message) => {
                    let printed = refused(&message)?;
                    tx.commit().ok()?;
                    return Some(printed);
                }
            };
        // Past here the output is themed.
        if !ctx.answers(!json_out && uncolored()) {
            return None;
        }
        let others = |list: &[String]| -> Vec<String> {
            list.iter()
                .filter(|id| **id != from_harness)
                .cloned()
                .collect()
        };
        let mut aliases = others(&registered);
        if aliases.is_empty() {
            aliases = others(&detected());
        }
        let cursor_skill_mode = config.as_ref().and_then(|c| c.cursor_skill_mode.as_deref());
        let options = GenerateFilesOptions {
            skill_cursor_mode: cursor_skill_mode,
            cwd: Some(&cwd),
            ..Default::default()
        };
        let main = generate_files(
            &model,
            &resources,
            std::slice::from_ref(&from_harness),
            &root,
            &options,
        )
        .ok()?;
        let alias_results = match aliases.is_empty() {
            true => Vec::new(),
            false => generate_files(&model, &resources, &aliases, &root, &options).ok()?,
        };
        let warnings = surface_warnings(&harness_surfaces(&root)?, &aliases);
        let materialization = config
            .as_ref()
            .map_or("symlink-preferred", |c| c.materialization_strategy.as_str());

        let mut out = Printed::styled();
        let mut synced: Vec<&str> = Vec::new();
        let files_written;
        if dry_run {
            tx.commit().ok()?;
            let all = || main.iter().chain(&alias_results);
            synced.extend(all().map(|r| r.platform_id.as_str()));
            files_written = all().map(|r| r.files.len()).sum();
        } else {
            let alias_files: Vec<Value> = alias_results
                .iter()
                .flat_map(|r| r.files.iter().cloned())
                .collect();
            let main_files = main.first().map_or(&[][..], |r| &r.files);
            let links = materialization == "symlink-preferred";
            // An error here is a hold: nothing is written.
            let plan =
                match plan_alias_writes(&model, &root, main_files, &alias_files, links).ok()? {
                    AliasPlan::Ready(plan) => plan,
                    AliasPlan::Refused(message) => {
                        tx.commit().ok()?;
                        return Some(failed(ctx, json_out, &message));
                    }
                };
            // Content from outside the project may be linked to, not copied into it.
            for resource in resources.iter().filter(|r| read_from_outside(&root, r)) {
                let one = std::slice::from_ref(resource);
                let copied = generate_files(&model, one, &aliases, &root, &options)
                    .ok()?
                    .iter()
                    .flat_map(|r| &r.files)
                    .filter_map(|f| f.get("path")?.as_str())
                    .any(|path| plan.copies(path));
                if copied {
                    let source = resource.get("source").and_then(Value::as_str);
                    let message = format!(
                        "Refusing to copy {}: it leads outside the project.",
                        source.unwrap_or("a resource")
                    );
                    tx.commit().ok()?;
                    return Some(failed(ctx, json_out, &message));
                }
            }
            let generated: Vec<GeneratedPlatform> = main
                .iter()
                .chain(&alias_results)
                .map(generated_platform)
                .collect::<Option<_>>()?;
            let state = capture_managed_snapshot_state(&CaptureInput {
                root_path: &root,
                resources: Some(resources.clone()),
                generated: &generated,
                ..Default::default()
            });
            let label = format!("Before mirror ({from_harness})");
            create_snapshot(&model, &project.id, &label, &state).ok()?;
            tx.commit().ok()?;
            // The files. Nothing hands back from here on.
            let progress = match json_out {
                true => super::Progress::Off,
                false => out.progress(ctx, "Syncing..."),
            };
            let mut kept = Vec::new();
            let written = write_alias_files(&model, &plan, &mut kept);
            for line in &kept {
                out.warn_above(&progress, &visible(line));
            }
            synced.extend(alias_results.iter().map(|r| r.platform_id.as_str()));
            files_written = match written {
                Ok(n) => n,
                Err(message) => {
                    out.stop(progress);
                    let failure = fail(&visible(&message), &[]);
                    out.stderr.push_str(&failure.stderr);
                    out.code = failure.code;
                    return Some(out);
                }
            };
            if !json_out {
                let verdict = verdict(&synced, &from_harness, files_written);
                out.succeed(ctx, progress, &verdict);
                for (_, line) in &warnings {
                    out.warn(line);
                }
            }
        }
        if json_out {
            let mut result = Map::new();
            result.insert("registered_harnesses".into(), json!(registered));
            result.insert("from_harness".into(), json!(from_harness));
            result.insert("materialization_strategy".into(), json!(materialization));
            if let Some(mode) = cursor_skill_mode {
                result.insert("cursor_skill_mode".into(), json!(mode));
            }
            result.insert("platforms_synced".into(), json!(synced));
            result.insert("files_written".into(), json!(files_written));
            let values: Vec<Value> = warnings.into_iter().map(|(value, _)| value).collect();
            result.insert("surface_warnings".into(), json!(values));
            let mut printed = print_json(&Value::Object(result));
            printed.stderr = out.stderr;
            return Some(printed);
        }
        // Printed again after a run, as the original does.
        for (_, line) in &warnings {
            out.warn(line);
        }
        if dry_run {
            let verdict = verdict(&synced, &from_harness, files_written);
            out.log(&format!(
                "{}{}",
                theme().style(Token::Muted, "[dry run] "),
                theme().style(Token::Success, &format!("\u{2713} {verdict}"))
            ));
        }
        Some(out)
    })
}

/// `Synced <harnesses> from <harness> · <n> files`.
fn verdict(synced: &[&str], from: &str, files: usize) -> String {
    let list = match synced.is_empty() {
        true => "(none)".to_owned(),
        false => visible(&synced.join(", ")),
    };
    format!(
        "Synced {list} from {} \u{b7} {}",
        visible(from),
        count(files, "file")
    )
}

/// A refusal only Rust gives, after the progress line.
fn failed(ctx: &Ctx, json_out: bool, message: &str) -> Printed {
    let printed = fail(&visible(message), &[]);
    match json_out {
        true => printed,
        false => Printed::after_progress(ctx, "Syncing...", printed),
    }
}
