//! `POST /v1/profiles/:name/rename` (`handleProfileRename` in
//! `src/agent/profile-create-handlers.ts`, `renameProfileCommand` in
//! `src/services/profile-commands.ts`): renames a profile plugin, its plugin-typed resources,
//! its global apply snapshots and the active profile.
//!
//! A name that does not decode is a 400. A library or an `active-profile.json` that cannot be
//! read or written is a 500 with nothing renamed: the rows are written in one transaction.

use js_json_rs::JsonValue;
use serde_json::json;

use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::profile_detail::unsaved_change;
use crate::profile_discard::decode_name;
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

pub(crate) fn handle_profile_rename(request: &Request, segment: &str, ctx: &Ctx) -> Response {
    answer(request, segment, ctx).unwrap_or_else(unsaved_change)
}

/// `None` where the library or a file cannot be read or written, with nothing changed.
fn answer(request: &Request, segment: &str, ctx: &Ctx) -> Option<Response> {
    let selector = match decode_name(request, segment, ctx) {
        Ok(name) => name,
        Err(response) => return Some(response),
    };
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
    // Read before the first write, so a file nested too deep fails with nothing renamed.
    let was_active = crate::library_resource_detail::active_profile_name(ctx.env)?
        .is_some_and(|active| active == old_name);
    if next_name == old_name {
        return Some(renamed(was_active));
    }
    if plugin_model_rs::get_plugin_by_name(&mctx, next_name, None)
        .ok()?
        .is_some_and(|conflicting| conflicting.id != plugin.id)
    {
        return Some(Response::json(409, &json!({"error": "plugin_exists"})));
    }
    let tx = db.conn.unchecked_transaction().ok()?;
    if !plugin_model_rs::update_plugin_name(&mctx, &plugin.id, next_name).ok()? {
        return Some(not_found());
    }
    models_rs::resource::rename_plugin_typed_resources(&mctx, &old_name, next_name).ok()?;
    models_rs::global_apply_snapshot::rename_global_apply_snapshots_profile(
        &mctx, &old_name, next_name,
    )
    .ok()?;
    let dir = db_rs::paths::harnesstap_dir(ctx.env);
    let active_file = db_rs::paths::posix_join(&[&dir, "active-profile.json"]);
    let mut active_text = None;
    if was_active {
        // Before the commit, so a file that cannot be written rolls the rows back.
        let text = std::fs::read(&active_file).ok()?;
        if set_active_profile_name(ctx.env, next_name).is_none() {
            // Best effort: the write may have cut the file short.
            let _ = std::fs::write(&active_file, &text);
            return None;
        }
        active_text = Some(text);
    }
    if tx.commit().is_err() {
        if let Some(text) = active_text {
            std::fs::write(&active_file, text).ok()?;
        }
        return None;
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

    /// An `active-profile.json` nested too deep is refused before the library is renamed.
    #[test]
    fn active_profile_nested_too_deep_fails_before_any_write() {
        let home =
            std::env::temp_dir().join(format!("agent-rs-rename-deep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        crate::boot::boot(&env).unwrap();
        let ctx = Ctx {
            token: "t",
            port: 0,
            version: "0",
            first_run: false,
            state: &Default::default(),
            env: &env,
        };
        let rename = |name: &str| {
            crate::handle(
                &Request {
                    method: "POST".into(),
                    target: "/v1/profiles/global%20default/rename".into(),
                    headers: vec![("Authorization".into(), "Bearer t".into())],
                    body: format!(r#"{{"name":"{name}"}}"#).into_bytes(),
                },
                &ctx,
            )
        };
        let active = home.join(".harnesstap/active-profile.json");
        let deep = format!("{}1{}", "[".repeat(200_000), "]".repeat(200_000));
        let text = format!(r#"{{"name":"global default","j":{deep}}}"#);
        std::fs::write(&active, &text).unwrap();
        assert_eq!(rename("next").unwrap().status, 500);
        assert_eq!(std::fs::read_to_string(&active).unwrap(), text);
        let db = open_library(&env).unwrap();
        let named = |n: &str| {
            plugin_model_rs::get_plugin_by_name(&model(&db, &env), n, None)
                .unwrap()
                .is_some()
        };
        assert!(named("global default") && !named("next"));
        std::fs::write(&active, r#"{"name":"global default"}"#).unwrap();
        assert_eq!(rename("next").unwrap().status, 200);
        assert!(named("next"));
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// A write that fails after the plugin was renamed rolls everything back.
    #[test]
    fn a_rename_that_fails_midway_renames_nothing() {
        let home = crate::test_support::Home::new("rename-midway");
        home.sql(
            r#"INSERT INTO plugins (id, name, version, tags, created_at, updated_at)
               VALUES ('p1', 'work', '1.0.0', '["profile"]', '2026-01-01', '2026-01-01');
               INSERT INTO resources (id, type, name, metadata, content, created_at, updated_at)
               VALUES ('r1', 'plugin', 'work', '{}', '', '', '');
               CREATE TRIGGER refuse BEFORE UPDATE ON resources
               BEGIN SELECT RAISE(ABORT, 'refused'); END;"#,
        );
        let active = home.dot().join("active-profile.json");
        std::fs::write(&active, r#"{"name":"work"}"#).unwrap();
        let (path, body) = ("/v1/profiles/work/rename", r#"{"name":"next"}"#);
        assert_eq!(home.held("POST", path, body), Some(500));
        home.sql("DROP TRIGGER refuse;");
        // A deferred foreign key is checked by the commit alone.
        home.sql(
            "CREATE TABLE late (p TEXT REFERENCES plugins (id) DEFERRABLE INITIALLY DEFERRED);
             CREATE TRIGGER orphan AFTER UPDATE ON plugins
             BEGIN INSERT INTO late VALUES ('none'); END;",
        );
        assert_eq!(home.held("POST", path, body), Some(500));
        let kept = std::fs::read_to_string(&active).unwrap();
        assert_eq!(kept, r#"{"name":"work"}"#);
        home.sql("DROP TRIGGER orphan;");
        assert_eq!(
            home.held("POST", "/v1/profiles/%zz/rename", body),
            Some(400)
        );
        assert_eq!(home.call("POST", path, body), Some(200));
        assert!(
            std::fs::read_to_string(&active)
                .unwrap()
                .contains("\"next\"")
        );
    }
}
