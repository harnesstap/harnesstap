//! The contained-path checks of `src/utils/path-containment.ts` (POSIX), with the
//! `path.posix` helpers they need. The directory walks (`listContainedFiles`,
//! `listContainedRegularFiles`) wait for the bundle writers.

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
    let absolute = path.starts_with('/');
    let trailing = path.ends_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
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
    if absolute { format!("/{out}") } else { out }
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
        if p.starts_with('/') {
            break;
        }
    }
    if !acc.starts_with('/') {
        let cwd = std::env::current_dir()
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
    if entry.starts_with('/') || has_parent_traversal_segment(entry) {
        return false;
    }
    let resolved_root = posix_resolve(&[root]);
    let rel = posix_relative(&resolved_root, &posix_resolve(&[&resolved_root, entry]));
    !(rel.is_empty() || rel == ".." || rel.starts_with("../") || rel.starts_with('/'))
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
