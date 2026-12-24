//! The catalogs the user reads from and publishes to: `/v1/catalogs/*` and
//! `/v1/profiles/:name/catalog-bindings` (`catalog-scope.ts` and `publish.ts` in
//! `src/agent/parity-handlers/`), and the profiles of the catalogs (`GET /v1/profiles/cloud`,
//! `src/agent/profile-cloud-handlers.ts`).

use std::time::{Duration, Instant};

use agent_rs::body::request_text;
use agent_rs::boot::{model, open_library};
use agent_rs::{Ctx, Request, Response, Target, decode_uri_component};
use cli_rs::actions::plugin_catalog::{clear_targets, set_targets, targets};
use cli_rs::actions::remote::{scope_orgs, settings};
use cli_rs::catalog_config::{
    CatalogConfig, DEFAULT_ORG, OPEN_ORGS, RegisteredCatalog, parse_publish_selector,
    parse_with_account, slug,
};
use cloud_rs::ListOptions;
use cloud_rs::account::ensure;
use cloud_rs::catalog::Catalog;
use emit_rs::js::trim;
use js_json_rs::JsonValue;
use plugin_model_rs::{Plugin, get_plugin_by_name};
use serde_json::{Value, json};

use crate::command::{again, with_cloud, with_command};
use crate::error;

/// How long one search may take, over all its sources.
const SEARCH_DEADLINE: Duration = Duration::from_secs(30);

/// `loadCatalogSettings`.
pub(crate) fn catalog_config(ctx: &Ctx) -> Result<CatalogConfig, String> {
    with_command(ctx, settings)
}

pub(crate) fn internal(message: impl AsRef<str>) -> Response {
    error(500, "internal_error", message.as_ref())
}

pub(crate) fn answered(result: Result<Response, Response>) -> Response {
    result.unwrap_or_else(|refused| refused)
}

/// `readOptionalJson`: `{}` for a blank body.
fn optional_json(request: &Request) -> Result<JsonValue, Response> {
    let text = request_text(request);
    if trim(&text).is_empty() {
        return Ok(JsonValue::Object(Vec::new()));
    }
    js_json_rs::parse(&text).map_err(|_| error(400, "invalid_json", "Request body must be JSON"))
}

fn text<'a>(body: &'a JsonValue, key: &str) -> Option<&'a str> {
    match body.get(key) {
        Some(JsonValue::String(s)) => Some(s),
        _ => None,
    }
}

fn values(catalogs: &[RegisteredCatalog]) -> Vec<Value> {
    catalogs.iter().map(RegisteredCatalog::to_value).collect()
}

// --- scope and connected orgs ---

/// `GET /v1/catalogs/scope`.
pub(crate) fn scope(ctx: &Ctx) -> Response {
    let config = match catalog_config(ctx) {
        Ok(config) => config,
        Err(message) => return error(500, "catalog_scope_failed", &message),
    };
    let s = &config.settings;
    Response::json(
        200,
        &json!({
            "defaultOrg": DEFAULT_ORG,
            "publicCatalog": s.public_catalog,
            "connectedOrgs": s.connected_orgs,
            "registered": values(&s.registered),
        }),
    )
}

/// `POST` and `DELETE /v1/catalogs/connected-orgs/:org`.
pub(crate) fn connected_org(segment: &str, connect: bool, ctx: &Ctx) -> Response {
    let org = decode_uri_component(segment).map(|org| slug(&org));
    let Some(org) = org.filter(|org| !org.is_empty()) else {
        return error(400, "invalid_org", "org is required");
    };
    if OPEN_ORGS.contains(&org.as_str()) {
        return Response::json(400, &json!({ "error": "default_org" }));
    }
    let changed = catalog_config(ctx).and_then(|mut config| {
        let orgs = &mut config.settings.connected_orgs;
        let connected = orgs.contains(&org);
        if connected == connect {
            return Ok(config);
        }
        if connect {
            orgs.push(org);
        } else {
            orgs.retain(|o| *o != org);
        }
        save(&config, ctx)?;
        Ok(config)
    });
    match changed {
        Ok(config) => Response::json(
            200,
            &json!({ "connectedOrgs": config.settings.connected_orgs }),
        ),
        Err(message) => error(500, "catalog_org_failed", &message),
    }
}

fn save(config: &CatalogConfig, ctx: &Ctx) -> Result<(), String> {
    std::fs::create_dir_all(db_rs::paths::harnesstap_dir(ctx.env))
        .and_then(|()| config.save())
        .map_err(|e| format!("The settings could not be saved: {e}"))
}

