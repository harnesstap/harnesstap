//! The marketplace routes of `src/agent/marketplace-handlers.ts`: `GET /v1/marketplaces`
//! (`listVisibleMarketplaces` of `src/services/host-marketplaces.ts`), `POST /v1/marketplaces`,
//! `/detect`, `/branches` and `/:name/plugins`. The catalogs are [`marketplace_catalog`]'s.
//!
//! A relative `installLocation`, and a `known_marketplaces.json` or a manifest that cannot be
//! read, count as absent. Detection clones a GitHub repository instead of asking GitHub's API.

use std::path::Path;

use db_rs::paths::{posix_join, posix_resolve};
use emit_rs::js::{number_value, ordered_entries, trim};
use serde_json::{Map, Value, json};
use settings_rs::PluginMarketplaceEntry;

use js_json_rs::JsonValue;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::health::resolve_home_root_in;
use crate::{Ctx, Request, Response, Target, git, marketplace_catalog};

pub(crate) const CURSOR_PUBLIC_MARKETPLACE: &str = "cursor-public";
pub(crate) const CURSOR_PUBLIC_GIT_URL: &str = "https://github.com/cursor/plugins.git";
pub(crate) const CURSOR_PUBLIC_PLATFORMS: [&str; 2] = ["cursor", "claude-code"];

/// `MANIFEST_PATHS`, every one readable for the platforms `readMarketplaceManifest` passes.
pub(crate) const MANIFEST_PATHS: [&str; 5] = [
    ".claude-plugin/marketplace.json",
    ".cursor-plugin/marketplace.json",
    ".github/plugin/marketplace.json",
    ".agents/plugins/marketplace.json",
    "marketplace.json",
];

/// `VisibleMarketplaceEntry`.
pub(crate) struct Visible {
    pub(crate) name: String,
    pub(crate) url: String,
    pub(crate) platforms: Vec<String>,
    pub(crate) managed: bool,
    tracked_branches: Option<Vec<String>>,
    /// The `installLocation` Claude knows, whether it exists or not: read it with
    /// [`content_root`].
    install_location: Option<String>,
}

/// `url.replace(/\/+$/, "")`.
fn strip_trailing_slash(url: &str) -> String {
    url.trim_end_matches('/').to_owned()
}

/// `value.replace(/\.git$/i, "")`.
fn strip_git_suffix(value: &str) -> String {
    let n = value.len();
    if n >= 4 && value.is_char_boundary(n - 4) && value[n - 4..].eq_ignore_ascii_case(".git") {
        value[..n - 4].to_owned()
    } else {
        value.to_owned()
    }
}

/// Whether `value` starts like `C:\\` or `C:/`.
fn has_windows_drive(value: &str) -> bool {
    let b = value.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/')
}

/// `normalizeMarketplaceUrl`. A relative path is relative to the sidecar's working folder.
fn normalize_marketplace_url(url: &str, home_root: &str) -> String {
    let trimmed = trim(url);
    let resolve = |base: &str, path: &str| strip_git_suffix(&posix_resolve(base, path));
    if trimmed.starts_with("file:") {
        let path = url::Url::parse(trimmed)
            .ok()
            .and_then(|url| url.to_file_path().ok())
            .and_then(|path| path.into_os_string().into_string().ok());
        return path.map_or_else(|| trimmed.to_owned(), |path| strip_git_suffix(&path));
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        return resolve(&posix_resolve(&crate::process::cwd(), home_root), rest);
    }
    if trimmed.starts_with("./") || trimmed.starts_with("../") || has_windows_drive(trimmed) {
        return resolve(&crate::process::cwd(), trimmed);
    }
    strip_git_suffix(trimmed)
}

fn url_key(url: &str, home_root: &str) -> String {
    strip_trailing_slash(&normalize_marketplace_url(url, home_root))
}

/// The JSON of the file `path`, `None` when it cannot be read as such.
fn read_json(path: &str) -> Option<Value> {
    let bytes = std::fs::read(path).ok()?;
    js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes))?
        .ok()?
        .to_value()
}

/// `readMarketplaceManifest`: the first manifest that exists, parsed.
fn read_marketplace_manifest(root: &str) -> Option<Value> {
    MANIFEST_PATHS
        .iter()
        .map(|p| posix_join(&[root, p]))
        .find(|p| Path::new(p).exists())
        .and_then(|path| read_json(&path))
}

fn non_blank(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|s| !trim(s).is_empty())
}

/// `repositoryUrlFromManifest`.
fn repository_url_from_manifest(root: &str, home_root: &str) -> Option<String> {
    let Value::Object(raw) = read_marketplace_manifest(root)? else {
        return None;
    };
    let repository = match raw.get("repository") {
        Some(Value::Object(r)) => non_blank(r.get("url")),
        other => non_blank(other),
    };
    repository.map(|url| url_key(url, home_root))
}

