//! `GET /v1/marketplaces/:name/plugins/:plugin/tree`
//! (`src/agent/parity-handlers/marketplace-tree.ts`, with `previewMarketplacePlugin` of
//! `src/services/marketplace-plugin-tree.ts` and `listPluginsFromMarketplaceRoot` of
//! `src/services/marketplace-catalog.ts`, names only). Reads only.
//!
//! Held (`None`): a marketplace whose stored catalog is missing, stale or not indexed (the
//! original refreshes it, git over the network), a content root the original resolves against
//! its own working folder, a plugin name holding U+FFFD, a manifest nested too deep, a folder or
//! file that cannot be read, and a HOME that is not absolute.
//!
//! Only what is inside the marketplace folder, `.git` aside, is shown: anything else is not
//! found.

use std::path::{Component, Path};

use emit_rs::js::trim;
use host_plugins_rs::js::{read_dir, utf16_cmp};
use serde_json::{Map, Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::health::resolve_home_root_in;
use crate::marketplaces::{
    CURSOR_PUBLIC_MARKETPLACE, MANIFEST_PATHS, Visible, bad_request, content_root,
    fresh_catalog_plugins, has_dot_segment, list_visible_marketplaces,
};
use crate::plugin_resource_show::{
    is_relative_plugin_source_path, parse_marketplace_plugin_source,
};
use crate::{Ctx, Request, Response, Target};

/// `WELL_KNOWN_CLAUDE_MARKETPLACES` (`src/services/builtin-marketplaces.ts`), the names: the
/// original fetches their catalog.
const WELL_KNOWN: &[&str] = &[
    "claude-plugins-official",
    "karpathy-skills",
    "addy-agent-skills",
    "agentic-awesome-skills",
    "cc-dev-tools",
    "claude-code-workflows",
    "claude-orchestration",
    "ecc",
    "fullstack-dev-skills",
    "impeccable",
    "llm-council",
    "mempalace",
    "slidev-plugins",
    "thedotmack",
    "ui-ux-pro-max-skill",
];

/// `Object.prototype`'s keys, which the original finds in that table too.
const OBJECT_KEYS: [&str; 12] = [
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
    "__proto__",
    "constructor",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toLocaleString",
    "toString",
    "valueOf",
];

/// `TREE_PATH`: the marketplace and the plugin, still encoded.
pub(crate) fn tree_segments(pathname: &str) -> Option<(&str, &str)> {
    let (marketplace, rest) = pathname
        .strip_prefix("/v1/marketplaces/")?
        .split_once('/')?;
    let plugin = rest.strip_prefix("plugins/")?.strip_suffix("/tree")?;
    (!marketplace.is_empty() && !plugin.is_empty() && !plugin.contains('/'))
        .then_some((marketplace, plugin))
}

fn join(parts: &[&str]) -> String {
    db_rs::paths::posix_join(parts)
}

fn is_dir(path: &str) -> bool {
    Path::new(path).is_dir()
}

/// `basename` of `node:path` (posix).
fn basename(path: &str) -> &str {
    let path = path.trim_end_matches('/');
    path.rsplit('/').next().unwrap_or(path)
}

fn non_empty<'a>(entry: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    entry.get(key)?.as_str().filter(|s| !s.is_empty())
}

/// A manifest parsed: `Err(())` holds, `Ok(None)` when it cannot be read as JSON.
fn manifest(path: &str) -> Result<Option<Value>, ()> {
    if !Path::new(path).is_file() {
        return Ok(None);
    }
    let Ok(bytes) = std::fs::read(path) else {
        return Ok(None);
    };
    match js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes)).ok_or(())? {
        Ok(parsed) => parsed.to_value().map(Some).ok_or(()),
        Err(_) => Ok(None),
    }
}

