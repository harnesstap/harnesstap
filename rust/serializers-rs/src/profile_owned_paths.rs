//! `profileOwnedPaths` (`src/services/profile-untracked-resources.ts`): the paths a profile's
//! material resources would be written to for the given harnesses, normalized against the root,
//! and `normalizeManagedPath`.
//!
//! As in the original, a `generateFiles` failure is an empty set; a hold (`HELD_PREFIX`) is not
//! swallowed. Failures before `generateFiles` (the stack, the merge) are errors.

use models_rs::Ctx;
use plugin_model_rs::apply_merge::merge_plugins_for_apply;
use plugin_model_rs::profile::{collect_profile_plugin_ids, is_profile_plugin};
use plugin_model_rs::resolve_plugin_selector;
use serde_json::Value;

use crate::HELD_PREFIX;
use crate::applier::{GenerateFilesOptions, generate_files};
use crate::base::SerializerTarget;
use crate::js::JsResult;

/// `MATERIAL_RESOURCE_TYPES`.
const MATERIAL_RESOURCE_TYPES: [&str; 10] = [
    "instruction",
    "skill",
    "rule",
    "mcp_server",
    "permission",
    "hook",
    "agent",
    "command",
    "env_var",
    "model_config",
];

/// `normalizeManagedPath(path, rootPath)`: `/` separators, no leading `~/` or `./`, and relative
/// to the root when inside it. An empty root is no root.
pub fn normalize_managed_path(path: &str, root_path: Option<&str>) -> String {
    let mut normalized = path.replace('\\', "/");
    if let Some(rest) = normalized.strip_prefix("~/") {
        normalized = rest.to_owned();
    }
    if let Some(root) = root_path.filter(|r| !r.is_empty()) {
        let root = root.replace('\\', "/");
        let root = root.strip_suffix('/').unwrap_or(&root);
        if normalized == root || normalized.starts_with(&format!("{root}/")) {
            let rest = &normalized[root.len()..];
            normalized = rest.strip_prefix('/').unwrap_or(rest).to_owned();
        }
    }
    match normalized.strip_prefix("./") {
        Some(rest) => rest.to_owned(),
        None => normalized,
    }
}

/// `profileOwnedPaths`, in the order the original's `Set` holds them.
pub fn profile_owned_paths(
    ctx: &Ctx,
    profile_selector: &str,
    root_path: &str,
    platform_ids: &[String],
    target: SerializerTarget,
) -> JsResult<Vec<String>> {
    let Some(profile) = resolve_plugin_selector(ctx, profile_selector)? else {
        return Ok(Vec::new());
    };
    if !is_profile_plugin(&profile) || platform_ids.is_empty() {
        return Ok(Vec::new());
    }
    let merged = merge_plugins_for_apply(ctx, &collect_profile_plugin_ids(ctx, &profile)?)?;
    let material = merged
        .resources
        .iter()
        .filter(|r| MATERIAL_RESOURCE_TYPES.contains(&r.resource.resource_type.as_str()))
        .map(|r| serde_json::to_value(r).map_err(|e| e.to_string()))
        .collect::<JsResult<Vec<Value>>>()?;
    if material.is_empty() {
        return Ok(Vec::new());
    }
    let options = GenerateFilesOptions {
        target: Some(target),
        claude_config: merged.claude.as_ref(),
        ..Default::default()
    };
    let generated = match generate_files(ctx, &material, platform_ids, root_path, &options) {
        Ok(generated) => generated,
        Err(e) if e.starts_with(HELD_PREFIX) => return Err(e),
        Err(_) => return Ok(Vec::new()),
    };
    let mut paths: Vec<String> = Vec::new();
    for file in generated.iter().flat_map(|result| &result.files) {
        let path = normalize_managed_path(
            file.get("path").and_then(Value::as_str).unwrap_or_default(),
            Some(root_path),
        );
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_paths_normalize_against_the_root() {
        assert_eq!(normalize_managed_path("/r/p/a.md", Some("/r/p/")), "a.md");
        assert_eq!(normalize_managed_path("/r/p", Some("/r/p")), "");
        assert_eq!(normalize_managed_path("~/./x", Some("/r")), "x");
        assert_eq!(normalize_managed_path("/r/pq/a", Some("/r/p")), "/r/pq/a");
        assert_eq!(normalize_managed_path("/a", Some("")), "/a");
        assert_eq!(normalize_managed_path("a\\b", None), "a/b");
    }
}