// --- registered catalogs ---

/// `GET /v1/catalogs/registered`.
pub(crate) fn registered(ctx: &Ctx) -> Response {
    match catalog_config(ctx) {
        Ok(config) => Response::json(
            200,
            &json!({ "registered": values(&config.settings.registered) }),
        ),
        Err(message) => internal(message),
    }
}

/// `POST /v1/catalogs/registered`.
pub(crate) fn register(request: &Request, ctx: &Ctx) -> Response {
    let go = || {
        let body = optional_json(request)?;
        let Some(selector) = text(&body, "selector") else {
            return Err(error(400, "invalid_selector", "selector must be a string"));
        };
        let parsed = parse_with_account(selector, text(&body, "account"))
            .map_err(|message| error(400, "invalid_selector", &message))?;
        let mut config = catalog_config(ctx).map_err(internal)?;
        let (catalog, created, changed) = config.register(parsed);
        if changed {
            save(&config, ctx).map_err(internal)?;
        }
        Ok(Response::json(
            200,
            &json!({ "catalog": catalog.to_value(), "created": created }),
        ))
    };
    answered(go())
}

/// `DELETE /v1/catalogs/registered/:selector`.
pub(crate) fn unregister(rest: &str, ctx: &Ctx) -> Response {
    let go = || {
        let refused = |message: String| error(400, "invalid_selector", &message);
        let selector = decode_uri_component(rest)
            .ok_or_else(|| refused("The selector is not valid URL text".to_owned()))?;
        let parsed = parse_publish_selector(&selector).map_err(refused)?;
        let mut config = catalog_config(ctx).map_err(internal)?;
        let registered = &mut config.settings.registered;
        if !registered.iter().any(|c| c.same(&parsed)) {
            let message = format!(
                "Publish catalog not registered: {}/{}",
                parsed.org, parsed.catalog
            );
            return Err(error(404, "not_found", &message));
        }
        registered.retain(|c| !c.same(&parsed));
        save(&config, ctx).map_err(internal)?;
        Ok(Response::json(
            200,
            &json!({ "removed": { "org": parsed.org, "catalog": parsed.catalog } }),
        ))
    };
    answered(go())
}

// --- the catalogs a plugin publishes to ---

/// `resolvePublishTargets`: the registered catalogs, or those of them the plugin's list allows.
pub(crate) fn effective(
    registered: &[RegisteredCatalog],
    allowed: &[RegisteredCatalog],
) -> Vec<RegisteredCatalog> {
    if allowed.is_empty() {
        return registered.to_vec();
    }
    let entry = |target: &RegisteredCatalog| registered.iter().find(|c| c.same(target)).cloned();
    allowed.iter().filter_map(entry).collect()
}

/// `listPluginPublishTargets`, spelled as the registered catalogs are.
pub(crate) fn allow_list(
    db: &db_rs::connection::Db,
    plugin_id: &str,
) -> Result<Vec<RegisteredCatalog>, String> {
    let mut list =
        targets(db, plugin_id).map_err(|_| "The plugin's publish catalogs cannot be read")?;
    for entry in &mut list {
        entry.org = slug(&entry.org);
        entry.catalog = slug(&entry.catalog);
    }
    Ok(list)
}

/// The profile a route names; its 404 or its 500.
pub(crate) fn profile_of(mctx: &models_rs::Ctx, segment: &str) -> Result<Plugin, Response> {
    let name = decode_uri_component(segment).ok_or_else(|| internal("URI malformed"))?;
    get_plugin_by_name(mctx, &name, None)
        .map_err(internal)?
        .ok_or_else(|| error(404, "not_found", &format!("Profile not found: {name}")))
}

/// The list `PUT` asks for: empty for every registered catalog.
fn wanted_bindings(
    request: &Request,
    registered: &[RegisteredCatalog],
) -> Result<Vec<RegisteredCatalog>, Response> {
    let invalid = |message: &str| error(400, "invalid_body", message);
    let body = optional_json(request)?;
    match text(&body, "mode") {
        Some("all_registered") => return Ok(Vec::new()),
        Some("explicit") => {}
        _ => return Err(invalid("mode must be all_registered or explicit")),
    }
    let list = match body.get("allowList") {
        Some(JsonValue::Array(list)) if !list.is_empty() => list,
        _ => return Err(invalid("explicit allowList must be a non-empty array")),
    };
    let entry = |entry: &JsonValue| {
        let (Some(org), Some(catalog)) = (text(entry, "org"), text(entry, "catalog")) else {
            return Err(invalid("allowList entries need org and catalog"));
        };
        let wanted = RegisteredCatalog {
            org: slug(org),
            catalog: slug(catalog),
            account: None,
        };
        if !registered.iter().any(|c| c.same(&wanted)) {
            let message = format!("{org}/{catalog} is not a registered publish catalog");
            return Err(error(400, "unregistered_catalog", &message));
        }
        Ok(wanted)
    };
    list.iter().map(entry).collect()
}

