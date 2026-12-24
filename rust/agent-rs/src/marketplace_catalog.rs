//! The stored plugin list of a marketplace (`src/services/marketplace-catalog.ts`): read,
//! refreshed from git and listed from a folder. The refresh itself is `cli-rs`'s, the one
//! `ht plugin search --refresh` runs; here it runs once at a time for one marketplace, and a
//! failed one leaves the cached copy as it was.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, TryLockError};

use cli_rs::actions::marketplace_refresh;
use db_rs::paths::{Env, posix_join};
use serde_json::{Map, Value, json};
use settings_rs::PluginMarketplaceEntry;

use crate::marketplaces::{
    CURSOR_PUBLIC_GIT_URL, CURSOR_PUBLIC_MARKETPLACE, CURSOR_PUBLIC_PLATFORMS, has_dot_segment,
};
use crate::state::locked;

/// `WELL_KNOWN_CLAUDE_MARKETPLACES` (`src/services/builtin-marketplaces.ts`): the name and the
/// GitHub repository.
const WELL_KNOWN: [(&str, &str); 15] = [
    (
        "claude-plugins-official",
        "anthropics/claude-plugins-official",
    ),
    ("karpathy-skills", "forrestchang/andrej-karpathy-skills"),
    ("addy-agent-skills", "addyosmani/agent-skills"),
    ("agentic-awesome-skills", "sickn33/agentic-awesome-skills"),
    ("cc-dev-tools", "Lucklyric/cc-dev-tools"),
    ("claude-code-workflows", "wshobson/agents"),
    ("claude-orchestration", "TheLobbi/claude"),
    ("ecc", "affaan-m/ECC"),
    ("fullstack-dev-skills", "Jeffallan/claude-skills"),
    ("impeccable", "pbakaus/impeccable"),
    ("llm-council", "hey-yvan/llm-council-plugin"),
    ("mempalace", "MemPalace/mempalace"),
    ("slidev-plugins", "slidevjs/slidev"),
    ("thedotmack", "thedotmack/claude-mem"),
    (
        "ui-ux-pro-max-skill",
        "nextlevelbuilder/ui-ux-pro-max-skill",
    ),
];

/// The variables a refresh reads, for one that outlives its request.
pub(crate) const REFRESH_ENV: [&str; 28] = [
    "HOME",
    "USERPROFILE",
    "HARNESSTAP_HOME",
    "HARNESSTAP_GITHUB_TOKEN",
    "HARNESSTAP_GIT_TIMEOUT_SECONDS",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_MESSAGES",
    "XDG_CONFIG_HOME",
    "XDG_STATE_HOME",
    "GH_CONFIG_DIR",
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_PARAMETERS",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "GIT_HTTP_LOW_SPEED_LIMIT",
    "GIT_HTTP_LOW_SPEED_TIME",
    "GIT_SSH_COMMAND",
    "PATH",
];

/// The lock of each marketplace folder, by its path.
#[derive(Default, Clone)]
pub(crate) struct Refreshing(Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>);

impl Refreshing {
    fn lock(&self, folder: &str) -> Arc<Mutex<()>> {
        // A case-insensitive disk has one folder for both.
        locked(&self.0)
            .entry(folder.to_lowercase())
            .or_default()
            .clone()
    }
}

/// `RefreshMarketplaceCatalogResult`.
pub(crate) struct Refresh {
    pub(crate) ok: bool,
    pub(crate) message: String,
    pub(crate) sha: String,
    warnings: Option<Value>,
}

impl Refresh {
    fn failed(message: impl Into<String>) -> Self {
        Refresh {
            ok: false,
            message: message.into(),
            sha: String::new(),
            warnings: None,
        }
    }

    pub(crate) fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("ok".into(), json!(self.ok));
        out.insert("message".into(), json!(self.message));
        if !self.sha.is_empty() {
            out.insert("sha".into(), json!(self.sha));
        }
        if let Some(warnings) = &self.warnings {
            out.insert("warnings".into(), warnings.clone());
        }
        Value::Object(out)
    }
}

/// Where the marketplace `name` is cloned from: a registered one, or a built-in one.
pub(crate) fn source(dir: &str, name: &str) -> Option<PluginMarketplaceEntry> {
    let builtin = |url: String, platforms: &[&str]| PluginMarketplaceEntry {
        name: name.to_owned(),
        url,
        platforms: platforms.iter().map(|p| (*p).to_owned()).collect(),
        tracked_branches: None,
    };
    let settings = settings_rs::load_settings(dir);
    if let Some(entry) = settings.marketplaces.into_iter().find(|e| e.name == name) {
        return Some(entry);
    }
    if name == CURSOR_PUBLIC_MARKETPLACE {
        return Some(builtin(
            CURSOR_PUBLIC_GIT_URL.to_owned(),
            &CURSOR_PUBLIC_PLATFORMS,
        ));
    }
    let (_, repository) = WELL_KNOWN.iter().find(|(known, _)| *known == name)?;
    let url = format!("https://github.com/{repository}.git");
    Some(builtin(url, &["claude-code"]))
}

