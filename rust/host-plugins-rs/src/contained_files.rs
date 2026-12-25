//! The files inside a package or plugin folder, as `ht resource show` and the sidecar's
//! `GET /v1/library/resources/:id/files` list them: `listContainedFilesPage`
//! (`src/utils/path-containment.ts`) and the package helpers of `src/ui/resource-display.ts`.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use emit_rs::js::trim;

/// `isPackageEntryFileName`.
pub fn is_package_entry(name: &str) -> bool {
    matches!(
        trim(name).to_lowercase().as_str(),
        "skill.md" | "plugin.json"
    )
}

/// `packageDirectoryDisplayPath`.
pub fn package_directory_display_path(path: &str) -> String {
    let trimmed = trim(path);
    if trimmed.is_empty() {
        return String::new();
    }
    let separator = if trimmed.contains('\\') && !trimmed.contains('/') {
        "\\"
    } else {
        "/"
    };
    let normalized = trimmed.trim_end_matches(['/', '\\']);
    let parts: Vec<&str> = normalized.split(['/', '\\']).collect();
    if parts.len() < 2 || !is_package_entry(parts[parts.len() - 1]) {
        return trimmed.to_owned();
    }
    parts[..parts.len() - 1].join(separator)
}

/// `inferContainedFileType`: the kind a file's top folder names.
pub fn infer_contained_file_type(relative_path: &str) -> &'static str {
    match relative_path.split('/').next().unwrap_or("") {
        "skills" => "skill",
        "agents" => "agent",
        "rules" => "rule",
        "commands" => "command",
        "hooks" => "hook",
        "mcp" => "mcp_server",
        _ => "file",
    }
}

/// `inferPackageContainedFileType`: `SKILL.md` and `plugin.json` by name, else by folder.
pub fn infer_package_contained_file_type(relative_path: &str) -> &'static str {
    match relative_path
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_lowercase()
        .as_str()
    {
        "skill.md" => "skill",
        "plugin.json" => "plugin",
        _ => infer_contained_file_type(relative_path),
    }
}

/// `containedFileStem`: the base name without its last extension (a leading dot kept).
pub fn contained_file_stem(relative_path: &str) -> &str {
    let base = relative_path.rsplit('/').next().unwrap_or(relative_path);
    match base.rfind('.') {
        Some(dot) if dot > 0 => &base[..dot],
        _ => base,
    }
}

/// One page of files under a folder.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FilesPage {
    pub files: Vec<String>,
    pub has_more: bool,
}