/// `GET` (no `change`) and `PUT /v1/profiles/:name/catalog-bindings`.
pub(crate) fn bindings(change: Option<&Request>, segment: &str, ctx: &Ctx) -> Response {
    let go = || {
        let db = open_library(ctx.env).map_err(internal)?;
        let mctx = model(&db, ctx.env);
        let plugin = profile_of(&mctx, segment)?;
        let config = catalog_config(ctx).map_err(internal)?;
        let registered = &config.settings.registered;
        if let Some(request) = change {
            let wanted = wanted_bindings(request, registered)?;
            let failed = || internal("The plugin's publish catalogs could not be saved");
            let tx = db.conn.unchecked_transaction().map_err(|_| failed())?;
            if wanted.is_empty() {
                clear_targets(&db, &plugin.id).map_err(|_| failed())?;
            } else {
                let now = mctx.clock.now_iso();
                set_targets(&db, &plugin.id, &wanted, &now).map_err(|_| failed())?;
            }
            tx.commit().map_err(|_| failed())?;
        }
        let allowed = allow_list(&db, &plugin.id).map_err(internal)?;
        Ok(Response::json(
            200,
            &json!({
                "plugin": plugin.name,
                "mode": if allowed.is_empty() { "all_registered" } else { "explicit" },
                "registered": values(registered),
                "effective": values(&effective(registered, &allowed)),
                "allowList": values(&allowed),
            }),
        ))
    };
    answered(go())
}

// --- search ---

/// One catalog, or all those of an org, to search.
struct Source {
    label: String,
    org: String,
    catalog: Option<String>,
    account: Option<String>,
}

fn sources(target: &Target) -> Result<Vec<Source>, Response> {
    let named = |key: &str| {
        let values = target.params(key).into_iter();
        let values = values.map(|v| trim(&v).to_owned());
        values.filter(|v| !v.is_empty()).collect::<Vec<_>>()
    };
    let mut out: Vec<Source> = named("org")
        .into_iter()
        .map(|org| Source {
            label: org.clone(),
            org,
            catalog: None,
            account: None,
        })
        .collect();
    for selector in named("registered") {
        let parsed = parse_publish_selector(&selector)
            .map_err(|message| error(400, "invalid_registered", &message))?;
        out.push(Source {
            label: format!("{}/{}", parsed.org, parsed.catalog),
            org: parsed.org,
            catalog: Some(parsed.catalog),
            account: parsed.account,
        });
    }
    Ok(out)
}

/// A plugin of a catalog that can be installed, as the Desktop shows it.
struct Listed {
    key: String,
    row: Value,
}

fn listed(plugin: &Value) -> Option<Listed> {
    let text = |key: &str| plugin.get(key).and_then(Value::as_str);
    let filled = |key: &str| text(key).filter(|v| !v.is_empty());
    let (org, slug) = (filled("orgSlug")?, filled("slug")?);
    let catalog = filled("catalogSlug").unwrap_or("default");
    // Without a version there is nothing to install.
    let version = filled("latestVersion")?;
    let tags = plugin.get("tags").and_then(Value::as_array);
    let tags: Vec<&Value> = tags
        .into_iter()
        .flatten()
        .filter(|t| t.is_string())
        .collect();
    let key = format!("{org}/{catalog}/{slug}");
    Some(Listed {
        row: json!({
            "selector": format!("{key}@{version}"),
            "name": text("name").unwrap_or(slug),
            "orgSlug": org,
            "catalogSlug": catalog,
            "version": version,
            "tags": tags,
            "description": text("summary").unwrap_or_default(),
        }),
        key,
    })
}

