//! The Desktop sidecar's HTTP routes (`src/agent/`), ported route by route (ADR-011).
//!
//! [`handle`] is `createAgentFetchHandler`'s dispatch: it answers the routes ported so far and
//! returns `None` for everything else, which the original still answers (the same status
//! codes and bodies either way). A branch that cannot match the original yet is held the same
//! way: `None`, so the original answers it. No server binds here yet; the Desktop keeps
//! starting the original sidecar until the cutover (wave 4).
//!
//! `tests/replay.rs` replays the requests recorded from the original by
//! `record/record.sh` (cases in `cases/<group>/`) against [`handle`].

pub mod auth;
pub mod body;
pub mod boot;
mod bootstrap;
mod cloud_auth;
mod cloud_signed_out;
pub mod cors;
mod discover_search;
mod environments;
mod executable_grant;
mod github_auth;
mod harness;
mod health;
mod inventory;
mod library;
mod library_inventory;
mod library_plugin_attachments;
mod library_plugin_copy;
mod library_plugins;
mod library_resource_create;
mod library_resource_delete_plan;
mod library_resource_detail;
mod library_resource_edit;
mod library_resource_files;
mod library_resources;
mod marketplace_reachability;
mod marketplace_remove;
mod marketplace_tree;
mod marketplace_update;
mod marketplaces;
mod migrate;
mod notifications;
mod open_path;
mod plugin_resource_show;
mod profile_add_resource;
mod profile_apply_preview;
mod profile_attachments;
mod profile_cloud;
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
mod project_use;
mod recovery_run;
mod resolve_order;
mod resource_directories;
mod settings_updates;
mod stash;
pub mod state;
mod status;
pub mod switch;
mod sync;
mod telemetry;
#[cfg(test)]
mod test_support;
mod updates;

