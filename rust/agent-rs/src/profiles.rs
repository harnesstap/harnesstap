//! `GET /v1/profiles` (`handleProfiles` and `listProfilesWithScopes` in `src/agent/routes.ts`,
//! with `listProfilePluginsCommand` from `src/services/profile-commands.ts`). No auth, as in
//! the original.
//!
//! Held (`None`, the original answers): a library that cannot be read, a `projectPath` that is
//! not absolute (the original resolves it against its own working folder), and an `apm.yml`
//! that `findProjectConfig` rejects (the original throws out of the handler).

use std::path::Path;

use serde_json::{Value, json};

use crate::boot::{model, open_library};
use crate::{Ctx, Response, Target};

const PROFILE_PLUGIN_TAG: &str = "profile";
const PROJECT_PROFILE_TAG: &str = "project";
const CLEARED_GLOBAL_PROFILE_NAME: &str = "empty";

/// `ProfileSummaryPayload`.
struct Summary {
    name: String,
    version: String,
    tags: Vec<String>,
    description: Option<String>,
    scopes: Vec<&'static str>,
    dirty: bool,
}

fn has_tag(plugin: &plugin_model_rs::Plugin, tag: &str) -> bool {
    plugin.tags.iter().any(|t| t == tag)
}

/// `listProfilePluginsCommand`: each profile name once, read back as its latest version, kept
/// when that version is still a profile.
fn list_profile_plugins(model: &models_rs::Ctx) -> Option<Vec<plugin_model_rs::Plugin>> {
    let mut names: Vec<String> = Vec::new();
    for plugin in plugin_model_rs::list_plugins(model).ok()? {
        if has_tag(&plugin, PROFILE_PLUGIN_TAG) && !names.contains(&plugin.name) {
            names.push(plugin.name);
        }
    }
    let mut profiles = Vec::new();
    for name in names {
        if let Some(plugin) = plugin_model_rs::get_plugin_by_name(model, &name, None).ok()?
            && has_tag(&plugin, PROFILE_PLUGIN_TAG)
        {
            profiles.push(plugin);
        }
    }
    Some(profiles)
}

/// `listProfilesWithScopes(projectPath)`.
fn list_profiles_with_scopes(ctx: &Ctx, project_path: Option<&str>) -> Option<Vec<Summary>> {
    let config = match project_path {
        None => None,
        Some(path) if !Path::new(path).is_absolute() => return None,
        Some(path) => apm_rs::project_config::find_project_config(Path::new(path)).ok()?,
    };
    let db = open_library(ctx.env).ok()?;
    let plugins = list_profile_plugins(&model(&db, ctx.env))?;
    let mut by_name: Vec<Summary> = plugins
        .iter()
        .filter(|p| !has_tag(p, PROJECT_PROFILE_TAG))
        .map(|p| Summary {
            name: p.name.clone(),
            version: p.version.clone(),
            tags: p.tags.clone(),
            description: Some(p.description.clone()),
            scopes: vec!["home"],
            dirty: p.dirty,
        })
        .collect();
    for entry in config.iter().flat_map(|c| &c.config.profiles) {
        if entry.name.trim() == CLEARED_GLOBAL_PROFILE_NAME {
            continue;
        }
        if let Some(existing) = by_name.iter_mut().find(|s| s.name == entry.name) {
            if !existing.scopes.contains(&"project") {
                existing.scopes.push("project");
            }
            continue;
        }
        let key = entry.selector.as_deref().unwrap_or(&entry.name);
        let plugin = plugins.iter().find(|p| p.name == key);
        by_name.push(Summary {
            name: entry.name.clone(),
            version: plugin.map(|p| p.version.clone()).unwrap_or_default(),
            tags: plugin.map_or_else(|| vec![PROFILE_PLUGIN_TAG.to_owned()], |p| p.tags.clone()),
            description: plugin.map(|p| p.description.clone()),
            scopes: vec!["project"],
            dirty: plugin.is_some_and(|p| p.dirty),
        });
    }
    by_name.sort_by(|a, b| collate_rs::locale_compare(&a.name, &b.name));
    Some(by_name)
}

pub(crate) fn handle_profiles(target: &Target, ctx: &Ctx) -> Option<Response> {
    // `searchParams.get("projectPath") ?? undefined`, then `projectPath || undefined`.
    let project_path = target.param("projectPath").filter(|p| !p.is_empty());
    let profiles: Vec<Value> = list_profiles_with_scopes(ctx, project_path.as_deref())?
        .into_iter()
        .map(|s| {
            json!({
                "name": s.name,
                "version": s.version,
                "tags": s.tags,
                "description": s.description,
                "scopes": s.scopes,
                "dirty": s.dirty,
            })
        })
        .collect();
    Some(Response::json(200, &json!({ "profiles": profiles })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(target: &str, home: &str) -> Option<Response> {
        let env = |name: &str| (name == "HOME").then(|| home.to_owned());
        let ctx = Ctx {
            token: "t",
            port: 7474,
            version: "0.0.0",
            first_run: false,
            env: &env,
        };
        crate::boot::boot(&env).unwrap();
        handle_profiles(&Target::parse(target).unwrap(), &ctx)
    }

    #[test]
    fn a_relative_or_rejected_project_path_is_held() {
        let root = std::env::temp_dir().join(format!("agent-rs-profiles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let project = root.join("bad");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("apm.yml"),
            "name: bad\nversion: 1.0.0\nprofiles: nope\n",
        )
        .unwrap();
        let home = home.to_string_lossy().into_owned();
        assert!(get("/v1/profiles?projectPath=relative/dir", &home).is_none());
        let bad = format!("/v1/profiles?projectPath={}", project.display());
        assert!(get(&bad, &home).is_none());
        let fine = get("/v1/profiles?projectPath=/", &home).unwrap();
        assert_eq!(fine.status, 200);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
