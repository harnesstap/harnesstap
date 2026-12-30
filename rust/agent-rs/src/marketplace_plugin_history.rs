//! `checkoutPluginVersionFromHistory` (`src/services/marketplace-plugin-history.ts`): when a
//! marketplace head no longer declares the version a pin asks for, find the commit whose
//! plugin.json did, and copy that plugin tree out.
//!
//! Reads a blobless clone, so only the manifests and the one tree are downloaded. At most
//! [`MAX_COMMITS`] commits that touched a manifest are read.

use std::path::Path;

use emit_rs::js::trim;
use serde_json::Value;

use crate::git;
use crate::package_cache::copy_tree;

/// Manifest-touching commits read before giving up on an old version.
const MAX_COMMITS: usize = 200;

fn manifest_paths(source_path: &str) -> [String; 2] {
    let base = source_path.trim_start_matches("./").trim_end_matches('/');
    let prefix = if base.is_empty() || base == "." {
        String::new()
    } else {
        format!("{base}/")
    };
    [
        format!("{prefix}.claude-plugin/plugin.json"),
        format!("{prefix}plugin.json"),
    ]
}

fn declared_version(raw: &str) -> Option<String> {
    let parsed: Value = serde_json::from_str(raw).ok()?;
    let version = parsed.get("version")?.as_str()?;
    let version = trim(version);
    (!version.is_empty()).then(|| version.to_owned())
}

fn plugin_dir_of(manifest: &str) -> &str {
    manifest
        .strip_suffix(".claude-plugin/plugin.json")
        .or_else(|| manifest.strip_suffix("plugin.json"))
        .unwrap_or(manifest)
        .trim_end_matches('/')
}

/// The plugin tree at the commit that declared `version`, written to `target`. `Err` is why not.
pub(crate) fn checkout(
    env: &dyn db_rs::paths::Env,
    checkout_dir: &str,
    source_path: &str,
    plugin_name: &str,
    version: &str,
    base: &str,
    target: &str,
) -> Result<(), String> {
    let origin = git::in_dir(env, checkout_dir, &["remote", "get-url", "origin"]);
    let url = trim(&origin.stdout).to_owned();
    if !origin.ok || url.is_empty() {
        return Err("the marketplace checkout has no origin to read history from".into());
    }
    git::check_url(&url)?;
    let scratch = format!(
        "{base}/cache/downloads/history-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    );
    std::fs::create_dir_all(&scratch).map_err(|e| format!("Couldn't create a folder: {e}"))?;
    let look = HistoryLook {
        env,
        url: &url,
        plugin_name,
        version,
        base,
        target,
        scratch: &scratch,
    };
    let done = find(&look, source_path).or_else(|first| {
        if source_path == "." || source_path == "./" {
            Err(first)
        } else {
            find(&look, ".").map_err(|_| first)
        }
    });
    let _ = std::fs::remove_dir_all(&scratch);
    done
}

struct HistoryLook<'a> {
    env: &'a dyn db_rs::paths::Env,
    url: &'a str,
    plugin_name: &'a str,
    version: &'a str,
    base: &'a str,
    target: &'a str,
    scratch: &'a str,
}

fn find(look: &HistoryLook<'_>, source_path: &str) -> Result<(), String> {
    let env = look.env;
    let url = look.url;
    let plugin_name = look.plugin_name;
    let version = look.version;
    let base = look.base;
    let target = look.target;
    let scratch = look.scratch;
    let history = format!("{scratch}/history-{}", source_path.replace('/', "_"));
    let clone = git::remote(
        env,
        url,
        None,
        &[
            "clone",
            "--quiet",
            "--filter=blob:none",
            "--no-checkout",
            "--",
            url,
            &history,
        ],
    );
    if !clone.ok {
        let message = trim(&clone.stderr);
        return Err(if message.is_empty() {
            format!("git clone {} failed", git::shown(url))
        } else {
            message.to_owned()
        });
    }
    let max = format!("--max-count={MAX_COMMITS}");
    for manifest in manifest_paths(source_path) {
        let log = git::in_dir(
            env,
            &history,
            &["log", &max, "--format=%H", "--", &manifest],
        );
        if !log.ok {
            continue;
        }
        for commit in log.stdout.lines().map(trim).filter(|line| !line.is_empty()) {
            let shown = git::in_dir(env, &history, &["show", &format!("{commit}:{manifest}")]);
            if !shown.ok || declared_version(&shown.stdout).as_deref() != Some(version) {
                continue;
            }
            if source_path == "." || source_path == "./" {
                let named = serde_json::from_str::<Value>(&shown.stdout)
                    .ok()
                    .and_then(|v| v.get("name")?.as_str().map(str::to_owned));
                if named.as_deref() != Some(plugin_name) {
                    continue;
                }
            }
            let tree = format!("{scratch}/tree");
            std::fs::create_dir_all(&tree).map_err(|e| format!("Couldn't create a folder: {e}"))?;
            if !git::in_dir(env, &tree, &["init", "--quiet"]).ok {
                return Err(format!("git init for {commit} failed"));
            }
            let fetch = git::remote(
                env,
                url,
                Some(&tree),
                &["fetch", "--quiet", "--depth=1", "--", url, commit],
            );
            if !fetch.ok {
                let message = trim(&fetch.stderr);
                return Err(if message.is_empty() {
                    format!("git fetch for {commit} failed")
                } else {
                    message.to_owned()
                });
            }
            if !git::in_dir(env, &tree, &["checkout", "--quiet", "FETCH_HEAD"]).ok {
                return Err(format!("git checkout for {commit} failed"));
            }
            let below = plugin_dir_of(&manifest);
            let source = if below.is_empty() {
                tree.clone()
            } else {
                format!("{tree}/{below}")
            };
            if !Path::new(&source).is_dir() {
                continue;
            }
            copy_tree(&source, base, target)?;
            return Ok(());
        }
    }
    Err(format!("no commit declares version {version}"))
}
