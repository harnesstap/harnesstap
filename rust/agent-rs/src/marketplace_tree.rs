//! `GET /v1/marketplaces/:name/plugins/:plugin/tree`
//! (`src/agent/parity-handlers/marketplace-tree.ts`, with `previewMarketplacePlugin` of
//! `src/services/marketplace-plugin-tree.ts` and `listPluginsFromMarketplaceRoot` of
//! `src/services/marketplace-catalog.ts`, names only). Reads only.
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
    CURSOR_PUBLIC_MARKETPLACE, MANIFEST_PATHS, bad_request, content_root, has_dot_segment,
    visible_marketplace,
};
use crate::plugin_resource_show::{
    is_relative_plugin_source_path, parse_marketplace_plugin_source,
};
use crate::{Ctx, Request, Response, Target, marketplace_catalog};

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

/// A manifest parsed, `None` when it cannot be read as JSON.
fn manifest(path: &str) -> Option<Value> {
    if !Path::new(path).is_file() {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes))?
        .ok()?
        .to_value()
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

/// `containedRelativeDir`.
fn contained_relative_dir(root: &str, source_path: &str) -> Option<String> {
    let trimmed = trim(source_path).replace('\\', "/");
    if !is_relative_plugin_source_path(Some(&trimmed)) {
        return None;
    }
    let relative = trimmed.strip_prefix("./").unwrap_or(&trimmed);
    if relative.split('/').any(|part| part == "..") {
        return None;
    }
    // `.` and `./` name the marketplace root, where a plugin whose source is `./` lives.
    if relative.is_empty() || relative == "." {
        return Some(root.to_owned()).filter(|dir| is_dir(dir));
    }
    Some(join(&[root, relative])).filter(|dir| is_dir(dir))
}

/// `resolvePluginDirectory`.
fn resolve_plugin_directory(root: &str, plugin: &str) -> Option<String> {
    for dir in [join(&[root, "plugins", plugin]), join(&[root, plugin])] {
        if is_dir(&dir) {
            return Some(dir);
        }
    }
    read_dir(root)
        .ok()?
        .iter()
        .filter(|entry| entry.is_dir && entry.name != ".git")
        .map(|entry| join(&[root, &entry.name, plugin]))
        .find(|dir| is_dir(dir))
}

/// `MarketplacePreviewTarget`.
pub(crate) enum Preview {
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

/// `resolvePreviewTarget`.
pub(crate) fn preview_target(root: &str, plugin: &str) -> Preview {
    // `readMarketplaceManifest`: the first manifest that exists, parsed or not.
    let entries = match MANIFEST_PATHS
        .iter()
        .map(|relative| join(&[root, relative]))
        .find(|path| Path::new(path).exists())
    {
        Some(path) => listed(manifest(&path)),
        None => Vec::new(),
    };
    let by_name =
        |otherwise: Preview| resolve_plugin_directory(root, plugin).map_or(otherwise, Preview::Dir);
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
        Some(Some(dir)) => Preview::Dir(dir),
        _ if source.url.is_some() => Preview::Remote,
        Some(None) => Preview::Missing,
        None => by_name(Preview::Remote),
    }
}

/// Whether `path`, links followed, is inside `root` and not under a `.git` folder of it.
pub(crate) fn inside(root: &str, path: &str) -> bool {
    let (Ok(root), Ok(path)) = (os_rs::canonicalize(root), os_rs::canonicalize(path)) else {
        return false;
    };
    path.strip_prefix(&root).is_ok_and(|relative| {
        relative.components().all(
            |part| !matches!(part, Component::Normal(name) if name.eq_ignore_ascii_case(".git")),
        )
    })
}

/// `collectFiles`. A folder that cannot be listed shows no file.
fn collect_files(dir: &str, prefix: &str, files: &mut Vec<String>) {
    for entry in read_dir(dir).unwrap_or_default() {
        if entry.name == ".git" {
            continue;
        }
        let relative = format!("{prefix}{}", entry.name);
        if entry.is_dir {
            collect_files(&join(&[dir, &entry.name]), &format!("{relative}/"), files);
        } else if entry.is_file {
            files.push(relative);
        }
    }
}

fn not_found() -> Response {
    Response::json(404, &json!({ "error": "not_found" }))
}

