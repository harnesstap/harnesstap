//! `GET /v1/marketplaces` (`handleMarketplacesList` in `src/agent/marketplace-handlers.ts`, with
//! `listVisibleMarketplaces` and `toMarketplaceListEntry` from
//! `src/services/host-marketplaces.ts` and `normalizeMarketplaceUrl` from
//! `src/services/marketplace-registry.ts`). Reads only.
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

use crate::auth::require_agent_bearer_auth;
use crate::health::resolve_home_root_in;
use crate::{Ctx, Request, Response};

const CURSOR_PUBLIC_MARKETPLACE: &str = "cursor-public";
const CURSOR_PUBLIC_GIT_URL: &str = "https://github.com/cursor/plugins.git";
const CURSOR_PUBLIC_PLATFORMS: [&str; 2] = ["cursor", "claude-code"];

/// `MANIFEST_PATHS`, every one readable for the platforms `readMarketplaceManifest` passes.
const MANIFEST_PATHS: [&str; 5] = [
    ".claude-plugin/marketplace.json",
    ".cursor-plugin/marketplace.json",
    ".github/plugin/marketplace.json",
    ".agents/plugins/marketplace.json",
    "marketplace.json",
];

/// `VisibleMarketplaceEntry` without `contentRoot`.
struct Visible {
    name: String,
    url: String,
    platforms: Vec<String>,
    managed: bool,
    tracked_branches: Option<Vec<String>>,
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

/// `readMarketplaceManifest`: the first manifest that exists, parsed, or `None`.
fn read_marketplace_manifest(root: &str) -> Option<Value> {
    let path = MANIFEST_PATHS
        .iter()
        .map(|p| db_rs::paths::posix_join(&[root, p]))
        .find(|p| Path::new(p).exists())?;
    let bytes = std::fs::read(path).ok()?;
    js_json_rs::parse(&String::from_utf8_lossy(&bytes))
        .ok()?
        .to_value()
}

fn non_blank(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|s| !trim(s).is_empty())
}

/// `repositoryUrlFromManifest`. `Err(())` holds.
fn repository_url_from_manifest(root: &str, home_root: &str) -> Result<Option<String>, ()> {
    let Some(Value::Object(raw)) = read_marketplace_manifest(root) else {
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
    let Ok(parsed) = js_json_rs::parse(&String::from_utf8_lossy(&bytes)) else {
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

/// `listVisibleMarketplaces`. `None` holds.
fn list_visible_marketplaces(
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

#[cfg(test)]
mod tests {
    use super::*;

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