fn known_marketplaces(home_root: &str) -> Map<String, Value> {
    let path = posix_join(&[home_root, ".claude/plugins/known_marketplaces.json"]);
    match read_json(&path) {
        Some(Value::Object(known)) => known,
        _ => Map::new(),
    }
}

/// `discoverClaudeMarketplaces`.
fn discover_claude_marketplaces(home_root: &str) -> Vec<Visible> {
    let known = known_marketplaces(home_root);
    let empty = Map::new();
    let mut discovered = Vec::new();
    for (name, value) in ordered_entries(&known) {
        let name = trim(name);
        let Value::Object(value) = value else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let source = match value.get("source") {
            Some(Value::Object(s)) => s,
            _ => &empty,
        };
        let install_location = non_blank(value.get("installLocation"))
            .map(trim)
            .filter(|location| os_rs::is_absolute(location));
        let url = match source.get("source").and_then(Value::as_str) {
            Some("github") => {
                let Some(repo) = non_blank(source.get("repo")) else {
                    continue;
                };
                let repo = trim(repo);
                if repo.contains("://") {
                    url_key(repo, home_root)
                } else {
                    url_key(&format!("https://github.com/{repo}"), home_root)
                }
            }
            Some("directory") => {
                let Some(path) = non_blank(source.get("path")).map(trim).or(install_location)
                else {
                    continue;
                };
                // `contentRoot` is the install location when it exists; one that does not
                // has no manifest to read either.
                let from_manifest =
                    install_location.and_then(|root| repository_url_from_manifest(root, home_root));
                from_manifest.unwrap_or_else(|| path.to_owned())
            }
            _ => continue,
        };
        discovered.push(Visible {
            name: name.to_owned(),
            url,
            platforms: vec!["claude-code".to_owned()],
            managed: false,
            tracked_branches: None,
            install_location: install_location.map(str::to_owned),
        });
    }
    discovered
}

/// `listVisibleMarketplaces(getHarnesstapDir(), homeRoot).find((e) => e.name === name)?.url ??
/// null`.
pub(crate) fn visible_marketplace_url(
    harnesstap_dir: &str,
    home_root: &str,
    name: &str,
) -> Option<String> {
    visible_marketplace(harnesstap_dir, home_root, name).map(|e| e.url)
}

/// The visible marketplace `name`.
pub(crate) fn visible_marketplace(
    harnesstap_dir: &str,
    home_root: &str,
    name: &str,
) -> Option<Visible> {
    let settings = settings_rs::load_settings(harnesstap_dir);
    list_visible_marketplaces(&settings.marketplaces, home_root)
        .into_iter()
        .find(|e| e.name == name)
}

/// `listVisibleMarketplaces`.
pub(crate) fn list_visible_marketplaces(
    registered: &[PluginMarketplaceEntry],
    home_root: &str,
) -> Vec<Visible> {
    let mut listed: Vec<Visible> = registered
        .iter()
        .map(|e| Visible {
            name: e.name.clone(),
            url: e.url.clone(),
            platforms: e.platforms.clone(),
            managed: true,
            tracked_branches: e.tracked_branches.clone(),
            install_location: None,
        })
        .collect();
    let mut seen_names: Vec<String> = listed.iter().map(|e| e.name.clone()).collect();
    let mut seen_urls = Vec::new();
    for entry in &listed {
        seen_urls.push(url_key(&entry.url, home_root));
    }
    for entry in discover_claude_marketplaces(home_root) {
        let key = url_key(&entry.url, home_root);
        if seen_names.contains(&entry.name) || seen_urls.contains(&key) {
            continue;
        }
        seen_names.push(entry.name.clone());
        seen_urls.push(key);
        listed.push(entry);
    }
    if let Some(existing) = listed
        .iter_mut()
        .find(|e| e.name == CURSOR_PUBLIC_MARKETPLACE)
    {
        // `mergeMarketplacePlatforms(builtin.platforms, existing.platforms)`.
        let mut merged: Vec<String> = Vec::new();
        for p in CURSOR_PUBLIC_PLATFORMS
            .iter()
            .map(|p| (*p).to_owned())
            .chain(existing.platforms.iter().cloned())
        {
            if !merged.contains(&p) {
                merged.push(p);
            }
        }
        existing.platforms = merged;
        if existing.url.is_empty() {
            existing.url = CURSOR_PUBLIC_GIT_URL.to_owned();
        }
    } else {
        listed.push(Visible {
            name: CURSOR_PUBLIC_MARKETPLACE.to_owned(),
            url: CURSOR_PUBLIC_GIT_URL.to_owned(),
            platforms: CURSOR_PUBLIC_PLATFORMS.map(str::to_owned).to_vec(),
            managed: false,
            tracked_branches: None,
            install_location: None,
        });
    }
    listed
}

