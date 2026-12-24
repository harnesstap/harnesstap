//! `src/agent/telemetry-handlers.ts` (`GET` and `PUT /v1/telemetry`) with
//! `getTelemetryConsentStatus` and `setTelemetryConsent` (`src/telemetry/consent.ts`).
//!
//! Held (the original answers): a `PUT` that leaves telemetry enabled, since the original then
//! sends `trackDesktopStartup`'s event, and a `PUT` over a config file the original would
//! replace because it cannot read it as an object.

use std::path::Path;

use js_json_rs::JsonValue;
use serde_json::{Map, Value, json};
use telemetry_rs::{
    TELEMETRY_NOT_TRACKED_LINES, TELEMETRY_SCOPE_SUMMARY, TELEMETRY_TRACKED_LINES,
    is_telemetry_enabled, read_telemetry_config_preference, resolve_posthog_project_api_key,
    telemetry_env_flag,
};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::{Ctx, Request, Response};

const TELEMETRY_CONSENT_TITLE: &str = "Usage telemetry";

/// `telemetryConfigPath`: `config.jsonc`, unless only the legacy `config.json` exists.
fn telemetry_config_path(harnesstap_dir: &str) -> String {
    let jsonc = Path::new(harnesstap_dir).join("config.jsonc");
    let json = Path::new(harnesstap_dir).join("config.json");
    let path = if jsonc.exists() || !json.exists() {
        jsonc
    } else {
        json
    };
    path.to_string_lossy().into_owned()
}

/// `getTelemetryConsentStatus`.
fn consent_status(env: telemetry_rs::Env, harnesstap_dir: &str) -> Value {
    let flag = telemetry_env_flag(env);
    let preference = read_telemetry_config_preference(harnesstap_dir);
    json!({
        "enabled": is_telemetry_enabled(env, harnesstap_dir),
        "consented": preference.is_some(),
        "preference": preference,
        "env_override": flag,
        "needs_consent": flag.is_none() && preference.is_none(),
        "copy": {
            "title": TELEMETRY_CONSENT_TITLE,
            "body": TELEMETRY_SCOPE_SUMMARY,
            "tracked": TELEMETRY_TRACKED_LINES,
            "not_tracked": TELEMETRY_NOT_TRACKED_LINES,
        },
    })
}

/// `readToolkitConfigRecord` for a write: `None` when the file exists but is not a JSON
/// object, which the original would replace with `{}` and its one key.
fn config_record_for_write(path: &str) -> Option<Map<String, Value>> {
    let text = match std::fs::read(path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(Map::new()),
        Err(_) => return None,
    };
    match settings_rs::parse_jsonc(&text) {
        Ok(Value::Object(record)) => Some(record),
        _ => None,
    }
}

/// `setTelemetryConsent`'s write: `persistTelemetryPreference` or `clearTelemetryPreference`.
fn write_preference(
    harnesstap_dir: &str,
    path: &str,
    mut record: Map<String, Value>,
    enabled: Option<bool>,
) -> Result<(), String> {
    let mut telemetry = match record.get("telemetry") {
        Some(Value::Object(previous)) => previous.clone(),
        _ => Map::new(),
    };
    match enabled {
        Some(enabled) => {
            telemetry.insert("enabled".to_owned(), Value::Bool(enabled));
        }
        None => {
            telemetry.shift_remove("enabled");
        }
    }
    record.insert("telemetry".to_owned(), Value::Object(telemetry));
    settings_rs::write_toolkit_config_record(harnesstap_dir, &record, Some(path))
}

pub(crate) fn handle_telemetry_get(request: &Request, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    let env = |name: &str| ctx.env.var(name);
    let dir = db_rs::paths::harnesstap_dir(ctx.env);
    Response::json(200, &consent_status(&env, &dir))
}

