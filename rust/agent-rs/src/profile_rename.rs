//! `POST /v1/profiles/:name/rename` (`handleProfileRename` in
//! `src/agent/profile-create-handlers.ts`, `renameProfileCommand` in
//! `src/services/profile-commands.ts`): renames a profile plugin, its plugin-typed resources,
//! its global apply snapshots and the active profile.
//!
//! Held (`None`, the original answers): a name `decodeURIComponent` rejects, a library that
//! cannot be read or written, and an `active-profile.json` that cannot be written.

use js_json_rs::JsonValue;
use serde_json::json;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::{Ctx, Request, Response};

/// `CLEARED_GLOBAL_PROFILE_NAME`.
const CLEARED_GLOBAL_PROFILE_NAME: &str = "empty";
/// `PROFILE_PLUGIN_TAG`.
const PROFILE_PLUGIN_TAG: &str = "profile";

/// `^/v1/profiles/([^/]+)/rename$`: the still-encoded name.
pub(crate) fn rename_segment(pathname: &str) -> Option<&str> {
    pathname
        .strip_prefix("/v1/profiles/")?
        .strip_suffix("/rename")
        .filter(|s| !s.is_empty() && !s.contains('/'))
}

fn bad_request(error: &str, message: Option<String>) -> Response {
    match message {
        Some(message) => Response::json(400, &json!({"error": error, "message": message})),
        None => Response::json(400, &json!({"error": error})),
    }
}

pub(crate) fn handle_profile_rename(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Option<Response> {
    // The route decodes the name before the handler checks the token.
    let selector = crate::library_resource_files::decode_uri_component(segment)?;
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let Some(body) = request_json(request) else {
        return Some(bad_request("invalid_body", None));
    };
    let next_input = match &body {
        JsonValue::Object(_) => match body.get("name") {
            Some(JsonValue::String(name)) => name.clone(),
            _ => return Some(name_not_string()),
        },
        _ => return Some(name_not_string()),
    };
    let trim = emit_rs::js::trim;
    let reserved = |message: String| bad_request("reserved_name", Some(message));
    // `isEmptyBuiltinProfile(selector)`.
    if trim(&selector) == CLEARED_GLOBAL_PROFILE_NAME {
        return Some(reserved(format!(
            "\"{CLEARED_GLOBAL_PROFILE_NAME}\" is a reserved profile name and cannot be renamed"
        )));
    }
    let next_name = trim(&next_input);
    if next_name.is_empty() {
        return Some(bad_request("invalid_name", None));
    }
    // `isReservedProfileName(nextName)`.
    if next_name == CLEARED_GLOBAL_PROFILE_NAME {
        return Some(reserved(format!(
            "\"{CLEARED_GLOBAL_PROFILE_NAME}\" is a reserved profile name"
        )));
    }
    let not_found = || {
        Response::json(
            404,
            &json!({"error": "not_found", "message": format!("Profile not found: {selector}")}),
        )
    };
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let Some(plugin) = plugin_model_rs::resolve_plugin_selector(&mctx, &selector).ok()? else {
        return Some(not_found());
    };
    if !plugin.tags.iter().any(|t| t == PROFILE_PLUGIN_TAG) {
        return Some(bad_request(
            "not_a_profile",
            Some(format!(
                "Plugin \"{}\" is not tagged as a profile",
                plugin.name
            )),
        ));
    }
    let old_name = plugin.name.clone();
    let renamed = |was_active: bool| {
        Response::json(
            200,
            &json!({
                "old_name": old_name,
                "name": next_name,
                "plugin_id": plugin.id,
                "was_active": was_active,
            }),
        )
    };
    if next_name == old_name {
        let was_active = crate::library_resource_detail::active_profile_name(ctx.env)
            .is_some_and(|active| active == old_name);
        return Some(renamed(was_active));
    }
    if plugin_model_rs::get_plugin_by_name(&mctx, next_name, None)
        .ok()?
        .is_some_and(|conflicting| conflicting.id != plugin.id)
    {
        return Some(Response::json(409, &json!({"error": "plugin_exists"})));
    }
    if !plugin_model_rs::update_plugin_name(&mctx, &plugin.id, next_name).ok()? {
        return Some(not_found());
    }
    models_rs::resource::rename_plugin_typed_resources(&mctx, &old_name, next_name).ok()?;
    models_rs::global_apply_snapshot::rename_global_apply_snapshots_profile(
        &mctx, &old_name, next_name,
    )
    .ok()?;
    let was_active = crate::library_resource_detail::active_profile_name(ctx.env)
        .is_some_and(|active| active == old_name);
    if was_active {
        set_active_profile_name(ctx.env, next_name)?;
    }
    Some(renamed(was_active))
}

fn name_not_string() -> Response {
    bad_request("invalid_body", Some("name must be a string".into()))
}

/// `setActiveProfileName`: `{"name": ...}` pretty-printed with a trailing newline.
fn set_active_profile_name(env: &dyn db_rs::paths::Env, name: &str) -> Option<()> {
    let dir = db_rs::paths::harnesstap_dir(env);
    std::fs::create_dir_all(&dir).ok()?;
    let path = db_rs::paths::posix_join(&[&dir, "active-profile.json"]);
    let text = serde_json::to_string_pretty(&json!({ "name": name })).ok()?;
    std::fs::write(path, format!("{text}\n")).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_segments() {
        assert_eq!(rename_segment("/v1/profiles/work/rename"), Some("work"));
        assert_eq!(rename_segment("/v1/profiles/a%2Fb/rename"), Some("a%2Fb"));
        assert_eq!(rename_segment("/v1/profiles//rename"), None);
        assert_eq!(rename_segment("/v1/profiles/a/b/rename"), None);
        assert_eq!(rename_segment("/v1/profiles/work"), None);
        assert_eq!(rename_segment("/v1/plugins/work/rename"), None);
    }
}
