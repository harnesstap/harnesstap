//! What `generateFiles` reads about plugins installed on this machine:
//! - `hostPluginPinIsInstalled` and `claudeInstallIsHarnessTapOnly`
//!   (`src/services/host-native-mcp.ts`);
//! - `installedPackageForResource` (`src/services/agent-plugins/package-root.ts`), with
//!   `recordedPluginInstallRoot` and `resolveMarketplacePluginDirectory`;
//! - the metadata half of `resolveInstalledMcpResources`
//!   (`src/services/agent-plugins/mcp-host-paths.ts`).
//!
//! Reads only. Held (`HELD_PREFIX`): a plugin data folder that has to be made
//! (`ensurePluginDataDir` makes and records it), a relative path with no `cwd`, a plugin or
//! marketplace name with a `.` or `..` segment, and metadata of a shape the original throws on.

use crate::HELD_PREFIX;
use crate::js::JsResult;
use emit_rs::js::ordered_entries;
use host_plugins_rs::js::{exists, join};
use host_plugins_rs::pins::PluginInstall;
use host_plugins_rs::spec_emit::{PluginVarTarget, translate_plugin_vars};
use models_rs::resource::{ResolveMode, get_resource};
use models_rs::{Ctx, js_trim};
use plugin_model_rs::Plugin;
use plugin_model_rs::claude_pins::{
    FsClaudeHost, find_installed_ref_for_catalog_pin, parse_plugin_ref, resolve_home_root,
};
use plugin_model_rs::dependency::parse_dependency_ref;
use plugin_model_rs::origin_locator::{OriginLocator, recover_origin_locator};
use rusqlite::OptionalExtension;
use serde_json::{Map, Value};
use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};

fn held(message: impl AsRef<str>) -> String {
    format!("{HELD_PREFIX}generateFiles {}", message.as_ref())
}

/// An error of a ported lookup: held whatever it is, the original's own message may differ.
fn lookup_failed(what: &str, error: impl std::fmt::Display) -> String {
    held(format!("{what} failed ({error})"))
}

/// The host plugins installed under the home folder, each looked up once per `generateFiles`.
pub struct HostInstalls<'a> {
    ctx: &'a Ctx<'a>,
    home_root: String,
    cursor: OnceCell<Vec<PluginInstall>>,
    bundled: RefCell<HashMap<(String, bool), bool>>,
}

impl<'a> HostInstalls<'a> {
    pub fn new(ctx: &'a Ctx<'a>) -> Self {
        HostInstalls {
            ctx,
            home_root: resolve_home_root(ctx.env),
            cursor: OnceCell::new(),
            bundled: RefCell::default(),
        }
    }

    /// Whether the harness loads the plugin itself, so its parts are not written apart:
    /// `hostPluginPinIsInstalled(homeRoot, pinRef)`, except, for Cursor, a plugin HarnessTap
    /// registered for Claude Code only.
    pub fn loads_plugin(&self, pin_ref: &str, cursor: bool) -> JsResult<bool> {
        let key = (pin_ref.to_owned(), cursor);
        if let Some(known) = self.bundled.borrow().get(&key) {
            return Ok(*known);
        }
        let answer =
            self.is_installed(pin_ref)? && !(cursor && self.is_harness_tap_only(pin_ref)?);
        self.bundled.borrow_mut().insert(key, answer);
        Ok(answer)
    }

    /// `listCursorPluginInstalls(homeRoot).some(...)`.
    fn in_cursor(&self, pin_ref: &str) -> JsResult<bool> {
        let installs = match self.cursor.get() {
            Some(installs) => installs,
            None => {
                let found =
                    host_plugins_rs::cursor_inventory::list_cursor_plugin_installs(&self.home_root)
                        .map_err(|e| lookup_failed("listing the Cursor plugins", e.message))?;
                self.cursor.get_or_init(|| found)
            }
        };
        let (name, _) = parse_plugin_ref(pin_ref);
        Ok(installs
            .iter()
            .any(|row| row.reference == pin_ref || row.name.as_str() == Some(name)))
    }

