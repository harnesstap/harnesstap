//! `GET /v1/plugins/check` and `POST /v1/plugins/update`
//! (`src/agent/parity-handlers/plugin-origin-update.ts`), on the CLI's code.

use std::time::{Duration, Instant};

use agent_rs::boot::{model, open_library};
use agent_rs::{Ctx, Request, Response, Target};
use cli_rs::actions::plugin_origin::{ask_origins, update_origins};
use cli_rs::actions::remote::with_catalog;
use emit_rs::js::trim;
use fs_layer_rs::profile_apply_lock::{LockRefused, ProfileApplyLock};
use js_json_rs::JsonValue;
use plugin_model_rs::origin_check::{frozen_row, plan_origins};
use serde_json::json;

use crate::command::with_command;
use crate::error;

/// How long an update waits for another one, of the CLI or of a check, to end.
const LOCK_WAIT: Duration = Duration::from_secs(60);

/// `readOptionalName`.
fn name_of(text: Option<&str>) -> Option<&str> {
    text.map(trim).filter(|name| !name.is_empty())
}

/// `GET /v1/plugins/check`.
pub(crate) fn check(target: &Target, ctx: &Ctx) -> Response {
    let name = target.param("name");
    let name = name_of(name.as_deref());
    let go = || {
        let db = open_library(ctx.env)?;
        let mctx = model(&db, ctx.env);
        let plan = plan_origins(&mctx, name)?
            .ok_or_else(|| format!("Plugin not found: {}", name.unwrap_or_default()))?;
        let mut rows = plan.rows;
        if !plan.asks.is_empty() {
            rows.extend(with_command(ctx, |command| {
                with_catalog(command, None, None, |catalog, _| {
                    ask_origins(command, catalog, &db, &mctx, &plan.asks)
                })
            })?);
        }
        Ok(Response::json(200, &json!({ "results": rows })))
    };
    go().unwrap_or_else(|message: String| error(500, "check_failed", &message))
}

/// The lock of `withUpstreamUpdateLock`, waited for until `wait` is over.
pub(crate) fn update_lock(ctx: &Ctx, wait: Duration) -> Result<ProfileApplyLock, LockRefused> {
    let start = Instant::now();
    loop {
        match ProfileApplyLock::acquire_plugin_update(ctx.env) {
            Err(LockRefused::Busy(_)) if start.elapsed() < wait => {
                std::thread::sleep(Duration::from_millis(250));
            }
            taken => return taken,
        }
    }
}

/// `POST /v1/plugins/update`.
pub(crate) fn update(request: &Request, ctx: &Ctx) -> Response {
    update_within(request, ctx, LOCK_WAIT)
}