/// The cache folder of the marketplace `name`; `None` when the name is no path inside the cache.
pub(crate) fn folder(dir: &str, name: &str) -> Option<String> {
    (!name.trim_matches('/').is_empty() && !name.contains('\0') && !has_dot_segment(name))
        .then(|| posix_join(&[dir, "cache", "marketplaces", name]))
}

fn catalog_path(folder: &str) -> String {
    posix_join(&[folder, "catalog.json"])
}

/// `readStoredCatalog`.
pub(crate) fn stored(folder: &str) -> Option<Map<String, Value>> {
    let bytes = std::fs::read(catalog_path(folder)).ok()?;
    let parsed = js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes))?.ok()?;
    match parsed.to_value()? {
        Value::Object(raw) if raw.get("plugins").is_some_and(Value::is_array) => Some(raw),
        _ => None,
    }
}

/// `catalogIsFresh`.
fn is_fresh(folder: &str, max_age_minutes: f64) -> bool {
    let modified = std::fs::metadata(catalog_path(folder)).and_then(|m| m.modified());
    modified.is_ok_and(|modified| {
        let age = modified.elapsed().map_or(0.0, |age| age.as_secs_f64());
        age < max_age_minutes * 60.0
    })
}

/// `listCatalogPlugins`: the stored plugins. A catalog stored before the index gets one, and
/// is stored again when it can be.
pub(crate) fn list(dir: &str, name: &str) -> Vec<Value> {
    let Some(folder) = folder(dir, name) else {
        return Vec::new();
    };
    let Some(mut raw) = stored(&folder) else {
        return Vec::new();
    };
    let current = raw.get("indexVersion").and_then(Value::as_f64) == Some(2.0);
    let Some(Value::Array(plugins)) = raw.get("plugins").cloned() else {
        return Vec::new();
    };
    if current {
        return plugins;
    }
    let plugins: Vec<Value> = plugins
        .into_iter()
        .map(|plugin| match &plugin {
            Value::Object(fields) => {
                marketplace_refresh::indexed(&folder, fields.clone()).unwrap_or(plugin)
            }
            _ => plugin,
        })
        .collect();
    raw.insert("plugins".into(), json!(plugins));
    raw.insert("indexVersion".into(), json!(2));
    let path = catalog_path(&folder);
    if !crate::git::link_below(dir, &path) {
        let text = format!("{}\n", emit_rs::json::stringify(&Value::Object(raw), "  "));
        // Only a cache: the next read indexes it again.
        let next = format!("{path}.{}.tmp", std::process::id());
        if std::fs::write(&next, text).is_ok() && std::fs::rename(&next, &path).is_err() {
            let _ = std::fs::remove_file(&next);
        }
    }
    plugins
}

/// `refreshMarketplaceCatalog`: the marketplace cloned again and indexed. Without `force`, a
/// fresh catalog is left alone.
pub(crate) fn refresh(refreshing: &Refreshing, env: &dyn Env, name: &str, force: bool) -> Refresh {
    let dir = db_rs::paths::harnesstap_dir(env);
    let Some(folder) = folder(&dir, name) else {
        return Refresh::failed("The marketplace name is not a folder name.");
    };
    let lock = refreshing.lock(&folder);
    let _one = locked(&lock);
    refresh_locked(env, &dir, &folder, name, force)
}

fn refresh_locked(env: &dyn Env, dir: &str, folder: &str, name: &str, force: bool) -> Refresh {
    let Some(entry) = source(dir, name) else {
        return Refresh::failed(format!("Marketplace not found: {name}"));
    };
    let max_age = settings_rs::load_settings(dir).marketplace_refresh_max_age_minutes;
    if !force
        && is_fresh(folder, max_age)
        && let Some(raw) = stored(folder)
    {
        return Refresh {
            ok: true,
            message: "Catalog is up to date".into(),
            sha: raw["sha"].as_str().unwrap_or_default().to_owned(),
            warnings: raw.get("warnings").cloned(),
        };
    }
    // A Goose-only marketplace has no catalog: `prepare` says so without git.
    let fetched = entry.platforms != ["goose"];
    if fetched {
        if let Err(message) = crate::git::check_url(&entry.url) {
            return Refresh::failed(message);
        }
        if crate::git::link_below(dir, folder) {
            return Refresh::failed("The marketplace cache is behind a link. Nothing was changed.");
        }
        // The unit tests never use the network.
        if cfg!(test) && !crate::git::is_local(&entry.url) {
            return Refresh::failed(format!("Couldn't reach {}.", crate::git::shown(&entry.url)));
        }
    }
    let token = fetched.then(|| crate::cli::github_token(env)).flatten();
    let prepared = crate::cli::with(env, |ctx| {
        marketplace_refresh::prepare(ctx, dir, &entry, token.as_deref())
    });
    let Some(prepared) = prepared else {
        return Refresh::failed("Couldn't create a folder for the marketplace.");
    };
    if let Some(message) = &prepared.failure {
        prepared.discard();
        return Refresh::failed(message.clone());
    }
    let sha = prepared.sha().to_owned();
    if prepared.commit().is_none() {
        prepared.discard();
        return Refresh::failed("Couldn't replace the cached marketplace.");
    }
    Refresh {
        ok: true,
        message: "Refreshed from git".into(),
        sha,
        warnings: stored(folder).and_then(|raw| raw.get("warnings").cloned()),
    }
}