    /// `hostPluginPinIsInstalled`.
    pub fn is_installed(&self, pin_ref: &str) -> JsResult<bool> {
        let claude =
            find_installed_ref_for_catalog_pin(&FsClaudeHost, pin_ref, &self.home_root, None)
                .map_err(|e| lookup_failed("looking up a Claude Code plugin", e))?;
        Ok(claude.is_some_and(|r| !r.is_empty()) || self.in_cursor(pin_ref)?)
    }

    /// `claudeInstallIsHarnessTapOnly`.
    fn is_harness_tap_only(&self, pin_ref: &str) -> JsResult<bool> {
        use host_plugins_rs::claude_installed as claude;
        let failed = |e: host_plugins_rs::js::JsError| {
            lookup_failed("reading a Claude Code install", e.message)
        };
        let Some(record) =
            claude::get_installed_plugin_record(&self.home_root, pin_ref).map_err(failed)?
        else {
            return Ok(false);
        };
        let path =
            claude::resolve_installed_record_path(&self.home_root, record.get("installPath"))
                .map_err(failed)?;
        let created = fs_layer_rs::host_plugin_views::read_host_plugin_view_record(self.ctx, &path)
            .is_some_and(|view| view.created && !view.legacy);
        Ok(created && !self.in_cursor(pin_ref)?)
    }
}

/// `installedPackageForResource(id)`: the plugin's name and the folder that holds it.
pub struct InstalledPackage {
    pub name: String,
    pub path: String,
}

/// `installedPackageForResource(resourceId)`. `cwd` is `process.cwd()`.
pub fn installed_package_for_resource(
    ctx: &Ctx,
    id: &str,
    cwd: Option<&str>,
) -> JsResult<Option<InstalledPackage>> {
    if id.is_empty() {
        return Ok(None);
    }
    let lookup = PackageLookup {
        ctx,
        cwd,
        home_root: resolve_home_root(ctx.env),
        harnesstap_dir: db_rs::paths::harnesstap_dir(ctx.env),
    };
    for plugin in plugins_for_resource(ctx, id)? {
        if let Some(path) = lookup.package_root(&plugin)? {
            return Ok(Some(InstalledPackage {
                name: plugin.name,
                path,
            }));
        }
    }
    let origin = get_resource(ctx, id, ResolveMode::default())
        .map_err(|e| lookup_failed("resource lookup", e))?
        .map(|r| r.origin_ref)
        .unwrap_or_default();
    if origin.is_empty() {
        return Ok(None);
    }
    let path = match lookup.path_install_root(&origin)? {
        Some(path) => Some(path),
        None => lookup.install_root(&origin)?,
    };
    Ok(path.map(|path| {
        let parsed = parse_dependency_ref(&origin).name;
        let folder = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
        let name = if parsed.is_empty() || parsed.contains(['/', '\\']) {
            folder.to_owned()
        } else {
            parsed
        };
        InstalledPackage { name, path }
    }))
}

/// `pluginsForResource(resourceId)`.
fn plugins_for_resource(ctx: &Ctx, id: &str) -> JsResult<Vec<Plugin>> {
    let failed = |e: rusqlite::Error| lookup_failed("plugin lookup", e);
    let mut statement = ctx
        .db
        .conn
        .prepare(
            "SELECT p.id AS id
       FROM plugins p
       JOIN plugin_resources pr ON pr.plugin_id = p.id
       WHERE pr.resource_id = ?
       ORDER BY p.updated_at DESC",
        )
        .map_err(failed)?;
    let ids = statement
        .query_map([id], |row| row.get::<_, String>(0))
        .and_then(Iterator::collect::<Result<Vec<_>, _>>)
        .map_err(failed)?;
    let mut plugins = Vec::with_capacity(ids.len());
    for id in ids {
        plugins.extend(
            plugin_model_rs::get_plugin_by_id(ctx, &id)
                .map_err(|e| lookup_failed("plugin lookup", e))?,
        );
    }
    Ok(plugins)
}

struct PackageLookup<'a> {
    ctx: &'a Ctx<'a>,
    cwd: Option<&'a str>,
    home_root: String,
    harnesstap_dir: String,
}

