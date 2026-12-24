//! `hostPluginFolderChanges` and `claudeChangedMarketplaceEntries` of
//! `src/services/global-profile-drift.ts`, with `diffHostPluginView`
//! (`src/services/package-cache/host-plugin.ts`): what changed in Claude Code's plugin folders,
//! compared with HarnessTap's own copy of each plugin. Nothing is written, not even a plugin's
//! data folder.

use crate::global_profile_drift::DriftChange;
use collate_rs::locale_compare;
use db_rs::paths::{Env, harnesstap_dir_for_home_root};
use fs_layer_rs::claude_marketplace_registration::harness_tap_claude_marketplace_manifest_path;
use fs_layer_rs::host_plugin_views::{
    is_host_plugin_cache_file_path, read_host_plugin_view_record,
};
use fs_layer_rs::js_bytes::from_base64;
use fs_layer_rs::safe_removal::{
    Ownership, classify_managed_path_ownership, hash_file_or_link, hash_on_disk_file,
};
use host_plugins_rs::claude_marketplaces::CLAUDE_KNOWN_MARKETPLACES_PATH;
use host_plugins_rs::claude_prune::claude_changed_marketplaces;
use host_plugins_rs::host_tree::emitted_host_plugin_tree;
use host_plugins_rs::plugin_data_dir::plugin_data_dir_path;
use host_plugins_rs::runtime_modules::HostPluginTreeFile;
use host_plugins_rs::spec_emit::{HostPluginLayout, PluginDataDirs};
use models_rs::Ctx;
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::path::Path;

/// `<folder>`, marketplace, name and version of a file in Claude Code's plugin cache.
fn cache_folder(path: &str) -> Option<(String, [String; 3])> {
    let path = path.replace('\\', "/");
    let mut rest = path.strip_prefix(".claude/plugins/cache/")?.splitn(4, '/');
    let mut next = || rest.next().filter(|s| !s.is_empty()).map(str::to_owned);
    let parts = [next()?, next()?, next()?];
    rest.next()?;
    Some((format!(".claude/plugins/cache/{}", parts.join("/")), parts))
}

/// `isHostPluginViewPath`.
pub fn is_host_plugin_view_path(path: &str) -> bool {
    is_host_plugin_cache_file_path(path) && cache_folder(path).is_some()
}

/// `hostPluginPackageDir`.
pub fn host_plugin_package_dir(
    harnesstap: &str,
    marketplace: &str,
    name: &str,
    version: &str,
) -> String {
    let safe = |segment: &str| segment.replace(['/', '\\'], "_");
    format!(
        "{harnesstap}/cache/packages/host-plugin/{}/{}/{}",
        safe(marketplace),
        safe(name),
        safe(version)
    )
}

/// `listTreeFiles`: the files and links under `root`, `/`-separated. `package` leaves out the
/// top `.git` and `node_modules` (`shouldCopyPackageTreePath`).
fn tree_files(root: &str, package: bool) -> Vec<String> {
    let mut files = Vec::new();
    let mut stack = vec![String::new()];
    while let Some(rel) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(Path::new(root).join(&rel)) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if package && rel.is_empty() && [".git", "node_modules"].contains(&name.as_str()) {
                continue;
            }
            let path = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => stack.push(path),
                Ok(_) => files.push(path),
                Err(_) => {}
            }
        }
    }
    files
}

/// `sameBytes`, for links: the same link.
fn same_bytes(a: &str, b: &str) -> bool {
    let link = |p: &str| std::fs::read_link(p).ok();
    match (link(a), link(b)) {
        (Some(a), Some(b)) => a == b,
        (None, None) => match (std::fs::read(a), std::fs::read(b)) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        },
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Missing,
    Stale,
    Modified,
    Unmanaged,
}

