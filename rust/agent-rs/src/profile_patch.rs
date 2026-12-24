//! `PATCH /v1/profiles/:name` (`handleProfilePatch` in `src/agent/profile-edit-handlers.ts`,
//! `updateProfileMetadata` in `src/services/profile-edit.ts`): sets a profile's description
//! and tags (trimmed, deduplicated, `profile` kept), marks it dirty, and answers its detail.
//!
//! A name that does not decode is a 400, a library that cannot be read or written a 500.

use js_json_rs::JsonValue;
use serde_json::json;

use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::profile_detail::{profile_detail, resolve_profile, unsaved_change};
use crate::profile_discard::decode_name;
use crate::{Ctx, Request, Response};

/// `PROFILE_PLUGIN_TAG`.
const PROFILE_PLUGIN_TAG: &str = "profile";

fn bad_request(error: &str, message: Option<&str>) -> Response {
    match message {
        Some(message) => Response::json(400, &json!({"error": error, "message": message})),
        None => Response::json(400, &json!({"error": error})),
    }
}

/// The body's `description` and `tags`, or the answer for a body the original rejects.
fn parse_body(body: Option<JsonValue>) -> Result<(Option<String>, Option<Vec<String>>), Response> {
    let Some(body) = body else {
        return Err(bad_request("invalid_json", None));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return Err(bad_request("invalid_body", None));
    }
    let description = match body.get("description") {
        None => None,
        Some(JsonValue::String(s)) => Some(s.clone()),
        Some(_) => {
            return Err(bad_request(
                "invalid_description",
                Some("description must be a string"),
            ));
        }
    };
    let tags = match body.get("tags") {
        None => None,
        Some(JsonValue::Array(items)) => Some(
            items
                .iter()
                .map(|item| match item {
                    JsonValue::String(s) => Ok(s.clone()),
                    _ => Err(()),
                })
                .collect::<Result<Vec<_>, ()>>()
                .map_err(|()| invalid_tags())?,
        ),
        Some(_) => return Err(invalid_tags()),
    };
    if description.is_none() && tags.is_none() {
        return Err(bad_request(
            "invalid_body",
            Some("Provide description and/or tags to update"),
        ));
    }
    Ok((description, tags))
}

fn invalid_tags() -> Response {
    bad_request("invalid_tags", Some("tags must be an array of strings"))
}

/// The tags `updateProfileMetadata` writes: trimmed, blank ones dropped, first occurrence kept,
/// `profile` added last when missing.
fn next_tags(tags: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tag in tags.iter().map(|t| emit_rs::js::trim(t)) {
        if !tag.is_empty() && !out.iter().any(|t| t == tag) {
            out.push(tag.to_owned());
        }
    }
    if !out.iter().any(|t| t == PROFILE_PLUGIN_TAG) {
        out.push(PROFILE_PLUGIN_TAG.to_owned());
    }
    out
}

pub(crate) fn handle_profile_patch(request: &Request, segment: &str, ctx: &Ctx) -> Response {
    answer(request, segment, ctx).unwrap_or_else(unsaved_change)
}

/// `None` where the library or a file cannot be read or written, with nothing changed.
fn answer(request: &Request, segment: &str, ctx: &Ctx) -> Option<Response> {
    let selector = match decode_name(request, segment, ctx) {
        Ok(name) => name,
        Err(response) => return Some(response),
    };
    let (description, tags) = match parse_body(request_json(request)) {
        Ok(fields) => fields,
        Err(response) => return Some(response),
    };
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let profile = match resolve_profile(&mctx, &selector)? {
        Ok(profile) => profile,
        Err(response) => return Some(response),
    };
    let tx = db.conn.unchecked_transaction().ok()?;
    if let Some(description) = &description {
        plugin_model_rs::update_plugin_description(&mctx, &profile.id, description).ok()?;
    }
    if let Some(tags) = &tags {
        plugin_model_rs::set_plugin_tags(&mctx, &profile.id, &next_tags(tags)).ok()?;
    }
    // A frozen profile keeps its new description and tags, and is not marked dirty.
    if profile.frozen_at.as_deref().is_some_and(|f| !f.is_empty()) {
        tx.commit().ok()?;
        return Some(bad_request(
            "edit_failed",
            Some(&format!(
                "Plugin {}@{} is frozen and cannot be marked dirty",
                profile.name, profile.version
            )),
        ));
    }
    plugin_model_rs::versioning::mark_plugin_dirty(&mctx, &profile.id).ok()?;
    // `getProfileDetail(refreshed.name)`: the detail of the latest plugin with that name.
    let refreshed = plugin_model_rs::get_plugin_by_id(&mctx, &profile.id)
        .ok()?
        .unwrap_or(profile);
    let profile = match resolve_profile(&mctx, &refreshed.name)? {
        Ok(profile) => profile,
        Err(response) => return Some(response),
    };
    let detail = profile_detail(&mctx, ctx, &profile)?;
    tx.commit().ok()?;
    Some(Response::json(200, &detail))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn next_tags_trim_dedupe_and_keep_profile() {
        assert_eq!(
            next_tags(&strings(&[" a ", "b", "a", "  ", ""])),
            strings(&["a", "b", "profile"])
        );
        assert_eq!(
            next_tags(&strings(&["profile", "x"])),
            strings(&["profile", "x"])
        );
        assert_eq!(next_tags(&[]), strings(&["profile"]));
    }

    #[test]
    fn refusals_and_failures_change_nothing() {
        let home = crate::test_support::Home::new("profile-patch");
        home.sql(
            r#"INSERT INTO plugins (id, name, version, tags, frozen_at, created_at, updated_at) VALUES
               ('p1', 'work', '1.0.0', '["profile"]', NULL, '2026-01-01', '2026-01-01');"#,
        );
        let body = r#"{"description":"New","tags":["a"]}"#;
        let patch = |name: &str| home.held("PATCH", &format!("/v1/profiles/{name}"), body);
        assert_eq!(patch("%zz"), Some(400));
        home.sql(
            "CREATE TRIGGER refuse BEFORE UPDATE OF tags ON plugins
             BEGIN SELECT RAISE(ABORT, 'refused'); END;",
        );
        assert_eq!(patch("work"), Some(500));
        assert_eq!(home.held("POST", "/v1/profiles/work/tag", ""), Some(500));
        home.sql("DROP TRIGGER refuse;");
        let (status, answer) = home.json("PATCH", "/v1/profiles/work", body);
        assert_eq!(
            (status, &answer["profile"]["description"]),
            (200, &json!("New")),
            "{answer}"
        );
        assert_eq!(home.call("POST", "/v1/profiles/work/tag", ""), Some(200));
        assert_eq!(home.call("POST", "/v1/profiles/%ff/tag", ""), Some(400));
    }
}
