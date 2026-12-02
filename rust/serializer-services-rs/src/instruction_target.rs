//! `src/services/instruction-target.ts`: which instruction resources belong on a
//! harness instruction path. Pure: resources in, the kept ones out.

use crate::mcp_target::source_matches_managed_path;
use platforms_rs::get_all_platforms;
use serde_json::Value;

fn strip_home_prefix(path: &str) -> String {
    let path = path.replace('\\', "/");
    path.strip_prefix("~/").map(str::to_owned).unwrap_or(path)
}

/// `collectKnownInstructionPaths()`: every instruction path the registry knows, without
/// `~/`, first occurrence first.
fn known_instruction_paths() -> Vec<String> {
    let mut raw = vec!["~/.agents/AGENTS.md", ".agents/AGENTS.md"];
    for platform in get_all_platforms() {
        raw.extend(
            [
                platform.project_paths.instructions,
                platform.project_paths.legacy_instructions,
                platform.global_paths.instructions,
            ]
            .into_iter()
            .flatten()
            .filter(|c| !c.is_empty()),
        );
        for related in platform.related_locations.unwrap_or_default() {
            if related.surfaces.contains(&"instructions") {
                raw.push(related.path);
            }
        }
    }
    let mut paths: Vec<String> = Vec::new();
    for path in raw.into_iter().map(strip_home_prefix) {
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

/// `instructionPathAliases(path)`: a root `AGENTS.md` and `CLAUDE.md` are the same file.
fn instruction_path_aliases(path: &str) -> Vec<String> {
    let normalized = path.replace('\\', "/");
    let alias = if let Some(dir) = normalized.strip_suffix("AGENTS.md") {
        Some(format!("{dir}CLAUDE.md"))
    } else {
        normalized
            .strip_suffix("CLAUDE.md")
            .map(|dir| format!("{dir}AGENTS.md"))
    };
    std::iter::once(normalized.clone()).chain(alias).collect()
}

/// `isPortableInstructionSource(source)`: no source, a blank one, or `manual`.
fn is_portable_instruction_source(source: Option<&str>) -> bool {
    source.is_none_or(|s| {
        let trimmed = emit_rs::js::trim(s);
        trimmed.is_empty() || trimmed == "manual"
    })
}

/// `filterInstructionsForTargetPath(resources, allowedPaths)`.
pub fn filter_instructions_for_target_path<'a>(
    resources: &'a [Value],
    allowed_paths: &[&str],
) -> Vec<&'a Value> {
    let mut allowed: Vec<String> = Vec::new();
    for alias in allowed_paths
        .iter()
        .flat_map(|p| instruction_path_aliases(p))
    {
        if !allowed.contains(&alias) {
            allowed.push(alias);
        }
    }
    let known = known_instruction_paths();
    resources
        .iter()
        .filter(|resource| {
            if resource.get("type").and_then(Value::as_str) != Some("instruction") {
                return false;
            }
            let source = resource.get("source").and_then(Value::as_str);
            if is_portable_instruction_source(source) {
                return true;
            }
            if allowed
                .iter()
                .any(|p| source_matches_managed_path(source, p, ""))
            {
                return true;
            }
            !known
                .iter()
                .any(|p| source_matches_managed_path(source, p, ""))
        })
        .collect()
}
