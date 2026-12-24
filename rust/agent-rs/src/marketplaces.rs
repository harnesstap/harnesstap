//! `GET /v1/marketplaces` (`handleMarketplacesList` in `src/agent/marketplace-handlers.ts`, with
//! `listVisibleMarketplaces` and `toMarketplaceListEntry` from
//! `src/services/host-marketplaces.ts` and `normalizeMarketplaceUrl` from
//! `src/services/marketplace-registry.ts`). Reads only. Also `POST /v1/marketplaces`,
//! `GET /v1/marketplaces/detect` and `GET /v1/marketplaces/branches` up to their hand-backs (see
//! each handler), and `GET /v1/marketplaces/:name/plugins` up to its hand-backs.
//!
//! `contentRoot` is not part of the answer, so only the reads that shape it are ported: a
//! Claude `directory` marketplace's `repository` URL from its manifest.
//!
//! Held (`None`, the original answers): a URL or install location the original resolves
//! against its own working folder (`./`, `../`, a Windows drive, a relative path), a `file:`
//! URL (`fileURLToPath`), and an infinite number in `known_marketplaces.json`.

use std::path::Path;

use emit_rs::js::{number_value, ordered_entries, trim};
use serde_json::{Map, Value, json};
use settings_rs::PluginMarketplaceEntry;

use js_json_rs::JsonValue;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::health::resolve_home_root_in;
use crate::{Ctx, Request, Response, Target};

pub(crate) const CURSOR_PUBLIC_MARKETPLACE: &str = "cursor-public";
const CURSOR_PUBLIC_GIT_URL: &str = "https://github.com/cursor/plugins.git";
const CURSOR_PUBLIC_PLATFORMS: [&str; 2] = ["cursor", "claude-code"];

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

/// `normalizeMarketplaceUrl`. `None` holds.
fn normalize_marketplace_url(url: &str, home_root: &str) -> Option<String> {
    let trimmed = trim(url);
    if trimmed.is_empty() {
        return Some(String::new());
    }
    if trimmed.starts_with("file:") {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        return Some(strip_git_suffix(&db_rs::paths::posix_resolve(
            home_root, rest,
        )));
    }
    if trimmed.starts_with('/') {
        return Some(strip_git_suffix(trimmed));
    }
    let bytes = trimmed.as_bytes();
    let windows_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    if trimmed.starts_with("./") || trimmed.starts_with("../") || windows_drive {
        return None;
    }
    Some(strip_git_suffix(trimmed))
}

fn url_key(url: &str, home_root: &str) -> Option<String> {
    Some(strip_trailing_slash(&normalize_marketplace_url(
        url, home_root,
    )?))
}

/// `readMarketplaceManifest`: the first manifest that exists, parsed, or `None`. `Err(())`
/// holds.
fn read_marketplace_manifest(root: &str) -> Result<Option<Value>, ()> {
    let Some(path) = MANIFEST_PATHS
        .iter()
        .map(|p| db_rs::paths::posix_join(&[root, p]))
        .find(|p| Path::new(p).exists())
    else {
        return Ok(None);
    };
    let Ok(bytes) = std::fs::read(path) else {
        return Ok(None);
    };
    let parsed = js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes)).ok_or(())?;
    Ok(parsed.ok().and_then(|v| v.to_value()))
}

fn non_blank(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|s| !trim(s).is_empty())
}

/// `repositoryUrlFromManifest`. `Err(())` holds.
fn repository_url_from_manifest(root: &str, home_root: &str) -> Result<Option<String>, ()> {
    let Some(Value::Object(raw)) = read_marketplace_manifest(root)? else {
        return Ok(None);
    };
    let repository = match raw.get("repository") {
        Some(Value::Object(r)) => non_blank(r.get("url")),
        other => non_blank(other),
    };
    match repository {
        Some(url) => url_key(url, home_root).map(Some).ok_or(()),
        None => Ok(None),
    }
}