impl PackageLookup<'_> {
    /// `resolvePluginPackageRoot(plugin)`.
    fn package_root(&self, plugin: &Plugin) -> JsResult<Option<String>> {
        if let Some(recorded) = self.recorded_root(&plugin.name, &plugin.version)? {
            return Ok(Some(recorded));
        }
        let locator = recover_origin_locator(self.ctx, plugin)
            .map_err(|e| lookup_failed("plugin lookup", e))?;
        match locator {
            None => {
                let origin = plugin.origin_locator.as_deref().unwrap_or("");
                match self.path_install_root(origin)? {
                    Some(path) => Ok(Some(path)),
                    None => self.install_root(&plugin.name),
                }
            }
            Some(OriginLocator::Catalog { .. }) => Ok(None),
            Some(OriginLocator::Marketplace { reference }) => {
                if let Some(path) = self.canonical_root(&reference, &plugin.version)? {
                    return Ok(Some(path));
                }
                let parsed = parse_dependency_ref(&reference);
                for name in [&parsed.namespace, &parsed.name, &plugin.name] {
                    plain_segments(name)?;
                }
                let cache = join(&[
                    &self.harnesstap_dir,
                    "cache",
                    "marketplaces",
                    &parsed.namespace,
                ]);
                for name in [&parsed.name, &plugin.name] {
                    if let Some(path) = marketplace_plugin_directory(&cache, name)? {
                        return Ok(Some(path));
                    }
                }
                if let Some(path) = self.install_root(&reference)? {
                    return Ok(Some(path));
                }
                self.install_root(&format!("{}@{}", plugin.name, parsed.namespace))
            }
            Some(OriginLocator::Git { url, .. }) => {
                let local = format!("{}@local", plugin.name);
                if let Some(path) = self.canonical_root(&local, &plugin.version)? {
                    return Ok(Some(path));
                }
                plain_segments(&plugin.name)?;
                let digest = fs_layer_rs::hash::hash_generated_content(&url);
                let digest = digest.strip_prefix("sha256:").unwrap_or(&digest);
                let cache = join(&[&self.harnesstap_dir, "cache", "git-origins", digest]);
                if let Some(path) = marketplace_plugin_directory(&cache, &plugin.name)? {
                    return Ok(Some(path));
                }
                Ok(exists(&cache).then_some(cache))
            }
        }
    }

    /// `recordedPluginInstallRoot(name, version)`.
    fn recorded_root(&self, name: &str, version: &str) -> JsResult<Option<String>> {
        let recorded: bool = self
            .ctx
            .db
            .conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM plugin_install_files WHERE plugin_name = ? AND plugin_version = ?)",
                [name, version],
                |row| row.get(0),
            )
            .map_err(|e| lookup_failed("plugin lookup", e))?;
        let path = join(&[
            &self.harnesstap_dir,
            "cache",
            "agent-plugins",
            &path_segment(name),
            &path_segment(version),
        ]);
        Ok((recorded && exists(&path)).then_some(path))
    }

    fn canonical_root(&self, origin_ref: &str, version: &str) -> JsResult<Option<String>> {
        host_plugins_rs::install_root::resolve_canonical_host_plugin_root(
            self.ctx,
            &self.harnesstap_dir,
            origin_ref,
            Some(version),
        )
        .map_err(|e| lookup_failed("package cache lookup", e))
    }

    /// `resolveInstallRoot(originRef, homeRoot)`.
    fn install_root(&self, origin_ref: &str) -> JsResult<Option<String>> {
        let trimmed = js_trim(origin_ref);
        let cwd = match self.cwd {
            Some(cwd) => cwd,
            // Only a relative path is read against the process folder.
            None if trimmed.starts_with('.') || trimmed.contains('\\') => {
                return Err(held(format!("would resolve the install path {trimmed}")));
            }
            None if trimmed.contains('/')
                && !os_rs::is_absolute(trimmed)
                && !trimmed.contains("://") =>
            {
                return Err(held(format!("would resolve the install path {trimmed}")));
            }
            None => "/",
        };
        host_plugins_rs::install_root::resolve_install_root(
            self.ctx,
            origin_ref,
            &self.home_root,
            cwd,
        )
        .map_err(|e| lookup_failed("install root lookup", e))
    }

    /// `pathInstallRoot(value)`: the trimmed path when it holds a plugin. A Windows drive path
    /// and a relative one with a `.` or `..` past its leading ones are held.
    fn path_install_root(&self, value: &str) -> JsResult<Option<String>> {
        let trimmed = js_trim(value);
        let would_resolve = || Err(held(format!("would resolve the install path {trimmed}")));
        let relative = trimmed.starts_with("./") || trimmed.starts_with("../");
        let bytes = trimmed.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'/' | b'\\')
        {
            return would_resolve();
        }
        if !os_rs::is_absolute(trimmed) && !relative {
            return Ok(None);
        }
        // The original tries `isPluginInstallRoot(trimmed)` against the process folder before
        // `resolve(trimmed)`. They differ only where the file system and `resolve` read a `.` or
        // `..` past the leading ones differently (a link before `..`): held.
        let inner_dots = trimmed
            .split('/')
            .skip_while(|s| matches!(*s, "." | ".."))
            .any(|s| matches!(s, "." | ".."));
        let path = match self.cwd {
            _ if !relative => trimmed.to_owned(),
            Some(cwd) if !inner_dots => db_rs::paths::posix_resolve(cwd, trimmed),
            _ => return would_resolve(),
        };
        let holds_plugin = host_plugins_rs::install_root::is_plugin_install_root(&path)
            .map_err(|e| lookup_failed("install root check", e))?;
        Ok(holds_plugin.then(|| trimmed.to_owned()))
    }
}

