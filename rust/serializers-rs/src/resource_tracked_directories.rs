//! `listResourceTrackedDirectories` (`src/services/resource-tracked-directories.ts`): the home
//! folder and the custom tracked directories, each with its harnesses, resource count and
//! top-level harness folders. Shared by `ht init` and the sidecar's
//! `GET /v1/library/resource-directories`.

use std::path::Path;

use emit_rs::js::trim;
use harness_rs::scanner::{configured_paths, detect_platforms};
use js_json_rs::JsonValue;
use models_rs::resource::{ListFilters, list_resources};
use serde_json::{Value, json};

use crate::scanner::{detect_home_platforms, resolve_configured_path};

const TRACKED_DIRECTORIES_FILE: &str = "resource-tracked-directories.json";

/// `ResourceTrackedFolderEntry`.
pub struct Folder {
    pub path: String,
    pub label: String,
    pub platform_ids: Vec<String>,
}

/// `foldersFromConfiguredPaths`: the top-level folder under `root` of each configured path
/// that exists, with the harnesses that point into it, by label in `localeCompare` order.
fn folders(root: &str, configured: &[(String, String)]) -> Vec<Folder> {
    let mut out: Vec<Folder> = Vec::new();
    for (path, platform_id) in configured {
        let absolute = resolve_configured_path(root, path);
        if !Path::new(&absolute).exists() {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&absolute) else {
            continue;
        };
        let target = if meta.is_dir() {
            absolute
        } else {
            dirname(&absolute)
        };
        let rel = apm_rs::path_containment::posix_relative(root, &target);
        if rel.is_empty() || rel == "." || rel.starts_with("..") {
            continue;
        }
        let Some(first) = rel.split(['/', '\\']).next().filter(|f| !f.is_empty()) else {
            continue;
        };
        let top = db_rs::paths::posix_join(&[root, first]);
        if let Some(existing) = out.iter_mut().find(|f| f.path == top) {
            if !existing.platform_ids.contains(platform_id) {
                existing.platform_ids.push(platform_id.clone());
            }
            continue;
        }
        let base = basename(&top);
        out.push(Folder {
            label: if base.is_empty() { top.clone() } else { base },
            path: top,
            platform_ids: vec![platform_id.clone()],
        });
    }
    out.sort_by(|a, b| collate_rs::locale_compare(&a.label, &b.label));
    out
}

/// `path.dirname` of a normalized absolute path.
fn dirname(path: &str) -> String {
    Path::new(path)
        .parent()
        .map_or_else(|| path.to_owned(), |p| p.to_string_lossy().into_owned())
}

/// `path.basename` of a normalized absolute path (`""` for `/`).
fn basename(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `projectResourceFolders`: every harness's project paths.
fn project_folders(root: &str) -> Vec<Folder> {
    let configured: Vec<(String, String)> = platforms_rs::get_all_platforms()
        .iter()
        .flat_map(|p| {
            configured_paths(&p.project_paths)
                .into_iter()
                .map(|path| (path.to_owned(), p.id.to_owned()))
        })
        .collect();
    folders(root, &configured)
}

/// A `ResourceTrackedDirectoryEntry`.
pub struct Tracked {
    pub path: String,
    /// `kind: "home_default"` (not removable); `"custom"` otherwise.
    pub home: bool,
    pub label: String,
    pub platform_ids: Vec<String>,
    pub resource_count: usize,
    pub folders: Vec<Folder>,
    pub display_path: String,
}

impl Tracked {
    /// The entry as the original sends and prints it.
    pub fn json(&self) -> Value {
        let folders: Vec<Value> = self
            .folders
            .iter()
            .map(|f| json!({ "path": f.path, "label": f.label, "platform_ids": f.platform_ids }))
            .collect();
        json!({
            "path": self.path,
            "kind": if self.home { "home_default" } else { "custom" },
            "label": self.label,
            "platform_ids": self.platform_ids,
            "resource_count": self.resource_count,
            "removable": !self.home,
            "folders": folders,
            "display_path": self.display_path,
        })
    }
}

/// `readCustomDirectories`: the non-blank strings of `directories`, or nothing. Read as
/// `readFileSync(path, "utf-8")` and `JSON.parse` do (invalid UTF-8 replaced, a BOM rejected,
/// a repeated key taking the last value). `None` holds: the file nests too deep to read.
pub fn custom_directories(harnesstap_dir: &str) -> Option<Vec<String>> {
    let path = db_rs::paths::posix_join(&[harnesstap_dir, TRACKED_DIRECTORIES_FILE]);
    let Ok(bytes) = std::fs::read(path) else {
        return Some(Vec::new());
    };
    let Ok(parsed) = js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes))? else {
        return Some(Vec::new());
    };
    Some(match parsed.get("directories") {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                JsonValue::String(s) if !trim(s).is_empty() => Some(s.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    })
}

