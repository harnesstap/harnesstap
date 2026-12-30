//! The Desktop sidecar's HTTP routes (`src/agent/`), ported route by route (ADR-011).
//!
//! [`handle`] is `createAgentFetchHandler`'s dispatch: it answers the routes ported so far and
//! returns `None` for everything else, which the original still answers (the same status
//! codes and bodies either way). A branch that cannot match the original yet is held the same
//! way: `None`, so the original answers it. No server binds here yet; the Desktop keeps
//! starting the original sidecar until the cutover (wave 4).
//!
//! The routes that share their work with the CLI are in `agent-commands-rs`, which goes through
//! [`handle_with`]. Its `tests/replay.rs` replays the requests recorded from the original by
//! `record/record.sh` (cases in `cases/<group>/`).

pub mod apm_fetch;
pub mod auth;
pub mod body;
pub mod boot;
mod bootstrap;
pub mod clone;
mod cloud_auth;
mod codync_skills;
pub mod cors;
pub mod dependency_sync;
mod device_login;
mod discover_search;
mod environments;
mod executable_grant;
mod git;
mod github_auth;
mod harness;
mod health;
mod host_managed;
pub mod host_pins;
mod host_plugin_source;
mod imports;
mod inventory;
mod library;
mod library_inventory;
mod library_plugin_attachments;
mod library_plugin_copy;
mod library_plugin_import;
mod library_plugins;
mod library_resource_create;
mod library_resource_delete_plan;
mod library_resource_detail;
mod library_resource_edit;
mod library_resource_files;
mod library_resource_sync;
mod library_resources;
mod marketplace_catalog;
mod marketplace_plugin_history;
mod marketplace_reachability;
pub mod marketplace_refresh;
mod marketplace_remove;
mod marketplace_tree;
mod marketplace_update;
mod marketplaces;
mod migrate;
mod notifications;
mod open_path;
mod package_cache;
pub mod plugin_doctor;
mod plugin_resource_show;
mod preview_changes;
mod process;
mod profile_add_resource;
mod profile_apply_preview;
mod profile_attachments;
mod profile_contents;
mod profile_create;
mod profile_cut;
mod profile_default_env;
mod profile_delete;
mod profile_detail;
mod profile_discard;
mod profile_expected;
mod profile_file_diff;
mod profile_patch;
mod profile_plugin_add;
mod profile_remove_resource;
mod profile_rename;
mod profile_restore_file;
mod profile_tag;
mod profiles;
mod project_config;
mod project_history;
pub mod project_use;
pub use project_use::{ProjectUse, execute_with as use_project, is_host_plugin_view};
pub use switch::{apply_error, lock_error};
mod recovery_run;
mod resolve_order;
mod resource_directories;
mod resource_sync;
mod scope_path;
mod settings_updates;
pub mod skill_discovery;
pub mod skill_package;
pub mod stash;
pub mod state;
mod status;
pub mod switch;
mod sync;
mod telemetry;
#[cfg(test)]
mod test_support;
pub mod update_jobs;
mod updates;

pub use library_resource_files::decode_uri_component;

use apm_rs::executable_trust::GrantSide;
use db_rs::paths::Env;
use serde_json::{Value, json};

/// One request as the sidecar receives it.
#[derive(Debug, Clone, Default)]
pub struct Request {
    pub method: String,
    /// The request target: the path and query as sent (`/v1/status?depth=fast`).
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    /// `Headers.get`: the first value under `name`, matched without regard to case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// One response: status, headers in the order they are set, body bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    /// `Response.json(body, { status })` as Bun answers it.
    pub fn json(status: u16, body: &Value) -> Response {
        Response {
            status,
            headers: vec![(
                "content-type".to_owned(),
                "application/json;charset=utf-8".to_owned(),
            )],
            body: body.to_string().into_bytes(),
        }
    }

    /// A 200 printed as `JSON.stringify` prints it: key order and numbers included.
    pub fn js(body: &Value) -> Response {
        let mut response = Response::json(200, &Value::Null);
        response.body = emit_rs::json::stringify(body, "").into_bytes();
        response
    }

