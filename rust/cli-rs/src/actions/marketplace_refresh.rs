//! `refreshMarketplaceCatalog` with `force` (`src/services/marketplace-catalog.ts`): the clone
//! of a marketplace and of its tracked branches, the manifest parsers
//! (`src/services/marketplace-catalog-parse.ts`) and the plugin index
//! (`src/services/marketplace-catalog-index.ts`).
//!
//! [`prepare`] clones next to the cached copy and builds the catalog there; nothing the original
//! reads changes until [`Prepared::commit`]. A link in a checkout is followed only when it stays
//! inside it and otherwise counts as missing, a `catalog.json` of the repository is never used,
//! and a marketplace name that is no plain folder name is refused before any clone.

use std::fs;
use std::path::{Path, PathBuf};

use db_rs::paths::posix_join;
use emit_rs::js::{trim, truthy};
use models_rs::{Clock, SystemClock};
use node_semver_rs::Options;
use serde_json::{Map, Value, json};
use settings_rs::PluginMarketplaceEntry;

use super::Ctx;
use super::add::{Within, discover, real_within};
use super::clone::{Staged, branch, commit_like, stage, stage_at};

/// `MANIFEST_PATHS`: the flavor of the root manifest comes from the platforms.
const MANIFESTS: [(&str, Option<&str>); 5] = [
    (".claude-plugin/marketplace.json", Some("claude-code")),
    (".cursor-plugin/marketplace.json", Some("cursor")),
    (".github/plugin/marketplace.json", Some("copilot-cli")),
    (".agents/plugins/marketplace.json", Some("codex")),
    ("marketplace.json", None),
];

const MISSING_MANIFEST: &str = "No marketplace manifest found (.claude-plugin/marketplace.json, .cursor-plugin/marketplace.json, .github/plugin/marketplace.json, .agents/plugins/marketplace.json, or marketplace.json).";

/// `PLUGIN_ROOT_WALK_MAX_DEPTH`.
const ROOT_WALK_DEPTH: usize = 6;

type Plugin = Map<String, Value>;

/// One marketplace after its refresh, before anything is written.
pub struct Prepared {
    pub name: String,
    /// Why the refresh failed; the cached catalog then stays in use.
    pub failure: Option<String>,
    /// The checkout to put in place, with its catalog when one was built.
    staged: Option<Staged>,
    /// Whether [`Prepared::refuse`] dropped the checkout.
    pub refused: bool,
}

/// What a checkout this port cannot read as the original does is refused with.
const UNREADABLE: &str =
    "The marketplace has content that cannot be read. Its cached copy is kept.";

impl Prepared {
    fn failed(name: &str, message: impl Into<String>, staged: Option<Staged>) -> Self {
        Prepared {
            name: name.to_owned(),
            failure: Some(message.into()),
            staged,
            refused: false,
        }
    }

    /// Drops the checkout and keeps the cached copy: what a repository holds never decides
    /// that the run is handed back.
    pub(super) fn refuse(&mut self) {
        self.discard();
        self.staged = None;
        self.failure = Some(UNREADABLE.into());
        self.refused = true;
    }

    /// The `catalog.json` that will be in the cache after [`Prepared::commit`], when one was
    /// built; `None` when it is the one already there.
    pub fn catalog(&self) -> Option<String> {
        let path = posix_join(&[self.staged.as_ref()?.root(), "catalog.json"]);
        Path::new(&path).exists().then_some(path)
    }

    /// The commit of the checkout; empty when there is none.
    pub fn sha(&self) -> &str {
        self.staged.as_ref().map_or("", |staged| &staged.sha)
    }

    /// Removes what [`prepare`] made: a hand-back.
    pub fn discard(&self) {
        if let Some(staged) = &self.staged {
            staged.discard();
        }
    }

    /// Replaces the cached copy. `None` when it could not, with the cached copy as it was.
    pub fn commit(&self) -> Option<()> {
        self.staged.as_ref().map_or(Some(()), Staged::swap)
    }
}

/// Whether `name` is one folder name.
fn folder_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\0'])
}