/// `None`: held, the original answers.
pub(crate) fn handle_telemetry_put(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let Some(body) = request_json(request) else {
        return Some(Response::json(
            400,
            &json!({ "error": "invalid_json", "message": "Request body must be JSON" }),
        ));
    };
    // `!body || typeof body !== "object"`: arrays pass, and have no `enabled`.
    let enabled = match &body {
        JsonValue::Object(_) => body.get("enabled"),
        JsonValue::Array(_) => None,
        _ => {
            return Some(Response::json(
                400,
                &json!({ "error": "invalid_body", "message": "Request body must be an object" }),
            ));
        }
    };
    let enabled = match enabled {
        Some(JsonValue::Null) => None,
        Some(JsonValue::Bool(b)) => Some(*b),
        _ => {
            return Some(Response::json(
                400,
                &json!({ "error": "invalid_enabled", "message": "enabled must be a boolean or null" }),
            ));
        }
    };
    let env = |name: &str| ctx.env.var(name);
    // `isTelemetryEnabled` once the preference is written: then the original tracks a
    // Desktop startup, which is not ported.
    let allowed = telemetry_env_flag(&env).unwrap_or(enabled == Some(true));
    if allowed && resolve_posthog_project_api_key(&env).is_some() {
        return None;
    }
    let dir = db_rs::paths::harnesstap_dir(ctx.env);
    let path = telemetry_config_path(&dir);
    let record = config_record_for_write(&path)?;
    if write_preference(&dir, &path, record, enabled).is_err() {
        return None;
    }
    Some(Response::json(200, &consent_status(&env, &dir)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("agent-rs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.to_string_lossy().into_owned()
    }

    #[test]
    fn the_config_path_prefers_jsonc_unless_only_json_exists() {
        let dir = temp_dir("path");
        assert!(telemetry_config_path(&dir).ends_with("config.jsonc"));
        std::fs::write(Path::new(&dir).join("config.json"), "{}").unwrap();
        assert!(telemetry_config_path(&dir).ends_with("config.json"));
        std::fs::write(Path::new(&dir).join("config.jsonc"), "{}").unwrap();
        assert!(telemetry_config_path(&dir).ends_with("config.jsonc"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writes_keep_other_keys_in_place_and_clearing_drops_only_enabled() {
        let dir = temp_dir("write");
        let path = Path::new(&dir).join("config.jsonc");
        std::fs::write(
            &path,
            "{\n  // kept keys\n  \"a\": 1,\n  \"telemetry\": { \"enabled\": true, \"x\": 2 },\n  \"b\": [true],\n}\n",
        )
        .unwrap();
        let path = path.to_string_lossy().into_owned();
        let record = config_record_for_write(&path).unwrap();
        write_preference(&dir, &path, record, Some(false)).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\n  \"a\": 1,\n  \"telemetry\": {\n    \"enabled\": false,\n    \"x\": 2\n  },\n  \"b\": [\n    true\n  ]\n}\n"
        );
        let record = config_record_for_write(&path).unwrap();
        write_preference(&dir, &path, record, None).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\n  \"a\": 1,\n  \"telemetry\": {\n    \"x\": 2\n  },\n  \"b\": [\n    true\n  ]\n}\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_config_that_is_not_an_object_is_held() {
        let dir = temp_dir("held");
        let path = Path::new(&dir).join("config.jsonc");
        std::fs::create_dir_all(&path).unwrap();
        assert_eq!(config_record_for_write(&path.to_string_lossy()), None);
        std::fs::remove_dir(&path).unwrap();
        for text in ["[1]", "{ broken", "7"] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(
                config_record_for_write(&path.to_string_lossy()),
                None,
                "{text}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_status_follows_the_env_flag_and_the_preference() {
        let dir = temp_dir("status");
        let unset = |_: &str| None::<String>;
        let status = consent_status(&unset, &dir);
        assert_eq!(status["needs_consent"], json!(true));
        assert_eq!(status["env_override"], Value::Null);
        assert_eq!(status["enabled"], json!(false));
        std::fs::write(
            Path::new(&dir).join("config.jsonc"),
            "{\"telemetry\":{\"enabled\":true}}",
        )
        .unwrap();
        let status = consent_status(&unset, &dir);
        assert_eq!(status["enabled"], json!(true));
        assert_eq!(status["preference"], json!(true));
        assert_eq!(status["consented"], json!(true));
        assert_eq!(status["needs_consent"], json!(false));
        let on = |name: &str| (name == "HARNESSTAP_TELEMETRY").then(|| "1".to_owned());
        assert_eq!(consent_status(&on, &dir)["env_override"], json!(true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn put(home: &str, telemetry_env: Option<&str>, body: &str) -> Option<Response> {
        let env = |name: &str| match name {
            "HOME" => Some(home.to_owned()),
            "HARNESSTAP_TELEMETRY" => telemetry_env.map(str::to_owned),
            _ => None,
        };
        let ctx = Ctx {
            token: "t",
            port: 0,
            version: "",
            first_run: false,
            state: &Default::default(),
            env: &env,
        };
        let request = Request {
            method: "PUT".into(),
            target: "/v1/telemetry".into(),
            headers: vec![("Authorization".into(), "Bearer t".into())],
            body: body.as_bytes().to_vec(),
        };
        handle_telemetry_put(&request, &ctx)
    }

    #[test]
    fn a_put_that_turns_telemetry_on_is_held_before_any_write() {
        let home = temp_dir("put");
        let config = Path::new(&home).join(".harnesstap/config.jsonc");
        assert!(put(&home, None, r#"{"enabled":true}"#).is_none());
        assert!(put(&home, Some("1"), r#"{"enabled":false}"#).is_none());
        assert!(!config.exists());
        assert_eq!(
            put(&home, None, r#"{"enabled":false}"#).map(|r| r.status),
            Some(200)
        );
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            "{\n  \"telemetry\": {\n    \"enabled\": false\n  }\n}\n"
        );
        assert_eq!(
            put(&home, Some("0"), r#"{"enabled":true}"#).map(|r| r.status),
            Some(200)
        );
        let _ = std::fs::remove_dir_all(&home);
    }
}