/// `hostViewFileOwnership`, `Stale` for a file HarnessTap wrote and nothing changed.
fn view_file_state(
    ctx: &Ctx,
    home: &str,
    folder: &str,
    path: &str,
    recorded: &Map<String, Value>,
) -> State {
    let relative = format!("{folder}/{path}");
    let absolute = format!("{home}/{relative}");
    if let Some(hash) = recorded
        .get(path)
        .and_then(Value::as_str)
        .filter(|h| !h.is_empty())
    {
        let same = |found: Option<String>| found.as_deref() == Some(hash);
        // Records from before links were kept as links hold the linked bytes.
        return if same(hash_file_or_link(&absolute)) || same(hash_on_disk_file(&absolute)) {
            State::Stale
        } else {
            State::Modified
        };
    }
    match classify_managed_path_ownership(ctx, home, &relative) {
        Ownership::Unowned => State::Unmanaged,
        Ownership::Owned => State::Stale,
        Ownership::Modified => State::Modified,
    }
}

/// `diffHostPluginView`.
fn diff_view(ctx: &Ctx, home: &str, folder: &str, package: &str) -> Vec<(String, State)> {
    let view = format!("{home}/{folder}");
    if !Path::new(&view).exists() || !Path::new(package).exists() || view == package {
        return Vec::new();
    }
    let package_files = tree_files(package, true);
    let in_package: HashSet<&str> = package_files.iter().map(String::as_str).collect();
    let recorded = read_host_plugin_view_record(ctx, &view)
        .map(|record| record.files)
        .unwrap_or_default();
    let present = tree_files(&view, false);
    let mut differences: Vec<(String, State)> = present
        .iter()
        .filter(|path| {
            !in_package.contains(path.as_str())
                || !same_bytes(&format!("{view}/{path}"), &format!("{package}/{path}"))
        })
        .map(|path| {
            (
                path.clone(),
                view_file_state(ctx, home, folder, path, &recorded),
            )
        })
        .collect();
    let present: HashSet<&str> = present.iter().map(String::as_str).collect();
    differences.extend(
        package_files
            .iter()
            .filter(|path| !present.contains(path.as_str()))
            .map(|path| (path.clone(), State::Missing)),
    );
    differences.sort_by(|a, b| locale_compare(&a.0, &b.0));
    differences
}

/// Where the data folders are, without making one: a status only reads.
struct NamedDataDirs<'a>(&'a dyn Env);

impl PluginDataDirs for NamedDataDirs<'_> {
    fn ensure(&self, plugin_name: &str) -> Result<(String, Option<String>), String> {
        Ok((plugin_data_dir_path(self.0, plugin_name)?, None))
    }
}

/// `matchesEmitted`.
fn matches_emitted(path: &str, file: Option<&HostPluginTreeFile>) -> bool {
    let (Some(file), Ok(bytes)) = (file, std::fs::read(path)) else {
        return false;
    };
    if file.encoding.as_deref() == Some("base64") {
        return bytes == from_base64(&file.content);
    }
    bytes == file.content.as_bytes()
}

