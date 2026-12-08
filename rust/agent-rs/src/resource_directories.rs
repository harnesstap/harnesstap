//! `GET /v1/library/resource-directories` (`handleResourceTrackedDirectoriesList` in
//! `src/agent/resource-tracked-directories-handlers.ts`, on
//! `serializers_rs::resource_tracked_directories`).
//!
//! Held (`None`, the original answers): a custom directory that is not absolute (the original
//! resolves it against its own working folder), and a library or home scan that fails.

use serde_json::{Value, json};
use serializers_rs::resource_tracked_directories::{
    custom_directories, list_resource_tracked_directories,
};

use crate::auth::require_agent_bearer_auth;
use crate::boot::{model, open_library};
use crate::health::resolve_home_root_in;
use crate::{Ctx, Request, Response};

pub(crate) fn handle_resource_directories_list(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let harnesstap_dir = db_rs::paths::harnesstap_dir(ctx.env);
    if custom_directories(&harnesstap_dir)
        .iter()
        .any(|d| !d.starts_with('/'))
    {
        return None;
    }
    // `ensureDbReady`.
    let db = open_library(ctx.env).ok()?;
    let home_root = resolve_home_root_in(ctx.env);
    let directories: Vec<Value> =
        list_resource_tracked_directories(&model(&db, ctx.env), "/", &home_root, &harnesstap_dir)?
            .iter()
            .map(|t| t.json())
            .collect();
    Some(Response::json(200, &json!({ "directories": directories })))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relative_custom_directory_is_held() {
        let home = std::env::temp_dir().join(format!("agent-rs-resdirs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        crate::boot::boot(&env).unwrap();
        let ctx = Ctx {
            token: "t",
            port: 7474,
            version: "0.0.0",
            first_run: false,
            env: &env,
        };
        let request = Request {
            method: "GET".into(),
            target: "/v1/library/resource-directories".into(),
            headers: vec![("Authorization".into(), "Bearer t".into())],
            body: Vec::new(),
        };
        let file = home.join(".harnesstap/resource-tracked-directories.json");
        std::fs::write(&file, r#"{"directories":["/abs","rel/dir"]}"#).unwrap();
        assert!(handle_resource_directories_list(&request, &ctx).is_none());
        std::fs::write(&file, r#"{"directories":["/abs"]}"#).unwrap();
        assert_eq!(
            handle_resource_directories_list(&request, &ctx)
                .unwrap()
                .status,
            200
        );
        std::fs::remove_dir_all(&home).unwrap();
    }
}