/// `discoverClaudeMarketplaces`. `None` holds.
fn discover_claude_marketplaces(home_root: &str) -> Option<Vec<Visible>> {
    let path = db_rs::paths::posix_join(&[home_root, ".claude/plugins/known_marketplaces.json"]);
    let Ok(bytes) = std::fs::read(path) else {
        return Some(Vec::new());
    };
    let Ok(parsed) = js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes))? else {
        return Some(Vec::new());
    };
    let Value::Object(known) = parsed.to_value()? else {
        return Some(Vec::new());
    };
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
        let install_location = non_blank(value.get("installLocation")).map(trim);
        let url = match source.get("source").and_then(Value::as_str) {
            Some("github") => {
                let Some(repo) = non_blank(source.get("repo")) else {
                    continue;
                };
                let repo = trim(repo);
                if repo.contains("://") {
                    url_key(repo, home_root)?
                } else {
                    url_key(&format!("https://github.com/{repo}"), home_root)?
                }
            }
            Some("directory") => {
                let Some(path) = non_blank(source.get("path")).map(trim).or(install_location)
                else {
                    continue;
                };
                // `contentRoot` is the install location when it exists; one that does not
                // has no manifest to read either.
                let from_manifest = match install_location {
                    Some(l) if !l.starts_with('/') => return None,
                    Some(root) => repository_url_from_manifest(root, home_root).ok()?,
                    None => None,
                };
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
    Some(discovered)
}

/// `listVisibleMarketplaces(getHarnesstapDir(), homeRoot).find((e) => e.name === name)?.url ??
/// null`. `None` holds.
pub(crate) fn visible_marketplace_url(
    harnesstap_dir: &str,
    home_root: &str,
    name: &str,
) -> Option<Option<String>> {
    let settings = settings_rs::load_settings(harnesstap_dir);
    Some(
        list_visible_marketplaces(&settings.marketplaces, home_root)?
            .into_iter()
            .find(|e| e.name == name)
            .map(|e| e.url),
    )
}

/// The visible marketplace `name`: `Some(None)` when there is none, else whether it is unmanaged
/// and may have a `contentRoot` (see [`may_have_content_root`]). `None` holds.
pub(crate) fn visible_marketplace_may_have_content_root(
    harnesstap_dir: &str,
    home_root: &str,
    name: &str,
) -> Option<Option<bool>> {
    let settings = settings_rs::load_settings(harnesstap_dir);
    let Some(entry) = list_visible_marketplaces(&settings.marketplaces, home_root)?
        .into_iter()
        .find(|e| e.name == name)
    else {
        return Some(None);
    };
    Some(Some(
        !entry.managed && may_have_content_root(home_root, &entry.name)?,
    ))
}

/// `listVisibleMarketplaces`. `None` holds.
pub(crate) fn list_visible_marketplaces(
    registered: &[PluginMarketplaceEntry],
    home_root: &str,
) -> Option<Vec<Visible>> {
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
        seen_urls.push(url_key(&entry.url, home_root)?);
    }
    for entry in discover_claude_marketplaces(home_root)? {
        let key = url_key(&entry.url, home_root)?;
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
    Some(listed)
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

pub(crate) fn handle_marketplaces_list(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let harnesstap_dir = db_rs::paths::harnesstap_dir(ctx.env);
    let home_root = resolve_home_root_in(ctx.env);
    let settings = settings_rs::load_settings(&harnesstap_dir);
    let marketplaces: Vec<Value> = list_visible_marketplaces(&settings.marketplaces, &home_root)?
        .iter()
        .map(list_entry)
        .collect();
    let body = json!({
        "marketplaces": marketplaces,
        "marketplaceRefreshMaxAgeMinutes": number_value(settings.marketplace_refresh_max_age_minutes),
    });
    let mut response = Response::json(200, &Value::Null);
    response.body = emit_rs::json::stringify(&body, "").into_bytes();
    Some(response)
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

/// `normalizeMarketplaceUrl` with the home root the original resolves `~/` against. `None`
/// holds, also for a home root that is not absolute.
pub(crate) fn normalize_source(source: &str, ctx: &Ctx) -> Option<String> {
    let home_root = resolve_home_root_in(ctx.env);
    if !home_root.starts_with('/') {
        return None;
    }
    normalize_marketplace_url(source, &home_root)
}

/// `GET /v1/marketplaces/detect` (`handleMarketplacesDetect`, `detectMarketplaceType`).
/// Answers a source that normalizes to an absolute path (read from disk) or to nothing. Held: a
/// GitHub source (`gh` and api.github.com) and any other source whose normalized form is
/// relative, which the original checks against its own working folder.
pub(crate) fn handle_marketplaces_detect(
    request: &Request,
    target: &Target,
    ctx: &Ctx,
) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let trimmed = match url_param(target) {
        Ok(t) => t,
        Err(response) => return Some(response),
    };
    let normalized = normalize_source(&trimmed, ctx)?;
    let body = if normalized.is_empty() {
        // Only `.git` (any case) normalizes to "": not local, not GitHub.
        detect_result(
            "error",
            &[],
            &[],
            "Detection supports a local folder or a GitHub URL.",
        )
    } else if !normalized.starts_with('/') {
        return None;
    } else if Path::new(&normalized).exists() {
        result_from_manifests(&manifests_in(&normalized))
    } else {
        detect_result("error", &[], &[], "Local path not found.")
    };
    Some(Response::json(200, &body))
}

/// `GET /v1/marketplaces/branches` (`handleMarketplacesBranches`,
/// `listMarketplaceSourceBranches`). Answers the refusals only. Held: every source that
/// reaches git (`for-each-ref` on a local checkout, `ls-remote` otherwise, with the GitHub
/// token the original resolves).
pub(crate) fn handle_marketplaces_branches(
    request: &Request,
    target: &Target,
    ctx: &Ctx,
) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let trimmed = match url_param(target) {
        Ok(t) => t,
        Err(response) => return Some(response),
    };
    if !normalize_source(&trimmed, ctx)?.is_empty() {
        return None;
    }
    Some(bad_request(
        "marketplace_branches_failed",
        "Marketplace URL or path is required",
    ))
}

/// `isLocalFilesystemSource` (`src/services/marketplace-validate.ts`).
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

/// `POST /v1/marketplaces` (`handleMarketplacesAdd`). Answers every body check and the local
/// source refusals of `assertMarketplaceSourceReachable` (missing path, no manifest). Held,
/// before anything is written: a remote source (the reachability check is network), a local
/// source that passes (`addMarketplace` and `refreshMarketplaceCatalog` are not ported), a
/// path the original resolves against its working folder, and a path holding U+FFFD.
pub(crate) fn handle_marketplaces_add(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let Some(body) = request_json(request) else {
        return Some(bad_request("invalid_json", "Request body must be JSON"));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return Some(bad_request(
            "invalid_body",
            "Request body must be an object",
        ));
    }
    let url = match body.get("url") {
        Some(JsonValue::String(u)) if !trim(u).is_empty() => trim(u),
        _ => return Some(bad_request("invalid_url", "url is required")),
    };
    if !matches!(body.get("name"), Some(JsonValue::String(n)) if !trim(n).is_empty()) {
        return Some(bad_request("invalid_name", "name is required"));
    }
    if let Some(JsonValue::Array(items)) = body.get("platforms") {
        let valid = |item: &JsonValue| matches!(item, JsonValue::String(s) if VALID_PLATFORMS.contains(&s.as_str()));
        if !items.iter().all(valid) {
            return Some(bad_request(
                "invalid_platform",
                "Each platform must be claude-code, cursor, goose, or copilot-cli",
            ));
        }
    }
    match body.get("trackedBranches") {
        None => {}
        Some(JsonValue::Array(items))
            if items.iter().all(|i| matches!(i, JsonValue::String(_))) => {}
        Some(_) => {
            return Some(bad_request(
                "invalid_tracked_branches",
                "trackedBranches must be an array of branch names",
            ));
        }
    }
    if !is_local_filesystem_source(url) {
        return None;
    }
    let path = normalize_source(url, ctx)?;
    if !path.starts_with('/') || path.contains('\u{fffd}') {
        return None;
    }
    let refused = |message: String| {
        Some(Response::json(
            400,
            &json!({ "error": "marketplace_unreachable", "message": message, "hint": "Nothing was saved." }),
        ))
    };
    if !Path::new(&path).exists() {
        return refused(format!("Error: Couldn't find a marketplace at \"{path}\"."));
    }
    if manifests_in(&path).is_empty() {
        return refused(format!(
            "Error: \"{path}\" is not a marketplace. It needs a marketplace.json file."
        ));
    }
    None
}

/// The `:name` segment of `GET /v1/marketplaces/:name/plugins`, still encoded.
pub(crate) fn plugins_segment(pathname: &str) -> Option<&str> {
    pathname
        .strip_prefix("/v1/marketplaces/")?
        .strip_suffix("/plugins")
        .filter(|s| !s.is_empty() && !s.contains('/'))
}

/// Whether `listVisibleMarketplaces` may give the unmanaged entry `name` a `contentRoot`: an
/// `installLocation` in Claude's `known_marketplaces.json` that exists, or `cursor-public`'s
/// default root. Every `installLocation` whose key trims to `name` counts. `None` holds: one
/// the original resolves against its own working folder.
fn may_have_content_root(home_root: &str, name: &str) -> Option<bool> {
    let plugins = db_rs::paths::posix_join(&[home_root, ".claude/plugins"]);
    let default_root = db_rs::paths::posix_join(&[&plugins, "marketplaces", name]);
    if name == CURSOR_PUBLIC_MARKETPLACE && Path::new(&default_root).exists() {
        return Some(true);
    }
    let known = match std::fs::read(db_rs::paths::posix_join(&[
        &plugins,
        "known_marketplaces.json",
    ])) {
        Ok(bytes) => js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes))?.ok(),
        Err(_) => None,
    };
    let Some(JsonValue::Object(known)) = known else {
        return Some(false);
    };
    for (key, value) in &known {
        let location = match value.get("installLocation") {
            Some(JsonValue::String(l)) if trim(key) == name && !trim(l).is_empty() => trim(l),
            _ => continue,
        };
        if !location.starts_with('/') {
            return None;
        }
        if Path::new(location).exists() {
            return Some(true);
        }
    }
    Some(false)
}

