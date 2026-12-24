//! `DELETE /v1/profiles/:name` (`src/agent/parity-handlers/profile-delete.ts`, with
//! `deleteProfileCommand` and `untagProfileCommand` of `src/services/profile-commands.ts`): the
//! `profile` tag is dropped, and with `deletePlugin: true` the plugin too. An active profile's
//! `active-profile.json` is removed.
//!
//! `profile-apply.lock` present or a switch running is a 409, a name that does not decode a 400,
//! and a library or a file that cannot be read or written a 500 with nothing deleted.

use emit_rs::js::trim;
use js_json_rs::JsonValue;
use serde_json::json;

use crate::auth::require_agent_bearer_auth;
use crate::boot::{model, open_library};
use crate::profile_detail::unsaved_change;
use crate::profile_discard::decode_name;
use crate::profile_tag::{PROFILE_PLUGIN_TAG, reserved_name_error};
use crate::{Ctx, Request, Response};

fn refused(status: u16, error: &str, message: &str) -> Response {
    Response::json(status, &json!({ "error": error, "message": message }))
}

/// `parseDeletePluginFlag`: `request.text()`, blank for `false`, then `JSON.parse`.
fn delete_plugin_flag(request: &Request) -> Result<bool, Response> {
    let invalid = |message| Err(refused(400, "invalid_body", message));
    let text = String::from_utf8_lossy(&request.body);
    // `text()` drops one leading byte order mark.
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    if trim(text).is_empty() {
        return Ok(false);
    }
    let Ok(body) = js_json_rs::parse(text) else {
        return invalid("Body must be JSON");
    };
    if !matches!(body, JsonValue::Object(_)) {
        return invalid("Body must be a JSON object");
    }
    match body.get("deletePlugin") {
        None => Ok(false),
        Some(JsonValue::Bool(flag)) => Ok(*flag),
        Some(_) => invalid("deletePlugin must be a boolean"),
    }
}

/// `tryHandle`.
pub(crate) fn handle_profile_delete(request: &Request, segment: &str, ctx: &Ctx) -> Response {
    answer(request, segment, ctx).unwrap_or_else(unsaved_change)
}

/// `None` where the library or a file cannot be read or written, with nothing changed.
fn answer(request: &Request, segment: &str, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    if crate::apply_lock_held(ctx) || crate::switch::in_progress(ctx) {
        return Some(crate::switch::busy());
    }
    let name = match decode_name(request, segment, ctx) {
        Ok(name) => name,
        Err(response) => return Some(response),
    };
    let delete_plugin = match delete_plugin_flag(request) {
        Ok(flag) => flag,
        Err(response) => return Some(response),
    };

    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    if let Some(message) = reserved_name_error(&name) {
        return Some(refused(400, "reserved_name", &message));
    }
    let Some(plugin) = plugin_model_rs::resolve_plugin_selector(&mctx, &name).ok()? else {
        let message = format!("Profile not found: {name}");
        return Some(refused(404, "not_found", &message));
    };
    if !plugin.tags.iter().any(|tag| tag == PROFILE_PLUGIN_TAG) {
        let message = format!("Plugin \"{}\" is not tagged as a profile", plugin.name);
        return Some(refused(400, "not_a_profile", &message));
    }
    let active = plugin_model_rs::profile::active_profile_name(ctx.env)?;
    let was_active = active.as_deref() == Some(plugin.name.as_str());
    let tags: Vec<String> = plugin
        .tags
        .iter()
        .filter(|tag| *tag != PROFILE_PLUGIN_TAG)
        .cloned()
        .collect();

    let tx = db.conn.unchecked_transaction().ok()?;
    plugin_model_rs::set_plugin_tags(&mctx, &plugin.id, &tags).ok()?;
    if delete_plugin && !plugin_model_rs::delete_plugin(&mctx, &plugin.id).ok()? {
        return None;
    }
    let dir = db_rs::paths::harnesstap_dir(ctx.env);
    let active_file = db_rs::paths::posix_join(&[&dir, "active-profile.json"]);
    let mut active_text = None;
    if was_active {
        // Before the commit, so a file that cannot be removed rolls the rows back.
        active_text = Some(std::fs::read(&active_file).ok()?);
        std::fs::remove_file(&active_file).ok()?;
    }
    if tx.commit().is_err() {
        if let Some(text) = active_text {
            std::fs::write(&active_file, text).ok()?;
        }
        return None;
    }
    Some(Response::json(
        200,
        &json!({
            "plugin_id": plugin.id,
            "plugin_name": plugin.name,
            "tags": tags,
            "was_active": was_active,
            "plugin_deleted": delete_plugin,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use crate::test_support::Home;

    #[test]
    fn refusals_touch_nothing() {
        let home = Home::new("profile-delete");
        for name in ["%zz", "%ff"] {
            let path = format!("/v1/profiles/{name}");
            assert_eq!(home.held("DELETE", &path, ""), Some(400), "{name}");
        }
        assert!(!home.library().exists());

        home.sql(
            r#"INSERT INTO plugins (id, name, version, tags, created_at, updated_at)
               VALUES ('p1', 'work', '1.0.0', '["profile"]', '2026-01-01', '2026-01-01');"#,
        );
        let path = "/v1/profiles/work";
        let delete = r#"{"deletePlugin":true}"#;
        assert_eq!(home.held("delete", path, ""), Some(404));
        let lock = home.dot().join("profile-apply.lock");
        std::fs::write(&lock, "1\n").unwrap();
        assert_eq!(home.held("DELETE", path, ""), Some(409));
        // The 409 comes before the body checks.
        assert_eq!(home.held("DELETE", path, "{"), Some(409));
        std::fs::remove_file(&lock).unwrap();

        let active = home.dot().join("active-profile.json");
        let deep = format!("{}1{}", "[".repeat(200), "]".repeat(200));
        std::fs::write(&active, deep).unwrap();
        assert_eq!(home.held("DELETE", path, ""), Some(500));
        std::fs::write(&active, r#"{"name":"work"}"#).unwrap();
        // The delete fails after the tag was dropped: both are rolled back.
        home.sql(
            "CREATE TRIGGER refuse BEFORE DELETE ON plugins
             BEGIN SELECT RAISE(ABORT, 'refused'); END;",
        );
        assert_eq!(home.held("DELETE", path, delete), Some(500));
        home.sql("DROP TRIGGER refuse;");
        // A deferred foreign key is checked by the commit alone.
        home.sql(
            "CREATE TABLE late (p TEXT REFERENCES plugins (id) DEFERRABLE INITIALLY DEFERRED);
             CREATE TRIGGER orphan AFTER UPDATE ON plugins
             BEGIN INSERT INTO late VALUES ('none'); END;",
        );
        for body in ["", delete] {
            assert_eq!(home.held("DELETE", path, body), Some(500));
            let kept = std::fs::read_to_string(&active).unwrap();
            assert_eq!(kept, r#"{"name":"work"}"#);
        }
        home.sql("DROP TRIGGER orphan;");
        assert_eq!(home.call("DELETE", path, delete), Some(200));
        assert!(!active.exists());
        assert_eq!(home.call("DELETE", path, delete), Some(404));
    }
}
