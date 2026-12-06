//! `init` (`handleInitCommand` in `src/cli/commands/init.ts`): `bootstrapLocalLibrary`
//! (`ensureDefaultEnvironment`, `scanAndPersistHomeDefaults`, `seedDefaultProfileFromLibrary`),
//! the harness selection without the prompt, and `listResourceTrackedDirectories`
//! (`services/resource-tracked-directories.ts`) with its table.
//!
//! Every database write runs in one transaction, committed once the output is built; the two
//! pointer files are written just before. Handed back: a TTY (the wizard and the completion and
//! catalog prompts), colored output, the legacy `default` profile rename, a held home scan, and
//! a table with text other than printable ASCII.

use std::path::Path;

use db_rs::connection::Db;
use emit_rs::js::{trim, truthy};
use harness_rs::scanner::{configured_paths, detect_platforms};
use harness_rs::{SelectionInput, parse_harness_list, resolve_harness_selection};
use models_rs::harness::{get_harness_preference, set_harness_preference};
use models_rs::resource::{ConflictPolicy, ListFilters, list_resources};
use serde_json::{Value, json};
use serializers_rs::scan_persist::{
    PersistScanOptions, persist_scan_results, reconcile_local_snapshot_scan,
};
use serializers_rs::scanner::{
    ScanResult, detect_home_platforms, resolve_configured_path, scan_home_defaults,
};

use super::config::{read_name_file, write_name_file};
use super::harness::{ctx as model_ctx, render_table};
use super::scan::library;
use super::table::printable;
use super::{Ctx, Format, Printed, opt_str, output_format, print_json, thrown};
use crate::commander::ActionCall;

const GLOBAL_DEFAULT_PROFILE_NAME: &str = "global default";
const LEGACY_DEFAULT_PROFILE_NAME: &str = "default";
const PROFILE_PLUGIN_TAG: &str = "profile";
const TRACKED_DIRECTORIES_FILE: &str = "resource-tracked-directories.json";

/// `ResourceTrackedFolderEntry`.
struct Folder {
    path: String,
    label: String,
    platform_ids: Vec<String>,
}

/// `foldersFromConfiguredPaths`: the top-level folder under `root` of each configured path
/// that exists, with the harnesses that point into it, by label in `localeCompare` order.
fn folders(root: &str, configured: &[(String, String)]) -> Vec<Folder> {
    let mut out: Vec<Folder> = Vec::new();
    for (path, platform_id) in configured {
        let absolute = resolve_configured_path(root, path);
        if !Path::new(&absolute).exists() {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&absolute) else {
            continue;
        };
        let target = if meta.is_dir() {
            absolute
        } else {
            dirname(&absolute)
        };
        let rel = apm_rs::path_containment::posix_relative(root, &target);
        if rel.is_empty() || rel == "." || rel.starts_with("..") {
            continue;
        }
        let Some(first) = rel.split(['/', '\\']).next().filter(|f| !f.is_empty()) else {
            continue;
        };
        let top = db_rs::paths::posix_join(&[root, first]);
        if let Some(existing) = out.iter_mut().find(|f| f.path == top) {
            if !existing.platform_ids.contains(platform_id) {
                existing.platform_ids.push(platform_id.clone());
            }
            continue;
        }
        let base = basename(&top);
        out.push(Folder {
            label: if base.is_empty() { top.clone() } else { base },
            path: top,
            platform_ids: vec![platform_id.clone()],
        });
    }
    out.sort_by(|a, b| collate_rs::locale_compare(&a.label, &b.label));
    out
}

/// `path.dirname` of a normalized absolute path.
fn dirname(path: &str) -> String {
    Path::new(path)
        .parent()
        .map_or_else(|| path.to_owned(), |p| p.to_string_lossy().into_owned())
}