/// `ensureMarketplaceCatalog`: the plugins of the marketplace `name`. One never fetched is
/// fetched first; a stale one is answered as it is while a refresh runs behind.
pub(crate) fn ensure(refreshing: &Refreshing, env: &dyn Env, name: &str) -> Vec<Value> {
    let dir = db_rs::paths::harnesstap_dir(env);
    let Some(folder) = folder(&dir, name) else {
        return Vec::new();
    };
    let max_age = settings_rs::load_settings(&dir).marketplace_refresh_max_age_minutes;
    if stored(&folder).is_none() {
        let done = refresh(refreshing, env, name, true);
        if !done.ok {
            report(name, &done);
        }
    } else if !is_fresh(&folder, max_age) {
        let plugins = list(&dir, name);
        refresh_behind(refreshing.lock(&folder), env, dir, folder, name.to_owned());
        return plugins;
    }
    list(&dir, name)
}

fn report(name: &str, done: &Refresh) {
    let line = format!("{name}: {}", done.message).replace(char::is_control, " ");
    eprintln!("[ht-agent] marketplace catalog refresh failed for {line}");
}

/// A refresh no request waits for; none when one already runs.
fn refresh_behind(lock: Arc<Mutex<()>>, env: &dyn Env, dir: String, folder: String, name: String) {
    let vars: HashMap<&str, String> = REFRESH_ENV
        .iter()
        .filter_map(|key| Some((*key, env.var(key)?)))
        .collect();
    let run = move || {
        let _one = match lock.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return,
        };
        let env = |key: &str| vars.get(key).cloned();
        let done = refresh_locked(&env, &dir, &folder, &name, false);
        if !done.ok {
            report(&name, &done);
        }
    };
    // The unit tests remove their HOME when they end.
    if cfg!(test) {
        run();
    } else {
        std::thread::spawn(run);
    }
}

/// `listPluginsFromMarketplaceRoot`: the plugins of the marketplace folder `root`.
pub(crate) fn from_root(root: &str, name: &str, platforms: &[String]) -> Vec<Value> {
    let entry = PluginMarketplaceEntry {
        name: name.to_owned(),
        url: String::new(),
        platforms: platforms.to_vec(),
        tracked_branches: None,
    };
    marketplace_refresh::plugins_in(root, &entry).unwrap_or_default()
}