/// `GET /v1/catalogs/plugins`. The sources are asked one after the other; one that fails has its
/// line in `errors`, next to what the others found.
pub(crate) fn search(target: &Target, ctx: &Ctx) -> Response {
    let sources = match sources(target) {
        Ok(sources) => sources,
        Err(refused) => return refused,
    };
    let (mut found, mut errors): (Vec<Listed>, Vec<Value>) = Default::default();
    let failed =
        |source: &Source, message: &str| json!({ "sourceLabel": source.label, "message": message });
    if !sources.is_empty() {
        let q = target.param("q").map(|q| trim(&q).to_owned());
        let q = q.as_deref().filter(|q| !q.is_empty());
        let deadline = Instant::now() + SEARCH_DEADLINE;
        let searched = with_cloud(ctx, |_, root, accounts, run| {
            for source in &sources {
                let account = source.account.as_deref();
                let mut catalog = Catalog::open(root, accounts, account, again(&run));
                let options = ListOptions {
                    q,
                    catalog: source.catalog.as_deref(),
                    limit: Some(if q.is_some() { 50 } else { 25 }),
                    sort: Some("name"),
                    orgs: &[&source.org],
                    ..Default::default()
                };
                let done = catalog.pages(&options, deadline, |rows| {
                    for row in rows.iter().filter_map(listed) {
                        if !found.iter().any(|seen| seen.key == row.key) {
                            found.push(row);
                        }
                    }
                });
                match done {
                    Ok(true) => {}
                    Ok(false) => errors.push(failed(source, "The search took too long")),
                    Err(message) => errors.push(failed(source, &message)),
                }
            }
            Ok(())
        });
        if let Err(message) = searched {
            errors.extend(sources.iter().map(|source| failed(source, &message)));
        }
    }
    let plugins: Vec<Value> = found.into_iter().map(|row| row.row).collect();
    Response::json(200, &json!({ "plugins": plugins, "errors": errors }))
}

// --- profiles of the catalogs ---

pub(crate) fn sign_in_to_browse() -> Response {
    let message = "Sign in to a HarnessTap cloud account to browse or pull profiles";
    error(401, "auth_required", message)
}

