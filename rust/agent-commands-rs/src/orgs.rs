//! `GET /v1/cloud/auth/orgs` and `POST /v1/cloud/auth/orgs/switch`
//! (`src/agent/parity-handlers/cloud-orgs.ts`): the orgs of the signed-in user, and which one is
//! current.

use std::path::Path;

use agent_rs::body::request_json;
use agent_rs::{Ctx, Request, Response};
use cloud_rs::account::{Account, Run, set_org};
use cloud_rs::device_login::whoami;
use cloud_rs::session::Session;
use emit_rs::js::{to_string, trim};
use js_json_rs::JsonValue;
use serde_json::{Value, json};

use crate::command::{again, with_cloud};
use crate::error;

struct Org {
    id: String,
    slug: String,
    name: String,
}

/// The orgs with an id and a slug.
fn orgs(session: &mut Session) -> Result<Vec<Org>, String> {
    let read = |row: Value| {
        let text = |key: &str| {
            let value = row.get(key).filter(|v| v.is_string() || v.is_number())?;
            Some(to_string(value)).filter(|text| !text.is_empty())
        };
        let slug = text("slug")?;
        Some(Org {
            id: text("id")?,
            name: text("name").unwrap_or_else(|| slug.clone()),
            slug,
        })
    };
    Ok(session.orgs()?.into_iter().filter_map(read).collect())
}

fn filled(value: Option<&str>) -> Option<&str> {
    value.map(trim).filter(|v| !v.is_empty())
}

/// `go` with the signed-in account; the 401 or the 502 where there is none.
fn signed_in(
    ctx: &Ctx,
    go: impl FnOnce(Session, &Path, Run) -> Result<Response, String>,
) -> Response {
    let answer = with_cloud(ctx, |_, _, accounts, run| {
        match Session::open(accounts, None, again(&run))? {
            Some(session) => go(session, accounts, run),
            None => Ok(error(
                401,
                "not_authenticated",
                "Not authenticated to cloud.",
            )),
        }
    });
    answer.unwrap_or_else(|message| error(502, "cloud_orgs_failed", &message))
}

/// Whether `org` is the one the account works in.
fn is_current(org: &Org, account: &Account, me: Option<&Value>) -> bool {
    let of_user = |pointer| filled(me?.pointer(pointer)?.as_str());
    let slug = filled(account.text("orgSlug"))
        .or_else(|| of_user("/activeOrg/slug"))
        .or_else(|| of_user("/org_slug"));
    [slug, filled(account.text("orgId"))]
        .into_iter()
        .flatten()
        .any(|current| current == org.slug || current == org.id)
}

/// `handleList`.
pub(crate) fn list(ctx: &Ctx) -> Response {
    signed_in(ctx, |mut session, accounts, run| {
        let me = whoami(accounts, session.account(), &run).ok();
        let orgs = orgs(&mut session)?;
        let (mut rows, others): (Vec<_>, Vec<_>) = orgs
            .into_iter()
            .map(|org| (is_current(&org, session.account(), me.as_ref()), org))
            .partition(|(current, _)| *current);
        let current = rows.first().map(|(_, org)| org.slug.clone());
        rows.extend(others);
        let row = |(current, org): &(bool, Org)| json!({ "id": org.id, "slug": org.slug, "name": org.name, "current": current });
        let mut body = json!({ "orgs": rows.iter().map(row).collect::<Vec<_>>() });
        if let Some(slug) = current {
            body["current_org_slug"] = json!(slug);
        }
        Ok(Response::json(200, &body))
    })
}

/// The slug the body asks for.
fn wanted(request: &Request) -> Result<String, Response> {
    let Some(body) = request_json(request) else {
        return Err(error(400, "invalid_json", "Request body must be JSON"));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return Err(error(400, "invalid_body", "Request body must be an object"));
    }
    match body.get("slug") {
        Some(JsonValue::String(slug)) if !trim(slug).is_empty() => Ok(trim(slug).to_owned()),
        _ => Err(error(400, "invalid_body", "slug is required")),
    }
}