/// `plugins` of a manifest, `[]` when it lists none.
fn listed(manifest: Option<Value>) -> Vec<Value> {
    match manifest {
        Some(Value::Object(mut raw)) => match raw.remove("plugins") {
            Some(Value::Array(plugins)) => plugins,
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// `sourcePathLeavesMarketplace(resolveSourcePath(entry))`.
fn source_leaves_marketplace(entry: &Map<String, Value>) -> bool {
    let non_blank = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .filter(|s| !trim(s).is_empty())
            .map(str::to_owned)
    };
    let source = match entry.get("source") {
        Some(Value::Object(source)) => non_blank(source.get("path")),
        other => non_blank(other),
    };
    source
        .or_else(|| non_blank(entry.get("path")))
        .is_some_and(|path| trim(&path).split(['/', '\\']).any(|part| part == ".."))
}

/// The names `listPluginsFromMarketplaceRoot` lists. `None` holds.
fn names_from_root(root: &str, platforms: &[String]) -> Option<Vec<String>> {
    let has = |platform: &str| platforms.iter().any(|p| p == platform);
    let mut names = Vec::new();
    for relative in MANIFEST_PATHS {
        let path = join(&[root, relative]);
        if !Path::new(&path).exists() {
            continue;
        }
        // `resolveManifests`: the one at the root has the flavor of the registered platforms.
        let cursor = match relative {
            ".cursor-plugin/marketplace.json" => true,
            "marketplace.json" if has("claude-code") || has("copilot-cli") => false,
            "marketplace.json" if has("cursor") => true,
            "marketplace.json" => continue,
            _ => false,
        };
        let Some(raw) = manifest(&path).ok()? else {
            // One manifest that does not parse fails the whole catalog.
            return Some(Vec::new());
        };
        for entry in listed(Some(raw)) {
            let Value::Object(entry) = entry else {
                continue;
            };
            let from_path = || {
                non_empty(&entry, "path")
                    .filter(|_| cursor)
                    .map(basename)
                    .filter(|name| !name.is_empty())
            };
            if let Some(name) = non_empty(&entry, "name").or_else(from_path)
                && !source_leaves_marketplace(&entry)
            {
                names.push(name.to_owned());
            }
        }
    }
    Some(names)
}

/// `containedRelativeDir`.
fn contained_relative_dir(root: &str, source_path: &str) -> Option<String> {
    let trimmed = trim(source_path).replace('\\', "/");
    if !is_relative_plugin_source_path(Some(&trimmed)) {
        return None;
    }
    let relative = trimmed.strip_prefix("./").unwrap_or(&trimmed);
    if relative.is_empty() || relative.split('/').any(|part| part == "..") {
        return None;
    }
    Some(join(&[root, relative])).filter(|dir| is_dir(dir))
}

/// `resolvePluginDirectory`. `None` holds: the folder cannot be listed.
fn resolve_plugin_directory(root: &str, plugin: &str) -> Option<Option<String>> {
    for dir in [join(&[root, "plugins", plugin]), join(&[root, plugin])] {
        if is_dir(&dir) {
            return Some(Some(dir));
        }
    }
    if !is_dir(root) {
        return Some(None);
    }
    Some(
        read_dir(root)
            .ok()?
            .iter()
            .filter(|entry| entry.is_dir && entry.name != ".git")
            .map(|entry| join(&[root, &entry.name, plugin]))
            .find(|dir| is_dir(dir)),
    )
}

/// `MarketplacePreviewTarget`.
enum Preview {
    Dir(String),
    Remote,
    Missing,
}

/// `pluginEntryName`.
fn entry_name(entry: &Value) -> Option<String> {
    let entry = entry.as_object()?;
    if let Some(name) = non_empty(entry, "name") {
        return Some(name.to_owned());
    }
    let path = parse_marketplace_plugin_source(entry).path?;
    let name = basename(path.trim_end_matches(['/', '\\']));
    (!name.is_empty()).then(|| name.to_owned())
}

/// `resolvePreviewTarget`. `None` holds.
fn preview_target(root: &str, plugin: &str) -> Option<Preview> {
    // `readMarketplaceManifest`: the first manifest that exists, parsed or not.
    let entries = match MANIFEST_PATHS
        .iter()
        .map(|relative| join(&[root, relative]))
        .find(|path| Path::new(path).exists())
    {
        Some(path) => listed(manifest(&path).ok()?),
        None => Vec::new(),
    };
    let by_name = |otherwise: Preview| {
        Some(resolve_plugin_directory(root, plugin)?.map_or(otherwise, Preview::Dir))
    };
    let Some(entry) = entries
        .iter()
        .find(|entry| entry_name(entry).as_deref() == Some(plugin))
        .and_then(Value::as_object)
    else {
        return by_name(Preview::Missing);
    };
    let source = parse_marketplace_plugin_source(entry);
    let local = source
        .path
        .as_deref()
        .map(|path| contained_relative_dir(root, path));
    match local {
        Some(Some(dir)) => Some(Preview::Dir(dir)),
        _ if source.has_url => Some(Preview::Remote),
        Some(None) => Some(Preview::Missing),
        None => by_name(Preview::Remote),
    }
}

/// Whether `path`, links followed, is inside `root` and not under a `.git` folder of it.
fn inside(root: &str, path: &str) -> bool {
    let (Ok(root), Ok(path)) = (std::fs::canonicalize(root), std::fs::canonicalize(path)) else {
        return false;
    };
    path.strip_prefix(&root).is_ok_and(|relative| {
        relative.components().all(
            |part| !matches!(part, Component::Normal(name) if name.eq_ignore_ascii_case(".git")),
        )
    })
}

/// `collectFiles`. `None` holds: a folder that cannot be listed.
fn collect_files(dir: &str, prefix: &str, files: &mut Vec<String>) -> Option<()> {
    for entry in read_dir(dir).ok()? {
        if entry.name == ".git" {
            continue;
        }
        let relative = format!("{prefix}{}", entry.name);
        if entry.is_dir {
            collect_files(&join(&[dir, &entry.name]), &format!("{relative}/"), files)?;
        } else if entry.is_file {
            files.push(relative);
        }
    }
    Some(())
}

fn not_found() -> Option<Response> {
    Some(Response::json(404, &json!({ "error": "not_found" })))
}

/// `previewFromRoot`.
fn preview_from_root(root: &str, plugin: &str, path: &str) -> Option<Response> {
    let dir = match preview_target(root, plugin)? {
        Preview::Missing => return not_found(),
        Preview::Remote if path.is_empty() => {
            return Some(Response::json(200, &json!({ "files": [] })));
        }
        Preview::Remote => return not_found(),
        Preview::Dir(dir) => dir,
    };
    if !inside(root, &dir) {
        return not_found();
    }
    if path.is_empty() {
        let mut files = Vec::new();
        collect_files(&dir, "", &mut files)?;
        files.sort_by(|a, b| utf16_cmp(a, b));
        let files: Vec<Value> = files
            .iter()
            .map(|path| json!({ "path": path, "kind": "file" }))
            .collect();
        return Some(Response::json(200, &json!({ "files": files })));
    }
    // `isInvalidPreviewPath`.
    if path.contains('\0')
        || path.starts_with('/')
        || path.split(['/', '\\']).any(|part| part == "..")
    {
        return Some(Response::json(400, &json!({ "error": "invalid_path" })));
    }
    let file = join(&[&dir, path]);
    if !Path::new(&file).is_file() || !inside(root, &file) {
        return not_found();
    }
    let content = std::fs::read(&file).ok()?;
    Some(Response::json(
        200,
        &json!({ "path": path, "content": String::from_utf8_lossy(&content) }),
    ))
}

/// `tryHandle`, with `previewMarketplacePlugin`.
pub(crate) fn handle_marketplace_tree(
    request: &Request,
    (marketplace, plugin): (&str, &str),
    target: &Target,
    ctx: &Ctx,
) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let segment = |raw: &str| {
        crate::library_resource_files::decode_uri_component(raw)
            .map(|value| trim(&value).to_owned())
            .filter(|value| !value.is_empty())
    };
    let Some(marketplace) = segment(marketplace) else {
        return Some(bad_request("invalid_name", "name is required"));
    };
    let Some(plugin) = segment(plugin) else {
        return Some(bad_request("invalid_plugin", "plugin is required"));
    };
    let path = target.param("path").unwrap_or_default();
    let path = trim(&path);

    let home_root = resolve_home_root_in(ctx.env);
    if !home_root.starts_with('/') || plugin.contains('\u{fffd}') {
        return None;
    }
    let harnesstap_dir = db_rs::paths::harnesstap_dir(ctx.env);
    let settings = settings_rs::load_settings(&harnesstap_dir);
    let visible: Option<Visible> = list_visible_marketplaces(&settings.marketplaces, &home_root)?
        .into_iter()
        .find(|entry| entry.name == marketplace);
    let builtin = marketplace == CURSOR_PUBLIC_MARKETPLACE;

    if let Some(entry) = visible.as_ref().filter(|entry| !entry.managed) {
        if let Some(root) = content_root(&home_root, &harnesstap_dir, entry)? {
            if !names_from_root(&root, &entry.platforms)?.contains(&plugin) {
                return not_found();
            }
            return preview_from_root(&root, &plugin, path);
        }
        if !builtin {
            return not_found();
        }
    }

    // The name is a folder of the cache.
    if has_dot_segment(&marketplace) {
        return not_found();
    }
    let root = join(&[&harnesstap_dir, "cache", "marketplaces", &marketplace]);
    // Nothing to refresh from: an unknown marketplace, or a Goose-only one.
    let no_source = visible.as_ref().map_or_else(
        || {
            !WELL_KNOWN.contains(&marketplace.as_str())
                && !OBJECT_KEYS.contains(&marketplace.as_str())
        },
        |entry| entry.managed && entry.platforms == ["goose"],
    );
    if no_source && !Path::new(&join(&[&root, "catalog.json"])).exists() {
        return not_found();
    }
    let plugins = fresh_catalog_plugins(
        &harnesstap_dir,
        &marketplace,
        settings.marketplace_refresh_max_age_minutes,
    )?;
    let plugins = plugins.as_array()?;
    // The original looks every listed name up in the folder, and throws on one that is no string.
    let names: Vec<&str> = plugins
        .iter()
        .map(|entry| entry.get("name").and_then(Value::as_str))
        .collect::<Option<_>>()?;
    if !names.contains(&plugin.as_str()) {
        return not_found();
    }
    preview_from_root(&root, &plugin, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Home;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A home with the registered marketplace `m`, its catalog and its folder.
    fn home(name: &str, catalog: &str) -> Home {
        let home = Home::new(name);
        write(
            &home.dot().join("config.jsonc"),
            r#"{"plugins":{"marketplaces":[{"name":"m","url":"https://github.com/o/m","platforms":["cursor"]}]}}"#,
        );
        write(
            &home.dot().join("cache/marketplaces/m/catalog.json"),
            catalog,
        );
        write(&home.dot().join("cache/marketplaces/m/p/f.md"), "f");
        home
    }

    fn get(home: &Home, path: &str) -> Option<u16> {
        home.held("GET", &format!("/v1/marketplaces/{path}"), "")
    }

    #[test]
    fn segments() {
        assert_eq!(
            tree_segments("/v1/marketplaces/a%2Fb/plugins/c/tree"),
            Some(("a%2Fb", "c"))
        );
        for path in [
            "/v1/marketplaces/a/plugins/b/c/tree",
            "/v1/marketplaces/a/plugins//tree",
            "/v1/marketplaces//plugins/b/tree",
            "/v1/marketplaces/a/plugins/tree",
            "/v1/marketplaces/a/plugins/b/tree/",
        ] {
            assert_eq!(tree_segments(path), None, "{path}");
        }
    }

    #[test]
    fn catalogs_the_original_would_fetch_hold() {
        let fresh = home(
            "tree-holds",
            r#"{"indexVersion":2,"plugins":[{"name":"p"}]}"#,
        );
        assert_eq!(get(&fresh, "m/plugins/p/tree"), Some(200));
        assert_eq!(get(&fresh, "m/plugins/%EF%BF%BD/tree"), None);
        // Built in and well known, never fetched yet; a name the original's table inherits.
        for name in ["cursor-public", "thedotmack", "constructor"] {
            assert_eq!(
                get(&fresh, &format!("{name}/plugins/p/tree")),
                None,
                "{name}"
            );
        }
        for (n, catalog) in [
            r#"{"plugins":[{"name":"p"}]}"#,
            r#"{"indexVersion":2,"plugins":[{"name":"p"},7]}"#,
            "{",
        ]
        .into_iter()
        .enumerate()
        {
            let home = home(&format!("tree-holds-{n}"), catalog);
            assert_eq!(get(&home, "m/plugins/p/tree"), None, "{catalog}");
        }
    }

    #[test]
    fn only_the_marketplace_folder_is_shown() {
        let home = home(
            "tree-inside",
            r#"{"indexVersion":2,"plugins":[{"name":"p"},{"name":"out"},{"name":"../n"},{"name":".git"},{"name":"in"}]}"#,
        );
        let cache = home.dot().join("cache/marketplaces");
        write(
            &cache.join("n/catalog.json"),
            r#"{"indexVersion":2,"plugins":[{"name":"p"}]}"#,
        );
        write(&cache.join("n/p/f.md"), "f");
        write(&cache.join("m/.git/config"), "x");
        write(&cache.join("m/p/.git/config"), "x");
        let link = |to: &str, from: &str| std::os::unix::fs::symlink(to, cache.join(from)).unwrap();
        link("../n", "m/out");
        link("p", "m/in");
        link("../../n/p/f.md", "m/p/out.md");
        link("f.md", "m/p/in.md");
        link(".git", "m/p/git");
        for (path, status) in [
            ("m/plugins/p/tree", 200),
            ("m/plugins/in/tree", 200),
            ("m/plugins/p/tree?path=in.md", 200),
            ("m/plugins/p/tree?path=out.md", 404),
            ("m/plugins/p/tree?path=.git/config", 404),
            ("m/plugins/p/tree?path=git/config", 404),
            ("m/plugins/out/tree", 404),
            ("m/plugins/..%2Fn/tree", 404),
            ("m/plugins/.git/tree", 404),
            ("n/plugins/p/tree", 200),
            ("m%2F..%2Fn/plugins/p/tree", 404),
        ] {
            assert_eq!(get(&home, path), Some(status), "{path}");
        }
    }
}
