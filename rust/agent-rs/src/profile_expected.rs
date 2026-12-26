//! `collectExpectedManagedFiles` (`src/services/profile-apply-preview.ts`): the files applying a
//! profile would leave in the home or in a project, and the ones it would remove. Shared by the
//! file diff, the restore of one file and the apply preview. Nothing here writes.

use std::collections::{HashSet, VecDeque};

use fs_layer_rs::safe_removal::SafeRemovalSkip;
use harness_rs::project_identity::{look_up_project, resolve_project_identity};
use plugin_model_rs::Plugin;
use plugin_model_rs::apply_merge::merge_plugins_for_apply;
use plugin_model_rs::dependency::list_dependencies;
use plugin_model_rs::extends::list_composed_dependencies;
use plugin_model_rs::profile::{collect_profile_plugin_ids, is_profile_plugin};
use plugin_model_rs::resolve::{ResolveError, resolve_composition};
use serde_json::{Value, json};
use serializers_rs::applier::{GenerateFilesOptions, generate_files};
use serializers_rs::base::SerializerTarget;
use serializers_rs::profile_apply::{
    CLEARED_GLOBAL_PROFILE_NAME, ProfileApply, clear_global_profile_apply, dry_run_profile,
};

use crate::Ctx;
use crate::profile_add_resource::{self as add, Thrown};
use crate::profile_discard::plain;
use crate::profile_file_diff::Parsed;
use crate::switch;

/// `CollectExpectedManagedFilesResult`.
#[derive(Default)]
pub(crate) struct Expected {
    pub(crate) root: String,
    /// `{ path, content, encoding? }`, one per path.
    pub(crate) files: Vec<Value>,
    pub(crate) removed: Vec<String>,
    pub(crate) skipped: Vec<SafeRemovalSkip>,
    /// The plugins of the stack, `None` when the profile was not read that far.
    pub(crate) plugin_ids: Option<Vec<String>>,
    /// Why there is nothing to expect.
    pub(crate) warning: Option<String>,
    pub(crate) recovery_actions: Option<Value>,
    /// Every plugin of the profile that the library has no version of. The resolver stops at the
    /// first one.
    pub(crate) missing_plugins: Option<Value>,
    /// The dry run in the home.
    pub(crate) apply: Option<ProfileApply>,
}

/// `Err` is a request that cannot be read, or a library that cannot.
pub(crate) fn collect(parsed: &Parsed, ctx: &Ctx, mctx: &models_rs::Ctx) -> Thrown<Expected> {
    let profile = parsed.profile.as_str();
    let empty = profile == CLEARED_GLOBAL_PROFILE_NAME;
    let cwd = switch::cwd();
    let mut out = Expected {
        root: root(parsed, ctx)?,
        ..Default::default()
    };
    if !parsed.project && empty {
        let options = switch::replace_options(parsed.harness.as_deref(), false, &cwd);
        match clear_global_profile_apply(mctx, &options, true, &mut Vec::new()) {
            Ok(run) => {
                out.removed = run.removal.removed_files;
                out.skipped = run.removal.skipped_removals;
            }
            Err(e) => out.warning = Some(switch::apply_error(e)),
        }
        return Ok(out);
    }
    let Some(plugin) = plugin_model_rs::resolve_plugin_selector(mctx, profile).map_err(plain)?
    else {
        out.warning = Some(format!("missing plugin \"{profile}\""));
        return Ok(out);
    };
    if !is_profile_plugin(&plugin) && !empty {
        out.warning = Some(format!(
            "plugin \"{}\" is not tagged as a profile",
            plugin.name
        ));
        out.recovery_actions = Some(json!([{
            "id": "tag-as-profile",
            "label": format!("Tag {} as a profile", plugin.name),
            "pluginName": plugin.name,
        }]));
        return Ok(out);
    }
    let platforms = if parsed.project {
        detected(&out.root, parsed.harness.as_deref())
    } else {
        Vec::new()
    };
    if parsed.project && (empty || platforms.is_empty()) {
        out.removed = previous_paths(mctx, &out.root)?;
        return Ok(out);
    }
    let plugin_ids = match collect_profile_plugin_ids(mctx, &plugin) {
        Ok(ids) => ids,
        Err(e) => {
            out.warning = Some(plain(e));
            return Ok(out);
        }
    };
    let files = if parsed.project {
        project_files(mctx, &plugin_ids, &platforms, &out.root, &cwd)
    } else {
        let options = switch::replace_options(parsed.harness.as_deref(), false, &cwd);
        dry_run_profile(mctx, profile, &options, &mut Vec::new())
            .map(|run| {
                let files = run.expected_files.clone();
                if let Some(removal) = &run.removal {
                    out.removed = removal.removed_files.clone();
                    out.skipped = removal.skipped_removals.clone();
                }
                out.apply = Some(run);
                files
            })
            .map_err(switch::apply_error)
    };
    out.plugin_ids = Some(plugin_ids);
    match files {
        Ok(files) => out.files = unique(files),
        Err(message) => {
            out.warning = Some(message);
            out.recovery_actions = recovery_actions(mctx, &plugin.name);
            out.missing_plugins = missing_plugins(mctx, &plugin);
        }
    }
    if parsed.project && out.warning.is_none() {
        out.removed = previous_paths(mctx, &out.root)?;
        let files = &out.files;
        out.removed
            .retain(|path| !files.iter().any(|f| f["path"] == **path));
    }
    Ok(out)
}