/// `toMarketplaceListEntry`.
fn list_entry(entry: &Visible) -> Value {
    let mut out = Map::new();
    out.insert("name".into(), json!(entry.name));
    out.insert("url".into(), json!(entry.url));
    out.insert("platforms".into(), json!(entry.platforms));
    out.insert("managed".into(), json!(entry.managed));
    if let Some(branches) = entry.tracked_branches.as_ref().filter(|b| !b.is_empty()) {
        out.insert("trackedBranches".into(), json!(branches));
    }
    Value::Object(out)
}

pub(crate) fn handle_marketplaces_list(request: &Request, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    let harnesstap_dir = db_rs::paths::harnesstap_dir(ctx.env);
    let home_root = resolve_home_root_in(ctx.env);
    let settings = settings_rs::load_settings(&harnesstap_dir);
    let marketplaces: Vec<Value> = list_visible_marketplaces(&settings.marketplaces, &home_root)
        .iter()
        .map(list_entry)
        .collect();
    let body = json!({
        "marketplaces": marketplaces,
        "marketplaceRefreshMaxAgeMinutes": number_value(settings.marketplace_refresh_max_age_minutes),
    });
    Response::js(&body)
}

/// `MARKETPLACE_TYPE_CANDIDATES` (`src/services/marketplace-type-detect.ts`): the manifest path
/// and the platform it tells.
const TYPE_CANDIDATES: [(&str, Option<&str>); 6] = [
    (".claude-plugin/marketplace.json", Some("claude-code")),
    (".cursor-plugin/marketplace.json", Some("cursor")),
    (".github/plugin/marketplace.json", Some("copilot-cli")),
    (".agents/plugins/marketplace.json", None),
    (".codex-plugin/marketplace.json", None),
    ("marketplace.json", None),
];

/// The add route's `VALID_PLATFORMS`.
pub(crate) const VALID_PLATFORMS: [&str; 4] = ["claude-code", "cursor", "goose", "copilot-cli"];

pub(crate) fn bad_request(error: &str, message: &str) -> Response {
    Response::json(400, &json!({ "error": error, "message": message }))
}

/// The manifests present under `root`, in candidate order.
fn manifests_in(root: &str) -> Vec<&'static str> {
    TYPE_CANDIDATES
        .iter()
        .map(|(path, _)| *path)
        .filter(|path| Path::new(&db_rs::paths::posix_join(&[root, path])).exists())
        .collect()
}

/// `platformLabel`.
fn platform_label(platform: &str) -> &str {
    match platform {
        "claude-code" => "Claude Code",
        "cursor" => "Cursor",
        "copilot-cli" => "Copilot CLI",
        other => other,
    }
}

/// `joinMarketplacePlatformLabels`.
fn join_platform_labels(platforms: &[&str]) -> String {
    let labels: Vec<&str> = platforms.iter().map(|p| platform_label(p)).collect();
    match labels.as_slice() {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [a, b] => format!("{a} and {b}"),
        [init @ .., last] => format!("{}, and {last}", init.join(", ")),
    }
}

/// `resultFromManifests`.
fn result_from_manifests(manifests: &[&str]) -> Value {
    let mut platforms: Vec<&str> = Vec::new();
    for relative in manifests {
        let platform = TYPE_CANDIDATES
            .iter()
            .find(|(path, _)| path == relative)
            .and_then(|(_, p)| *p);
        if let Some(p) = platform.filter(|p| !platforms.contains(p)) {
            platforms.push(p);
        }
    }
    let (status, message) = if !platforms.is_empty() {
        (
            "inferred",
            format!("Inferred: {}", join_platform_labels(&platforms)),
        )
    } else if manifests == ["marketplace.json"] {
        (
            "ambiguous",
            "Could not tell marketplace type. Found marketplace.json at the repo root.".to_owned(),
        )
    } else if !manifests.is_empty() {
        (
            "ambiguous",
            format!(
                "Could not tell marketplace type. Found {}.",
                manifests.join(", ")
            ),
        )
    } else {
        ("error", "No marketplace manifest found.".to_owned())
    };
    detect_result(status, &platforms, manifests, &message)
}

fn detect_result(status: &str, platforms: &[&str], manifests: &[&str], message: &str) -> Value {
    json!({ "status": status, "platforms": platforms, "manifests": manifests, "message": message })
}

/// The `url` query parameter, trimmed; `Err` answers `invalid_url`.
fn url_param(target: &Target) -> Result<String, Response> {
    let source = target.param("url").unwrap_or_default();
    match trim(&source) {
        "" => Err(bad_request("invalid_url", "url is required")),
        trimmed => Ok(trimmed.to_owned()),
    }
}

/// `normalizeMarketplaceUrl` with the home root the original resolves `~/` against.
pub(crate) fn normalize_source(source: &str, ctx: &Ctx) -> String {
    normalize_marketplace_url(source, &resolve_home_root_in(ctx.env))
}