/// `ensureMarketplaceCatalog` when the stored catalog is fresh and indexed (`listCatalogPlugins`
/// then reads it as is): its `plugins`. `None` holds: a missing, unreadable or stale catalog
/// (the original refreshes it, git over the network, ADR-016), one without `indexVersion` 2
/// (`persistIndexedCatalog` rewrites it), and one that is not UTF-8, holds a `\ud8xx` escape or
/// an infinite number (as `cli-rs`'s `stored_catalog`).
pub(crate) fn fresh_catalog_plugins(
    harnesstap_dir: &str,
    name: &str,
    max_age_minutes: f64,
) -> Option<Value> {
    let path = db_rs::paths::posix_join(&[
        harnesstap_dir,
        "cache",
        "marketplaces",
        name,
        "catalog.json",
    ]);
    let modified = std::fs::metadata(&path).ok()?.modified().ok()?;
    let age_ms = std::time::SystemTime::now()
        .duration_since(modified)
        .map_or(0.0, |age| age.as_secs_f64() * 1000.0);
    if age_ms >= max_age_minutes * 60.0 * 1000.0 {
        return None;
    }
    let text = String::from_utf8(std::fs::read(&path).ok()?).ok()?;
    let lower = text.to_ascii_lowercase();
    if [
        "\\ud8", "\\ud9", "\\uda", "\\udb", "\\udc", "\\udd", "\\ude", "\\udf",
    ]
    .iter()
    .any(|s| lower.contains(s))
    {
        return None;
    }
    let Value::Object(raw) = js_json_rs::parse_bounded(&text)?.ok()?.to_value()? else {
        return None;
    };
    if raw.get("indexVersion").and_then(Value::as_f64) != Some(2.0) {
        return None;
    }
    raw.get("plugins").filter(|p| p.is_array()).cloned()
}