/// `relocateMarketplaceCache`: the cache folder follows a renamed marketplace, in place of what an
/// earlier marketplace of that name left. The catalog is only a cache: a folder that stays behind
/// is not an error.
pub(crate) fn relocate(refreshing: &Refreshing, dir: &str, from: &str, to: &str) {
    let (Some(from), Some(to)) = (folder(dir, from), folder(dir, to)) else {
        return;
    };
    let lock = refreshing.lock(&from);
    let _one = locked(&lock);
    let nested = |a: &str, b: &str| Path::new(a).starts_with(b);
    if nested(&from, &to)
        || nested(&to, &from)
        || crate::git::link_below(dir, &from)
        || crate::git::link_below(dir, &to)
    {
        return;
    }
    // A disk that ignores case has one folder for both names.
    let same = std::fs::canonicalize(&from)
        .ok()
        .is_some_and(|from| std::fs::canonicalize(&to).is_ok_and(|to| to == from));
    if !same && Path::new(&to).is_dir() {
        let _ = std::fs::remove_dir_all(&to);
    }
    if !Path::new(&from).is_dir() {
        return;
    }
    if let Some(parent) = Path::new(&to).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::rename(&from, &to);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::{commit, repository, run};
    use crate::test_support::Home;

    fn names(plugins: &[Value]) -> Vec<&str> {
        plugins.iter().filter_map(|p| p["name"].as_str()).collect()
    }

    /// A home with the registered marketplace `m`, a repository on this disk.
    fn home(name: &str, settings: &str) -> (Home, std::path::PathBuf) {
        let home = Home::new(name);
        let repo = home.path().join("m");
        repository(
            &repo,
            &[
                (
                    "marketplace.json",
                    r#"{"plugins":[{"name":"p","source":"./p"}]}"#,
                ),
                (
                    "p/skills/s/SKILL.md",
                    "---\nname: s\ndescription: d\n---\nx",
                ),
            ],
        );
        run(&repo, &["checkout", "--quiet", "-b", "dev"]);
        commit(
            &repo,
            &[(
                "marketplace.json",
                r#"{"plugins":[{"name":"p","source":"./p"},{"name":"d","source":"./p"}]}"#,
            )],
        );
        run(&repo, &["checkout", "--quiet", "main"]);
        std::fs::write(
            home.dot().join("config.jsonc"),
            format!(
                r#"{{"plugins":{{{settings}"marketplaces":[{{"name":"m","url":"{}","platforms":["claude-code"]}}]}}}}"#,
                repo.display()
            ),
        )
        .unwrap();
        (home, repo)
    }

    #[test]
    fn a_failed_refresh_leaves_the_catalog() {
        let (home, repo) = home("catalog-refresh", "");
        home.with(&Default::default(), |ctx| {
            let catalogs = &ctx.state.catalogs;
            let dir = db_rs::paths::harnesstap_dir(ctx.env);
            assert_eq!(names(&ensure(catalogs, ctx.env, "m")), ["p"]);
            let first = stored(&folder(&dir, "m").unwrap()).unwrap();
            assert_eq!(first["sha"], json!(run(&repo, &["rev-parse", "HEAD"])));
            // Up to date without `force`, and still there when the repository is not.
            commit(
                &repo,
                &[(
                    "marketplace.json",
                    r#"{"plugins":[{"name":"new","source":"./p"}]}"#,
                )],
            );
            assert!(refresh(catalogs, ctx.env, "m", false).ok);
            assert_eq!(names(&list(&dir, "m")), ["p"]);
            std::fs::rename(&repo, home.path().join("away")).unwrap();
            assert!(!refresh(catalogs, ctx.env, "m", true).ok);
            assert_eq!(names(&list(&dir, "m")), ["p"]);
            std::fs::rename(home.path().join("away"), &repo).unwrap();
            assert!(refresh(catalogs, ctx.env, "m", true).ok);
            assert_eq!(names(&list(&dir, "m")), ["new"]);
        });
        let left = std::fs::read_dir(home.dot().join("cache/marketplaces")).unwrap();
        assert_eq!(left.count(), 1);
    }

    #[test]
    fn a_stale_catalog_is_answered_then_refreshed() {
        let (home, repo) = home(
            "catalog-stale",
            r#""marketplaceRefreshMaxAgeMinutes":1e-9,"#,
        );
        home.with(&Default::default(), |ctx| {
            let catalogs = &ctx.state.catalogs;
            assert_eq!(names(&ensure(catalogs, ctx.env, "m")), ["p"]);
            commit(
                &repo,
                &[(
                    "marketplace.json",
                    r#"{"plugins":[{"name":"new","source":"./p"}]}"#,
                )],
            );
            assert_eq!(names(&ensure(catalogs, ctx.env, "m")), ["p"]);
            assert_eq!(names(&ensure(catalogs, ctx.env, "m")), ["new"]);
        });
    }

    #[test]
    fn a_cache_behind_a_link_is_not_written() {
        let (home, _) = home("catalog-link", "");
        let cache = home.dot().join("cache/marketplaces");
        let outside = home.path().join("outside");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("f"), "f").unwrap();
        std::os::unix::fs::symlink(&outside, cache.join("m")).unwrap();
        home.with(&Default::default(), |ctx| {
            let catalogs = &ctx.state.catalogs;
            assert!(!refresh(catalogs, ctx.env, "m", true).ok);
            assert!(!refresh(catalogs, ctx.env, "../m", true).ok);
            relocate(catalogs, &db_rs::paths::harnesstap_dir(ctx.env), "x", "m");
        });
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
    }

    #[test]
    fn a_link_out_of_the_marketplace_is_not_read() {
        let (home, repo) = home("catalog-link-out", "");
        std::fs::create_dir_all(home.path().join("private/skills/secret")).unwrap();
        std::fs::write(
            home.path().join("private/skills/secret/SKILL.md"),
            "---\nname: secret\ndescription: secret\n---\nx",
        )
        .unwrap();
        std::os::unix::fs::symlink(home.path().join("private"), repo.join("out")).unwrap();
        commit(
            &repo,
            &[(
                "marketplace.json",
                r#"{"plugins":[{"name":"p","source":"./p"},{"name":"o","source":"./out"}]}"#,
            )],
        );
        home.with(&Default::default(), |ctx| {
            let plugins = ensure(&ctx.state.catalogs, ctx.env, "m");
            assert!(!json!(plugins).to_string().contains("secret"));
        });
    }
}