/// `path.basename` of a normalized absolute path (`""` for `/`).
fn basename(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `projectResourceFolders`: every harness's project paths.
fn project_folders(root: &str) -> Vec<Folder> {
    let configured: Vec<(String, String)> = platforms_rs::get_all_platforms()
        .iter()
        .flat_map(|p| {
            configured_paths(&p.project_paths)
                .into_iter()
                .map(|path| (path.to_owned(), p.id.to_owned()))
        })
        .collect();
    folders(root, &configured)
}

/// A `ResourceTrackedDirectoryEntry`.
struct Tracked {
    path: String,
    home: bool,
    label: String,
    platform_ids: Vec<String>,
    resource_count: usize,
    folders: Vec<Folder>,
    display_path: String,
}

impl Tracked {
    fn json(&self) -> Value {
        let folders: Vec<Value> = self
            .folders
            .iter()
            .map(|f| json!({ "path": f.path, "label": f.label, "platform_ids": f.platform_ids }))
            .collect();
        json!({
            "path": self.path,
            "kind": if self.home { "home_default" } else { "custom" },
            "label": self.label,
            "platform_ids": self.platform_ids,
            "resource_count": self.resource_count,
            "removable": !self.home,
            "folders": folders,
            "display_path": self.display_path,
        })
    }
}

/// `readCustomDirectories`: the non-blank strings of `directories`, or nothing.
fn custom_directories(harnesstap_dir: &str) -> Vec<String> {
    let path = db_rs::paths::posix_join(&[harnesstap_dir, TRACKED_DIRECTORIES_FILE]);
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    match serde_json::from_str::<Value>(&text)
        .ok()
        .as_ref()
        .and_then(|v| v.get("directories"))
    {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| !trim(s).is_empty())
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

/// `listResourceTrackedDirectories`.
fn tracked_directories(
    model: &models_rs::Ctx,
    cwd: &str,
    home_root: &str,
    harnesstap_dir: &str,
) -> Option<Vec<Tracked>> {
    let home = db_rs::paths::posix_resolve(cwd, home_root);
    let detected = detect_home_platforms(&home).ok()?;
    let resources = list_resources(model, &ListFilters::default()).ok()?;
    let count = |path: &str| {
        resources
            .iter()
            .filter(|r| trim(&r.origin_ref) == path)
            .count()
    };
    let configured: Vec<(String, String)> = detected
        .iter()
        .flat_map(|d| {
            d.discovered_paths
                .iter()
                .map(|p| (p.clone(), d.platform_id.clone()))
        })
        .collect();
    let mut entries = vec![Tracked {
        label: "Home harness defaults".to_owned(),
        platform_ids: detected.iter().map(|d| d.platform_id.clone()).collect(),
        resource_count: count(&home),
        folders: folders(&home, &configured),
        display_path: "~".to_owned(),
        home: true,
        path: home.clone(),
    }];
    for directory in custom_directories(harnesstap_dir) {
        let resolved = db_rs::paths::posix_resolve(cwd, &directory);
        if resolved == home {
            continue;
        }
        let base = basename(&resolved);
        entries.push(Tracked {
            label: if base.is_empty() {
                resolved.clone()
            } else {
                base
            },
            platform_ids: detect_platforms(&resolved)
                .into_iter()
                .map(str::to_owned)
                .collect(),
            resource_count: count(&resolved),
            folders: project_folders(&resolved),
            display_path: resolved.clone(),
            home: false,
            path: resolved,
        });
    }
    Some(entries)
}

/// `printResourceTrackedDirectoriesTable`; `None` for text whose width this port does not
/// measure like cli-table3.
fn tracked_table(entries: &[Tracked]) -> Option<String> {
    let rows: Vec<[String; 5]> = entries
        .iter()
        .map(|e| {
            [
                e.display_path.clone(),
                e.resource_count.to_string(),
                e.folders.len().to_string(),
                if e.home { "home" } else { "custom" }.to_owned(),
                if e.platform_ids.is_empty() {
                    ": ".to_owned()
                } else {
                    e.platform_ids.join(", ")
                },
            ]
        })
        .collect();
    if !rows.iter().flatten().all(|c| printable(c)) {
        return None;
    }
    let n = entries.len();
    let summary = format!("{n} tracked director{}", if n == 1 { "y" } else { "ies" });
    Some(render_table(
        [
            ("PATH", 40),
            ("RESOURCES", 11),
            ("FOLDERS", 9),
            ("KIND", 8),
            ("PLATFORMS", 24),
        ],
        &rows,
        Some(&summary),
        "",
    ))
}

/// `initCompletionHintLine(detectShellFromEnv(env))`.
fn completion_hint(shell: Option<&str>) -> &'static str {
    let base = shell
        .and_then(|s| s.rsplit('/').next())
        .map(str::to_lowercase);
    match base.as_deref() {
        Some("bash") => "Enable tab completion: ht init completion bash >> ~/.bashrc",
        Some("zsh") => "Enable tab completion: ht init completion zsh >> ~/.zshrc",
        Some("fish") => {
            "Enable tab completion: ht init completion fish > ~/.config/fish/completions/ht.fish"
        }
        _ => "Enable tab completion: ht init completion <bash|zsh|fish>",
    }
}

/// The pointer files `bootstrapLocalLibrary` writes, once the outcome is known.
#[derive(Default)]
struct Pointers {
    environment: bool,
    profile: bool,
}

/// `seedDefaultProfileFromLibrary`. `None` hands back (the legacy rename is not ported);
/// `Some(true)` when the active profile pointer is to be set.
fn seed_default_profile(model: &models_rs::Ctx, active_profile: bool) -> Option<bool> {
    let plugins = plugin_model_rs::list_plugins(model).ok()?;
    let is_profile = |p: &plugin_model_rs::Plugin| p.tags.iter().any(|t| t == PROFILE_PLUGIN_TAG);
    let named = |n: &str| plugins.iter().find(|p| p.name == n && is_profile(p));
    if named(GLOBAL_DEFAULT_PROFILE_NAME).is_none() && named(LEGACY_DEFAULT_PROFILE_NAME).is_some()
    {
        return None;
    }
    let (plugin, created) = match named(GLOBAL_DEFAULT_PROFILE_NAME) {
        Some(p) => (p.clone(), false),
        None if plugins.iter().any(is_profile) => return Some(false),
        None => {
            let input = plugin_model_rs::CreatePluginInput {
                name: GLOBAL_DEFAULT_PROFILE_NAME.to_owned(),
                description: Some("Bootstrap profile from init".to_owned()),
                tags: Some(vec![PROFILE_PLUGIN_TAG.to_owned()]),
                ..Default::default()
            };
            (plugin_model_rs::create_plugin(model, &input).ok()?, true)
        }
    };
    let attached = plugin_model_rs::get_plugin_resources(model, &plugin.id).ok()?;
    if !attached
        .iter()
        .any(|a| a.resource.resource_type != "plugin")
    {
        for resource in list_resources(model, &ListFilters::default()).ok()? {
            if resource.resource_type == "plugin" {
                continue;
            }
            let scope = harness_scope_rs::port::disk_capture_harness_scope(
                serde_json::to_value(&resource).ok()?,
            )
            .ok()?;
            plugin_model_rs::add_resource_to_plugin(model, &plugin.id, &resource.id, Some(&scope))
                .ok()?;
        }
    }
    Some(created || !active_profile)
}

/// `init`.
pub(super) fn init(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    // A TTY may run the wizard, then the completion and catalog prompts.
    if host.stdout_is_tty() || host.stdin_is_tty() {
        return None;
    }
    let opts = call.opts();
    let flag = |k: &str| opts.get(k).filter(|v| truthy(v)).is_some();
    // shouldUseWizard off a TTY, unless HARNESSTAP_FORCE_WIZARD.
    let ci = host
        .var("CI")
        .map(|v| trim(&v).to_lowercase())
        .is_some_and(|v| !v.is_empty() && v != "0" && v != "false" && v != "no");
    let format_json = opt_str(call, "format") == Some("json");
    let (harnesses_flag, main, aliases_flag) = (
        opt_str(call, "harnesses"),
        opt_str(call, "main"),
        opt_str(call, "aliases"),
    );
    let missing = [harnesses_flag, main, aliases_flag]
        .iter()
        .all(|v| v.is_none_or(str::is_empty));
    let wizard = host.var("HARNESSTAP_FORCE_WIZARD").as_deref() == Some("1")
        && !ci
        && host.var("HARNESSTAP_NO_INTERACTIVE").as_deref() != Some("1")
        && !ctx.args.iter().any(|a| a == "--no-interactive")
        && !format_json
        && (flag("interactive") || missing);
    if wizard {
        return None;
    }
    let format = output_format(call);
    let human = !matches!(format, Ok(Format::Json));
    if !ctx.answers(human) {
        return None;
    }
    let seed = opts.get("defaultProfile") != Some(&Value::Bool(false));
    let env = |name: &str| host.var(name);
    let cwd = host.cwd()?;
    let home_root = plugin_model_rs::claude_pins::resolve_home_root(&env);
    let dir = db_rs::paths::harnesstap_dir(ctx);
    let db_path = db_rs::paths::db_path(ctx);
    let had_store = Path::new(&db_path).exists();
    let environment_file = db_rs::paths::posix_join(&[&dir, "active-environment.json"]);
    let profile_file = db_rs::paths::posix_join(&[&dir, "active-profile.json"]);
    library(ctx, |db: &Db| {
        let model = model_ctx(db, &env);
        // Rolled back when dropped: on a hold, an error or a hand-back.
        let tx = db.conn.unchecked_transaction().ok()?;
        let (out, pointers) = (|| {
            let mut pointers = Pointers::default();
            // ensureDefaultEnvironment
            if models_rs::environment::list_environments(&model)
                .ok()?
                .is_empty()
            {
                models_rs::environment::create_environment(
                    &model,
                    "default",
                    Some("Default environment"),
                )
                .ok()?;
                pointers.environment = read_name_file(&environment_file).is_none();
            }
            // scanAndPersistHomeDefaults
            let detected = detect_home_platforms(&home_root).ok()?;
            let (results, warnings) = scan_home_defaults(&model, None, &home_root).ok()?;
            let scanned: Vec<ScanResult> = results
                .iter()
                .map(|r| ScanResult {
                    platform_id: r.platform_id.clone(),
                    resources: r.resources.clone(),
                })
                .collect();
            let persisted = persist_scan_results(
                &model,
                &scanned,
                PersistScanOptions {
                    conflict_policy: Some(ConflictPolicy::Skip),
                    namespace: None,
                    origin_ref: Some(&home_root),
                },
            )
            .ok()?;
            reconcile_local_snapshot_scan(&model, &home_root, &scanned, "").ok()?;
            if seed {
                let active = read_name_file(&profile_file).is_some_and(|n| trim(&n) != "empty");
                pointers.profile = seed_default_profile(&model, active)?;
            }

            let mut out = Printed::ui();
            out.stderr = warnings.iter().map(|w| format!("{w}\n")).collect();
            let format = match &format {
                Ok(f) => *f,
                Err(error) => {
                    out.stderr.push_str(&error.stderr);
                    out.code = error.code;
                    out.themed = false;
                    return Some((out, pointers));
                }
            };
            let json_out = matches!(format, Format::Json);
            let current = get_harness_preference(&model).ok()?;
            let current_names = current.as_ref().map(|c| c.registered_harnesses.as_slice());
            if !json_out && had_store {
                out.warn("~/.harnesstap already exists. Harness preferences stay unchanged unless you pass --harnesses, --main, or --aliases.");
                if let Some(names) = current_names {
                    out.log(&format!(
                        "Current defaults: {}",
                        if names.is_empty() {
                            "(none)".to_owned()
                        } else {
                            names.join(", ")
                        }
                    ));
                }
                out.log("");
            }
            let select = !missing;
            let saved = if select {
                let harnesses = parse_harness_list(harnesses_flag);
                let aliases = parse_harness_list(aliases_flag);
                let detected_ids: Vec<String> =
                    detected.iter().map(|d| d.platform_id.clone()).collect();
                match resolve_harness_selection(&SelectionInput {
                    harnesses: harnesses.as_deref(),
                    main,
                    aliases: aliases.as_deref(),
                    current: current_names,
                    detected: &detected_ids,
                }) {
                    Ok(registered) => Some(set_harness_preference(&model, &registered).ok()?),
                    Err(message) => {
                        out.stderr.push_str(&thrown(&message).stderr);
                        out.code = 1;
                        return Some((out, pointers));
                    }
                }
            } else {
                None
            };
            let tracked = tracked_directories(&model, &cwd, &home_root, &dir)?;
            if json_out {
                let home_defaults: Vec<Value> = results
                    .iter()
                    .map(|r| {
                        let mut value = serde_json::to_value(r).ok()?;
                        let imported = persisted
                            .imported_counts
                            .iter()
                            .find(|(id, _)| *id == r.platform_id)
                            .map_or(0, |(_, n)| *n);
                        value
                            .as_object_mut()?
                            .insert("importedCount".into(), json!(imported));
                        Some(value)
                    })
                    .collect::<Option<_>>()?;
                let mut payload = json!({
                    "home_defaults": home_defaults,
                    "tracked_directories": tracked.iter().map(Tracked::json).collect::<Vec<_>>(),
                    "database_path": db_path,
                });
                if let Some(saved) = &saved {
                    payload["harness_preference"] = serde_json::to_value(saved).ok()?;
                }
                let printed = print_json(&payload);
                out.stdout.push_str(&printed.stdout);
                out.themed = false;
                return Some((out, pointers));
            }
            if select && let Some(names) = current_names {
                out.warn(&format!(
                    "Existing harness defaults will be overwritten ({}).",
                    if names.is_empty() {
                        "(none)".to_owned()
                    } else {
                        names.join(", ")
                    }
                ));
                out.log("");
            }
            out.success("HarnessTap initialized");
            out.log("");
            out.kv("Database", &db_path);
            out.log("");
            out.log("TRACKED DIRECTORIES");
            out.log("");
            out.stdout.push_str(&tracked_table(&tracked)?);
            if let Some(saved) = &saved {
                let names = &saved.registered_harnesses;
                out.log("");
                out.log(&format!(
                    "  {:<14}  {}",
                    "HARNESSES",
                    if names.is_empty() {
                        "(none)".to_owned()
                    } else {
                        names.join(", ")
                    }
                ));
            }
            out.log("");
            out.log("NEXT STEPS");
            out.log("");
            out.log("  Pick your harnesses: ht harness set");
            out.log("  ht profile use \"global default\"");
            out.log("  ht plugin list --search foundation --remote-only");
            out.log("  ht apply engineering-foundation");
            out.log("  ht help");
            out.log(completion_hint(host.var("SHELL").as_deref()));
            Some((out, pointers))
        })()?;
        // The outcome is printed: the pointer files, then the rows.
        if pointers.environment {
            write_name_file(&dir, "active-environment.json", "default").ok()?;
        }
        if pointers.profile {
            write_name_file(&dir, "active-profile.json", GLOBAL_DEFAULT_PROFILE_NAME).ok()?;
        }
        tx.commit().ok()?;
        Some(out)
    })
}

#[cfg(test)]
mod tests {
    use super::{completion_hint, folders};

    /// A configured path that leaves the root is skipped; two harnesses in one folder share it.
    #[test]
    fn folders_stay_under_the_root() {
        let base = std::env::temp_dir().join(format!("ht-init-folders-{}", std::process::id()));
        let root = base.join("root");
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::create_dir_all(base.join("out")).unwrap();
        let root = root.to_string_lossy().into_owned();
        let configured =
            [("../out", "x"), ("a", "y"), ("a/", "z")].map(|(p, id)| (p.to_owned(), id.to_owned()));
        let found = folders(&root, &configured);
        std::fs::remove_dir_all(&base).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].label, "a");
        assert_eq!(found[0].platform_ids, ["y", "z"]);
    }

    #[test]
    fn the_completion_hint_follows_the_shell_name() {
        assert!(completion_hint(Some("/bin/bash")).ends_with("bash >> ~/.bashrc"));
        assert!(completion_hint(Some("/usr/bin/ZSH")).ends_with("zsh >> ~/.zshrc"));
        assert!(completion_hint(Some("fish")).ends_with("completions/ht.fish"));
        assert!(completion_hint(Some("/bin/sh")).ends_with("<bash|zsh|fish>"));
        assert!(completion_hint(None).ends_with("<bash|zsh|fish>"));
    }
}
