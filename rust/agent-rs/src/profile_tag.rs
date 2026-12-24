//! `POST /v1/profiles/:name/tag` (`handleProfileTag` in `src/agent/profile-create-handlers.ts`,
//! `tagProfileCommand` in `src/services/profile-commands.ts`): adds the `profile` tag to a
//! plugin.
//!
//! A name that does not decode is a 400, a library that cannot be read or written a 500.

use serde_json::json;

use crate::boot::{model, open_library};
use crate::profile_detail::unsaved_change;
use crate::profile_discard::decode_name;
use crate::{Ctx, Request, Response};

/// `CLEARED_GLOBAL_PROFILE_NAME`.
const CLEARED_GLOBAL_PROFILE_NAME: &str = "empty";
/// `PROFILE_PLUGIN_TAG`.
pub(crate) const PROFILE_PLUGIN_TAG: &str = "profile";

/// `^/v1/profiles/([^/]+)/tag$`: the still-encoded name.
pub(crate) fn tag_segment(pathname: &str) -> Option<&str> {
    pathname
        .strip_prefix("/v1/profiles/")?
        .strip_suffix("/tag")
        .filter(|s| !s.is_empty() && !s.contains('/'))
}

pub(crate) fn handle_profile_tag(request: &Request, segment: &str, ctx: &Ctx) -> Response {
    answer(request, segment, ctx).unwrap_or_else(unsaved_change)
}

/// `None` where the library or a file cannot be read or written, with nothing changed.
fn answer(request: &Request, segment: &str, ctx: &Ctx) -> Option<Response> {
    let name = match decode_name(request, segment, ctx) {
        Ok(name) => name,
        Err(response) => return Some(response),
    };
    let not_found =
        |message: String| Response::json(404, &json!({"error": "not_found", "message": message}));
    if let Some(message) = reserved_name_error(&name) {
        return Some(not_found(message));
    }
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    Some(match tag_profile_command(&mctx, &name)? {
        Ok((plugin_id, tags)) => {
            Response::json(200, &json!({"plugin_id": plugin_id, "tags": tags}))
        }
        Err(message) => not_found(message),
    })
}

/// `isEmptyBuiltinProfile`: the `ProfileReservedNameError` message, checked before the library
/// opens.
pub(crate) fn reserved_name_error(name: &str) -> Option<String> {
    (emit_rs::js::trim(name) == CLEARED_GLOBAL_PROFILE_NAME).then(|| {
        format!(
            "\"{CLEARED_GLOBAL_PROFILE_NAME}\" is a reserved profile name and cannot be created, renamed to, or deleted"
        )
    })
}

/// `tagProfileCommand`: `Ok((plugin_id, tags))`, `Err(message)` where it throws, `None` (hold)
/// where the library cannot be read or written.
pub(crate) fn tag_profile_command(
    mctx: &models_rs::Ctx,
    name: &str,
) -> Option<Result<(String, Vec<String>), String>> {
    if let Some(message) = reserved_name_error(name) {
        return Some(Err(message));
    }
    let Some(plugin) = plugin_model_rs::resolve_plugin_selector(mctx, name).ok()? else {
        return Some(Err(format!("Plugin not found: {name}")));
    };
    let mut tags: Vec<String> = Vec::new();
    for tag in plugin
        .tags
        .iter()
        .map(String::as_str)
        .chain([PROFILE_PLUGIN_TAG])
    {
        if !tags.iter().any(|t| t == tag) {
            tags.push(tag.to_owned());
        }
    }
    plugin_model_rs::set_plugin_tags(mctx, &plugin.id, &tags).ok()?;
    Some(Ok((plugin.id, tags)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_segments() {
        assert_eq!(tag_segment("/v1/profiles/work/tag"), Some("work"));
        assert_eq!(tag_segment("/v1/profiles/a%2Fb/tag"), Some("a%2Fb"));
        assert_eq!(tag_segment("/v1/profiles//tag"), None);
        assert_eq!(tag_segment("/v1/profiles/a/b/tag"), None);
        assert_eq!(tag_segment("/v1/profiles/work"), None);
        assert_eq!(tag_segment("/v1/plugins/work/tag"), None);
    }
}