/// Whether `source` is `https://github.com/<owner>/<repo>` or its ssh form
/// (`parseGithubOwnerRepo`).
fn is_github_repository(source: &str) -> bool {
    let lower = source.to_ascii_lowercase();
    let Some(at) = ["github.com/", "github.com:"]
        .iter()
        .find_map(|host| Some(lower.find(host)? + host.len()))
    else {
        return false;
    };
    let before = lower[..at - "github.com/".len()].trim_end_matches("www.");
    let host = before.is_empty() || before.ends_with("//") || before.ends_with('@');
    let mut parts = source[at..].split('/').filter(|part| !part.is_empty());
    let segment = |part: Option<&str>| {
        part.is_some_and(|part| {
            part.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        })
    };
    host && segment(parts.next()) && segment(parts.next())
}

/// The manifests of a remote repository, from a shallow clone thrown away at the end.
fn remote_manifests(url: &str, ctx: &Ctx) -> Result<Vec<&'static str>, String> {
    let dir = db_rs::paths::harnesstap_dir(ctx.env);
    let target = posix_join(&[&dir, "cache", "detect", "repository"]);
    let staged = git::stage(ctx.env, url, None, &dir, &target)?;
    Ok(manifests_in(&staged.root()))
}

/// `GET /v1/marketplaces/detect` (`handleMarketplacesDetect`, `detectMarketplaceType`).
pub(crate) fn handle_marketplaces_detect(
    request: &Request,
    target: &Target,
    ctx: &Ctx,
) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    let trimmed = match url_param(target) {
        Ok(t) => t,
        Err(response) => return response,
    };
    let normalized = normalize_source(&trimmed, ctx);
    let error = |message: &str| detect_result("error", &[], &[], message);
    let body = if os_rs::is_absolute(&normalized) && Path::new(&normalized).exists() {
        result_from_manifests(&manifests_in(&normalized))
    } else if is_local_filesystem_source(&trimmed) {
        error("Local path not found.")
    } else if is_github_repository(&normalized) {
        match remote_manifests(&normalized, ctx) {
            Ok(manifests) => result_from_manifests(&manifests),
            Err(_) => {
                error("Could not read this GitHub repo. For private repos, run gh auth login.")
            }
        }
    } else {
        error("Detection supports a local folder or a GitHub URL.")
    };
    Response::json(200, &body)
}

/// `stderr` trimmed, else `otherwise`.
fn stderr_or(output: &git::Output, otherwise: &str) -> String {
    match trim(&output.stderr) {
        "" => otherwise.to_owned(),
        stderr => stderr.to_owned(),
    }
}

/// `listMarketplaceSourceBranches`: the branches and the default one.
fn source_branches(source: &str, ctx: &Ctx) -> Result<(Vec<String>, Option<String>), String> {
    let url = normalize_source(source, ctx);
    if url.is_empty() {
        return Err("Marketplace URL or path is required".into());
    }
    if os_rs::is_absolute(&url) && Path::new(&url).exists() {
        let heads = git::in_dir(
            ctx.env,
            &url,
            &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
        );
        if !heads.ok {
            return Err(stderr_or(&heads, "Could not list local git branches"));
        }
        let head = git::in_dir(ctx.env, &url, &["symbolic-ref", "--short", "HEAD"]);
        let default = trim(&head.stdout);
        let branches = heads.stdout.lines().map(trim).filter(|b| !b.is_empty());
        return Ok((
            branches.map(str::to_owned).collect(),
            (head.ok && !default.is_empty()).then(|| default.to_owned()),
        ));
    }
    let listed = git::ls_remote(ctx.env, &url);
    if !listed.ok {
        return Err(stderr_or(&listed, "Could not list remote git branches"));
    }
    let mut branches: Vec<String> = Vec::new();
    let mut default = None;
    for line in listed.stdout.lines() {
        if let Some((_, branch)) = line.split_once("\trefs/heads/") {
            if !branches.iter().any(|b| b == branch) {
                branches.push(branch.to_owned());
            }
        } else if let Some(rest) = trim(line).strip_prefix("ref:") {
            default = trim(rest)
                .strip_prefix("refs/heads/")
                .and_then(|rest| rest.split_whitespace().next())
                .map(str::to_owned)
                .or(default);
        }
    }
    Ok((branches, default))
}

/// `GET /v1/marketplaces/branches` (`handleMarketplacesBranches`).
pub(crate) fn handle_marketplaces_branches(
    request: &Request,
    target: &Target,
    ctx: &Ctx,
) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    let trimmed = match url_param(target) {
        Ok(t) => t,
        Err(response) => return response,
    };
    match source_branches(&trimmed, ctx) {
        Ok((branches, default)) => {
            Response::js(&json!({ "branches": branches, "defaultBranch": default }))
        }
        Err(message) => bad_request("marketplace_branches_failed", &message),
    }
}

