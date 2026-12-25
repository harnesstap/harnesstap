//! The contained-path checks of `src/utils/path-containment.ts` (POSIX), with the
//! `path.posix` helpers they need and `listContainedFiles` (`listContainedRegularFiles` is in
//! `overlay.rs`).

/// `PathEscapeError`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathEscapeError {
    pub entry: String,
    pub message: String,
}

impl std::fmt::Display for PathEscapeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PathEscapeError {}

/// `path.posix.normalize` for a non-empty path.
pub fn posix_normalize(path: &str) -> String {
    let path = os_rs::slash(path);
    let root = os_rs::root(&path);
    let absolute = !root.is_empty();
    let trailing = path.ends_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in path[root.len()..].split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|p| *p != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            s => parts.push(s),
        }
    }
    let mut out = parts.join("/");
    if out.is_empty() && !absolute {
        out.push('.');
    }
    if trailing && !out.is_empty() {
        out.push('/');
    }
    if absolute {
        format!("{root}{out}")
    } else {
        out
    }
}

/// `path.resolve(...)` on POSIX.
pub fn posix_resolve(parts: &[&str]) -> String {
    let mut acc = String::new();
    for p in parts.iter().rev() {
        if p.is_empty() {
            continue;
        }
        acc = if acc.is_empty() {
            (*p).to_owned()
        } else {
            format!("{p}/{acc}")
        };
        if os_rs::is_absolute(p) {
            break;
        }
    }
    if !os_rs::is_absolute(&acc) {
        let cwd = os_rs::current_dir()
            .map(|d| d.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "/".into());
        acc = if acc.is_empty() {
            cwd
        } else {
            format!("{cwd}/{acc}")
        };
    }
    let n = posix_normalize(&acc);
    if n.len() > 1 {
        n.trim_end_matches('/').to_owned()
    } else {
        n
    }
}

/// `path.relative(from, to)` on POSIX.
pub fn posix_relative(from: &str, to: &str) -> String {
    let from = posix_resolve(&[from]);
    let to = posix_resolve(&[to]);
    if from == to {
        return String::new();
    }
    // Another drive: no relative path leads there.
    if os_rs::root(&from) != os_rs::root(&to) {
        return to;
    }
    let f: Vec<&str> = from.split('/').filter(|s| !s.is_empty()).collect();
    let t: Vec<&str> = to.split('/').filter(|s| !s.is_empty()).collect();
    let common = f.iter().zip(&t).take_while(|(a, b)| a == b).count();
    let mut out: Vec<&str> = vec![".."; f.len() - common];
    out.extend(&t[common..]);
    out.join("/")
}

/// `hasParentTraversalSegment`: a segment that is exactly `..`.
pub fn has_parent_traversal_segment(entry: &str) -> bool {
    entry.split(['\\', '/']).any(|s| s == "..")
}

/// `isContainedPath(root, entry)`.
pub fn is_contained_path(root: &str, entry: &str) -> bool {
    if os_rs::is_absolute(entry) || has_parent_traversal_segment(entry) {
        return false;
    }
    let resolved_root = posix_resolve(&[root]);
    let rel = posix_relative(&resolved_root, &posix_resolve(&[&resolved_root, entry]));
    !(rel.is_empty() || rel == ".." || rel.starts_with("../") || os_rs::is_absolute(&rel))
}

/// `assertContainedPath(root, entry)`.
pub fn assert_contained_path(root: &str, entry: &str) -> Result<(), PathEscapeError> {
    if is_contained_path(root, entry) {
        return Ok(());
    }
    Err(PathEscapeError {
        entry: entry.to_owned(),
        message: format!("Path escapes the package root: {entry} (root: {root})"),
    })
}

/// What [`list_contained_files`] throws.
#[derive(Debug)]
pub enum WalkError {
    Escape(PathEscapeError),
    /// `readdirSync`, `realpathSync` or `statSync` failed.
    Io(std::io::Error),
}

/// `listContainedFiles(root)`: every file under `root`, as a POSIX path relative to the root's
/// real path. Entries go in `localeCompare` order; each one is resolved through `realpath`, a
/// symlink that leaves the root throws, and a real folder already walked is skipped.
pub fn list_contained_files(root: &str) -> Result<Vec<String>, WalkError> {
    let real = |p: &str| {
        os_rs::canonicalize(p)
            .map(|r| r.to_string_lossy().into_owned())
            .map_err(WalkError::Io)
    };
    fn walk(
        dir: &str,
        root: &str,
        real: &dyn Fn(&str) -> Result<String, WalkError>,
        visited: &mut Vec<String>,
        files: &mut Vec<String>,
    ) -> Result<(), WalkError> {
        if visited.iter().any(|v| v == dir) {
            return Ok(());
        }
        visited.push(dir.to_owned());
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .map_err(WalkError::Io)?
            .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect::<Result<_, _>>()
            .map_err(WalkError::Io)?;
        collate_rs::sort_locale(&mut names);
        for name in names {
            let absolute = format!("{dir}/{name}");
            let target = real(&absolute)?;
            let rel = posix_relative(root, &target);
            if rel == ".." || rel.starts_with("../") || os_rs::is_absolute(&rel) {
                let entry = posix_relative(root, &absolute);
                return Err(WalkError::Escape(PathEscapeError {
                    message: format!("Path escapes the package root: {entry} (root: {root})"),
                    entry,
                }));
            }
            if std::fs::metadata(&target).map_err(WalkError::Io)?.is_dir() {
                walk(&target, root, real, visited, files)?;
                continue;
            }
            files.push(posix_relative(root, &absolute));
        }
        Ok(())
    }
    let root = real(&posix_resolve(&[root]))?;
    let mut files = Vec::new();
    walk(&root, &root, &real, &mut Vec::new(), &mut files)?;
    Ok(files)
}