    /// `new Response(null, { status })`.
    pub fn empty(status: u16) -> Response {
        Response {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    /// `Headers.set`: replaces every value under `name`, or appends it.
    pub fn set_header(&mut self, name: &str, value: &str) {
        self.headers.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
        self.headers
            .push((name.to_ascii_lowercase(), value.to_owned()));
    }
}

/// What a route reads besides the request: the sidecar's token and port, the build's
/// `PACKAGE_VERSION`, the boot state and the environment.
pub struct Ctx<'a> {
    pub token: &'a str,
    pub port: u16,
    pub version: &'a str,
    /// `getAgentFirstRun`: set once at boot.
    pub first_run: bool,
    /// What the sidecar remembers between requests.
    pub state: &'a state::AgentState,
    pub env: &'a dyn Env,
}

/// The parts of the request URL the routes read (`new URL(request.url)`).
pub struct Target {
    pub pathname: String,
    url: url::Url,
}

impl Target {
    fn parse(target: &str) -> Option<Target> {
        let url = url::Url::parse(&format!("http://127.0.0.1{target}")).ok()?;
        Some(Target {
            pathname: url.path().to_owned(),
            url,
        })
    }

    /// `url.searchParams.get(name)`: the first value, `+` and percent escapes decoded.
    pub fn param(&self, name: &str) -> Option<String> {
        self.url
            .query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    }