/// `listResourceTrackedDirectories`, with relative paths resolved against `cwd`. `None`: the
/// home detection or the resource list failed.
pub fn list_resource_tracked_directories(
    model: &models_rs::Ctx,
    cwd: &str,
    home_root: &str,
    harnesstap_dir: &str,
) -> Option<Vec<Tracked>> {
    let home = db_rs::paths::posix_resolve(cwd, home_root);
    let detected = detect_home_platforms(&home).ok()?;
    let resources = list_resources(model, &ListFilters::default()).ok()?;
    let count = |path: &str| {
        resources
            .iter()
            .filter(|r| trim(&r.origin_ref) == path)
            .count()
    };
    let configured: Vec<(String, String)> = detected
        .iter()
        .flat_map(|d| {
            d.discovered_paths
                .iter()
                .map(|p| (p.clone(), d.platform_id.clone()))
        })
        .collect();
    let mut entries = vec![Tracked {
        label: "Home harness defaults".to_owned(),
        platform_ids: detected.iter().map(|d| d.platform_id.clone()).collect(),
        resource_count: count(&home),
        folders: folders(&home, &configured),
        display_path: "~".to_owned(),
        home: true,
        path: home.clone(),
    }];
    for directory in custom_directories(harnesstap_dir)? {
        let resolved = db_rs::paths::posix_resolve(cwd, &directory);
        if resolved == home {
            continue;
        }
        let resource_count = count(&resolved);
        entries.push(custom_entry(resolved, resource_count));
    }
    Some(entries)
}

/// `entryForCustomDirectory` for a resolved path.
fn custom_entry(resolved: String, resource_count: usize) -> Tracked {
    let base = basename(&resolved);
    Tracked {
        label: if base.is_empty() {
            resolved.clone()
        } else {
            base
        },
        platform_ids: detect_platforms(&resolved)
            .into_iter()
            .map(str::to_owned)
            .collect(),
        resource_count,
        folders: project_folders(&resolved),
        display_path: resolved.clone(),
        home: false,
        path: resolved,
    }
}

/// `entryForCustomDirectory(resolved, countResourcesByOriginRef())`. `None`: the resource list
/// failed.
pub fn custom_directory_entry(model: &models_rs::Ctx, resolved: &str) -> Option<Tracked> {
    let resources = list_resources(model, &ListFilters::default()).ok()?;
    let count = resources
        .iter()
        .filter(|r| trim(&r.origin_ref) == resolved)
        .count();
    Some(custom_entry(resolved.to_owned(), count))
}

/// `writeCustomDirectories`: every entry resolved against `cwd`, deduplicated and sorted by
/// UTF-16 code units, written as `JSON.stringify(.., null, 2)` and a newline.
pub fn write_custom_directories(
    harnesstap_dir: &str,
    cwd: &str,
    directories: &[String],
) -> std::io::Result<()> {
    std::fs::create_dir_all(harnesstap_dir)?;
    let mut normalized: Vec<String> = directories
        .iter()
        .map(|d| db_rs::paths::posix_resolve(cwd, d))
        .collect();
    normalized.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    normalized.dedup();
    std::fs::write(
        db_rs::paths::posix_join(&[harnesstap_dir, TRACKED_DIRECTORIES_FILE]),
        emit_rs::json::to_file_string(&json!({ "directories": normalized })),
    )
}

#[cfg(test)]
mod tests {
    use super::{custom_directories, folders};

    /// `JSON.parse` rules: a BOM or a non-object reads as nothing, a repeated key keeps the
    /// last value, and only non-blank strings are kept.
    #[test]
    fn custom_directories_read_as_the_original_parses_them() {
        let dir = std::env::temp_dir().join(format!("ht-tracked-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir_str = dir.to_string_lossy().into_owned();
        let read = |text: &[u8]| {
            std::fs::write(dir.join("resource-tracked-directories.json"), text).unwrap();
            custom_directories(&dir_str).unwrap()
        };
        assert_eq!(
            read(br#"{"directories":["/a"," ",1,null,"\u2028","/b"]}"#),
            ["/a", "/b"]
        );
        assert_eq!(
            read(br#"{"directories":["/x"],"directories":["/y"]}"#),
            ["/y"]
        );
        assert!(read(b"\xef\xbb\xbf{\"directories\":[\"/a\"]}").is_empty());
        assert!(read(br#"null"#).is_empty());
        assert!(read(br#"{"directories":"/a"}"#).is_empty());
        let deep = format!("{}1{}", "[".repeat(200_000), "]".repeat(200_000));
        std::fs::write(dir.join("resource-tracked-directories.json"), deep).unwrap();
        assert_eq!(custom_directories(&dir_str), None);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(custom_directories(&dir_str).unwrap().is_empty());
    }

    /// A configured path that leaves the root is skipped; two harnesses in one folder share it.
    #[test]
    fn folders_stay_under_the_root() {
        let base = std::env::temp_dir().join(format!("ht-init-folders-{}", std::process::id()));
        let root = base.join("root");
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::create_dir_all(base.join("out")).unwrap();
        let root = root.to_string_lossy().into_owned();
        let configured =
            [("../out", "x"), ("a", "y"), ("a/", "z")].map(|(p, id)| (p.to_owned(), id.to_owned()));
        let found = folders(&root, &configured);
        std::fs::remove_dir_all(&base).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].label, "a");
        assert_eq!(found[0].platform_ids, ["y", "z"]);
    }
}
