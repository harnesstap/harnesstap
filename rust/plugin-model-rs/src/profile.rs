//! Profile plugins: `isProfilePlugin` (`src/constants/profile.ts`), `listProfilePluginsCommand`
//! (`src/services/profile-commands.ts`) and `getActiveProfileName`
//! (`src/services/active-profile.ts`).

use models_rs::{Ctx, Result};

use crate::{Plugin, get_plugin_by_name, list_plugins};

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

/// `getActiveProfileName`: a non-empty string `name` in `active-profile.json`, except `empty`.
pub fn active_profile_name(env: &dyn db_rs::paths::Env) -> Option<String> {
    let path =
        db_rs::paths::posix_join(&[&db_rs::paths::harnesstap_dir(env), "active-profile.json"]);
    let bytes = std::fs::read(path).ok()?;
    profile_name_from(&String::from_utf8_lossy(&bytes))
}

fn profile_name_from(text: &str) -> Option<String> {
    match js_json_rs::parse(text).ok()?.get("name")? {
        js_json_rs::JsonValue::String(s) if !s.is_empty() && emit_rs::js::trim(s) != "empty" => {
            Some(s.clone())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_names() {
        assert_eq!(
            profile_name_from(r#"{"name":"work"}"#).as_deref(),
            Some("work")
        );
        assert_eq!(profile_name_from(r#"{"name":" empty "}"#), None);
        assert_eq!(profile_name_from(r#"{"name":""}"#), None);
        assert_eq!(profile_name_from(r#"{"name":3}"#), None);
        assert_eq!(profile_name_from("null"), None);
        assert_eq!(profile_name_from("{"), None);
        assert_eq!(
            profile_name_from(r#"{"name":"a","name":"b"}"#).as_deref(),
            Some("b")
        );
    }
}
