//! The planning half of `src/services/host-plugin-material.ts`: which harnesses get plugin
//! material fanned out to them, and where the shared `.agents/skills/` hub and each native
//! skill folder would receive an extracted plugin skill.
//!
//! Not ported yet: `extractHostPluginMaterial` (reads the host plugin install trees) and
//! `materializeSkillHubPlan` (writes the planned folders).

use std::collections::HashSet;

use platforms_rs::get_platform;

use crate::base::SerializerTarget;
use crate::shared_emit_paths::{normalize_skill_dir, skill_consume_dirs};

/// `agentsSkillHubPrefix()`.
pub const AGENTS_SKILL_HUB: &str = ".agents/skills/";

/// `isHostPluginTreePlatform`: Claude Code and Cursor load plugins from their own trees.
pub fn is_host_plugin_tree_platform(id: &str) -> bool {
    id == "claude-code" || id == "cursor"
}

/// `portableHarnessesForPluginFanout`: the harnesses that do not load host plugin trees.
pub fn portable_harnesses_for_plugin_fanout(platforms: &[String]) -> Vec<String> {
    platforms
        .iter()
        .filter(|id| !is_host_plugin_tree_platform(id))
        .cloned()
        .collect()
}

/// `nativeSkillDir(platformId, target)`: the platform's skills folder, normalized.
pub fn native_skill_dir(platform_id: &str, target: SerializerTarget) -> Option<String> {
    let platform = get_platform(platform_id)?;
    let paths = if target == SerializerTarget::Global {
        &platform.global_paths
    } else {
        &platform.project_paths
    };
    normalize_skill_dir(paths.skills)
}

/// An extracted plugin skill as the plan reads it (`ExtractedPluginSkill` without `plugin`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtractedSkill {
    pub name: String,
    pub source_dir: String,
}

/// `SkillHubPlan`: a folder under the sync root (no trailing slash) to fill from a plugin
/// skill folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillHubPlan {
    pub dest_dir: String,
    pub source_dir: String,
    pub skill_md_path: String,
}

/// `planPluginSkillHub`: each skill in the shared hub, then in the native skill folder of
/// every portable harness that does not read the hub. The first plan for a folder wins.
pub fn plan_plugin_skill_hub(
    skills: &[ExtractedSkill],
    portable_platforms: &[String],
    target: SerializerTarget,
) -> Vec<SkillHubPlan> {
    let mut plans = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |dest_dir: String, source_dir: &str| {
        let normalized = dest_dir.replace('\\', "/");
        let normalized = normalized.trim_end_matches('/').to_owned();
        if seen.insert(normalized.clone()) {
            plans.push(SkillHubPlan {
                skill_md_path: format!("{normalized}/SKILL.md"),
                dest_dir: normalized,
                source_dir: source_dir.to_owned(),
            });
        }
    };
    for skill in skills {
        push(
            format!("{AGENTS_SKILL_HUB}{}", skill.name),
            &skill.source_dir,
        );
        for platform_id in portable_platforms {
            if skill_consume_dirs(platform_id, target)
                .iter()
                .any(|d| d == AGENTS_SKILL_HUB)
            {
                continue;
            }
            // The original also skips a native folder equal to the hub; the native folder is
            // the first of `skill_consume_dirs`, so the check above already did.
            if let Some(native) = native_skill_dir(platform_id, target) {
                push(format!("{native}{}", skill.name), &skill.source_dir);
            }
        }
    }
    plans
}