/// Whether these marketplaces can be refreshed side by side, or `None`: two that share a cache
/// folder, a name the staging folders use, or a tracked branch that reads as a commit.
pub(super) fn supported(marketplaces: &[PluginMarketplaceEntry]) -> Option<()> {
    for (i, entry) in marketplaces.iter().enumerate() {
        let same = |other: &PluginMarketplaceEntry| other.name.eq_ignore_ascii_case(&entry.name);
        let tracked = entry.tracked_branches.as_deref().unwrap_or_default();
        if marketplaces[..i].iter().any(same)
            || entry.name.ends_with(".incoming")
            || entry.name.ends_with(".previous")
            || tracked.iter().any(|b| commit_like(b))
        {
            return None;
        }
    }
    Some(())
}

/// `refreshMarketplaceCatalogNow({ name, force: true })` up to its first write in the cache.
/// `None` hands back, before a checkout is read and with nothing left of this one's clone.
pub fn prepare(
    ctx: &Ctx,
    dir: &str,
    entry: &PluginMarketplaceEntry,
    token: Option<&str>,
) -> Option<Prepared> {
    let name = &entry.name;
    if !folder_name(name) {
        let message = "The marketplace name is not a folder name.";
        return Some(Prepared::failed(name, message, None));
    }
    if entry.platforms == ["goose"] {
        let message = "Marketplace catalog refresh is not supported for Goose-only marketplaces.";
        return Some(Prepared::failed(name, message, None));
    }
    let target = posix_join(&[dir, "cache", "marketplaces", name]);
    let staged = match stage(ctx, &entry.url, &target, token)? {
        Ok(staged) => staged,
        Err(message) => return Some(Prepared::failed(name, message, None)),
    };
    match index(ctx, entry, &target, token, &staged) {
        Some(Ok(())) => Some(Prepared {
            name: name.clone(),
            failure: None,
            staged: Some(staged),
            refused: false,
        }),
        Some(Err(message)) => Some(Prepared::failed(name, message, Some(staged))),
        None => {
            let mut refused = Prepared::failed(name, UNREADABLE, Some(staged));
            refused.refuse();
            Some(refused)
        }
    }
}

/// Builds the catalog of `staged` and writes it there, or says why it has none. `None` when
/// the checkout has something this port does not read as the original does.
fn index(
    ctx: &Ctx,
    entry: &PluginMarketplaceEntry,
    target: &str,
    token: Option<&str>,
    staged: &Staged,
) -> Option<Result<(), String>> {
    let catalog = posix_join(&[staged.root(), "catalog.json"]);
    match fs::symlink_metadata(&catalog) {
        Ok(m) if m.is_dir() => return None,
        Ok(_) => fs::remove_file(&catalog).ok()?,
        Err(_) => {}
    }
    let checkout = Checkout::new(staged.root())?;
    let loaded = match load(&checkout, entry)? {
        Ok(loaded) => loaded,
        Err(message) => return Some(Err(message.to_owned())),
    };
    let main = branch(ctx, staged.root());
    let mut versions = Vec::new();
    branch_versions(&loaded.plugins, &main, &mut versions);
    let (mut plugins, mut warnings) = (loaded.plugins, loaded.warnings);
    let tracked = entry.tracked_branches.as_deref().unwrap_or_default();
    for name in tracked.iter().filter(|b| **b != main) {
        let failed = |message: &str| Some(Err(format!("Tracked branch \"{name}\": {message}")));
        let checkout = format!("{target}.branch-{}", std::process::id());
        let other = match stage_at(ctx, &entry.url, &checkout, token, Some(name))? {
            Ok(other) => other,
            Err(message) => return failed(&message),
        };
        let found = Checkout::new(other.root()).and_then(|checkout| load(&checkout, entry));
        other.discard();
        match found? {
            Ok(found) => {
                branch_versions(&found.plugins, name, &mut versions);
                plugins.extend(found.plugins);
                for warning in found.warnings {
                    if !warnings.contains(&warning) {
                        warnings.push(warning);
                    }
                }
            }
            Err(message) => return failed(message),
        }
    }
    let mut indexed = Vec::new();
    for plugin in merged(plugins)? {
        indexed.push(Value::Object(enrich(&checkout, plugin)?));
    }
    let mut stored = Map::new();
    stored.insert("marketplaceName".into(), json!(entry.name));
    if let Some(name) = loaded.manifest_name {
        stored.insert("manifestName".into(), json!(name));
    }
    stored.insert("plugins".into(), Value::Array(indexed));
    if !warnings.is_empty() {
        stored.insert("warnings".into(), json!(warnings));
    }
    stored.insert("marketplaceEntryName".into(), json!(entry.name));
    stored.insert("refreshedAt".into(), json!(SystemClock.now_iso()));
    stored.insert("indexVersion".into(), json!(2));
    if !staged.sha.is_empty() {
        stored.insert("sha".into(), json!(staged.sha));
    }
    if !versions.is_empty() {
        stored.insert("pluginVersions".into(), Value::Array(versions));
    }
    let text = format!(
        "{}\n",
        emit_rs::json::stringify(&Value::Object(stored), "  ")
    );
    // A lone surrogate reads as U+FFFD here; the original keeps it.
    if text.contains('\u{FFFD}') {
        return None;
    }
    fs::write(&catalog, text).ok()?;
    Some(Ok(()))
}