/// The folder the request is about. A relative project folder would depend on where the sidecar
/// was started.
fn root(parsed: &Parsed, ctx: &Ctx) -> Thrown<String> {
    match &parsed.project_path {
        _ if !parsed.project => add::home_root(ctx),
        Some(path) if os_rs::is_absolute(path) => Ok(db_rs::paths::posix_resolve("/", path)),
        _ => Err("projectPath must be an absolute path".into()),
    }
}

fn detected(root: &str, harness: Option<&str>) -> Vec<String> {
    harness_rs::scanner::detect_platforms(root)
        .into_iter()
        .filter(|id| harness.is_none_or(|h| h == *id))
        .map(str::to_owned)
        .collect()
}

fn project_files(
    mctx: &models_rs::Ctx,
    plugin_ids: &[String],
    platforms: &[String],
    root: &str,
    cwd: &str,
) -> Thrown<Vec<Value>> {
    let merged = merge_plugins_for_apply(mctx, plugin_ids).map_err(plain)?;
    let material = merged
        .resources
        .iter()
        .filter(|r| r.resource.resource_type != "plugin")
        .map(|r| serde_json::to_value(r).map_err(plain))
        .collect::<Thrown<Vec<Value>>>()?;
    let options = GenerateFilesOptions {
        target: Some(SerializerTarget::Project),
        claude_config: merged.claude.as_ref(),
        cwd: Some(cwd),
        ..Default::default()
    };
    let generated = generate_files(mctx, &material, platforms, root, &options).map_err(plain)?;
    Ok(generated.into_iter().flat_map(|r| r.files).collect())
}

/// `uniqueExpectedFiles`: the first file for each path.
fn unique(files: Vec<Value>) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    files
        .into_iter()
        .filter(|f| seen.insert(f["path"].as_str().unwrap_or_default().to_owned()))
        .collect()
}

/// The ways out the resolver offers when two plugins of the stack do not go together.
fn recovery_actions(mctx: &models_rs::Ctx, name: &str) -> Option<Value> {
    match resolve_composition(mctx, &[name.to_owned()], None) {
        Err(ResolveError::Unsatisfiable(e)) => serde_json::to_value(e.actions).ok(),
        Err(ResolveError::SingletonConflict(e)) => serde_json::to_value(e.actions).ok(),
        _ => None,
    }
}

/// The missing plugins of `root`, through every plugin the library does hold. `detachable` is
/// whether `root` lists it itself.
fn missing_plugins(mctx: &models_rs::Ctx, root: &Plugin) -> Option<Value> {
    let own = list_dependencies(mctx, &root.id).ok()?;
    let mut queue = VecDeque::from([(root.id.clone(), root.name.clone())]);
    let mut seen = HashSet::new();
    let mut names = HashSet::new();
    let mut missing = Vec::new();
    while let Some((id, requirer)) = queue.pop_front() {
        if !seen.insert(id.clone()) {
            continue;
        }
        for dependency in list_composed_dependencies(mctx, &id).ok()? {
            match plugin_model_rs::get_plugin_by_name(mctx, &dependency.name, None).ok()? {
                Some(plugin) => queue.push_back((plugin.id, plugin.name)),
                None if names.insert(dependency.name.clone()) => missing.push(json!({
                    "pluginName": dependency.name,
                    "sourceKind": dependency.source_kind,
                    "requiredBy": requirer,
                    "detachable": own.iter().any(|d| d.name == dependency.name),
                })),
                None => {}
            }
        }
    }
    (!missing.is_empty()).then(|| Value::Array(missing))
}

/// The library's project for a folder. One still recorded by its path is found by it: only a
/// command that writes moves it to its git origin.
pub(crate) fn project_for_root(
    mctx: &models_rs::Ctx,
    root: &str,
) -> Thrown<Option<models_rs::project::Project>> {
    let identity = resolve_project_identity("/", root);
    match look_up_project(mctx, &identity).map_err(plain)? {
        Some(project) => Ok(Some(project)),
        None => models_rs::project::get_project_by_local_path(mctx, "/", root).map_err(plain),
    }
}

/// `snapshotPreviousPaths`: what the last apply to the project wrote.
fn previous_paths(mctx: &models_rs::Ctx, root: &str) -> Thrown<Vec<String>> {
    let Some(project) = project_for_root(mctx, root)? else {
        return Ok(Vec::new());
    };
    let snapshot = models_rs::snapshot::get_latest_snapshot(mctx, &project.id).map_err(plain)?;
    Ok(snapshot
        .iter()
        .filter_map(|s| s.state["platform_files"].as_object())
        .flat_map(|platforms| platforms.values())
        .filter_map(Value::as_object)
        .flat_map(|files| files.keys().cloned())
        .collect())
}