/// `hostPluginFolderChanges`: `known` are the changes already found.
pub fn host_plugin_folder_changes(
    ctx: &Ctx,
    home: &str,
    expected_files: &[Value],
    known: &[DriftChange],
) -> Result<Vec<DriftChange>, String> {
    let mut folders: Vec<(String, [String; 3])> = Vec::new();
    for file in expected_files {
        if let Some(found) = file["path"].as_str().and_then(cache_folder)
            && !folders.contains(&found)
        {
            folders.push(found);
        }
    }
    let harnesstap = harnesstap_dir_for_home_root(ctx.env, home);
    let mut changes: Vec<DriftChange> = Vec::new();
    for (folder, [marketplace, name, version]) in folders {
        let package = host_plugin_package_dir(&harnesstap, &marketplace, &name, &version);
        let differences = diff_view(ctx, home, &folder, &package);
        if differences.is_empty() {
            continue;
        }
        // What the apply writes: a plugin may be translated for Claude Code on the way.
        let emitted = emitted_host_plugin_tree(
            &package,
            HostPluginLayout::ClaudeCode,
            &name,
            &NamedDataDirs(ctx.env),
        )?;
        for (relative, state) in differences {
            let path = format!("{folder}/{relative}");
            if known.iter().chain(&changes).any(|c| c.path == path) {
                continue;
            }
            let written = emitted.iter().find(|f| f.relative_path == relative);
            let nothing_to_say = match state {
                State::Missing => written.is_none(),
                _ => matches_emitted(&format!("{home}/{path}"), written),
            };
            if nothing_to_say {
                continue;
            }
            changes.push(match state {
                State::Missing => DriftChange::new(path, "deleted"),
                State::Stale => DriftChange::new(path, "modified"),
                State::Modified => DriftChange::by_claude_code(path),
                State::Unmanaged => DriftChange {
                    removal_group: Some("unmanaged"),
                    ..DriftChange::new(path, "modified")
                },
            });
        }
    }
    Ok(changes)
}

/// `claudeChangedMarketplaceEntries`: HarnessTap's marketplaces Claude Code changed the entry of.
pub fn claude_changed_marketplace_entries(
    ctx: &Ctx,
    home: &str,
    expected_files: &[Value],
) -> Result<Vec<DriftChange>, String> {
    let expected = |marketplace: &str| {
        let manifest = harness_tap_claude_marketplace_manifest_path(marketplace);
        expected_files
            .iter()
            .any(|f| f["path"] == manifest.as_str())
    };
    let mut names: Vec<String> = claude_changed_marketplaces(ctx, home)?
        .into_iter()
        .filter(|name| expected(name))
        .collect();
    names.sort();
    Ok(names
        .into_iter()
        .map(|name| DriftChange {
            detail: Some(format!("marketplace {name}")),
            ..DriftChange::by_claude_code(CLAUDE_KNOWN_MARKETPLACES_PATH.to_owned())
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_folder_is_compared_with_the_kept_copy() {
        let root = std::env::temp_dir().join(format!("ht-folder-drift-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let home = root.to_string_lossy().into_owned();
        let folder = ".claude/plugins/cache/shop/tool/1.0.0";
        let package =
            host_plugin_package_dir(&format!("{home}/.harnesstap"), "shop", "tool", "1.0.0");
        let write = |path: String, text: &str| {
            std::fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let manifest = r#"{"name":"tool","version":"1.0.0"}"#;
        for dir in [&format!("{home}/{folder}"), &package] {
            write(format!("{dir}/.claude-plugin/plugin.json"), manifest);
            write(format!("{dir}/commands/same.md"), "same\n");
        }
        write(format!("{package}/commands/gone.md"), "gone\n");
        write(format!("{home}/{folder}/commands/own.md"), "own\n");

        let env = |name: &str| (name == "HOME").then(|| home.clone());
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        db_rs::schema::initialize_schema(&conn, Default::default()).unwrap();
        let db = db_rs::connection::Db::from_connection(conn, ":memory:");
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &models_rs::SystemClock,
            ids: &models_rs::UlidIds,
        };
        let expected = [serde_json::json!({
            "path": format!("{folder}/.claude-plugin/plugin.json"),
        })];
        let changes = host_plugin_folder_changes(&ctx, &home, &expected, &[]);
        std::fs::remove_dir_all(&root).unwrap();
        let found: Vec<_> = changes
            .unwrap()
            .into_iter()
            .map(|c| (c.path, c.kind.to_owned(), c.removal_group.is_some()))
            .collect();
        assert_eq!(
            found,
            [
                (
                    format!("{folder}/commands/gone.md"),
                    "deleted".to_owned(),
                    false
                ),
                (
                    format!("{folder}/commands/own.md"),
                    "modified".to_owned(),
                    true
                ),
            ]
        );
    }
}