/// The plugins of the marketplace folder `root`, which is no checkout of HarnessTap's
/// (`listPluginsFromMarketplaceRoot`): none when it has no readable manifest. `None` when it
/// has something this port does not read as the original does.
pub fn plugins_in(root: &str, entry: &PluginMarketplaceEntry) -> Option<Vec<Value>> {
    let Some(checkout) = Checkout::new(root) else {
        return Some(Vec::new());
    };
    let Ok(loaded) = load(&checkout, entry)? else {
        return Some(Vec::new());
    };
    merged(loaded.plugins)?
        .into_iter()
        .map(|plugin| enrich(&checkout, plugin).map(Value::Object))
        .collect()
}

/// One plugin of a catalog stored before the index, read again in the marketplace folder
/// `root` (`persistIndexedCatalog`). It needs a string `name`.
pub fn indexed(root: &str, plugin: Map<String, Value>) -> Option<Value> {
    plugin.get("name")?.as_str()?;
    enrich(&Checkout::new(root)?, plugin).map(Value::Object)
}

/// A checkout, read without leaving it.
struct Checkout {
    within: Within,
}

impl Checkout {
    fn new(root: &str) -> Option<Self> {
        let real = fs::canonicalize(root).ok()?;
        Some(Checkout {
            within: Within::new(real),
        })
    }

    /// The real path of `path` when it exists inside the checkout.
    fn real(&self, path: &str) -> Option<PathBuf> {
        real_within(path, &self.within.real)
    }

    fn root(&self) -> Option<&str> {
        self.within.real.to_str()
    }

    fn is_dir(&self, path: &str) -> bool {
        self.real(path).is_some_and(|p| p.is_dir())
    }

    /// `JSON.parse` of a file: `Some(None)` when there is none or it does not parse, `None`
    /// when the original may read it differently.
    fn json(&self, path: &str) -> Option<Option<Value>> {
        let Some(real) = self.real(path).filter(|p| p.is_file()) else {
            return Some(None);
        };
        let Ok(bytes) = fs::read(real) else {
            return Some(None);
        };
        let text = String::from_utf8(bytes).ok()?;
        match js_json_rs::parse_bounded(&text)? {
            Ok(parsed) => Some(Some(parsed.to_value()?)),
            Err(_) => Some(None),
        }
    }
}

struct Loaded {
    manifest_name: Option<String>,
    plugins: Vec<Plugin>,
    warnings: Vec<String>,
}

/// `loadCatalogFromDir`.
fn load(
    checkout: &Checkout,
    entry: &PluginMarketplaceEntry,
) -> Option<Result<Loaded, &'static str>> {
    let has = |platform: &str| entry.platforms.iter().any(|p| p == platform);
    let root_flavor = if has("claude-code") || has("copilot-cli") {
        Some("claude-code")
    } else if has("cursor") {
        Some("cursor")
    } else {
        None
    };
    let root = checkout.root()?;
    let mut manifest_name = None;
    let (mut found, mut plugins, mut warnings) = (false, Vec::new(), Vec::new());
    for (relative, flavor) in MANIFESTS {
        let path = posix_join(&[root, relative]);
        let Some(flavor) = flavor.or(root_flavor) else {
            continue;
        };
        if checkout.real(&path).is_none() {
            continue;
        }
        let Some(raw) = checkout.json(&path)? else {
            return Some(Err("Failed to parse marketplace manifest JSON"));
        };
        if !found {
            manifest_name = raw
                .get("name")
                .and_then(Value::as_str)
                .filter(|n| !n.is_empty() && *n != entry.name)
                .map(str::to_owned);
        }
        found = true;
        let listed = raw.get("plugins").and_then(Value::as_array);
        for listed in listed.into_iter().flatten().filter_map(Value::as_object) {
            let Some(plugin) = parse_entry(listed, &entry.name, flavor)? else {
                continue;
            };
            let source = plugin.get("sourcePath").and_then(Value::as_str);
            if source.is_some_and(|p| p.split('/').any(|part| part == "..")) {
                let name = plugin["name"].as_str()?;
                let warning =
                    format!("Skipped {name}: source path leaves the marketplace repository.");
                if !warnings.contains(&warning) {
                    warnings.push(warning);
                }
                continue;
            }
            plugins.push(plugin);
        }
    }
    if !found {
        return Some(Err(MISSING_MANIFEST));
    }
    Some(Ok(Loaded {
        manifest_name,
        plugins,
        warnings,
    }))
}