/// `GET /v1/marketplaces/:name/plugins` (`handleMarketplacePluginsList`,
/// `listMarketplacePlugins`). Answers an unknown name (404), an unmanaged marketplace with no
/// content root that is not built in (`[]`), and a registered or built-in marketplace whose
/// stored catalog is fresh. Held: a name `decodeURIComponent` rejects, an unmanaged marketplace
/// with a content root (`listPluginsFromMarketplaceRoot` is not ported), a catalog
/// [`fresh_catalog_plugins`] does not answer, and a HOME that is not absolute.
pub(crate) fn handle_marketplace_plugins_list(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Option<Response> {
    // The route decodes the name before the handler checks the token.
    let name = crate::library_resource_files::decode_uri_component(segment)?;
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let harnesstap_dir = db_rs::paths::harnesstap_dir(ctx.env);
    let home_root = resolve_home_root_in(ctx.env);
    if !home_root.starts_with('/') {
        return None;
    }
    let settings = settings_rs::load_settings(&harnesstap_dir);
    let Some(entry) = list_visible_marketplaces(&settings.marketplaces, &home_root)?
        .into_iter()
        .find(|e| e.name == name)
    else {
        return Some(Response::json(
            404,
            &json!({ "error": "not_found", "message": format!("Marketplace not found: {name}") }),
        ));
    };
    let plugins = if !entry.managed && may_have_content_root(&home_root, &entry.name)? {
        return None;
    } else if entry.managed || entry.name == CURSOR_PUBLIC_MARKETPLACE {
        fresh_catalog_plugins(
            &harnesstap_dir,
            &entry.name,
            settings.marketplace_refresh_max_age_minutes,
        )?
    } else {
        Value::Array(Vec::new())
    };
    let body = json!({ "marketplace": entry.name, "plugins": plugins });
    let mut response = Response::json(200, &Value::Null);
    response.body = emit_rs::json::stringify(&body, "").into_bytes();
    Some(response)
}

/// The `contentRoot` of an unmanaged entry. `None` holds, as [`may_have_content_root`].
pub(crate) fn content_root(
    home_root: &str,
    harnesstap_dir: &str,
    entry: &Visible,
) -> Option<Option<String>> {
    if !may_have_content_root(home_root, &entry.name)? {
        return Some(None);
    }
    let known = entry
        .install_location
        .clone()
        .filter(|location| Path::new(location).exists());
    Some(known.or_else(|| {
        (entry.name == CURSOR_PUBLIC_MARKETPLACE)
            .then(|| {
                crate::plugin_resource_show::resolve_marketplace_root(
                    home_root,
                    harnesstap_dir,
                    &entry.name,
                )
            })
            .flatten()
    }))
}

/// Whether a marketplace name, which is also the path of its cache folder, has a `.` or `..`
/// segment.
pub(crate) fn has_dot_segment(name: &str) -> bool {
    name.split('/').any(|part| part == "." || part == "..")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `known_marketplaces.json`, manifest or catalog nested deeper than the port reads
    /// (its values drop recursively) holds instead of overflowing the stack.
    #[test]
    fn json_nested_too_deep_holds() {
        let home = std::env::temp_dir().join(format!("agent-rs-mkt-deep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let junk = format!("{}1{}", "[".repeat(200_000), "]".repeat(200_000));
        let known = home.join(".claude/plugins/known_marketplaces.json");
        std::fs::create_dir_all(home.join(".claude/plugins")).unwrap();
        std::fs::create_dir_all(home.join("root/.claude-plugin")).unwrap();
        std::fs::create_dir_all(home.join(".harnesstap/cache/marketplaces/deep")).unwrap();
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        let ctx = Ctx {
            token: "t",
            port: 0,
            version: "0",
            first_run: false,
            state: &Default::default(),
            env: &env,
        };
        let get = |target: &str| {
            crate::handle(
                &Request {
                    method: "GET".into(),
                    target: target.into(),
                    headers: vec![("Authorization".into(), "Bearer t".into())],
                    body: Vec::new(),
                },
                &ctx,
            )
        };
        let github = r#"{"x":{"source":{"source":"github","repo":"o/x"}}}"#;
        std::fs::write(&known, github).unwrap();
        assert_eq!(get("/v1/marketplaces").unwrap().status, 200);
        assert_eq!(
            get("/v1/discover/search?sources=mkt:x").unwrap().status,
            200
        );
        std::fs::write(
            &known,
            format!(r#"{{"x":{{"source":{{"source":"github","repo":"o/x"}},"junk":{junk}}}}}"#),
        )
        .unwrap();
        assert_eq!(get("/v1/discover/search?sources=mkt:x"), None);
        assert_eq!(get("/v1/marketplaces"), None);
        // The manifest under a directory marketplace's content root.
        let root = home.join("root").to_string_lossy().into_owned();
        std::fs::write(
            &known,
            format!(r#"{{"d":{{"source":{{"source":"directory","path":"{root}"}},"installLocation":"{root}"}}}}"#),
        )
        .unwrap();
        std::fs::write(home.join("root/.claude-plugin/marketplace.json"), "{}").unwrap();
        assert_eq!(get("/v1/marketplaces").unwrap().status, 200);
        std::fs::write(home.join("root/.claude-plugin/marketplace.json"), &junk).unwrap();
        assert_eq!(get("/v1/marketplaces"), None);
        // A registered marketplace's fresh catalog.
        std::fs::write(&known, "{}").unwrap();
        std::fs::write(
            home.join(".harnesstap/config.jsonc"),
            r#"{"plugins":{"marketplaces":[{"name":"deep","url":"https://github.com/o/deep","platforms":["cursor"]}]}}"#,
        )
        .unwrap();
        let catalog = home.join(".harnesstap/cache/marketplaces/deep/catalog.json");
        std::fs::write(&catalog, r#"{"indexVersion":2,"plugins":[]}"#).unwrap();
        assert_eq!(get("/v1/marketplaces/deep/plugins").unwrap().status, 200);
        std::fs::write(
            &catalog,
            format!(r#"{{"indexVersion":2,"plugins":[],"x":{junk}}}"#),
        )
        .unwrap();
        assert_eq!(get("/v1/marketplaces/deep/plugins"), None);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn urls_the_original_resolves_against_its_working_folder_are_held() {
        for url in ["./m", "../m", "C:\\m", "c:/m", "file:///srv/m.git"] {
            assert_eq!(normalize_marketplace_url(url, "/home/u"), None, "{url}");
        }
        assert_eq!(normalize_marketplace_url("  ", "/h").as_deref(), Some(""));
        assert_eq!(
            normalize_marketplace_url("~/a/../b.Git", "/h").as_deref(),
            Some("/h/b")
        );
        assert_eq!(
            normalize_marketplace_url("/srv/m.git", "/h").as_deref(),
            Some("/srv/m")
        );
        assert_eq!(
            normalize_marketplace_url("C:m", "/h").as_deref(),
            Some("C:m")
        );
        assert_eq!(normalize_marketplace_url("x", "/h").as_deref(), Some("x"));
        assert_eq!(strip_git_suffix("é.git"), "é");
        assert_eq!(strip_git_suffix("éé"), "éé");
        assert_eq!(strip_git_suffix("git"), "git");
        assert_eq!(
            url_key("https://h/r.git///", "/h").as_deref(),
            Some("https://h/r.git")
        );
    }

    /// Sources that need the network, git or the original's working folder, and an add that
    /// passes every check, hold; nothing is written under HOME.
    #[test]
    fn sources_past_the_ported_checks_hold() {
        let home = std::env::temp_dir().join(format!("agent-rs-mkt-add-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("m/.codex-plugin")).unwrap();
        std::fs::write(home.join("m/.codex-plugin/marketplace.json"), "{}").unwrap();
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        let ctx = Ctx {
            token: "t",
            port: 0,
            version: "0",
            first_run: false,
            state: &Default::default(),
            env: &env,
        };
        let call = |method: &str, target: &str, body: &str| {
            crate::handle(
                &Request {
                    method: method.into(),
                    target: target.into(),
                    headers: vec![("Authorization".into(), "Bearer t".into())],
                    body: body.as_bytes().to_vec(),
                },
                &ctx,
            )
        };
        for url in [
            "https://github.com/o/r",
            "github.com:o/r",
            "x",
            "./m",
            "file:///m",
            "~/m",
        ] {
            let q = url.replace(':', "%3A").replace('/', "%2F");
            assert_eq!(
                call("GET", &format!("/v1/marketplaces/branches?url={q}"), ""),
                None,
                "{url}"
            );
            if url != "~/m" {
                assert_eq!(
                    call("GET", &format!("/v1/marketplaces/detect?url={q}"), ""),
                    None,
                    "{url}"
                );
            }
            let body = format!(r#"{{"url":"{url}","name":"n"}}"#);
            assert_eq!(call("POST", "/v1/marketplaces", &body), None, "{url}");
        }
        for url in ["c:/m", "/m\u{fffd}"] {
            let body = format!(r#"{{"url":"{url}","name":"n"}}"#);
            assert_eq!(call("POST", "/v1/marketplaces", &body), None, "{url}");
        }
        let relative = |name: &str| (name == "HOME").then(|| "rel".to_owned());
        let relative_ctx = Ctx {
            env: &relative,
            ..ctx
        };
        let add = Request {
            method: "POST".into(),
            target: "/v1/marketplaces".into(),
            headers: vec![("Authorization".into(), "Bearer t".into())],
            body: br#"{"url":"~/m","name":"n"}"#.to_vec(),
        };
        assert_eq!(crate::handle(&add, &relative_ctx), None);
        let detect = call("GET", "/v1/marketplaces/detect?url=~%2Fm", "").unwrap();
        assert_eq!(
            String::from_utf8(detect.body).unwrap(),
            r#"{"status":"ambiguous","platforms":[],"manifests":[".codex-plugin/marketplace.json"],"message":"Could not tell marketplace type. Found .codex-plugin/marketplace.json."}"#
        );
        let mut left: Vec<_> = std::fs::read_dir(&home)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["m"]);
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// A content root, a catalog the original would refresh or rewrite, and a name
    /// `decodeURIComponent` rejects hold; no catalog is written.
    #[test]
    fn plugin_lists_the_original_refreshes_or_reads_from_a_root_hold() {
        let home =
            std::env::temp_dir().join(format!("agent-rs-mkt-plugins-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let cache = home.join(".harnesstap/cache/marketplaces");
        for (name, catalog) in [
            ("stale", r#"{"indexVersion":2,"plugins":[]}"#),
            ("v1", r#"{"plugins":[]}"#),
            ("broken", "{"),
            ("lone", r#"{"indexVersion":2,"plugins":["\ud800"]}"#),
        ] {
            std::fs::create_dir_all(cache.join(name)).unwrap();
            std::fs::write(cache.join(name).join("catalog.json"), catalog).unwrap();
        }
        std::fs::create_dir_all(home.join("root/.claude-plugin")).unwrap();
        std::fs::create_dir_all(home.join(".claude/plugins")).unwrap();
        let root = home.join("root").to_string_lossy().into_owned();
        std::fs::write(
            home.join(".claude/plugins/known_marketplaces.json"),
            format!(
                r#"{{"local":{{"source":{{"source":"directory","path":"{root}"}},"installLocation":"{root}"}},"rel":{{"source":{{"source":"github","repo":"o/rel"}},"installLocation":"x"}}}}"#
            ),
        )
        .unwrap();
        let registered = ["stale", "v1", "broken", "lone", "missing"]
            .map(|n| {
                format!(
                    r#"{{"name":"{n}","url":"https://github.com/o/{n}","platforms":["cursor"]}}"#
                )
            })
            .join(",");
        std::fs::write(
            home.join(".harnesstap/config.jsonc"),
            format!(r#"{{"plugins":{{"marketplaceRefreshMaxAgeMinutes":1e21,"marketplaces":[{registered}]}}}}"#),
        )
        .unwrap();
        let before = |name: &str| std::fs::read(cache.join(name).join("catalog.json")).ok();
        let saved: Vec<_> = ["stale", "v1", "broken", "lone"].map(before).into();
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        let ctx = Ctx {
            token: "t",
            port: 0,
            version: "0",
            first_run: false,
            state: &Default::default(),
            env: &env,
        };
        let call = |name: &str| {
            crate::handle(
                &Request {
                    method: "GET".into(),
                    target: format!("/v1/marketplaces/{name}/plugins"),
                    headers: vec![("Authorization".into(), "Bearer t".into())],
                    body: Vec::new(),
                },
                &ctx,
            )
        };
        // Fresh under the huge refresh age, so only the catalog itself holds these.
        for name in [
            "v1",
            "broken",
            "lone",
            "missing",
            "local",
            "rel",
            "%E0%A4%A",
            "cursor-public",
        ] {
            assert_eq!(call(name), None, "{name}");
        }
        assert_eq!(
            fresh_catalog_plugins(&home.join(".harnesstap").to_string_lossy(), "stale", 1e-9),
            None
        );
        assert!(call("stale").is_some());
        std::fs::create_dir_all(home.join(".claude/plugins/marketplaces/cursor-public")).unwrap();
        std::fs::create_dir_all(cache.join("cursor-public")).unwrap();
        std::fs::write(
            cache.join("cursor-public/catalog.json"),
            r#"{"indexVersion":2,"plugins":[]}"#,
        )
        .unwrap();
        assert_eq!(call("cursor-public"), None);
        let after: Vec<_> = ["stale", "v1", "broken", "lone"].map(before).into();
        assert_eq!(saved, after);
        std::fs::remove_dir_all(&home).unwrap();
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

    fn visible(
        home: &Path,
        known: &str,
        registered: &[PluginMarketplaceEntry],
    ) -> Option<Vec<String>> {
        let plugins = home.join(".claude/plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::write(plugins.join("known_marketplaces.json"), known).unwrap();
        list_visible_marketplaces(registered, &home.to_string_lossy())
            .map(|l| l.iter().map(|v| format!("{} {}", v.name, v.url)).collect())
    }

    #[test]
    fn relative_install_locations_relative_urls_and_infinite_numbers_are_held() {
        let home = std::env::temp_dir().join(format!("agent-rs-mkt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let dir = r#"{"d":{"source":{"source":"directory","path":"/p"},"installLocation":"rel"}}"#;
        assert_eq!(visible(&home, dir, &[]), None);
        assert_eq!(
            visible(
                &home,
                r#"{"g":{"source":{"source":"github","repo":"file://x"}},"n":1e999}"#,
                &[]
            ),
            None
        );
        assert_eq!(visible(&home, r#"{"n":1e999}"#, &[]), None);
        let rel = PluginMarketplaceEntry {
            name: "r".into(),
            url: "./r".into(),
            platforms: vec!["cursor".into()],
            tracked_branches: None,
        };
        assert_eq!(visible(&home, "{}", &[rel]), None);
        assert_eq!(
            visible(&home, "not json", &[]).unwrap(),
            ["cursor-public https://github.com/cursor/plugins.git"]
        );
        std::fs::remove_dir_all(&home).unwrap();
    }
}
