//! `discoverSkillPackage` (`src/services/skill-discovery.ts`): the skills of a checkout.

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};

use collate_rs::locale_compare;
use emit_rs::js::trim;

/// `discoverSkillPackage`'s skill roots.
const SKILL_ROOTS: [&str; 2] = ["skills", ".agents/skills"];

/// `DiscoveredSkill`.
pub struct Skill {
    pub name: String,
    pub description: String,
    pub category: String,
    /// `skillDirRelative`.
    pub dir: String,
}

/// Folders deeper than this are not read.
const MAX_DEPTH: usize = 512;
/// How many entries [`discover`] reads in one checkout, hidden ones too, all its plugins
/// together. Each 4 KiB of a `SKILL.md` counts as one more.
const MAX_STEPS: u64 = 100_000;

/// Whether the checkout (but its `.git`) holds a link; `None` past [`MAX_DEPTH`] or a folder
/// it cannot list.
pub fn has_link(dir: &str, depth: usize) -> Option<bool> {
    if depth > MAX_DEPTH {
        return None;
    }
    for entry in fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        let kind = entry.file_type().ok()?;
        if kind.is_symlink() {
            return Some(true);
        }
        let path = entry.path();
        if kind.is_dir()
            && !(depth == 0 && entry.file_name() == ".git")
            && has_link(path.to_str()?, depth + 1)?
        {
            return Some(true);
        }
    }
    Some(false)
}

/// `discoverSkillPackage` of a checkout. A link that stays inside it is followed, any other
/// counts as missing. `None` for a folder that cannot be listed, a name that is not UTF-8, and
/// past the bounds of `within`.
pub fn discover(root: &str, within: &Within) -> Option<Vec<Skill>> {
    let mut found = Vec::new();
    for skill_root in SKILL_ROOTS {
        // `.agents` itself must not be a link either.
        if skill_root == ".agents/skills" && !is_dir(&format!("{root}/.agents"), within) {
            continue;
        }
        let dir = format!("{root}/{skill_root}");
        if !is_dir(&dir, within) {
            continue;
        }
        for entry in entries(&dir, within)? {
            walk(root, &format!("{dir}/{entry}"), &mut found, 1, within)?;
        }
    }
    // A `Map` by name: the last one found wins.
    let mut skills: Vec<Skill> = Vec::new();
    for skill in found {
        match skills.iter_mut().find(|s| s.name == skill.name) {
            Some(slot) => *slot = skill,
            None => skills.push(skill),
        }
    }
    skills.sort_by(|a, b| locale_compare(&a.name, &b.name));
    Some(skills)
}

/// `isDirectory` (`statSync`) of a path inside the checkout.
fn is_dir(path: &str, within: &Within) -> bool {
    // By the path itself too: `realpath` may follow more links than a folder opens with.
    real_within(path, &within.real).is_some() && Path::new(path).is_dir()
}

/// A checkout whose links are followed, and how much more of it may be read: links can lead
/// back to a folder above them.
pub struct Within {
    /// The checkout's real path.
    pub real: PathBuf,
    left: Cell<u64>,
}

impl Within {
    pub fn new(real: PathBuf) -> Self {
        Within {
            real,
            left: Cell::new(MAX_STEPS),
        }
    }

    /// Counts `steps`; `None` once the checkout has used all of its own.
    pub fn spend(&self, steps: u64) -> Option<()> {
        self.left.set(self.left.get().checked_sub(steps)?);
        Some(())
    }
}

/// The real path of `path`, when that is inside `root` (itself a real path). The `.git` of a
/// checkout is not a part of what it holds.
pub fn real_within(path: &str, root: &Path) -> Option<PathBuf> {
    let real = fs::canonicalize(path).ok()?;
    let first = real.strip_prefix(root).ok()?.components().next();
    let git = first.is_some_and(|c| c.as_os_str().eq_ignore_ascii_case(".git"));
    (!git).then_some(real)
}

/// `readdirSync` without the dot entries, in libuv's byte order.
fn entries(dir: &str, within: &Within) -> Option<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir).ok()? {
        within.spend(1)?;
        let name = entry.ok()?.file_name().into_string().ok()?;
        if !name.starts_with('.') {
            names.push(name);
        }
    }
    names.sort();
    Some(names)
}

