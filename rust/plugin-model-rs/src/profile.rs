//! Profile plugins: `isProfilePlugin` (`src/constants/profile.ts`), `listProfilePluginsCommand`
//! (`src/services/profile-commands.ts`), `getActiveProfileName`
//! (`src/services/active-profile.ts`) and `collectProfilePluginIds`
//! (`src/services/profile-apply.ts`).

use std::collections::{HashSet, VecDeque};

use models_rs::{Ctx, Result, js_trim};
use serde_json::Value;

use crate::dependency::parse_dependency_ref;
use crate::extends::list_composed_dependencies;
use crate::resolve::{ParsedPluginSelector, parse_plugin_selector};
use crate::{
    Plugin, get_plugin_by_name, get_plugin_by_published_identity, list_plugins,
    resolve_plugin_selector,
};

/// `PROFILE_PLUGIN_TAG`.
pub const PROFILE_PLUGIN_TAG: &str = "profile";

/// `isProfilePlugin`.
pub fn is_profile_plugin(plugin: &Plugin) -> bool {
    plugin.tags.iter().any(|t| t == PROFILE_PLUGIN_TAG)
}

/// `listProfilePluginsCommand`: each profile name once, read back as its latest version, kept
/// when that version is still a profile.
pub fn list_profile_plugins(ctx: &Ctx) -> Result<Vec<Plugin>> {
    let mut names: Vec<String> = Vec::new();
    for plugin in list_plugins(ctx)? {
        if is_profile_plugin(&plugin) && !names.contains(&plugin.name) {
            names.push(plugin.name);
        }
    }
    let mut profiles = Vec::new();
    for name in names {
        if let Some(plugin) = get_plugin_by_name(ctx, &name, None)?
            && is_profile_plugin(&plugin)
        {
            profiles.push(plugin);
        }
    }
    Ok(profiles)
}

/// `isProfileStackDependency`: catalog refs and local refs that are not paths.
pub fn is_profile_stack_dependency(reference: &str) -> bool {
    let parsed = parse_dependency_ref(reference);
    match parsed.source_kind {
        "catalog" => true,
        "local" => !(parsed.origin_ref.starts_with("./") || parsed.origin_ref.starts_with("../")),
        _ => false,
    }
}

/// `normalizeVersionConstraint`.
fn normalize_version_constraint(constraint: &str) -> Option<&str> {
    let trimmed = js_trim(constraint);
    (!trimmed.is_empty() && trimmed != "*" && trimmed != "latest").then_some(trimmed)
}

/// `resolveDependencyPlugin`: the published identity first (any failure falls through), then
/// `name@constraint`, then the bare name.
fn resolve_dependency_plugin(
    ctx: &Ctx,
    dependency_name: &str,
    version_constraint: &Value,
) -> Result<Option<Plugin>> {
    // ponytail: `.trim()` on a non-string throws a JS engine message; held until a case needs it.
    let Value::String(version_constraint) = version_constraint else {
        return Err("Held: collectProfilePluginIds with a non-string version_constraint".into());
    };
    let constraint = normalize_version_constraint(version_constraint);
    if let Ok(ParsedPluginSelector::Published {
        org,
        catalog,
        name,
        version,
    }) = parse_plugin_selector(dependency_name)
        && let Some(version) = constraint.map(str::to_owned).or(version)
        && let Ok(Some(plugin)) =
            get_plugin_by_published_identity(ctx, &name, &version, Some(&org), Some(&catalog))
    {
        return Ok(Some(plugin));
    }
    if let Some(constraint) = constraint
        && let Some(plugin) =
            resolve_plugin_selector(ctx, &format!("{dependency_name}@{constraint}"))?
    {
        return Ok(Some(plugin));
    }
    resolve_plugin_selector(ctx, dependency_name)
}

