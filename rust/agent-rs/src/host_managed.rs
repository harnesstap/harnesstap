//! `buildHostManagedStatus` (`src/services/cursor-host-managed-skills.ts`): the skills Cursor
//! brings itself, and those with the same name as one of the user's or of the profile's.

use serde_json::{Value, json};

use crate::inventory::scan_cursor_host_managed_skills;
use crate::profile_add_resource::Thrown;

/// `contents` is the profile's, null without one.
pub(crate) fn host_managed(home: &str, contents: &Value) -> Thrown<Value> {
    let cursor = platforms_rs::get_platform("cursor");
    let configured = cursor
        .and_then(|p| p.host_managed_paths)
        .and_then(|h| h.skills)
        .unwrap_or("~/.cursor/skills-cursor/");
    let user_configured = cursor
        .and_then(|p| p.global_paths.skills)
        .unwrap_or("~/.cursor/skills/");
    let skills = scan_cursor_host_managed_skills(home, configured)
        .map_err(|_| "The skills Cursor brings cannot be read".to_owned())?;
    let user_root = serializers_rs::scanner::resolve_configured_path(home, user_configured);
    let user_display = user_configured.strip_suffix('/').unwrap_or(user_configured);
    let profile_skill = |name: &str| {
        contents["resources"]
            .as_array()?
            .iter()
            .find(|r| r["type"] == "skill" && r["name"] == *name)
    };
    // The skills are sorted by name, so the collisions are too.
    let mut collisions = Vec::new();
    for skill in &skills {
        let mut add = |overlap: &str, source: Value| {
            collisions.push(json!({
                "name": skill.name,
                "host_source": skill.source,
                "user_source": source,
                "overlap": overlap,
            }));
        };
        if let Some(resource) = profile_skill(&skill.name) {
            add("profile_skill", resource["source"].clone());
        }
        let file = serializers_rs::js::join(&[&user_root, &skill.name, "SKILL.md"]);
        if std::path::Path::new(&file).exists() {
            let source = format!("{user_display}/{}/SKILL.md", skill.name);
            add("user_skill", json!(source));
        }
    }
    let skills: Vec<Value> = skills
        .iter()
        .map(|skill| {
            json!({"name": skill.name, "source": skill.source, "description": skill.description})
        })
        .collect();
    Ok(json!({"cursor": {"skills": skills, "collisions": collisions}}))
}