/// A string field that is not empty.
fn filled<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    object
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// `parsePluginEntry` with the marketplace's registry name, or `Some(None)` for an entry
/// without a name. `None` when a cut splits a character.
fn parse_entry(
    entry: &Map<String, Value>,
    marketplace: &str,
    flavor: &str,
) -> Option<Option<Plugin>> {
    let name = filled(entry, "name").or_else(|| {
        // `basename(path)`
        let path = filled(entry, "path").filter(|_| flavor == "cursor")?;
        path.trim_end_matches('/')
            .rsplit('/')
            .next()
            .filter(|n| !n.is_empty())
    });
    let Some(name) = name else {
        return Some(None);
    };
    let source = entry.get("source");
    let nested = source.and_then(Value::as_object);
    let version = match (filled(entry, "version"), nested) {
        (Some(version), _) => Some(version),
        (None, Some(source)) => match filled(source, "sha") {
            Some(sha) if !sha.is_ascii() => return None,
            Some(sha) => Some(&sha[..sha.len().min(12)]),
            None => filled(source, "ref"),
        },
        (None, None) => None,
    };
    let mut plugin = Map::new();
    plugin.insert("name".into(), json!(name));
    if let Some(version) = version {
        plugin.insert("version".into(), json!(version));
    }
    plugin.insert("ref".into(), json!(format!("{name}@{marketplace}")));
    if let Some(description) = filled(entry, "description") {
        plugin.insert("description".into(), json!(description));
    }
    let tags = strings(entry.get("tags").and_then(Value::as_array));
    if !tags.is_empty() {
        plugin.insert("tags".into(), json!(tags));
    }
    let path = [
        source.and_then(Value::as_str),
        nested.and_then(|s| s.get("path")).and_then(Value::as_str),
        entry.get("path").and_then(Value::as_str),
    ]
    .into_iter()
    .flatten()
    .find(|p| !trim(p).is_empty())
    .and_then(source_path);
    if let Some(path) = path {
        plugin.insert("sourcePath".into(), json!(path));
    }
    plugin.insert("flavor".into(), json!(flavor));
    Some(Some(plugin))
}

/// The strings of a list that are not blank.
fn strings(list: Option<&Vec<Value>>) -> Vec<String> {
    list.into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| !trim(s).is_empty())
        .map(str::to_owned)
        .collect()
}

/// `asMarketplaceSourcePath`.
fn source_path(value: &str) -> Option<String> {
    let path = trim(value).replace('\\', "/");
    if path == "." || path == "./" {
        return Some(".".into());
    }
    let path = path.strip_prefix("./").unwrap_or(&path);
    let path = path.trim_end_matches('/');
    (!path.is_empty()).then(|| path.to_owned())
}

/// `versionsFromPlugins`.
fn branch_versions(plugins: &[Plugin], branch: &str, rows: &mut Vec<Value>) {
    for plugin in plugins {
        if let Some(version) = plugin.get("version") {
            rows.push(json!({ "name": plugin["name"], "version": version, "branch": branch }));
        }
    }
}

/// `mergeCatalogPluginsByIdentity`. A null holds the place of a key the original sets to
/// `undefined`; [`enrich`] drops it.
fn merged(plugins: Vec<Plugin>) -> Option<Vec<Plugin>> {
    let mut rows: Vec<Plugin> = Vec::new();
    for plugin in plugins {
        let same = |row: &&mut Plugin| {
            row.get("name") == plugin.get("name") && row.get("flavor") == plugin.get("flavor")
        };
        match rows.iter_mut().find(same) {
            Some(row) => *row = prefer(row, &plugin)?,
            None => rows.push(plugin),
        }
    }
    Some(rows)
}

