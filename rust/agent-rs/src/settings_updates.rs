//! `GET` and `PUT /v1/settings/updates` (`src/agent/parity-handlers/settings-updates.ts`, with
//! `loadUpdateSettings` and `saveUpdateSettings` of `src/config/settings.ts`). A `PUT` rewrites
//! the settings file as plain JSON (comments dropped, a file that does not parse replaced), as
//! the original does.
//!
//! A number out of range in the body is a 400, a settings file that cannot be written a 500.

use serde_json::{Map, Value, json};
use settings_rs::{is_update_frequency, is_update_mode};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::{Ctx, Request, Response};

/// `parseUpdateSettingsPatch`: the patch or the error message.
fn parse_patch(body: &Value) -> Result<&Map<String, Value>, String> {
    let Value::Object(patch) = body else {
        return Err("body must be an object".into());
    };
    let unknown = emit_rs::js::ordered_entries(patch)
        .into_iter()
        .map(|(key, _)| key)
        .find(|key| !matches!(key.as_str(), "mode" | "frequency" | "prompted"));
    if let Some(key) = unknown {
        return Err(format!("unknown key: {key}"));
    }
    let bad = |key: &str, valid: fn(&Value) -> bool| patch.get(key).is_some_and(|v| !valid(v));
    if bad("mode", is_update_mode) {
        Err("mode must be off, notify or install".into())
    } else if bad("frequency", is_update_frequency) {
        Err("frequency must be hourly, daily or weekly".into())
    } else if bad("prompted", Value::is_boolean) {
        Err("prompted must be true or false".into())
    } else {
        Ok(patch)
    }
}

/// `tryHandle`.
pub(crate) fn handle_settings_updates(request: &Request, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    let dir = db_rs::paths::harnesstap_dir(ctx.env);
    let error = |status: u16, error: &str, message: &str| {
        Response::json(status, &json!({ "error": error, "message": message }))
    };
    match request.method.as_str() {
        "GET" => Response::json(200, &settings_rs::load_update_settings(&dir).to_value()),
        "PUT" => {
            let Some(body) = request_json(request) else {
                return Response::json(400, &json!({ "error": "invalid_json" }));
            };
            let Some(body) = body.to_value() else {
                return error(400, "invalid_body", "body holds a number out of range");
            };
            let patch = match parse_patch(&body) {
                Ok(patch) => patch,
                Err(message) => return error(400, "invalid_body", &message),
            };
            match settings_rs::save_update_settings(&dir, patch) {
                Ok(saved) => Response::json(200, &saved.to_value()),
                Err(_) => error(
                    500,
                    "settings_unwritable",
                    "The settings file cannot be written",
                ),
            }
        }
        _ => Response::json(405, &json!({ "error": "method_not_allowed" })),
    }
}

#[cfg(test)]
mod tests {
    use crate::test_support::Home;

    #[test]
    fn refusals_touch_nothing() {
        let home = Home::new("settings-updates");
        let path = "/v1/settings/updates";
        let config = home.dot().join("config.jsonc");
        let valid = r#"{"mode":"off"}"#;
        // Settings only `JSON.parse` reads: a surrogate escape, a number past f64, deep nesting.
        let deep = format!("{}1{}", "[".repeat(200), "]".repeat(200));
        for text in [r#"{"x":"\ud800"}"#, r#"{"x":1e999}"#, deep.as_str()] {
            std::fs::write(&config, text).unwrap();
            assert_eq!(home.held("PUT", path, valid), Some(500), "{text}");
            assert_eq!(home.held("GET", path, ""), Some(500), "{text}");
        }
        std::fs::write(&config, "{}").unwrap();
        for body in [r#"{"mode":1e999}"#, r#"{"\ud800":1}"#] {
            assert_eq!(home.held("PUT", path, body), Some(400), "{body}");
        }
        assert_eq!(home.held("HEAD", path, ""), Some(404));
        // A settings path that cannot be written.
        std::fs::remove_file(&config).unwrap();
        std::fs::create_dir(&config).unwrap();
        assert_eq!(home.held("PUT", path, valid), Some(500));
        assert!(!home.library().exists());
    }
}
