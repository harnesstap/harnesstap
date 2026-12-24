//! `GET /v1/marketplaces/reachability` (`handleMarketplacesReachability` in
//! `src/agent/marketplace-handlers.ts`, with `checkMarketplaceReachability` from
//! `src/services/marketplace-reachability.ts`). Reads only.
//!
//! Answered when every visible marketplace is a local folder (`/` or `~/`) or a source that
//! normalizes to nothing. Held (`None`): any other source (the original runs `git ls-remote`,
//! so the default `cursor-public` always holds), one the original resolves against its working
//! folder (`./`, `../`, `file:`, a Windows drive), a folder `read_dir` cannot open (the
//! original's `access(R_OK)` may still pass), and a name or source holding U+FFFD.

use emit_rs::js::trim;
use serde_json::{Map, Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::health::resolve_home_root_in;
use crate::marketplaces::{list_visible_marketplaces, normalize_source};
use crate::{Ctx, Request, Response};

const REQUIRED: &str = "Marketplace URL or path is required";

/// `isLocalFilesystemSource`.
fn is_local_filesystem_source(value: &str) -> bool {
    let b = value.as_bytes();
    ["file:", "/", "./", "../", "~/"]
        .iter()
        .any(|p| value.starts_with(p))
        || (b.len() >= 3
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && matches!(b[2], b'\\' | b'/'))
}

/// `checkLocalPath`. `None` holds.
fn check_local_path(path: &str) -> Option<Result<(), &'static str>> {
    match std::fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Some(Err("Local directory is missing"))
        }
        Err(_) => Some(Err("Local directory is unreachable")),
        Ok(m) if !m.is_dir() => Some(Err("Local path is not a directory")),
        Ok(_) => std::fs::read_dir(path).ok().map(|_| Ok(())),
    }
}

/// `checkMarketplaceReachability`. `None` holds.
fn check(source: &str, ctx: &Ctx) -> Option<Result<(), &'static str>> {
    let trimmed = trim(source);
    if trimmed.is_empty() {
        return Some(Err(REQUIRED));
    }
    let normalized = normalize_source(trimmed, ctx)?;
    if normalized.is_empty() {
        return Some(Err(REQUIRED));
    }
    if !is_local_filesystem_source(trimmed) || normalized.contains('\u{fffd}') {
        return None;
    }
    check_local_path(&normalized)
}

pub(crate) fn handle_marketplaces_reachability(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let harnesstap_dir = db_rs::paths::harnesstap_dir(ctx.env);
    let home_root = resolve_home_root_in(ctx.env);
    let settings = settings_rs::load_settings(&harnesstap_dir);
    let listed = list_visible_marketplaces(&settings.marketplaces, &home_root)?;
    let mut results = Vec::with_capacity(listed.len());
    for entry in &listed {
        if entry.name.contains('\u{fffd}') {
            return None;
        }
        results.push(check(&entry.url, ctx)?);
    }
    let marketplaces: Vec<Value> = listed
        .iter()
        .map(|entry| {
            // `Object.fromEntries`: the last row with a name gives every row of that name.
            let i = listed
                .iter()
                .rposition(|e| e.name == entry.name)
                .unwrap_or_default();
            let mut row = Map::new();
            row.insert("name".into(), json!(entry.name));
            match results[i] {
                Ok(()) => {
                    row.insert("status".into(), json!("healthy"));
                }
                Err(reason) => {
                    row.insert("status".into(), json!("error"));
                    row.insert("reason".into(), json!(reason));
                }
            }
            Value::Object(row)
        })
        .collect();
    let mut response = Response::json(200, &Value::Null);
    response.body =
        emit_rs::json::stringify(&json!({ "marketplaces": marketplaces }), "").into_bytes();
    Some(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(home: &str) -> Option<Response> {
        let env = |name: &str| (name == "HOME").then(|| home.to_owned());
        let ctx = Ctx {
            token: "t",
            port: 0,
            version: "0",
            first_run: false,
            state: &Default::default(),
            env: &env,
        };
        crate::handle(
            &Request {
                method: "GET".into(),
                target: "/v1/marketplaces/reachability".into(),
                headers: vec![("Authorization".into(), "Bearer t".into())],
                body: Vec::new(),
            },
            &ctx,
        )
    }

    /// The default `cursor-public` (git), sources the original resolves against its working
    /// folder, other remotes and U+FFFD hold; an all-local list answers.
    #[test]
    fn sources_past_the_local_checks_hold() {
        let home = std::env::temp_dir().join(format!("agent-rs-mkt-reach-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".harnesstap")).unwrap();
        std::fs::create_dir_all(home.join("m")).unwrap();
        let home_str = home.to_string_lossy().into_owned();
        assert!(call(&home_str).is_none(), "default cursor-public");
        let config = |extra: &str| {
            std::fs::write(
                home.join(".harnesstap/config.jsonc"),
                format!(
                    r#"{{"plugins":{{"marketplaces":[{{"name":"cursor-public","url":"~/m","platforms":["cursor"]}}{extra}]}}}}"#
                ),
            )
            .unwrap();
        };
        config("");
        assert_eq!(call(&home_str).map(|r| r.status), Some(200));
        for url in [
            "./m",
            "../m",
            "file:///m",
            "c:/m",
            "x",
            "github.com:o/r",
            "~/m\u{fffd}",
        ] {
            config(&format!(
                r#",{{"name":"n","url":"{url}","platforms":["cursor"]}}"#
            ));
            assert!(call(&home_str).is_none(), "{url}");
        }
        config(r#",{"name":"n\ufffd","url":"~/m","platforms":["cursor"]}"#);
        assert!(call(&home_str).is_none(), "name");
        let _ = std::fs::remove_dir_all(&home);
    }
}