fn update_within(request: &Request, ctx: &Ctx, wait: Duration) -> Response {
    let Ok(body) = js_json_rs::parse(&agent_rs::body::request_text(request)) else {
        return Response::json(400, &json!({ "error": "invalid_json" }));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return Response::json(400, &json!({ "error": "invalid_body" }));
    }
    let name = match body.get("name") {
        Some(JsonValue::String(name)) => name_of(Some(name)),
        _ => None,
    };
    let set = |key: &str| matches!(body.get(key), Some(JsonValue::Bool(true)));
    if name.is_none() && !set("all") {
        return error(400, "invalid_body", "pass a name or --all");
    }
    let failed = |message: String| error(500, "update_failed", &message);
    let _lock = match update_lock(ctx, wait) {
        Ok(lock) => lock,
        Err(LockRefused::Busy(message)) => return error(409, "update_in_progress", &message),
        Err(LockRefused::Io(e)) => return failed(e.to_string()),
    };
    let go = || {
        let db = open_library(ctx.env)?;
        let mctx = model(&db, ctx.env);
        let plan = plan_origins(&mctx, name)?
            .ok_or_else(|| format!("Plugin not found: {}", name.unwrap_or_default()))?;
        let frozen = match name {
            Some(name) if plan.rows.is_empty() && plan.asks.is_empty() => frozen_row(&mctx, name)?,
            _ => None,
        };
        let rows = match frozen {
            Some(row) => vec![row],
            None if plan.rows.is_empty() && plan.asks.is_empty() => Vec::new(),
            None => with_command(ctx, |command| {
                with_catalog(command, None, None, |catalog, config| {
                    let force = set("force");
                    update_origins(
                        command,
                        (catalog, config),
                        &db,
                        &mctx,
                        plan.rows,
                        &plan.asks,
                        force,
                    )
                })
            })?,
        };
        let of = |status: &str| rows.iter().filter(|r| r.status == status).count();
        let summary = json!({
            "updated": of("updated"), "skipped": of("skipped"), "failed": of("failed"),
        });
        Ok(Response::json(
            200,
            &json!({ "results": rows, "summary": summary }),
        ))
    };
    go().unwrap_or_else(failed)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use crate::test_support::{Home, cloud, package};

    const VERSION: &str = r#"{"plugins":[{"orgSlug":"acme","catalogSlug":"tools","slug":"tool","latestVersion":"1.0.0"}]}"#;
    const UPDATE: &str = "/v1/plugins/update";

    /// A home with `tool` 0.9.0 pulled from `acme/tools`, and `mine`, which is the user's own.
    fn home(name: &str) -> Home {
        let home = Home::new(name);
        home.profile("p1", "mine", false);
        home.profile("p2", "tool", false);
        home.sql(
            "UPDATE plugins SET origin = 'catalog', version = '0.9.0', org_slug = 'acme',
               catalog_slug = 'tools', origin_locator = 'acme/tools/tool',
               origin_fingerprint = '0.9.0', origin_fingerprint_kind = 'catalog_version'
             WHERE id = 'p2'",
        );
        home
    }

    #[test]
    fn a_check_and_an_update_bring_the_latest_version() {
        let home = home("origins");
        let latest = || (200, VERSION.to_owned());
        let (root, _requests) = cloud(vec![latest(), latest(), package("tool", json!({}))]);
        home.signed_in(&root);
        let (status, body) = home.json("GET", "/v1/plugins/check?name=tool", "");
        assert_eq!(
            (status, &body["results"][0]["status"]),
            (200, &json!("outdated")),
            "{body}"
        );
        let (status, body) = home.json("POST", UPDATE, r#"{"name":"tool"}"#);
        assert_eq!(status, 200, "{body}");
        assert_eq!(
            body["summary"],
            json!({ "updated": 1, "skipped": 0, "failed": 0 }),
            "{body}"
        );
        assert_eq!(body["results"][0]["local_version"], "1.0.0");
        assert_eq!(home.read(".harnesstap/upstream-update.lock"), None);
    }

    #[test]
    fn a_catalog_that_fails_leaves_the_plugin_as_it_was() {
        let home = home("origins-down");
        let (root, _requests) = cloud(vec![(200, VERSION.to_owned()), (500, "{}".to_owned())]);
        home.signed_in(&root);
        let before = home.rows();
        let (status, body) = home.json("POST", UPDATE, r#"{"name":"tool"}"#);
        assert_eq!(
            (status, &body["summary"]["failed"]),
            (200, &json!(1)),
            "{body}"
        );
        assert_eq!(home.rows(), before);
    }

    #[test]
    fn what_no_catalog_has_is_answered_without_one() {
        let home = home("origins-local");
        let (_, body) = home.unchanged("GET", "/v1/plugins/check?name=mine", "");
        assert_eq!(body["results"][0]["name"], "mine");
        let (status, body) = home.unchanged("GET", "/v1/plugins/check?name=x", "");
        assert_eq!((status, &body["error"]), (500, &json!("check_failed")));
        for (sent, expected) in [
            ("{", "invalid_json"),
            ("[]", "invalid_body"),
            ("{}", "invalid_body"),
        ] {
            let (status, body) = home.unchanged("POST", UPDATE, sent);
            assert_eq!((status, &body["error"]), (400, &json!(expected)));
        }
        home.sql(
            "UPDATE plugins SET origin = 'upstream', origin_locator = 'tool@some',
               origin_fingerprint_kind = '' WHERE id = 'p2'",
        );
        let (status, body) = home.unchanged("POST", UPDATE, r#"{"name":"tool"}"#);
        assert_eq!(
            (status, &body["summary"]["failed"]),
            (200, &json!(1)),
            "{body}"
        );
    }

    #[test]
    fn an_update_waits_for_the_lock_then_gives_up() {
        let home = home("origins-lock");
        let lock = format!("{}\n", std::process::id());
        home.write(".harnesstap/upstream-update.lock", &lock);
        let request = agent_rs::Request {
            method: "POST".into(),
            target: UPDATE.into(),
            headers: Vec::new(),
            body: br#"{"all":true}"#.to_vec(),
        };
        let answer = home.with(&Default::default(), |ctx| {
            super::update_within(&request, ctx, Duration::from_millis(1))
        });
        assert_eq!(answer.status, 409);
        assert_eq!(home.read(".harnesstap/upstream-update.lock"), Some(lock));
    }
}