/// `catalogSemver`.
fn semver(plugin: &Plugin) -> Option<String> {
    let version = trim(plugin.get("version")?.as_str()?);
    let version = version.strip_prefix('v').unwrap_or(version);
    node_semver_rs::valid(version, Options::STRICT)
}

/// `preferCatalogPlugin`.
fn prefer(current: &Plugin, incoming: &Plugin) -> Option<Plugin> {
    let newer = match (semver(incoming), semver(current)) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(new), Some(old)) => {
            node_semver_rs::compare(new.as_str(), old.as_str(), Options::STRICT).ok()? > 0
        }
    };
    let (chosen, other) = if newer {
        (incoming, current)
    } else {
        (current, incoming)
    };
    let set = |plugin: &Plugin, key: &str| plugin.get(key).filter(|v| !v.is_null()).cloned();
    let mut next = chosen.clone();
    for key in ["version", "description", "sourcePath"] {
        let value = set(chosen, key).or_else(|| set(other, key));
        next.insert(key.into(), value.unwrap_or(Value::Null));
    }
    let mut tags = Vec::new();
    for plugin in [chosen, other] {
        add_unique(
            &mut tags,
            strings(plugin.get("tags").and_then(Value::as_array)),
        );
    }
    if !tags.is_empty() {
        next.insert("tags".into(), json!(tags));
    }
    Some(next)
}

fn add_unique(all: &mut Vec<String>, more: Vec<String>) {
    for value in more {
        if !all.contains(&value) {
            all.push(value);
        }
    }
}

/// The entries of a folder in libuv's byte order; `Some(None)` when it cannot be listed,
/// `None` for a name that is not UTF-8.
fn entries(dir: &Path) -> Option<Option<Vec<(String, bool)>>> {
    let Ok(listed) = fs::read_dir(dir) else {
        return Some(None);
    };
    let mut names = Vec::new();
    for entry in listed {
        let entry = entry.ok()?;
        let folder = entry.file_type().ok()?.is_dir();
        names.push((entry.file_name().into_string().ok()?, folder));
    }
    names.sort();
    Some(Some(names))
}

/// `looksLikePluginRoot`.
fn looks_like_plugin(checkout: &Checkout, path: &str) -> bool {
    host_plugins_rs::manifest::HOST_PLUGIN_MANIFEST_RELATIVE_PATHS
        .iter()
        .any(|relative| checkout.real(&posix_join(&[path, relative])).is_some())
        || ["skills", "commands"]
            .iter()
            .any(|name| checkout.is_dir(&posix_join(&[path, name])))
}

/// `resolveMarketplaceCatalogPluginRoot`: a real path in the checkout.
fn plugin_root(checkout: &Checkout, plugin: &Plugin) -> Option<Option<PathBuf>> {
    let root = checkout.root()?;
    let name = plugin["name"].as_str()?;
    if let Some(source) = plugin.get("sourcePath").and_then(Value::as_str) {
        let path = posix_join(&[root, source]);
        if checkout.is_dir(&path) {
            return Some(checkout.real(&path));
        }
    }
    for path in [
        posix_join(&[root, "plugins", name]),
        posix_join(&[root, name]),
    ] {
        if checkout.is_dir(&path) && looks_like_plugin(checkout, &path) {
            return Some(checkout.real(&path));
        }
    }
    walk_named(checkout, &checkout.within.real, name, 0)
}

/// `walkNamedPluginRoot`.
fn walk_named(
    checkout: &Checkout,
    dir: &Path,
    name: &str,
    depth: usize,
) -> Option<Option<PathBuf>> {
    if depth > ROOT_WALK_DEPTH {
        return Some(None);
    }
    for (entry, folder) in entries(dir)?.unwrap_or_default() {
        if !folder || matches!(entry.as_str(), ".git" | "node_modules" | ".hg") {
            continue;
        }
        let child = dir.join(&entry);
        if entry == name && looks_like_plugin(checkout, child.to_str()?) {
            return Some(Some(child));
        }
        if let Some(found) = walk_named(checkout, &child, name, depth + 1)? {
            return Some(Some(found));
        }
    }
    Some(None)
}