/// A name joined under a cache folder must stay there: a `.` or `..` segment is held.
fn plain_segments(name: &str) -> JsResult<()> {
    if name.split(['/', '\\']).any(|s| matches!(s, "." | "..")) {
        return Err(held(format!("would look up a plugin named {name}")));
    }
    Ok(())
}

/// `pathSegment(value)` of `src/services/agent-plugins/install-root.ts`.
fn path_segment(value: &str) -> String {
    let safe = |s: &str| {
        s.len() <= 128
            && s.starts_with(|c: char| c.is_ascii_alphanumeric())
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    };
    let trimmed = js_trim(value);
    if safe(trimmed) {
        return trimmed.to_owned();
    }
    let mut replaced = String::new();
    for c in trimmed.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            replaced.push(c);
        } else {
            // The original's regex replaces each UTF-16 unit.
            replaced.extend(std::iter::repeat_n('_', c.len_utf16()));
        }
    }
    let mut replaced = replaced.trim_start_matches('_').to_owned();
    if !replaced.starts_with(|c: char| c.is_ascii_alphanumeric()) {
        replaced.insert(0, 'p');
    }
    replaced.truncate(128);
    replaced
}

fn is_dir(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_dir())
}

fn holds_plugin(path: &str) -> JsResult<bool> {
    host_plugins_rs::install_root::is_plugin_install_root(path)
        .map_err(|e| lookup_failed("install root check", e))
}

/// `resolveMarketplacePluginDirectory(cacheDir, pluginName)`.
pub fn marketplace_plugin_directory(cache: &str, plugin: &str) -> JsResult<Option<String>> {
    for direct in [join(&[cache, "plugins", plugin]), join(&[cache, plugin])] {
        if is_dir(&direct) {
            return Ok(Some(direct));
        }
    }
    if !is_dir(cache) {
        return Ok(None);
    }
    let entries = host_plugins_rs::js::read_dir(cache)
        .map_err(|e| lookup_failed("listing a plugin cache", e.message))?;
    for entry in entries.iter().filter(|e| e.is_dir && e.name != ".git") {
        let nested = join(&[cache, &entry.name, plugin]);
        if is_dir(&nested) {
            return Ok(Some(nested));
        }
    }
    walk_named_install_root(cache, plugin, 0)
}