/// `previewFromRoot`.
fn preview_from_root(root: &str, plugin: &str, path: &str) -> Response {
    let dir = match preview_target(root, plugin) {
        Preview::Missing => return not_found(),
        Preview::Remote if path.is_empty() => {
            return Response::json(200, &json!({ "files": [] }));
        }
        Preview::Remote => return not_found(),
        Preview::Dir(dir) => dir,
    };
    if !inside(root, &dir) {
        return not_found();
    }
    if path.is_empty() {
        let mut files = Vec::new();
        collect_files(&dir, "", &mut files);
        files.sort_by(|a, b| utf16_cmp(a, b));
        let files: Vec<Value> = files
            .iter()
            .map(|path| json!({ "path": path, "kind": "file" }))
            .collect();
        return Response::json(200, &json!({ "files": files }));
    }
    // `isInvalidPreviewPath`.
    if path.contains('\0')
        || os_rs::is_absolute(path)
        || path.split(['/', '\\']).any(|part| part == "..")
    {
        return Response::json(400, &json!({ "error": "invalid_path" }));
    }
    let file = join(&[&dir, path]);
    if !Path::new(&file).is_file() || !inside(root, &file) {
        return not_found();
    }
    let Ok(content) = std::fs::read(&file) else {
        return not_found();
    };
    Response::json(
        200,
        &json!({ "path": path, "content": String::from_utf8_lossy(&content) }),
    )
}

/// `tryHandle`, with `previewMarketplacePlugin`.
pub(crate) fn handle_marketplace_tree(
    request: &Request,
    (marketplace, plugin): (&str, &str),
    target: &Target,
    ctx: &Ctx,
) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    let segment = |raw: &str| {
        crate::library_resource_files::decode_uri_component(raw)
            .map(|value| trim(&value).to_owned())
            .filter(|value| !value.is_empty())
    };
    let Some(marketplace) = segment(marketplace) else {
        return bad_request("invalid_name", "name is required");
    };
    let Some(plugin) = segment(plugin) else {
        return bad_request("invalid_plugin", "plugin is required");
    };
    let path = target.param("path").unwrap_or_default();
    let path = trim(&path);

    let home_root = resolve_home_root_in(ctx.env);
    let harnesstap_dir = db_rs::paths::harnesstap_dir(ctx.env);
    let visible = visible_marketplace(&harnesstap_dir, &home_root, &marketplace);
    let lists = |plugins: &[Value]| {
        plugins
            .iter()
            .any(|entry| entry.get("name").and_then(Value::as_str) == Some(plugin.as_str()))
    };
    if let Some(entry) = visible.as_ref().filter(|entry| !entry.managed) {
        if let Some(root) = content_root(&home_root, &harnesstap_dir, entry) {
            let plugins = marketplace_catalog::from_root(&root, &entry.name, &entry.platforms);
            if !lists(&plugins) {
                return not_found();
            }
            return preview_from_root(&root, &plugin, path);
        }
        if marketplace != CURSOR_PUBLIC_MARKETPLACE {
            return not_found();
        }
    }

    // The name is a folder of the cache.
    if has_dot_segment(&marketplace) {
        return not_found();
    }
    let root = join(&[&harnesstap_dir, "cache", "marketplaces", &marketplace]);
    if marketplace_catalog::source(&harnesstap_dir, &marketplace).is_none()
        && !Path::new(&join(&[&root, "catalog.json"])).exists()
    {
        return not_found();
    }
    if !lists(&marketplace_catalog::ensure(
        &ctx.state.catalogs,
        ctx.env,
        &marketplace,
    )) {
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
    fn a_catalog_that_cannot_be_read_or_fetched_shows_nothing() {
        let fresh = home(
            "tree-catalogs",
            r#"{"indexVersion":2,"plugins":[{"name":"p"},7]}"#,
        );
        assert_eq!(get(&fresh, "m/plugins/p/tree"), Some(200));
        for path in [
            "m/plugins/%EF%BF%BD/tree",
            "cursor-public/plugins/p/tree",
            "thedotmack/plugins/p/tree",
            "constructor/plugins/p/tree",
        ] {
            assert_eq!(get(&fresh, path), Some(404), "{path}");
        }
        let broken = home("tree-broken", "{");
        assert_eq!(get(&broken, "m/plugins/p/tree"), Some(404));
        let old = home("tree-old", r#"{"plugins":[{"name":"p"}]}"#);
        assert_eq!(
            old.call("GET", "/v1/marketplaces/m/plugins/p/tree", ""),
            Some(200)
        );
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
        let link = |to: &str, from: &str| os_rs::symlink(to, cache.join(from)).unwrap();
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

    #[test]
    fn a_plugin_whose_source_is_the_marketplace_root_is_found() {
        let root = std::env::temp_dir().join(format!("ht-root-plugin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        write(
            &root.join(".claude-plugin/marketplace.json"),
            r#"{"name":"m","plugins":[{"name":"guidelines","source":"./"}]}"#,
        );
        write(
            &root.join(".claude-plugin/plugin.json"),
            r#"{"name":"guidelines","version":"1.0.0"}"#,
        );
        let root = root.to_string_lossy().into_owned();
        match preview_target(&root, "guidelines") {
            Preview::Dir(dir) => assert_eq!(dir, root),
            Preview::Remote | Preview::Missing => panic!("root plugin was not found"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