use apm_rs::executable_trust::GrantSide;
use db_rs::paths::Env;
use serde_json::Value;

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
    pub(crate) fn js(body: &Value) -> Response {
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
pub(crate) struct Target {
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
/// it is; HEAD (its body is dropped by the server) and any other method are handed back.
const PARITY_METHODS: [&str; 5] = ["GET", "POST", "PUT", "PATCH", "DELETE"];

/// Whether `path` is absolute and `join` and `resolve` leave it as it is, a trailing slash aside.
pub(crate) fn is_normalized(path: &str) -> bool {
    path.starts_with('/')
        && !path.contains("//")
        && !path.split('/').any(|part| matches!(part, "." | ".."))
}

/// Whether `profile-apply.lock` exists: a switch or an apply may be running, which the original
/// also knows from its memory (#846).
pub(crate) fn apply_lock_held(ctx: &Ctx) -> bool {
    std::path::Path::new(&db_rs::paths::harnesstap_dir(ctx.env))
        .join("profile-apply.lock")
        .exists()
}

/// `createAgentFetchHandler`'s dispatch, for the routes ported so far. `None`: the original
/// answers this request.
///
/// The original sidecar runs on Bun, whose `readdirSync` lists folders in the file system's
/// order, so every route runs with [`emit_rs::listing::ListingOrder::Disk`] (the CLI keeps
/// Node's sorted order, the default).
pub fn handle(request: &Request, ctx: &Ctx) -> Option<Response> {
    emit_rs::listing::with_order(emit_rs::listing::ListingOrder::Disk, || {
        dispatch(request, ctx)
    })
}

fn dispatch(request: &Request, ctx: &Ctx) -> Option<Response> {
    let method = request.method.to_uppercase();
    if method == "OPTIONS" {
        return Some(cors::with_cors(request, Response::empty(204)));
    }
    let target = Target::parse(&request.target)?;
    // A body nested too deep overflows the stack where a route parses it; the original reads it.
    if js_json_rs::nested_too_deep(&request.body) {
        return None;
    }
    // A settings file only `JSON.parse` reads: the routes' readers would take the defaults.
    if settings_rs::settings_held(&db_rs::paths::harnesstap_dir(ctx.env)) {
        return None;
    }
    let response = match (method.as_str(), target.pathname.as_str()) {
        ("GET", "/v1/health") => health::handle_health(ctx),
        ("GET", "/v1/status") => status::handle_status(&target, ctx)?,
        ("POST", "/v1/switch") => switch::handle_switch(request, ctx),
        ("GET", path) if switch::switch_segment(path, "events").is_some() => {
            switch::handle_switch_events(switch::switch_segment(path, "events")?, ctx)
        }
        ("POST", path) if switch::switch_segment(path, "cancel").is_some() => {
            switch::handle_switch_cancel(request, switch::switch_segment(path, "cancel")?, ctx)
        }
        ("POST", "/v1/bootstrap") => bootstrap::handle_bootstrap(request, ctx)?,
        ("GET", "/v1/discover/search") => {
            discover_search::handle_discover_search(request, &target, ctx)?
        }
        ("GET", "/v1/environments") => environments::handle_environments_list(request, ctx)?,
        (method, path) if environments::owns(method, path) => {
            environments::handle_environments(request, &target, ctx)?
        }
        ("GET", "/v1/marketplaces") => marketplaces::handle_marketplaces_list(request, ctx)?,
        ("POST", "/v1/marketplaces") => marketplaces::handle_marketplaces_add(request, ctx)?,
        ("GET", "/v1/marketplaces/detect") => {
            marketplaces::handle_marketplaces_detect(request, &target, ctx)?
        }
        ("GET", "/v1/marketplaces/reachability") => {
            marketplace_reachability::handle_marketplaces_reachability(request, ctx)?
        }
        ("GET", "/v1/marketplaces/branches") => {
            marketplaces::handle_marketplaces_branches(request, &target, ctx)?
        }
        ("GET", path) if marketplace_tree::tree_segments(path).is_some() => {
            marketplace_tree::handle_marketplace_tree(
                request,
                marketplace_tree::tree_segments(path)?,
                &target,
                ctx,
            )?
        }
        ("GET", path) if marketplaces::plugins_segment(path).is_some() => {
            marketplaces::handle_marketplace_plugins_list(
                request,
                marketplaces::plugins_segment(path)?,
                ctx,
            )?
        }
        ("POST", "/v1/migrate/export") => migrate::handle_migrate_export(request, ctx)?,
        ("POST", "/v1/migrate/import") => migrate::handle_migrate_import(request, ctx)?,
        ("POST", "/v1/migrate/detect-import-scope") => {
            migrate::handle_migrate_detect_import_scope(request, ctx)?
        }
        ("POST", "/v1/open-path") => open_path::handle_open_path(request, ctx)?,
        ("POST", "/v1/recovery/run") => recovery_run::handle_recovery_run(request, ctx)?,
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
        ("GET", "/v1/library/plugins") => library::handle_library_plugins(request, ctx)?,
        ("GET", "/v1/library/resources") => {
            library_resources::handle_library_resources(request, ctx)?
        }
        ("POST", "/v1/library/resources") => {
            library_resource_create::handle_library_resource_create(request, ctx)?
        }
        ("GET", path) if path.starts_with("/v1/library/resources/") => {
            library_resource_files::handle_library_resource_subpath(request, &target, ctx)?
        }
        ("GET", "/v1/profiles/cloud") => profile_cloud::handle_browse(request, ctx)?,
        ("POST", "/v1/profiles/cloud/pull") => profile_cloud::handle_pull(request, ctx)?,
        ("GET", "/v1/profiles/stash") => stash::handle_stash_list(request, ctx),
        ("POST", "/v1/profiles/stash") => stash::handle_stash_push(request, ctx),
        ("POST", "/v1/profiles/stash/pop") => stash::handle_stash_pop(request, ctx),
        ("POST", "/v1/profiles/stash/apply") => stash::handle_stash_apply(request, ctx),
        ("GET", "/v1/profiles") => profiles::handle_profiles(&target, ctx)?,
        ("POST", "/v1/profiles/preview") => {
            profile_create::handle_profile_create_preview(request, ctx)?
        }
        ("POST", "/v1/profiles") => profile_create::handle_profile_create(request, ctx)?,
        ("POST", "/v1/profiles/apply-preview") => {
            profile_apply_preview::handle_profile_apply_preview(request, ctx)?
        }
        ("PATCH", path) if profile_detail::detail_segment(path).is_some() => {
            profile_patch::handle_profile_patch(
                request,
                profile_detail::detail_segment(path)?,
                ctx,
            )?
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
            )?
        }
        ("POST", path) if profile_cut::cut_segment(path).is_some() => {
            profile_cut::handle_profile_cut(request, profile_cut::cut_segment(path)?, ctx)?
        }
        ("POST", path) if profile_rename::rename_segment(path).is_some() => {
            profile_rename::handle_profile_rename(
                request,
                profile_rename::rename_segment(path)?,
                ctx,
            )?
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
            profile_tag::handle_profile_tag(request, profile_tag::tag_segment(path)?, ctx)?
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
        ("GET", "/v1/cloud/auth") => cloud_auth::handle_cloud_auth_status(request, ctx)?,
        ("POST", "/v1/cloud/auth/logout") => cloud_auth::handle_cloud_auth_logout(request, ctx)?,
        ("GET", "/v1/github/auth") => github_auth::handle_github_auth_status(request, ctx)?,
        ("POST", "/v1/github/auth/logout") => github_auth::handle_github_auth_logout(request, ctx)?,
        ("GET", "/v1/telemetry") => telemetry::handle_telemetry_get(request, ctx),
        ("PUT", "/v1/telemetry") => telemetry::handle_telemetry_put(request, ctx)?,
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
        (_, path) if cloud_signed_out::owns(&request.method, path) => {
            cloud_signed_out::handle_signed_out(request, &target, ctx)?
        }
        ("POST", "/v1/approve") if request.method == "POST" => {
            executable_grant::handle_grant(request, GrantSide::Allow, ctx)?
        }
        ("POST", "/v1/deny") if request.method == "POST" => {
            executable_grant::handle_grant(request, GrantSide::Deny, ctx)?
        }
        ("PATCH", path)
            if request.method == "PATCH" && marketplace_remove::name_segment(path).is_some() =>
        {
            marketplace_update::handle_marketplace_update(
                request,
                marketplace_remove::name_segment(path)?,
                ctx,
            )?
        }
        ("DELETE", path)
            if request.method == "DELETE" && marketplace_remove::name_segment(path).is_some() =>
        {
            marketplace_remove::handle_marketplace_remove(
                request,
                marketplace_remove::name_segment(path)?,
                ctx,
            )?
        }
        ("DELETE", path)
            if request.method == "DELETE" && profile_detail::detail_segment(path).is_some() =>
        {
            profile_delete::handle_profile_delete(
                request,
                profile_detail::detail_segment(path)?,
                ctx,
            )?
        }
        (_, path) if library_plugins::owns(path) => {
            library_plugins::handle_library_plugins(request, path, ctx)?
        }
        ("PATCH" | "DELETE", path) if library_resource_edit::owns(path) => {
            library_resource_edit::handle_library_resource_edit(request, path, ctx)?
        }
        ("POST", "/v1/migrate/resolve-order") => resolve_order::handle_resolve_order(request, ctx)?,
        (_, path) if path.starts_with("/v1/updates") => {
            updates::handle_updates(request, path, ctx)?
        }
        ("GET", "/v1/config") => project_config::handle_inspect(request, &target, ctx)?,
        ("GET", "/v1/config/raw") => project_config::handle_raw_get(request, &target, ctx)?,
        ("PUT", "/v1/config/raw") => project_config::handle_raw_put(request, ctx)?,
        ("GET", "/v1/project/history") if request.method == "GET" => {
            project_history::handle_history(&target, ctx)?
        }
        ("POST", "/v1/project/revert") if request.method == "POST" => {
            project_history::handle_project_revert(request, ctx)?
        }
        ("POST", "/v1/revert") if request.method == "POST" => {
            project_history::handle_revert(request, ctx)?
        }
        (_, "/v1/settings/updates") if PARITY_METHODS.contains(&request.method.as_str()) => {
            settings_updates::handle_settings_updates(request, ctx)?
        }
        (_, path)
            if notifications::owns(path) && PARITY_METHODS.contains(&request.method.as_str()) =>
        {
            notifications::handle_notifications(request, &target, ctx)?
        }
        _ => return None,
    };
    Some(cors::with_cors(request, response))
}

#[cfg(test)]
mod tests {
    use super::{Ctx, Request, handle};

    /// A settings file only `JSON.parse` reads hands every route back.
    #[test]
    fn a_settings_file_only_json_parse_reads_hands_back() {
        let home = std::env::temp_dir().join(format!("ht-agent-settings-{}", std::process::id()));
        std::fs::create_dir_all(home.join(".harnesstap")).unwrap();
        let home_str = home.to_string_lossy().into_owned();
        let env = move |name: &str| (name == "HOME").then(|| home_str.clone());
        let ctx = Ctx {
            token: "t",
            port: 7474,
            version: "0.0.0",
            first_run: false,
            state: &Default::default(),
            env: &env,
        };
        let request = Request {
            method: "GET".into(),
            target: "/v1/health".into(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        for (text, answered) in [("{}", true), ("{\"x\":\"\\ud800\"}", false)] {
            std::fs::write(home.join(".harnesstap/config.jsonc"), text).unwrap();
            assert_eq!(handle(&request, &ctx).is_some(), answered, "{text}");
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
}