/// `collectProfilePluginIds`: the profile and the plugins it stacks, breadth first.
pub fn collect_profile_plugin_ids(ctx: &Ctx, profile: &Plugin) -> Result<Vec<String>> {
    let mut ordered = Vec::new();
    let mut queue = VecDeque::from([profile.clone()]);
    let mut visited = HashSet::new();
    while let Some(plugin) = queue.pop_front() {
        if !visited.insert(plugin.id.clone()) {
            continue;
        }
        ordered.push(plugin.id.clone());
        for dependency in list_composed_dependencies(ctx, &plugin.id)? {
            if !is_profile_stack_dependency(&dependency.reference) {
                continue;
            }
            let Some(resolved) = resolve_dependency_plugin(
                ctx,
                &dependency.reference,
                &dependency.version_constraint,
            )?
            else {
                return Err(format!(
                    "Missing local plugin dependency \"{}\" referenced by profile \"{}\"",
                    dependency.reference, plugin.name
                ));
            };
            queue.push_back(resolved);
        }
    }
    Ok(ordered)
}

/// `getActiveProfileName`: a non-empty string `name` in `active-profile.json`, except `empty`.
/// `None` holds: the file nests too deep to read.
pub fn active_profile_name(env: &dyn db_rs::paths::Env) -> Option<Option<String>> {
    let path =
        db_rs::paths::posix_join(&[&db_rs::paths::harnesstap_dir(env), "active-profile.json"]);
    let Ok(bytes) = std::fs::read(path) else {
        return Some(None);
    };
    profile_name_from(&String::from_utf8_lossy(&bytes))
}

/// `detectGlobalProfileStatus` up to the global apply dry run: for an active profile whose
/// plugin is missing or not tagged as a profile, `(profile_exists, warning)`; `None` for a
/// tagged profile (the dry run, not ported).
pub fn status_warning_before_dry_run(ctx: &Ctx, active: &str) -> Result<Option<(bool, String)>> {
    Ok(match resolve_plugin_selector(ctx, active)? {
        None => Some((false, format!("missing plugin \"{active}\""))),
        Some(p) if !is_profile_plugin(&p) => Some((
            true,
            format!("plugin \"{}\" is not tagged as a profile", p.name),
        )),
        Some(_) => None,
    })
}

/// Whether a full-depth `detectGlobalProfileStatus` reads live harness files in `home`:
/// Claude Code's and Cursor's installed plugins, MCP servers, Cursor's user data and its own
/// skills (not ported).
pub fn live_harness_files_in_home(home: &str) -> bool {
    [
        ".claude",
        ".claude.json",
        ".cursor",
        ".config/Cursor",
        "Library/Application Support/Cursor",
    ]
    .iter()
    .any(|p| std::path::Path::new(&db_rs::paths::posix_join(&[home, p])).exists())
}

fn profile_name_from(text: &str) -> Option<Option<String>> {
    let parsed = js_json_rs::parse_bounded(text)?;
    Some(match parsed.as_ref().ok().and_then(|v| v.get("name")) {
        Some(js_json_rs::JsonValue::String(s))
            if !s.is_empty() && emit_rs::js::trim(s) != "empty" =>
        {
            Some(s.clone())
        }
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stack_dependencies() {
        assert!(is_profile_stack_dependency("dep"));
        assert!(is_profile_stack_dependency("org/cat/name"));
        assert!(!is_profile_stack_dependency("./dep"));
        assert!(!is_profile_stack_dependency("mp@mkt"));
    }

    #[test]
    fn profile_names() {
        assert_eq!(
            profile_name_from(r#"{"name":"work"}"#).flatten().as_deref(),
            Some("work")
        );
        assert_eq!(profile_name_from(r#"{"name":" empty "}"#), Some(None));
        assert_eq!(profile_name_from(r#"{"name":""}"#), Some(None));
        assert_eq!(profile_name_from(r#"{"name":3}"#), Some(None));
        assert_eq!(profile_name_from("null"), Some(None));
        assert_eq!(profile_name_from("{"), Some(None));
        assert_eq!(
            profile_name_from(r#"{"name":"a","name":"b"}"#)
                .flatten()
                .as_deref(),
            Some("b")
        );
        let deep = format!(
            r#"{{"name":"a","x":{}1{}}}"#,
            "[".repeat(200_000),
            "]".repeat(200_000)
        );
        assert_eq!(profile_name_from(&deep), None);
    }
}