/// `listPluginTreeRelativePaths(root, {limit, offset})`: `listContainedFilesPage` with `.git`
/// and `node_modules` skipped, files as `/` paths, folders walked in `localeCompare` order, the
/// whole list sorted again when there is no limit and no offset. An empty page where the
/// original throws (a missing root, an entry that resolves outside it). `None` hands back a
/// name that is not UTF-8.
pub fn list_contained_files_page(
    root: &str,
    limit: Option<usize>,
    offset: usize,
) -> Option<FilesPage> {
    enum Stop {
        Thrown,
        Unported,
    }
    struct Walk<'a> {
        root: &'a Path,
        visited: HashSet<PathBuf>,
        files: Vec<String>,
        skipped: usize,
        offset: usize,
        want: Option<usize>,
        has_more: bool,
    }
    fn name_of(path: &Path) -> Result<&str, Stop> {
        path.to_str().ok_or(Stop::Unported)
    }
    /// `Ok(true)`: the page is full.
    fn walk(w: &mut Walk, dir: &Path) -> Result<bool, Stop> {
        if !w.visited.insert(dir.to_path_buf()) {
            return Ok(false);
        }
        let mut names = Vec::new();
        for entry in fs::read_dir(dir).map_err(|_| Stop::Thrown)? {
            let entry = entry.map_err(|_| Stop::Thrown)?;
            names.push(
                entry
                    .file_name()
                    .into_string()
                    .map_err(|_| Stop::Unported)?,
            );
        }
        names.sort_by(|a, b| collate_rs::locale_compare(a, b));
        for name in names {
            let absolute = dir.join(&name);
            let real = os_rs::canonicalize(&absolute).map_err(|_| Stop::Thrown)?;
            name_of(&real)?;
            if real.strip_prefix(w.root).is_err() {
                return Err(Stop::Thrown);
            }
            if fs::metadata(&real).map_err(|_| Stop::Thrown)?.is_dir() {
                if name == ".git" || name == "node_modules" {
                    continue;
                }
                if walk(w, &real)? {
                    return Ok(true);
                }
                continue;
            }
            if w.skipped < w.offset {
                w.skipped += 1;
                continue;
            }
            if w.want.is_some_and(|want| w.files.len() >= want) {
                w.has_more = true;
                return Ok(true);
            }
            let rel = absolute.strip_prefix(w.root).map_err(|_| Stop::Thrown)?;
            w.files.push(name_of(rel)?.to_owned());
        }
        Ok(false)
    }
    let Ok(real_root) = os_rs::canonicalize(root) else {
        return Some(FilesPage::default());
    };
    name_of(&real_root).ok()?;
    let mut w = Walk {
        root: &real_root,
        visited: HashSet::new(),
        files: Vec::new(),
        skipped: 0,
        offset,
        want: limit,
        has_more: false,
    };
    match walk(&mut w, &real_root) {
        Ok(_) => {
            if limit.is_none() && offset == 0 {
                collate_rs::sort_locale(&mut w.files);
            }
            Some(FilesPage {
                files: w.files,
                has_more: w.has_more,
            })
        }
        Err(Stop::Thrown) => Some(FilesPage::default()),
        Err(Stop::Unported) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_paths_and_file_kinds() {
        assert_eq!(package_directory_display_path(" a/b/SKILL.md/ "), "a/b");
        assert_eq!(package_directory_display_path("a\\Plugin.JSON"), "a");
        assert_eq!(package_directory_display_path("a\\b\\SKILL.md"), "a\\b");
        assert_eq!(package_directory_display_path("a/b\\c/SKILL.md"), "a/b/c");
        assert_eq!(package_directory_display_path("SKILL.md"), "SKILL.md");
        assert_eq!(package_directory_display_path("a/x.md"), "a/x.md");
        assert_eq!(package_directory_display_path("  "), "");
        assert_eq!(infer_package_contained_file_type("x/Skill.MD"), "skill");
        assert_eq!(infer_package_contained_file_type("plugin.json"), "plugin");
        assert_eq!(
            infer_package_contained_file_type("mcp/a.json"),
            "mcp_server"
        );
        assert_eq!(infer_package_contained_file_type("hooks/a.sh"), "hook");
        assert_eq!(
            infer_package_contained_file_type("commands/a.md"),
            "command"
        );
        assert_eq!(infer_package_contained_file_type("rules/a.md"), "rule");
        assert_eq!(infer_package_contained_file_type("agents/a.md"), "agent");
        assert_eq!(infer_package_contained_file_type("skills/a/x.md"), "skill");
        assert_eq!(infer_package_contained_file_type("README.md"), "file");
        assert_eq!(contained_file_stem("a/b.tar.gz"), "b.tar");
        assert_eq!(contained_file_stem(".env"), ".env");
        assert_eq!(contained_file_stem("a/noext"), "noext");
    }

    #[test]
    fn pages_walk_in_folder_order() {
        let dir = std::env::temp_dir().join(format!("ht-contained-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for f in [
            "a-c.md",
            "a/b.md",
            "a/z.md",
            "node_modules/x.js",
            ".git/HEAD",
            "b.md",
        ] {
            let path = dir.join(f);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "x").unwrap();
        }
        let root = dir.to_str().unwrap();
        let page = |limit, offset| list_contained_files_page(root, limit, offset).unwrap();
        // Folder order walks `a/` before `a-c.md`; the full list is sorted again.
        assert_eq!(page(None, 0).files, ["a-c.md", "a/b.md", "a/z.md", "b.md"]);
        assert_eq!(
            page(Some(2), 0),
            FilesPage {
                files: vec!["a/b.md".into(), "a/z.md".into()],
                has_more: true
            }
        );
        assert_eq!(
            page(Some(2), 2),
            FilesPage {
                files: vec!["a-c.md".into(), "b.md".into()],
                has_more: false
            }
        );
        assert_eq!(page(None, 3).files, ["b.md"]);
        // With an offset the page keeps folder order.
        assert_eq!(page(None, 1).files, ["a/z.md", "a-c.md", "b.md"]);
        assert!(page(Some(0), 0).has_more);
        assert_eq!(
            list_contained_files_page(&format!("{root}/missing"), None, 0),
            Some(FilesPage::default())
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