/// `readFirstHostPluginManifest`.
fn first_manifest(checkout: &Checkout, root: &str) -> Option<Map<String, Value>> {
    for relative in host_plugins_rs::manifest::HOST_PLUGIN_MANIFEST_RELATIVE_PATHS {
        if let Some(Value::Object(manifest)) = checkout.json(&posix_join(&[root, relative]))?
            && manifest.get("name").is_some_and(truthy)
        {
            return Some(manifest);
        }
    }
    Some(Map::new())
}

/// `enrichCatalogPlugin`.
fn enrich(checkout: &Checkout, mut plugin: Plugin) -> Option<Plugin> {
    let finish =
        |plugin: Plugin| -> Plugin { plugin.into_iter().filter(|(_, v)| !v.is_null()).collect() };
    let Some(root) = plugin_root(checkout, &plugin)? else {
        return Some(finish(plugin));
    };
    let root = root.to_str()?;
    let manifest = first_manifest(checkout, root)?;
    if let Some(version) = manifest.get("version").and_then(Value::as_str)
        && !trim(version).is_empty()
    {
        plugin.insert("manifestVersion".into(), json!(trim(version)));
    }
    if plugin.get("description").is_none_or(Value::is_null)
        && let Some(description) = manifest.get("description").filter(|v| truthy(v))
    {
        plugin.insert("description".into(), description.clone());
    }
    let keywords = match manifest.get("keywords") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(list)) => strings(Some(list)),
        // `.filter` of anything else throws.
        Some(_) => return None,
    };
    let mut tags = Vec::new();
    add_unique(
        &mut tags,
        strings(plugin.get("tags").and_then(Value::as_array)),
    );
    add_unique(&mut tags, keywords);
    if !tags.is_empty() {
        plugin.insert("tags".into(), json!(tags));
    }
    let mut contents = Vec::new();
    for skill in discover(root, Some(&checkout.within))? {
        contents.push(content("skill", &skill.name, &skill.description));
    }
    commands(checkout, root, &mut contents)?;
    if !contents.is_empty() {
        plugin.insert("contents".into(), Value::Array(contents));
    }
    let package = checkout.json(&posix_join(&[root, "plugin.json"]))?;
    let schema = package
        .as_ref()
        .and_then(|p| p.get("$schema"))
        .and_then(Value::as_str);
    if schema == Some(host_plugins_rs::schema_registry::AP_SCHEMA_URL) {
        plugin.insert("packageFormat".into(), json!("agent-plugin"));
    }
    Some(finish(plugin))
}

fn content(kind: &str, name: &str, description: &str) -> Value {
    let mut content = Map::new();
    content.insert("type".into(), json!(kind));
    content.insert("name".into(), json!(name));
    if !description.is_empty() {
        content.insert("description".into(), json!(description));
    }
    Value::Object(content)
}

/// `commandContents`.
fn commands(checkout: &Checkout, root: &str, contents: &mut Vec<Value>) -> Option<()> {
    let mut seen: Vec<String> = Vec::new();
    for relative in ["commands", ".claude/commands"] {
        let dir = posix_join(&[root, relative]);
        let Some(dir) = checkout.real(&dir).filter(|d| d.is_dir()) else {
            continue;
        };
        for (entry, _) in entries(&dir)?.unwrap_or_default() {
            let name = entry
                .strip_suffix(".md")
                .or_else(|| entry.strip_suffix(".toml"));
            let Some(name) = name.filter(|n| !seen.iter().any(|s| s == n)) else {
                continue;
            };
            let mut description = String::new();
            let file = checkout.real(dir.join(&entry).to_str()?);
            if entry.ends_with(".md")
                && let Some(bytes) = file.and_then(|f| fs::read(f).ok())
            {
                match frontmatter_rs::parse_frontmatter(&String::from_utf8_lossy(&bytes)) {
                    Ok(parsed) => {
                        if let Some(frontmatter_rs::JsValue::String(s)) =
                            parsed.data.get("description")
                        {
                            description = s.clone();
                        }
                    }
                    Err(frontmatter_rs::FrontmatterError::Unsupported(_)) => return None,
                    Err(_) => {}
                }
            }
            contents.push(content("command", name, &description));
            seen.push(name.to_owned());
        }
    }
    Some(())
}