/// `isLocalFilesystemSource` (`src/services/marketplace-validate.ts`).
pub(crate) fn is_local_filesystem_source(value: &str) -> bool {
    ["file:", "/", "./", "../", "~/"]
        .iter()
        .any(|p| value.starts_with(p))
        || has_windows_drive(value)
}

/// `assertMarketplaceSourceReachable`: the message and the hint of a refusal.
fn assert_source_reachable(source: &str, ctx: &Ctx) -> Result<(), (String, &'static str)> {
    let url = normalize_source(source, ctx);
    if is_local_filesystem_source(source) && os_rs::is_absolute(&url) {
        let hint = "Nothing was saved.";
        if !Path::new(&url).exists() {
            let message = format!("Error: Couldn't find a marketplace at \"{url}\".");
            return Err((message, hint));
        }
        if manifests_in(&url).is_empty() {
            let message =
                format!("Error: \"{url}\" is not a marketplace. It needs a marketplace.json file.");
            return Err((message, hint));
        }
        return Ok(());
    }
    git::check_url(&url).map_err(|message| (format!("Error: {message}"), "Nothing was saved."))?;
    if git::ls_remote(ctx.env, &url).ok {
        return Ok(());
    }
    Err((
        format!("Error: Couldn't reach {}.", git::shown(&url)),
        "Check the URL, or sign in with ht github login if it's private.\nNothing was saved.",
    ))
}

/// `addMarketplace`: the entry, and whether it was added just now.
fn add_marketplace(
    dir: &str,
    entry: PluginMarketplaceEntry,
    ctx: &Ctx,
) -> Result<(PluginMarketplaceEntry, bool), String> {
    let mut settings = settings_rs::load_settings(dir);
    let existing = &settings.marketplaces;
    if let Some(known) = existing
        .iter()
        .find(|e| normalize_source(&e.url, ctx) == entry.url)
    {
        return Ok((known.clone(), false));
    }
    if let Some(known) = existing.iter().find(|e| e.name == entry.name) {
        return Err(format!(
            "Marketplace name conflict: \"{}\" already points at {}. Pass a different --name or remove it first.",
            entry.name, known.url
        ));
    }
    settings.marketplaces.push(entry.clone());
    settings_rs::save_settings(dir, &settings)?;
    Ok((entry, true))
}

/// `addMarketplace` of a marketplace a profile declares for Claude.
pub(crate) fn register(ctx: &Ctx, dir: &str, name: &str, url: &str) -> Result<(), String> {
    let entry = PluginMarketplaceEntry {
        name: name.to_owned(),
        url: normalize_source(url, ctx),
        platforms: vec!["claude-code".to_owned()],
        tracked_branches: None,
    };
    add_marketplace(dir, entry, ctx).map(|_| ())
}

/// `alignImplicitMarketplacePlatforms`: the platforms the catalog's plugins are for.
fn align_platforms(dir: &str, name: &str) -> Result<(), String> {
    let mut detected: Vec<String> = Vec::new();
    for plugin in marketplace_catalog::list(dir, name) {
        if let Some(flavor) = plugin.get("flavor").and_then(Value::as_str)
            && VALID_PLATFORMS.contains(&flavor)
            && !detected.iter().any(|p| p == flavor)
        {
            detected.push(flavor.to_owned());
        }
    }
    let mut settings = settings_rs::load_settings(dir);
    let Some(entry) = settings.marketplaces.iter_mut().find(|e| e.name == name) else {
        return Ok(());
    };
    if detected.is_empty() || entry.platforms == detected {
        return Ok(());
    }
    entry.platforms = detected;
    settings_rs::save_settings(dir, &settings)
}

