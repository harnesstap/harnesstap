//! `GET /v1/library/plugins` (`handleLibraryPlugins` in `src/agent/profile-library-handlers.ts`).

use serde_json::{Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::boot::{model, open_library};
use crate::{Ctx, Request, Response};

/// `None`: the library cannot be read, the original answers.
pub(crate) fn handle_library_plugins(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let db = open_library(ctx.env).ok()?;
    let plugins: Vec<Value> = plugin_model_rs::list_plugins(&model(&db, ctx.env))
        .ok()?
        .into_iter()
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.name,
                "version": p.version,
                "tags": p.tags,
                // `plugin.description ?? null`: always a string here.
                "description": p.description,
            })
        })
        .collect();
    Some(Response::json(200, &json!({ "plugins": plugins })))
}