/// `walkForSkills`.
fn walk(
    root: &str,
    current: &str,
    found: &mut Vec<Skill>,
    depth: usize,
    within: &Within,
) -> Option<()> {
    // A folder that links to one above it ends where the system stops following links.
    if depth > MAX_DEPTH {
        return None;
    }
    if !is_dir(current, within) {
        return Some(());
    }
    if let Some((name, description)) = read_skill_md(current, within)? {
        let dir = current[root.len() + 1..].replace('\\', "/");
        let parts: Vec<&str> = dir.split('/').collect();
        let category = if parts.len() >= 3 && parts[0] == "skills" {
            parts[1]
        } else {
            "general"
        };
        found.push(Skill {
            name,
            description,
            category: category.to_owned(),
            dir,
        });
        return Some(());
    }
    for entry in entries(current, within)? {
        walk(
            root,
            &format!("{current}/{entry}"),
            found,
            depth + 1,
            within,
        )?;
    }
    Some(())
}

/// `readSkillMd`: the name (the folder's when the frontmatter has none) and description, or
/// `Some(None)` when there is no readable `SKILL.md`.
fn read_skill_md(dir: &str, within: &Within) -> Option<Option<(String, String)>> {
    let path = format!("{dir}/SKILL.md");
    if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink())
        && real_within(&path, &within.real).is_none()
    {
        return Some(None);
    }
    if let Ok(file) = fs::metadata(&path) {
        within.spend(file.len() / 4096)?;
    }
    let Ok(bytes) = fs::read(&path) else {
        return Some(None);
    };
    let raw = String::from_utf8_lossy(&bytes);
    let (name, description) = match frontmatter_rs::parse_frontmatter(&raw) {
        Ok(parsed) => {
            let field = |key| match parsed.data.get(key) {
                Some(frontmatter_rs::JsValue::String(s)) => trim(s).to_owned(),
                _ => String::new(),
            };
            (field("name"), field("description"))
        }
        // `---js` too: a frontmatter is never run.
        Err(_) => fallback(&raw),
    };
    let dir_name = dir.rsplit(['/', '\\']).next().unwrap_or("skill");
    let name = if name.is_empty() {
        dir_name.to_owned()
    } else {
        name
    };
    Some(Some((name, description)))
}

/// `parseSkillFrontmatterFallback`'s name and description.
fn fallback(raw: &str) -> (String, String) {
    let (mut name, mut description) = (String::new(), String::new());
    if !raw.starts_with("---") {
        return (name, description);
    }
    let Some(end) = raw[3..].find("\n---").map(|i| i + 3) else {
        return (name, description);
    };
    // `raw.slice(4, end)`: past the first character after `---`.
    let start = 3 + raw[3..].chars().next().map_or(0, char::len_utf8);
    let block = if start <= end { &raw[start..end] } else { "" };
    for line in block.split('\n') {
        let Some(separator) = line.find(':').filter(|i| *i > 0) else {
            continue;
        };
        let key = trim(&line[..separator]);
        let mut value = trim(&line[separator + 1..]);
        if (value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\''))
        {
            value = value.get(1..value.len().saturating_sub(1)).unwrap_or("");
        }
        match key {
            "name" => name = trim(value).to_owned(),
            "description" => description = trim(value).to_owned(),
            _ => {}
        }
    }
    (name, description)
}

#[cfg(test)]
mod tests {
    use super::{Within, discover, fallback, read_skill_md};

    #[test]
    fn a_frontmatter_is_never_run() {
        let dir = std::env::temp_dir().join(format!("ht-add-js-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let within = Within::new(std::fs::canonicalize(&dir).unwrap());
        std::fs::write(dir.join("SKILL.md"), "---js\n{ name: 'x' }\n---\n").unwrap();
        let (name, _) = read_skill_md(dir.to_str().unwrap(), &within)
            .unwrap()
            .unwrap();
        assert!(name.starts_with("ht-add-js-"), "{name}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_link_out_of_the_checkout_is_not_followed() {
        let root = std::env::temp_dir().join(format!("ht-add-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let skill = root.join("skills/a");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(skill.join("SKILL.md"), "---\nname: a\n---\n").unwrap();
        std::os::unix::fs::symlink("/etc", root.join("skills/out")).unwrap();
        std::os::unix::fs::symlink("skills", root.join(".agents")).unwrap();
        let within = Within::new(std::fs::canonicalize(&root).unwrap());
        let found = discover(root.to_str().unwrap(), &within).unwrap();
        assert_eq!(found.len(), 1);
        std::fs::remove_file(skill.join("SKILL.md")).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", skill.join("SKILL.md")).unwrap();
        assert!(
            discover(root.to_str().unwrap(), &within)
                .unwrap()
                .is_empty()
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_fallback_reads_flat_lines_like_the_original() {
        let pair = |name: &str, description: &str| (name.to_owned(), description.to_owned());
        let raw = "---\nname: \"a: b\"\ndescription: x: y\n---\nbody";
        assert_eq!(fallback(raw), pair("a: b", "x: y"));
        assert_eq!(fallback("---\nname: \"\n---\n"), pair("", ""));
        assert_eq!(fallback("---é\nname: a\n---\n"), pair("a", ""));
    }
}