    /// `url.searchParams.getAll(name)`.
    pub fn params(&self, name: &str) -> Vec<String> {
        self.url
            .query_pairs()
            .filter(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
            .collect()
    }
}

/// The methods the parity routes that answer 405 are ported for. They compare `request.method` as
/// it is; HEAD and any other method are unknown routes (404).
const PARITY_METHODS: [&str; 5] = ["GET", "POST", "PUT", "PATCH", "DELETE"];

/// Whether a switch, an apply or a stash is running, here or in another process.
pub(crate) fn apply_lock_held(ctx: &Ctx) -> bool {
    fs_layer_rs::profile_apply_lock::is_held(ctx.env)
}

/// `createAgentFetchHandler`'s dispatch, behind one token check. `None`: a route cannot answer
/// this request (the server then answers with [`unanswered`]).
///
/// The original sidecar runs on Bun, whose `readdirSync` lists folders in the file system's
/// order, so every route runs with [`emit_rs::listing::ListingOrder::Disk`] (the CLI keeps
/// Node's sorted order, the default).
pub fn handle(request: &Request, ctx: &Ctx) -> Option<Response> {
    handle_with(request, ctx, &|_, _, _| None)
}

/// Routes another crate answers: the method in upper case, the request with its address, and the
/// context. `None`: not one of them.
pub type Routes<'a> = &'a dyn Fn(&str, (&Request, &Target), &Ctx) -> Option<Response>;

/// [`handle`], which asks `routes` first once the request passed the checks every route has.
pub fn handle_with(request: &Request, ctx: &Ctx, routes: Routes) -> Option<Response> {
    emit_rs::listing::with_order(emit_rs::listing::ListingOrder::Disk, || {
        dispatch(request, ctx, routes)
    })
}

/// [`handle`] for the CLI, whose commands run the same services: folders are listed sorted, as
/// Node does.
pub fn handle_sorted(request: &Request, ctx: &Ctx) -> Option<Response> {
    emit_rs::listing::with_order(emit_rs::listing::ListingOrder::Sorted, || {
        dispatch(request, ctx, &|_, _, _| None)
    })
}

/// The server's answer where [`handle`] has none: nothing was written, and the reason is told as
/// far as it can be from outside the route.
pub fn unanswered(request: &Request, ctx: &Ctx) -> Response {
    let answer = |status, error: &str, message: &str| {
        Response::json(status, &json!({ "error": error, "message": message }))
    };
    let path = Target::parse(&request.target).map(|t| t.pathname);
    let decodes = |segment: &str| library_resource_files::decode_uri_component(segment).is_some();
    let response = if !matches!(request.method.as_str(), "GET" | "HEAD")
        && (switch::in_progress(ctx) || apply_lock_held(ctx))
    {
        switch::busy()
    } else if !path.is_some_and(|p| p.split('/').all(decodes)) {
        answer(400, "invalid_request", "The request address is not valid")
    } else if boot::open_library(ctx.env).is_err() {
        answer(
            500,
            "library_unreadable",
            "HarnessTap cannot read its library",
        )
    } else if let Some(path) =
        Target::parse(&request.target).and_then(|t| relative_path(request, &t))
    {
        answer(
            400,
            "invalid_path",
            &format!("Use an absolute path, not \"{path}\". Nothing was changed"),
        )
    } else {
        answer(
            422,
            "unsupported",
            "HarnessTap cannot do this with what was sent or stored. Nothing was changed",
        )
    };
    cors::with_cors(request, response)
}

/// A folder the request names by a relative path, which the routes decline: the server's own
/// folder says nothing about the one the app meant.
fn relative_path(request: &Request, target: &Target) -> Option<String> {
    let body = serde_json::from_slice::<serde_json::Value>(&request.body).ok();
    let field = |name| Some(body.as_ref()?.get(name)?.as_str()?.to_owned());
    let folder = (target.pathname == "/v1/library/resource-directories")
        .then(|| field("path"))
        .flatten();
    [target.param("projectPath"), field("projectPath"), folder]
        .into_iter()
        .flatten()
        .map(|path| emit_rs::js::trim(&path).to_owned())
        .find(|path| !path.is_empty() && !os_rs::is_absolute(path))
}

/// Whether [`handle`] routes `request` by exactly its method and `path`. It routes by the
/// upper-cased method and the resolved path, so a caller that decides something by the ones it
/// received answers a request spelled another way itself.
pub fn is_canonical(request: &Request, path: &str) -> bool {
    !request.method.bytes().any(|b| b.is_ascii_lowercase())
        && Target::parse(&request.target).is_some_and(|t| t.pathname == path)
}

fn dispatch(request: &Request, ctx: &Ctx, routes: Routes) -> Option<Response> {
    let method = request.method.to_uppercase();
    if method == "OPTIONS" {
        return Some(cors::with_cors(request, Response::empty(204)));
    }
    let target = Target::parse(&request.target);
    let is_health = target.as_ref().is_some_and(|t| t.pathname == "/v1/health");
    if !is_health && let Some(denied) = auth::require_agent_bearer_auth(request, ctx.token) {
        return Some(cors::with_cors(request, denied));
    }
    let refuse = |status, error: &str, message: &str| {
        let body = json!({ "error": error, "message": message });
        Some(cors::with_cors(request, Response::json(status, &body)))
    };
    let Some(target) = target else {
        return refuse(400, "invalid_request", "The request address is not valid");
    };
    // A body nested too deep overflows the stack where a route parses it.
    if js_json_rs::nested_too_deep(&request.body) {
        return refuse(
            400,
            "invalid_request",
            "The request body is nested too deep",
        );
    }
    // The routes' readers would take the defaults, and a write would then lose the settings.
    if !is_health && settings_rs::settings_held(&db_rs::paths::harnesstap_dir(ctx.env)) {
        return refuse(
            500,
            "settings_unreadable",
            "HarnessTap cannot read its settings file. Fix or remove config.jsonc",
        );
    }
    if let Some(response) = routes(&method, (request, &target), ctx) {
        return Some(cors::with_cors(request, response));
    }
    let response = match (method.as_str(), target.pathname.as_str()) {
        ("GET", "/v1/health") => health::handle_health(ctx),
        ("GET", "/v1/status") => status::handle_status(&target, ctx)?,
        ("POST", "/v1/switch") => switch::handle_switch(request, ctx),
        ("GET", path) if switch::switch_segment(path, "events").is_some() => {
            switch::handle_switch_events(request, switch::switch_segment(path, "events")?, ctx)
        }
        ("POST", path) if switch::switch_segment(path, "cancel").is_some() => {
            switch::handle_switch_cancel(request, switch::switch_segment(path, "cancel")?, ctx)
        }
        ("POST", "/v1/bootstrap") => bootstrap::handle_bootstrap(request, ctx)?,
        ("GET", "/v1/discover/search") => {
            discover_search::handle_discover_search(request, &target, ctx)
        }
        ("GET", "/v1/environments") => environments::handle_environments_list(request, ctx),
        (method, path) if environments::owns(method, path) => {
            environments::handle_environments(request, &target, ctx)?
        }
        ("GET", "/v1/marketplaces") => marketplaces::handle_marketplaces_list(request, ctx),
        ("POST", "/v1/marketplaces") => marketplaces::handle_marketplaces_add(request, ctx),
        ("GET", "/v1/marketplaces/detect") => {
            marketplaces::handle_marketplaces_detect(request, &target, ctx)
        }
        ("GET", "/v1/marketplaces/reachability") => {
            marketplace_reachability::handle_marketplaces_reachability(request, ctx)
        }
        ("GET", "/v1/marketplaces/branches") => {
            marketplaces::handle_marketplaces_branches(request, &target, ctx)
        }
        ("GET", path) if marketplace_tree::tree_segments(path).is_some() => {
            marketplace_tree::handle_marketplace_tree(
                request,
                marketplace_tree::tree_segments(path)?,
                &target,
                ctx,
            )
        }
        ("GET", path) if marketplaces::plugins_segment(path).is_some() => {
            marketplaces::handle_marketplace_plugins_list(
                request,
                marketplaces::plugins_segment(path)?,
                ctx,
            )
        }
        ("POST", "/v1/migrate/export") => migrate::handle_migrate_export(request, ctx)?,
        ("POST", "/v1/migrate/import") => migrate::handle_migrate_import(request, ctx)?,
        ("POST", "/v1/migrate/detect-import-scope") => {
            migrate::handle_migrate_detect_import_scope(request, ctx)?
        }
        ("POST", "/v1/open-path") => open_path::handle_open_path(request, ctx),
        ("POST", "/v1/recovery/run") => recovery_run::handle_recovery_run(request, ctx),
        ("GET", "/v1/harness/inventory") => inventory::handle_harness_inventory(request, ctx)?,
        ("POST", "/v1/harness/sync") => sync::handle_harness_sync(request, ctx)?,
        ("GET", "/v1/library/resource-directories") => {
            resource_directories::handle_resource_directories_list(request, ctx)?
        }
        ("POST", "/v1/library/resource-directories") => {
            resource_directories::handle_resource_directory_add(request, ctx)?
        }
        ("DELETE", "/v1/library/resource-directories") => {
            resource_directories::handle_resource_directory_remove(request, ctx)?
        }
        ("POST", "/v1/library/resource-directories/rescan") => {
            resource_directories::handle_resource_directories_rescan(request, ctx)?
        }
        ("GET", "/v1/harness") => harness::handle_harness_get(request, &target, ctx)?,
        ("PUT", "/v1/harness") => harness::handle_harness_put(request, ctx)?,
        ("GET", "/v1/library/inventory") => {
            library_inventory::handle_library_inventory(request, &target, ctx)?
        }
        ("POST", "/v1/library/codync/import") => codync_skills::handle_import(request, ctx),
        ("GET", "/v1/library/plugins") => library::handle_library_plugins(request, ctx)?,
        ("GET", "/v1/library/resources") => {
            library_resources::handle_library_resources(request, ctx)?
        }
        ("POST", "/v1/library/resources") => {
            library_resource_create::handle_library_resource_create(request, ctx)?
        }
        ("POST", "/v1/import" | "/v1/import/preview") => {
            imports::handle_import(request, &target, ctx)
        }
        ("POST", path) if library_resource_sync::action(path).is_some() => {
            library_resource_sync::handle_library_resource_sync(request, &target, ctx)
        }
        ("GET", path) if path.starts_with("/v1/library/resources/") => {
            library_resource_files::handle_library_resource_subpath(request, &target, ctx)?
        }
        ("GET", "/v1/profiles/stash") => stash::handle_stash_list(request, ctx),
        ("POST", "/v1/profiles/stash") => stash::handle_stash_push(request, ctx),
        ("POST", "/v1/profiles/stash/pop") => stash::handle_stash_restore(request, ctx, true),
        ("POST", "/v1/profiles/stash/apply") => stash::handle_stash_restore(request, ctx, false),
        ("GET", "/v1/profiles") => profiles::handle_profiles(&target, ctx)?,
        ("POST", "/v1/profiles/preview") => {
            profile_create::handle_profile_create_preview(request, ctx)
        }
        ("POST", "/v1/profiles") => profile_create::handle_profile_create(request, ctx),
        ("POST", "/v1/profiles/apply-preview") => {
            profile_apply_preview::handle_profile_apply_preview(request, ctx)?
        }
        ("PATCH", path) if profile_detail::detail_segment(path).is_some() => {
            profile_patch::handle_profile_patch(request, profile_detail::detail_segment(path)?, ctx)
        }
        ("POST", path) if profile_file_diff::file_diff_segment(path).is_some() => {
            profile_file_diff::handle_profile_file_diff(
                request,
                profile_file_diff::file_diff_segment(path)?,
                ctx,
            )
        }
        ("POST", path) if profile_restore_file::restore_file_segment(path).is_some() => {
            profile_restore_file::handle_profile_restore_file(
                request,
                profile_restore_file::restore_file_segment(path)?,
                ctx,
            )
        }
        ("POST", path) if profile_plugin_add::plugins_segment(path).is_some() => {
            profile_plugin_add::handle_profile_plugin_add(
                request,
                profile_plugin_add::plugins_segment(path)?,
                ctx,
            )
        }
        ("POST", path) if profile_cut::cut_segment(path).is_some() => {
            profile_cut::handle_profile_cut(request, profile_cut::cut_segment(path)?, ctx)?
        }
        ("POST", path) if profile_rename::rename_segment(path).is_some() => {
            profile_rename::handle_profile_rename(
                request,
                profile_rename::rename_segment(path)?,
                ctx,
            )
        }
        ("POST", path) if profile_add_resource::add_all_segment(path).is_some() => {
            profile_add_resource::handle_profile_add_all_resources(
                request,
                profile_add_resource::add_all_segment(path)?,
                ctx,
            )
        }
        ("POST", path) if profile_add_resource::add_segment(path).is_some() => {
            profile_add_resource::handle_profile_add_resource(
                request,
                profile_add_resource::add_segment(path)?,
                ctx,
            )
        }
        ("POST", path) if profile_add_resource::commit_segment(path).is_some() => {
            profile_add_resource::handle_profile_commit_resource(
                request,
                profile_add_resource::commit_segment(path)?,
                ctx,
            )
        }
        ("POST", path) if profile_discard::discard_all_segment(path).is_some() => {
            profile_discard::handle_profile_discard_all_resources(
                request,
                profile_discard::discard_all_segment(path)?,
                ctx,
            )
        }
        ("POST", path) if profile_discard::discard_segment(path).is_some() => {
            profile_discard::handle_profile_discard_resource(
                request,
                profile_discard::discard_segment(path)?,
                ctx,
            )
        }
        ("POST", path) if profile_remove_resource::remove_resource_segment(path).is_some() => {
            profile_remove_resource::handle_profile_remove_resource(
                request,
                profile_remove_resource::remove_resource_segment(path)?,
                ctx,
            )?
        }
        ("GET", path) if profile_detail::detail_segment(path).is_some() => {
            profile_detail::handle_profile_detail(
                request,
                profile_detail::detail_segment(path)?,
                ctx,
            )
        }
        ("POST", path) if profile_tag::tag_segment(path).is_some() => {
            profile_tag::handle_profile_tag(request, profile_tag::tag_segment(path)?, ctx)
        }
        ("POST", path) if profile_attachments::attachments_segment(path).is_some() => {
            profile_attachments::handle_profile_attach(
                request,
                profile_attachments::attachments_segment(path)?,
                ctx,
            )?
        }
        ("DELETE", path) if profile_attachments::attachments_segment(path).is_some() => {
            profile_attachments::handle_profile_detach(
                request,
                profile_attachments::attachments_segment(path)?,
                ctx,
            )?
        }
        ("PATCH", path) if profile_attachments::attachments_segment(path).is_some() => {
            profile_attachments::handle_profile_attachment_patch(
                request,
                profile_attachments::attachments_segment(path)?,
                ctx,
            )?
        }
        ("GET", "/v1/cloud/auth") => cloud_auth::handle_cloud_auth_status(request, ctx),
        ("POST", "/v1/cloud/auth/logout") => cloud_auth::handle_cloud_auth_logout(request, ctx),
        ("POST", "/v1/cloud/auth/login") => cloud_auth::handle_login(request, ctx),
        ("POST", "/v1/cloud/auth/login/poll") => cloud_auth::handle_login_poll(request, ctx),
        ("POST", "/v1/cloud/auth/login/cancel") => cloud_auth::handle_login_cancel(request, ctx),
        ("POST", "/v1/github/auth/login") => github_auth::handle_login(request, ctx),
        ("POST", "/v1/github/auth/login/poll") => github_auth::handle_login_poll(request, ctx),
        ("POST", "/v1/github/auth/login/cancel") => github_auth::handle_login_cancel(request, ctx),
        ("GET", "/v1/github/auth") => github_auth::handle_github_auth_status(request, ctx),
        ("POST", "/v1/github/auth/logout") => github_auth::handle_github_auth_logout(request, ctx),
        ("GET", "/v1/telemetry") => telemetry::handle_telemetry_get(request, ctx),
        ("PUT", "/v1/telemetry") => telemetry::handle_telemetry_put(request, ctx),
        // `tryParityRoutes`: the original tries these once the routes above answered 404. A
        // request without a token gets its 401 from either side.
        ("GET" | "PATCH", path)
            if profile_default_env::default_environment_segment(path).is_some() =>
        {
            profile_default_env::handle_default_environment(
                request,
                profile_default_env::default_environment_segment(path)?,
                ctx,
            )?
        }
        // These compare `request.method` as it is: another case is handed back.
        ("POST", "/v1/approve") if request.method == "POST" => {
            executable_grant::handle_grant(request, GrantSide::Allow, ctx)
        }
        ("POST", "/v1/deny") if request.method == "POST" => {
            executable_grant::handle_grant(request, GrantSide::Deny, ctx)
        }
        ("PATCH", path)
            if request.method == "PATCH" && marketplace_remove::name_segment(path).is_some() =>
        {
            marketplace_update::handle_marketplace_update(
                request,
                marketplace_remove::name_segment(path)?,
                ctx,
            )
        }
        ("DELETE", path)
            if request.method == "DELETE" && marketplace_remove::name_segment(path).is_some() =>
        {
            marketplace_remove::handle_marketplace_remove(
                request,
                marketplace_remove::name_segment(path)?,
                ctx,
            )
        }
        ("DELETE", path)
            if request.method == "DELETE" && profile_detail::detail_segment(path).is_some() =>
        {
            profile_delete::handle_profile_delete(
                request,
                profile_detail::detail_segment(path)?,
                ctx,
            )
        }
        (_, path) if library_plugins::owns(path) => {
            library_plugins::handle_library_plugins(request, path, ctx)
        }
        ("PATCH" | "DELETE", path) if library_resource_edit::owns(path) => {
            library_resource_edit::handle_library_resource_edit(request, path, ctx)?
        }
        ("POST", "/v1/migrate/resolve-order") => resolve_order::handle_resolve_order(request, ctx)?,
        (_, path) if path.starts_with("/v1/updates") => updates::handle_updates(request, path, ctx)
            .unwrap_or_else(|| Response::json(404, &json!({ "error": "not_found" }))),
        ("GET", "/v1/config") => project_config::handle_inspect(request, &target, ctx),
        ("GET", "/v1/config/raw") => project_config::handle_raw_get(request, &target, ctx),
        ("PUT", "/v1/config/raw") => project_config::handle_raw_put(request, ctx),
        ("GET", "/v1/project/history") if request.method == "GET" => {
            project_history::handle_history(&target, ctx)
        }
        ("POST", "/v1/project/revert") if request.method == "POST" => {
            project_history::handle_project_revert(request, ctx)
        }
        ("POST", "/v1/revert") if request.method == "POST" => {
            project_history::handle_revert(request, ctx)
        }
        (_, "/v1/settings/updates") if PARITY_METHODS.contains(&request.method.as_str()) => {
            settings_updates::handle_settings_updates(request, ctx)
        }
        (_, path)
            if notifications::owns(path) && PARITY_METHODS.contains(&request.method.as_str()) =>
        {
            notifications::handle_notifications(request, &target, ctx)
        }
        _ => Response::json(404, &json!({ "error": "not_found" })),
    };
    Some(cors::with_cors(request, response))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::test_support::Home;
    use crate::{Request, handle};

    /// A settings file the routes cannot read stops all of them but the health check.
    #[test]
    fn an_unreadable_settings_file_is_a_clear_error() {
        let home = Home::new("settings-held");
        std::fs::create_dir_all(home.path().join(".harnesstap")).unwrap();
        std::fs::write(
            home.path().join(".harnesstap/config.jsonc"),
            "{\"x\":\"\\ud800\"}",
        )
        .unwrap();
        let state = Default::default();
        let (status, body) = home.send(&state, "GET", "/v1/telemetry", &Value::Null);
        assert_eq!(
            (status, &body["error"]),
            (500, &json!("settings_unreadable"))
        );
        assert_eq!(home.send(&state, "GET", "/v1/health", &Value::Null).0, 200);
    }

    #[test]
    fn a_request_no_route_answers_gets_its_reason() {
        let home = Home::new("unanswered");
        let state = Default::default();
        let of = |method: &str, target: &str| {
            let request = Request {
                method: method.into(),
                target: target.into(),
                ..Request::default()
            };
            home.with(&state, |ctx| crate::unanswered(&request, ctx).status)
        };
        assert_eq!(of("POST", "/v1/bootstrap"), 422);
        assert_eq!(of("DELETE", "/v1/profiles/%zz"), 400);
        assert_eq!(of("GET", "/v1/profiles?projectPath=rel%2Fdir"), 400);
        assert_eq!(of("GET", "/v1/profiles?projectPath="), 422);
        home.write(
            ".harnesstap/profile-apply.lock",
            &format!("{}", std::process::id()),
        );
        assert_eq!(of("GET", "/v1/profiles"), 422);
        assert_eq!(of("POST", "/v1/bootstrap"), 409);
        std::fs::remove_file(home.dot().join("profile-apply.lock")).unwrap();
        std::fs::write(home.library(), "not a library").unwrap();
        assert_eq!(of("POST", "/v1/bootstrap"), 500);
    }

    #[test]
    fn only_the_health_check_answers_without_the_token() {
        let home = Home::new("token-gate");
        let state = Default::default();
        for (target, status) in [
            ("/v1/health", 200),
            ("/v1/status", 401),
            ("/v1/profiles", 401),
            ("/v1/project/history", 401),
            ("/v1/switch/x/events", 401),
            ("/v1/nothing", 401),
        ] {
            let request = Request {
                method: "GET".into(),
                target: target.into(),
                ..Request::default()
            };
            let answer = home.with(&state, |ctx| handle(&request, ctx)).unwrap();
            assert_eq!(answer.status, status, "{target}");
        }
        let (status, body) = home.send(&state, "GET", "/v1/nothing", &Value::Null);
        assert_eq!((status, body), (404, json!({ "error": "not_found" })));
    }
}