/// `GET /v1/profiles/cloud`.
pub(crate) fn browse(target: &Target, ctx: &Ctx) -> Response {
    let q = trim(&target.param("q").unwrap_or_default()).to_owned();
    let rows = with_cloud(ctx, |config, root, accounts, run| {
        if ensure(accounts, None, &run)?.is_none() {
            return Ok(None);
        }
        let orgs = scope_orgs(config);
        let orgs: Vec<&str> = orgs.iter().map(String::as_str).collect();
        let selectors = &config.settings.connected_plugins;
        let selectors: Vec<&str> = selectors.iter().map(String::as_str).collect();
        let options = ListOptions {
            q: Some(&*q).filter(|q| !q.is_empty()),
            limit: Some(50),
            sort: Some("name"),
            orgs: &orgs,
            selectors: &selectors,
            ..Default::default()
        };
        let mut catalog = Catalog::open(root, accounts, None, run);
        catalog.list_in_scope(&options).map(Some)
    });
    match rows {
        Ok(Some(rows)) => {
            let rows = rows.iter().filter_map(listed).map(|row| row.row);
            Response::json(200, &json!({ "profiles": rows.collect::<Vec<_>>() }))
        }
        Ok(None) => sign_in_to_browse(),
        Err(message) => error(502, "cloud_browse_failed", &message),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::test_support::{Home, cloud};

    const ROWS: &str = r#"{"plugins":[
        {"slug":"p","name":"P","orgSlug":"o","catalogSlug":"c","latestVersion":"1.0.0","tags":["t",1],"summary":"s"},
        {"slug":"empty","orgSlug":"o"}]}"#;

    #[test]
    fn orgs_are_connected_and_disconnected() {
        let home = Home::new("connect");
        let route = "/v1/catalogs/connected-orgs/";
        let (status, body) = home.json("POST", &format!("{route}ACME"), "");
        assert_eq!((status, body), (200, json!({ "connectedOrgs": ["acme"] })));
        let (status, body) = home.unchanged("POST", &format!("{route}harnesstap-cloud"), "");
        assert_eq!((status, body), (400, json!({ "error": "default_org" })));
        assert_eq!(home.unchanged("POST", &format!("{route}%20"), "").0, 400);
        let (_, body) = home.json("GET", "/v1/catalogs/scope", "");
        assert_eq!(body["connectedOrgs"], json!(["acme"]));
        let (status, body) = home.json("DELETE", &format!("{route}acme"), "");
        assert_eq!((status, body), (200, json!({ "connectedOrgs": [] })));
    }

    #[test]
    fn publish_catalogs_are_registered_and_removed() {
        let home = Home::new("register");
        home.write(".harnesstap/config.jsonc", r#"{"other":1}"#);
        let route = "/v1/catalogs/registered";
        assert_eq!(
            home.unchanged("POST", route, r#"{"selector":"acme"}"#).0,
            400
        );
        assert_eq!(
            home.unchanged("POST", route, "{").1["error"],
            "invalid_json"
        );
        let entry = json!({ "org": "acme", "catalog": "tools", "account": "me" });
        let (_, body) = home.json("POST", route, r#"{"selector":"me@Acme/tools"}"#);
        assert_eq!(body, json!({ "catalog": entry, "created": true }));
        let (_, body) = home.json("GET", route, "");
        assert_eq!(body, json!({ "registered": [entry] }));
        assert!(
            home.read(".harnesstap/config.jsonc")
                .unwrap()
                .contains("\"other\": 1")
        );
        assert_eq!(
            home.unchanged("DELETE", &format!("{route}/acme%2Fx"), "").0,
            404
        );
        assert_eq!(home.unchanged("DELETE", &format!("{route}/%FF"), "").0, 400);
        let (status, body) = home.json("DELETE", &format!("{route}/acme%2Ftools"), "");
        let removed = json!({ "removed": { "org": "acme", "catalog": "tools" } });
        assert_eq!((status, body), (200, removed));
    }

    #[test]
    fn a_profile_publishes_to_the_catalogs_it_allows() {
        let home = Home::new("bindings");
        home.profile("p1", "mine", false);
        for selector in ["acme/a", "acme/b"] {
            let body = json!({ "selector": selector }).to_string();
            home.json("POST", "/v1/catalogs/registered", &body);
        }
        let route = "/v1/profiles/mine/catalog-bindings";
        let (_, body) = home.json("GET", route, "");
        assert_eq!(
            (&body["mode"], body["effective"].as_array().unwrap().len()),
            (&json!("all_registered"), 2)
        );
        let refused = r#"{"mode":"explicit","allowList":[{"org":"acme","catalog":"a"},{"org":"x","catalog":"y"}]}"#;
        let (status, body) = home.unchanged("PUT", route, refused);
        assert_eq!(
            (status, &body["error"]),
            (400, &json!("unregistered_catalog"))
        );
        let only = json!([{ "org": "acme", "catalog": "b" }]);
        let body = json!({ "mode": "explicit", "allowList": only }).to_string();
        let (status, body) = home.json("PUT", route, &body);
        assert_eq!(
            (status, &body["effective"], &body["allowList"]),
            (200, &only, &only)
        );
        let (_, body) = home.json("PUT", route, r#"{"mode":"all_registered"}"#);
        assert_eq!(body["allowList"], json!([]));
        assert_eq!(
            home.unchanged("GET", "/v1/profiles/nope/catalog-bindings", "")
                .0,
            404
        );
    }

    #[test]
    fn a_search_gives_what_it_found_and_what_failed() {
        let home = Home::new("search");
        let (root, requests) = cloud(vec![(200, ROWS.into()), (500, "{}".into())]);
        home.at_cloud(&root);
        let (status, body) = home.json(
            "GET",
            "/v1/catalogs/plugins?q=x&org=o&registered=other/cat",
            "",
        );
        assert_eq!(status, 200);
        let row = json!({
            "selector": "o/c/p@1.0.0", "name": "P", "orgSlug": "o", "catalogSlug": "c",
            "version": "1.0.0", "tags": ["t"], "description": "s",
        });
        assert_eq!(body["plugins"], json!([row]));
        assert_eq!(body["errors"][0]["sourceLabel"], "other/cat");
        assert!(requests.recv().unwrap().contains("q=x"));
        let (_, body) = home.json("GET", "/v1/catalogs/plugins", "");
        assert_eq!(body, json!({ "plugins": [], "errors": [] }));
        assert_eq!(
            home.json("GET", "/v1/catalogs/plugins?registered=x", "").0,
            400
        );
    }

    #[test]
    fn only_a_signed_in_user_browses_profiles() {
        let home = Home::new("browse");
        assert_eq!(home.unchanged("GET", "/v1/profiles/cloud", "").0, 401);
        let (root, _requests) = cloud(vec![(200, ROWS.into()), (503, "{}".into())]);
        home.signed_in(&root);
        let (status, body) = home.json("GET", "/v1/profiles/cloud", "");
        assert_eq!(
            (status, &body["profiles"][0]["selector"]),
            (200, &json!("o/c/p@1.0.0"))
        );
        let (status, body) = home.json("GET", "/v1/profiles/cloud", "");
        assert_eq!(
            (status, &body["error"]),
            (502, &json!("cloud_browse_failed"))
        );
    }
}