/// `walkNamedPluginInstallRoot(dir, pluginName, depth)`.
fn walk_named_install_root(dir: &str, plugin: &str, depth: usize) -> JsResult<Option<String>> {
    const MAX_DEPTH: usize = 6;
    if depth > MAX_DEPTH || !is_dir(dir) {
        return Ok(None);
    }
    let Ok(mut entries) = host_plugins_rs::js::read_dir(dir) else {
        return Ok(None);
    };
    entries.retain(|e| e.is_dir && !matches!(e.name.as_str(), ".git" | "node_modules" | ".hg"));
    for entry in entries.iter().filter(|e| e.name == plugin) {
        let child = join(&[dir, &entry.name]);
        if holds_plugin(&child)? {
            return Ok(Some(child));
        }
    }
    for entry in &entries {
        let found = walk_named_install_root(&join(&[dir, &entry.name]), plugin, depth + 1)?;
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(None)
}

/// Makes the plugin data folders `generateFiles` needs for MCP servers of installed plugins.
/// `generateFiles` itself stays read-only and holds when a folder is still missing.
pub fn ensure_plugin_data_dirs_for_resources(
    ctx: &Ctx,
    resources: &[Value],
    cwd: Option<&str>,
) -> JsResult<()> {
    let mut seen = HashSet::new();
    for resource in resources {
        if resource.get("type").and_then(Value::as_str) != Some("mcp_server") {
            continue;
        }
        let id = resource
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let Some(package) = installed_package_for_resource(ctx, id, cwd)? else {
            continue;
        };
        if seen.insert(package.name.clone()) {
            ensure_plugin_data_dir(ctx, &package.name)?;
        }
    }
    Ok(())
}

/// `ensurePluginDataDir` on the apply connection: make the folder and record it.
fn ensure_plugin_data_dir(ctx: &Ctx, plugin: &str) -> JsResult<()> {
    let path = host_plugins_rs::plugin_data_dir::plugin_data_dir_path(ctx.env, plugin)
        .map_err(|e| format!("Error: {e}"))?;
    let name = js_trim(plugin);
    let row: Option<String> = ctx
        .db
        .conn
        .query_row(
            "SELECT path FROM plugin_data_dirs WHERE plugin_name = ?",
            [name],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| lookup_failed("plugin data folder lookup", e))?;
    if let Ok(meta) = std::fs::metadata(&path) {
        if !meta.is_dir() || row.is_some() {
            return Ok(());
        }
        // Exists and is not ours: leave it, as `ensurePluginDataDir` does.
        return Ok(());
    }
    std::fs::create_dir_all(&path).map_err(|e| format!("Error: Could not make {path}: {e}"))?;
    if row.is_none() {
        ctx.db
            .conn
            .execute(
                "INSERT INTO plugin_data_dirs (plugin_name, path, created_at) VALUES (?, ?, ?)",
                [name, path.as_str(), ctx.clock.now_iso().as_str()],
            )
            .map_err(|e| lookup_failed("plugin data folder record", e))?;
    }
    Ok(())
}

/// `ensurePluginDataDir(pluginName)` where the folder exists: its path and the warning for one
/// HarnessTap does not own. Held where the original would make it.
pub fn existing_plugin_data_dir(ctx: &Ctx, plugin: &str) -> JsResult<(String, Option<String>)> {
    let path = host_plugins_rs::plugin_data_dir::plugin_data_dir_path(ctx.env, plugin)
        .map_err(|e| format!("Error: {e}"))?;
    let Ok(meta) = std::fs::metadata(&path) else {
        return Err(held(format!(
            "would make the data folder of the plugin {plugin}"
        )));
    };
    if !meta.is_dir() {
        let warning =
            format!("plugin data path {path} exists and is not a directory. It was left in place.");
        return Ok((path, Some(warning)));
    }
    let owned = ctx
        .db
        .conn
        .query_row(
            "SELECT 1 FROM plugin_data_dirs WHERE plugin_name = ?",
            [js_trim(plugin)],
            |_| Ok(()),
        )
        .optional()
        .map_err(|e| lookup_failed("plugin data folder lookup", e))?;
    let warning = owned.is_none().then(|| {
        format!(
            "plugin data directory {path} already exists and is not owned by HarnessTap. It was left in place."
        )
    });
    Ok((path, warning))
}

/// `resolvePluginRelativePath(value, root)`.
fn resolve_plugin_relative_path(value: &str, root: &str) -> String {
    let Some(rest) = value.strip_prefix("./") else {
        return value.to_owned();
    };
    // A first segment starting with `..` makes `relative(root, absolute)` start with it.
    if rest.starts_with("..") || rest.split('/').any(|p| matches!(p, "" | "." | "..")) {
        return value.to_owned();
    }
    join(&[root, rest])
}

/// `resolveMetadata(metadata, root, dataDir)`. `absolute_root` is `resolve(root)`.
pub fn resolve_mcp_metadata(
    metadata: &Value,
    root: &str,
    absolute_root: &str,
    data_dir: &str,
) -> JsResult<Value> {
    let translate = |v: &Value| match v {
        Value::String(s) => Ok(Value::from(translate_plugin_vars(
            s,
            PluginVarTarget::Absolute,
            root,
            data_dir,
        ))),
        _ => Err(held("MCP metadata holds a value that is not text")),
    };
    let Value::Object(map) = metadata else {
        return Err(held("MCP metadata is not an object"));
    };
    let mut out = Map::new();
    for (key, value) in ordered_entries(map) {
        let next = match key.as_str() {
            "command" | "cwd" => {
                let text = translate(value)?;
                resolve_plugin_relative_path(text.as_str().unwrap_or(""), absolute_root).into()
            }
            "url" => translate(value)?,
            "args" | "env" | "headers" if !emit_rs::js::truthy(value) => value.clone(),
            "args" => match value {
                Value::Array(args) => args.iter().map(translate).collect::<JsResult<_>>()?,
                _ => return Err(held("MCP args are not a list")),
            },
            "env" | "headers" => match value {
                Value::Object(record) if !record.contains_key("__proto__") => {
                    let mut next = Map::new();
                    for (k, v) in ordered_entries(record) {
                        next.insert(k.clone(), translate(v)?);
                    }
                    Value::Object(next)
                }
                _ => return Err(held(format!("MCP {key} is not a record"))),
            },
            _ => value.clone(),
        };
        out.insert(key.clone(), next);
    }
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn relative_plugin_paths_stay_inside_the_plugin() {
        for (value, want) in [
            ("./bin/run me.sh", "/p/bin/run me.sh"),
            ("./a/../b", "./a/../b"),
            ("./a//b", "./a//b"),
            ("./..hidden/x", "./..hidden/x"),
            ("../x", "../x"),
            ("npx", "npx"),
        ] {
            assert_eq!(resolve_plugin_relative_path(value, "/p"), want);
        }
    }

    #[test]
    fn metadata_of_another_shape_holds() {
        for metadata in [
            json!({ "command": null }),
            json!({ "cwd": 1 }),
            json!({ "args": "x" }),
            json!({ "args": [1] }),
            json!({ "env": { "K": 1 } }),
            json!([]),
        ] {
            let got = resolve_mcp_metadata(&metadata, "/p", "/p", "/d");
            assert!(got.is_err_and(|e| e.starts_with(HELD_PREFIX)), "{metadata}");
        }
    }

    #[test]
    fn path_segments_are_the_original_s() {
        for (value, want) in [
            ("demo", "demo"),
            (" 1.0.0 ", "1.0.0"),
            ("@acme/demo", "acme_demo"),
            ("..", "p.."),
            ("", "p"),
            ("\u{1F600}x", "x"),
            ("a\u{1F600}", "a__"),
        ] {
            assert_eq!(path_segment(value), want, "{value}");
        }
    }

    #[test]
    fn names_that_leave_the_cache_hold() {
        assert!(plain_segments("../../x").is_err());
        assert!(plain_segments("a/..").is_err());
        assert!(plain_segments("a/b..c").is_ok());
    }

    #[test]
    fn relative_install_paths_with_inner_dots_hold() {
        let db = db_rs::connection::Db::from_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
            ":memory:",
        );
        let ctx = Ctx {
            db: &db,
            env: &|_: &str| None,
            clock: &models_rs::SystemClock,
            ids: &models_rs::UlidIds,
        };
        let lookup = |cwd| PackageLookup {
            ctx: &ctx,
            cwd,
            home_root: "/nonexistent-ht".to_owned(),
            harnesstap_dir: "/nonexistent-ht/.harnesstap".to_owned(),
        };
        let cwd = Some("/nonexistent-ht-cwd");
        for held in ["./plugins/cache/../p/1.0.0", "../a/./b", "./a/.."] {
            let got = lookup(cwd).path_install_root(held);
            assert!(got.is_err_and(|e| e.starts_with(HELD_PREFIX)), "{held}");
        }
        assert!(lookup(None).path_install_root("./a/b").is_err());
        for plain in [
            "./a/b",
            "../../a",
            " ./missing ",
            "/nonexistent-ht/p",
            "name@mkt",
        ] {
            assert_eq!(lookup(cwd).path_install_root(plain), Ok(None), "{plain}");
        }
    }
}