/// `handleSwitch`.
pub(crate) fn switch(request: &Request, ctx: &Ctx) -> Response {
    signed_in(ctx, |mut session, accounts, run| {
        let slug = match wanted(request) {
            Ok(slug) => slug,
            Err(refused) => return Ok(refused),
        };
        let orgs = orgs(&mut session)?;
        let Some(org) = orgs.iter().find(|o| o.slug == slug || o.id == slug) else {
            let message = format!("Organization not found: {slug}");
            return Ok(error(404, "org_not_found", &message));
        };
        let account = session.account();
        set_org(accounts, &account.name, &org.id, &org.slug)?;
        let me = whoami(accounts, account, &run).ok();
        let of_user = |pointer| filled(me.as_ref()?.pointer(pointer)?.as_str());
        let email = of_user("/user/email")
            .or_else(|| of_user("/user_email"))
            .or_else(|| filled(account.text("userEmail")));
        let name = of_user("/user/name")
            .or_else(|| of_user("/user_name"))
            .or_else(|| filled(account.text("userName")));
        let mut body = json!({ "authenticated": true, "accountName": account.name });
        for (key, value) in [
            ("email", email),
            ("name", name),
            ("orgSlug", Some(&*org.slug)),
        ] {
            if let Some(value) = value {
                body[key] = json!(value);
            }
        }
        body["cloudBaseUrl"] = json!(account.text("cloudBaseUrl").unwrap_or(&account.base_url));
        Ok(Response::json(200, &body))
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::test_support::{Home, cloud};

    const ORGS: &str =
        r#"{"orgs":[{"id":"1","slug":"a","name":"A"},{"id":"2","slug":"b","name":"B"}]}"#;

    #[test]
    fn lists_the_current_org_first() {
        let home = Home::new("orgs-list");
        let me = r#"{"activeOrg":{"slug":"b"}}"#;
        let (root, _requests) = cloud(vec![(200, me.into()), (200, ORGS.into())]);
        home.signed_in(&root);
        assert_eq!(
            home.json("GET", "/v1/cloud/auth/orgs", ""),
            (
                200,
                json!({
                    "orgs": [
                        { "id": "2", "slug": "b", "name": "B", "current": true },
                        { "id": "1", "slug": "a", "name": "A", "current": false },
                    ],
                    "current_org_slug": "b",
                })
            )
        );
    }

    #[test]
    fn a_failing_server_is_a_502_and_no_account_a_401() {
        let home = Home::new("orgs-fail");
        let (status, body) = home.json("GET", "/v1/cloud/auth/orgs", "");
        assert_eq!((status, &body["error"]), (401, &json!("not_authenticated")));
        let (root, _requests) = cloud(vec![(500, "{}".into()), (500, "{}".into())]);
        home.signed_in(&root);
        let (status, body) = home.json("GET", "/v1/cloud/auth/orgs", "");
        assert_eq!((status, &body["error"]), (502, &json!("cloud_orgs_failed")));
    }

    #[test]
    fn switching_stores_the_org() {
        let home = Home::new("orgs-switch");
        let me = r#"{"user":{"name":"N"}}"#;
        let (root, requests) = cloud(vec![(200, ORGS.into()), (200, me.into())]);
        home.signed_in(&root);
        let route = "/v1/cloud/auth/orgs/switch";
        assert_eq!(home.unchanged("POST", route, r#"{"slug":" "}"#).0, 400);
        let (status, body) = home.json("POST", route, r#"{"slug":"b"}"#);
        assert_eq!(status, 200, "{body}");
        assert_eq!(
            (&body["orgSlug"], &body["name"]),
            (&json!("b"), &json!("N"))
        );
        assert!(requests.recv().unwrap().starts_with("GET /api/me/orgs "));
        let store = home.read(".harnesstap/cloud-accounts.json").unwrap();
        let store: serde_json::Value = serde_json::from_str(&store).unwrap();
        assert_eq!(store["accounts"]["me"]["orgId"], "2");
        assert_eq!(store["accounts"]["me"]["refreshToken"], "r1");
    }

    #[test]
    fn an_unknown_org_changes_nothing() {
        let home = Home::new("orgs-unknown");
        let (root, _requests) = cloud(vec![(200, ORGS.into())]);
        home.signed_in(&root);
        let (status, _) = home.unchanged("POST", "/v1/cloud/auth/orgs/switch", r#"{"slug":"c"}"#);
        assert_eq!(status, 404);
    }
}