/// `POST /v1/marketplaces` (`handleMarketplacesAdd`). A marketplace whose first refresh fails is
/// not kept.
pub(crate) fn handle_marketplaces_add(request: &Request, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    let Some(body) = request_json(request) else {
        return bad_request("invalid_json", "Request body must be JSON");
    };
    if !matches!(body, JsonValue::Object(_)) {
        return bad_request("invalid_body", "Request body must be an object");
    }
    let url = match body.get("url") {
        Some(JsonValue::String(u)) if !trim(u).is_empty() => trim(u),
        _ => return bad_request("invalid_url", "url is required"),
    };
    let name = match body.get("name") {
        Some(JsonValue::String(n)) if !trim(n).is_empty() => trim(n),
        _ => return bad_request("invalid_name", "name is required"),
    };
    if has_dot_segment(name) {
        return bad_request(
            "invalid_name",
            "name must not contain a . or .. path segment",
        );
    }
    let mut platforms = vec!["claude-code".to_owned()];
    if let Some(JsonValue::Array(items)) = body.get("platforms") {
        let given: Option<Vec<String>> = items
            .iter()
            .map(|item| match item {
                JsonValue::String(s) if VALID_PLATFORMS.contains(&s.as_str()) => Some(s.clone()),
                _ => None,
            })
            .collect();
        match given {
            None => {
                return bad_request(
                    "invalid_platform",
                    "Each platform must be claude-code, cursor, goose, or copilot-cli",
                );
            }
            Some(given) if !given.is_empty() => platforms = given,
            Some(_) => {}
        }
    }
    let tracked = match body.get("trackedBranches") {
        None => Vec::new(),
        Some(JsonValue::Array(items))
            if items.iter().all(|i| matches!(i, JsonValue::String(_))) =>
        {
            let value = body.get("trackedBranches").and_then(JsonValue::to_value);
            settings_rs::parse_tracked_branches(value.as_ref())
        }
        Some(_) => {
            return bad_request(
                "invalid_tracked_branches",
                "trackedBranches must be an array of branch names",
            );
        }
    };
    if let Err((message, hint)) = assert_source_reachable(url, ctx) {
        let body = json!({ "error": "marketplace_unreachable", "message": message, "hint": hint });
        return Response::json(400, &body);
    }

    let dir = db_rs::paths::harnesstap_dir(ctx.env);
    let entry = PluginMarketplaceEntry {
        name: name.to_owned(),
        url: normalize_source(url, ctx),
        platforms,
        tracked_branches: (!tracked.is_empty()).then_some(tracked),
    };
    let failed = |message: String| bad_request("marketplace_add_failed", &message);
    let (entry, added) = match add_marketplace(&dir, entry, ctx) {
        Ok(done) => done,
        Err(message) => return failed(message),
    };
    let refresh = marketplace_catalog::refresh(&ctx.state.catalogs, ctx.env, &entry.name, true);
    if !refresh.ok {
        if added {
            let mut settings = settings_rs::load_settings(&dir);
            settings.marketplaces.retain(|e| e.name != entry.name);
            if let Err(message) = settings_rs::save_settings(&dir, &settings) {
                return failed(message);
            }
        }
        return bad_request("marketplace_unreachable", &refresh.message);
    }
    if body.get("platforms").is_none()
        && let Err(message) = align_platforms(&dir, &entry.name)
    {
        return failed(message);
    }
    let entry = settings_rs::load_settings(&dir)
        .marketplaces
        .into_iter()
        .find(|e| e.name == entry.name)
        .unwrap_or(entry);
    Response::js(&json!({
        "status": if added { "added" } else { "already_configured" },
        "entry": entry.to_value(),
        "refresh": refresh.to_value(),
    }))
}

/// The `:name` segment of `GET /v1/marketplaces/:name/plugins`, still encoded.
pub(crate) fn plugins_segment(pathname: &str) -> Option<&str> {
    pathname
        .strip_prefix("/v1/marketplaces/")?
        .strip_suffix("/plugins")
        .filter(|s| !s.is_empty() && !s.contains('/'))
}

/// `GET /v1/marketplaces/:name/plugins` (`handleMarketplacePluginsList`,
/// `listMarketplacePlugins`).
pub(crate) fn handle_marketplace_plugins_list(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    let Some(name) = crate::library_resource_files::decode_uri_component(segment) else {
        return bad_request("invalid_name", "name is required");
    };
    let harnesstap_dir = db_rs::paths::harnesstap_dir(ctx.env);
    let home_root = resolve_home_root_in(ctx.env);
    let Some(entry) = visible_marketplace(&harnesstap_dir, &home_root, &name) else {
        return Response::json(
            404,
            &json!({ "error": "not_found", "message": format!("Marketplace not found: {name}") }),
        );
    };
    let plugins = if let Some(root) = content_root(&home_root, &harnesstap_dir, &entry) {
        marketplace_catalog::from_root(&root, &entry.name, &entry.platforms)
    } else if entry.managed || entry.name == CURSOR_PUBLIC_MARKETPLACE {
        marketplace_catalog::ensure(&ctx.state.catalogs, ctx.env, &entry.name)
    } else {
        Vec::new()
    };
    Response::js(&json!({ "marketplace": entry.name, "plugins": plugins }))
}

/// The `contentRoot` of an unmanaged entry: the folder Claude installed it in.
pub(crate) fn content_root(
    home_root: &str,
    harnesstap_dir: &str,
    entry: &Visible,
) -> Option<String> {
    if entry.managed {
        return None;
    }
    entry
        .install_location
        .clone()
        .filter(|location| Path::new(location).exists())
        .or_else(|| {
            (entry.name == CURSOR_PUBLIC_MARKETPLACE)
                .then(|| {
                    crate::plugin_resource_show::resolve_marketplace_root(
                        home_root,
                        harnesstap_dir,
                        &entry.name,
                    )
                })
                .flatten()
        })
}

