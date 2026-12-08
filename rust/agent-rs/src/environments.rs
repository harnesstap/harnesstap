//! `src/agent/environment-handlers.ts` (`GET /v1/environments`).

use serde_json::{Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::boot::{model, open_library};
use crate::{Ctx, Request, Response};

/// `None`: the library cannot be opened, the original answers.
pub(crate) fn handle_environments_list(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let db = open_library(ctx.env).ok()?;
    let environments = models_rs::environment::list_environments(&model(&db, ctx.env)).ok()?;
    let environments: Vec<Value> = environments
        .iter()
        .map(|e| {
            json!({
                "id": e.id,
                "name": e.name,
                // `environment.description || null`
                "description": if e.description.is_empty() { Value::Null } else { json!(e.description) },
            })
        })
        .collect();
    Some(Response::json(
        200,
        &json!({ "environments": environments }),
    ))
}