/// Whether a marketplace name, which is also the path of its cache folder, has a `.` or `..`
/// segment.
pub(crate) fn has_dot_segment(name: &str) -> bool {
    name.split('/').any(|part| part == "." || part == "..")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AgentState;
    use crate::test_support::Home;

    const MANIFEST: &str = r#"{"name":"m","plugins":[{"name":"p","source":"./p","description":"d"},{"name":"q","source":"./q"}]}"#;

    /// A repository of the marketplace `m`, with a second branch.
    fn marketplace(home: &Home) -> std::path::PathBuf {
        let repo = home.path().join("m");
        git::tests::repository(
            &repo,
            &[
                (".claude-plugin/marketplace.json", MANIFEST),
                (
                    "p/.claude-plugin/plugin.json",
                    r#"{"name":"p","version":"1.0.0"}"#,
                ),
                (
                    "p/skills/s/SKILL.md",
                    "---\nname: s\ndescription: d\n---\nx",
                ),
                ("q/.claude-plugin/plugin.json", r#"{"name":"q"}"#),
            ],
        );
        git::tests::run(&repo, &["branch", "dev"]);
        repo
    }

    fn names(body: &Value) -> Vec<&str> {
        body["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["name"].as_str().unwrap())
            .collect()
    }

    fn registered(home: &Home) -> Vec<String> {
        settings_rs::load_settings(&home.dot().to_string_lossy())
            .marketplaces
            .into_iter()
            .map(|e| e.name)
            .collect()
    }

    #[test]
    fn a_marketplace_is_added_refreshed_and_listed() {
        let home = Home::new("mkt-add");
        let repo = marketplace(&home);
        let state = AgentState::default();
        let body = json!({"url": "~/m", "name": "m"});
        let (status, added) = home.send(&state, "POST", "/v1/marketplaces", &body);
        assert_eq!(
            (status, &added["status"]),
            (200, &json!("added")),
            "{added}"
        );
        assert_eq!(added["entry"]["url"], json!(repo.to_string_lossy()));
        assert_eq!(added["refresh"]["ok"], json!(true));
        let (_, listed) = home.send(&state, "GET", "/v1/marketplaces/m/plugins", &Value::Null);
        assert_eq!(names(&listed), ["p", "q"]);
        let (status, again) = home.send(&state, "POST", "/v1/marketplaces", &body);
        assert_eq!(
            (status, &again["status"]),
            (200, &json!("already_configured"))
        );
        let taken = json!({"url": "~/other", "name": "m"});
        std::fs::create_dir_all(home.path().join("other")).unwrap();
        std::fs::write(home.path().join("other/marketplace.json"), "{}").unwrap();
        let (status, taken) = home.send(&state, "POST", "/v1/marketplaces", &taken);
        assert_eq!(
            (status, &taken["error"]),
            (400, &json!("marketplace_add_failed"))
        );
        assert_eq!(registered(&home), ["m"]);
    }

    /// Nothing stays registered after a refusal, before or after the settings were written.
    #[test]
    fn a_marketplace_that_cannot_be_fetched_is_not_kept() {
        let home = Home::new("mkt-add-refused");
        // It has a manifest and is no repository.
        std::fs::create_dir_all(home.path().join("m")).unwrap();
        std::fs::write(home.path().join("m/marketplace.json"), "{}").unwrap();
        let state = AgentState::default();
        for (url, name, error) in [
            ("~/m", "n", "marketplace_unreachable"),
            ("~/gone", "n", "marketplace_unreachable"),
            ("http://localhost/r", "n", "marketplace_unreachable"),
            ("--upload-pack=x", "n", "marketplace_unreachable"),
            ("https://github.com/o/r", "n", "marketplace_unreachable"),
            ("~/m", "../n", "invalid_name"),
        ] {
            let body = json!({"url": url, "name": name});
            let (status, answer) = home.send(&state, "POST", "/v1/marketplaces", &body);
            assert_eq!(
                (status, &answer["error"]),
                (400, &json!(error)),
                "{url}: {answer}"
            );
            assert!(registered(&home).is_empty(), "{url}");
        }
    }

    #[test]
    fn branches_and_types_are_read_from_a_repository() {
        let home = Home::new("mkt-branches");
        let repo = marketplace(&home);
        let state = AgentState::default();
        for url in ["~/m".to_owned(), format!("file://{}", repo.display())] {
            let (_, body) = home.send(
                &state,
                "GET",
                &format!("/v1/marketplaces/branches?url={url}"),
                &Value::Null,
            );
            assert_eq!(
                body,
                json!({"branches": ["dev", "main"], "defaultBranch": "main"})
            );
            let target = format!("/v1/marketplaces/detect?url={url}");
            let (_, body) = home.send(&state, "GET", &target, &Value::Null);
            assert_eq!(body["platforms"], json!(["claude-code"]));
        }
        std::fs::create_dir_all(home.path().join("plain")).unwrap();
        for url in [
            "~/plain",
            "https://github.com/o/r",
            "x",
            "--output=x",
            ".git",
        ] {
            let target = format!("/v1/marketplaces/branches?url={url}");
            let (status, body) = home.send(&state, "GET", &target, &Value::Null);
            assert_eq!(
                (status, &body["error"]),
                (400, &json!("marketplace_branches_failed")),
                "{url}"
            );
        }
        for (url, message) in [
            ("x", "Detection supports a local folder or a GitHub URL."),
            ("./no-such-folder", "Local path not found."),
            (
                "https://github.com/o/r",
                "Could not read this GitHub repo. For private repos, run gh auth login.",
            ),
        ] {
            let target = format!("/v1/marketplaces/detect?url={url}");
            let (_, body) = home.send(&state, "GET", &target, &Value::Null);
            assert_eq!(body["message"], json!(message), "{url}");
        }
    }

    #[test]
    fn github_repositories() {
        for (source, expected) in [
            ("https://github.com/o/r", true),
            ("https://www.GitHub.com/o/r/tree/main", true),
            ("git@github.com:o/r", true),
            ("github.com:o/r", true),
            ("https://github.com/o", false),
            ("https://notgithub.com/o/r", false),
            ("https://host/github.com/o/r", false),
            ("x", false),
        ] {
            assert_eq!(is_github_repository(source), expected, "{source}");
        }
    }

    /// An unreadable list of Claude's marketplaces, manifest or catalog counts as none.
    #[test]
    fn unreadable_files_count_as_absent() {
        let home = Home::new("mkt-unreadable");
        let state = AgentState::default();
        let junk = format!("{}1{}", "[".repeat(200_000), "]".repeat(200_000));
        std::fs::create_dir_all(home.path().join(".claude/plugins")).unwrap();
        std::fs::create_dir_all(home.path().join("root")).unwrap();
        let known = home.path().join(".claude/plugins/known_marketplaces.json");
        let root = home.path().join("root").to_string_lossy().into_owned();
        let list = || {
            let (status, body) = home.send(&state, "GET", "/v1/marketplaces", &Value::Null);
            assert_eq!(status, 200);
            let rows = body["marketplaces"].as_array().unwrap().clone();
            rows.iter()
                .map(|m| m["url"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        for text in [junk.as_str(), r#"{"n":1e999}"#, "no json"] {
            std::fs::write(&known, text).unwrap();
            assert_eq!(list(), [CURSOR_PUBLIC_GIT_URL]);
        }
        std::fs::write(root.clone() + "/marketplace.json", &junk).unwrap();
        for location in ["rel", root.as_str()] {
            let entry = json!({"d": {"source": {"source": "directory", "path": root}, "installLocation": location}});
            std::fs::write(&known, entry.to_string()).unwrap();
            assert_eq!(list(), [root.as_str(), CURSOR_PUBLIC_GIT_URL]);
            let (status, body) =
                home.send(&state, "GET", "/v1/marketplaces/d/plugins", &Value::Null);
            assert_eq!((status, names(&body).len()), (200, 0));
        }
        // The folder Claude installed it in is what is listed.
        std::fs::write(root + "/marketplace.json", MANIFEST).unwrap();
        let (_, body) = home.send(&state, "GET", "/v1/marketplaces/d/plugins", &Value::Null);
        assert_eq!(names(&body), ["p", "q"]);
        assert_eq!(
            home.held("GET", "/v1/marketplaces/%E0%A4%A/plugins", ""),
            Some(400)
        );
    }

    #[test]
    fn urls_are_normalized() {
        let cwd = crate::process::cwd();
        for (url, expected) in [
            ("  ", String::new()),
            ("~/a/../b.Git", "/h/b".into()),
            ("/srv/m.git", "/srv/m".into()),
            ("file:///srv/a%20b.git", "/srv/a b".into()),
            ("file://host/m", "file://host/m".into()),
            ("./m", format!("{cwd}/m")),
            ("C:m", "C:m".into()),
            ("x", "x".into()),
        ] {
            assert_eq!(normalize_marketplace_url(url, "/h"), expected, "{url}");
        }
        assert_eq!(strip_git_suffix("é.git"), "é");
        assert_eq!(strip_git_suffix("éé"), "éé");
        assert_eq!(strip_git_suffix("git"), "git");
        assert_eq!(url_key("https://h/r.git///", "/h"), "https://h/r.git");
    }

    #[test]
    fn platform_labels_join_like_the_original() {
        assert_eq!(join_platform_labels(&["cursor"]), "Cursor");
        assert_eq!(
            join_platform_labels(&["claude-code", "cursor"]),
            "Claude Code and Cursor"
        );
        assert_eq!(
            join_platform_labels(&["claude-code", "cursor", "copilot-cli"]),
            "Claude Code, Cursor, and Copilot CLI"
        );
    }
}
