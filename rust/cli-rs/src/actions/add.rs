//! `add <owner/repo>` (`handleAddCommand` in `src/cli/commands/init.ts`) past its option
//! checks: `resolveSkillPackageCheckout` (`src/services/skill-package-resolve.ts`), which clones
//! the repository (`clone::refresh`), then `classifyRepo` (`src/services/repo-profile.ts`) and
//! `discoverSkillPackage` (`src/services/skill-discovery.ts`).
//!
//! Answered: a clone that fails, a repository that is not a skill package, `--list` (human or
//! JSON) and a run with no scope that does not prompt ("Scope required"). `--global` or
//! `--project` go to the install (`add_install`). The rest is decided from the options and
//! handed back before anything is cloned: `--harness` with no scope, a run that may prompt, a
//! human `--list` the original would print in color and a `--list` under a locale other than C,
//! POSIX or English. Past the clone, Rust
//! still hands back (and the original clones again) on a link in the checkout (a marketplace
//! refresh follows those that stay inside it, see `discover`), a name that is
//! not UTF-8 or reads as U+FFFD, a `---js` frontmatter, a folder it cannot list, a failed rename
//! or catalog copy and a database that does not open.
//! `plugin create --from` reuses the checkout (`plugin_create_from`, `plugin_from_source`).

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};

use collate_rs::locale_compare;
use emit_rs::js::{trim, truthy};
use serde_json::{Value, json};
use ui_rs::{Token, render_subheader};

use super::clone::{Refreshed, Staged, github_token, refresh, stage};
use super::resource::wizard;
use super::{Ctx, Printed, fail, print_json, theme, thrown};
use crate::commander::ActionCall;

/// `discoverSkillPackage`'s skill roots.
const SKILL_ROOTS: [&str; 2] = ["skills", ".agents/skills"];

/// `DiscoveredSkill`.
pub(super) struct Skill {
    pub(super) name: String,
    pub(super) description: String,
    pub(super) category: String,
    /// `skillDirRelative`.
    pub(super) dir: String,
}

/// The GitHub shorthand `owner/repo` (a source that is not a path on disk).
pub(super) fn from_github(
    call: &ActionCall,
    ctx: &Ctx,
    source: &str,
    owner: &str,
    repo: &str,
    json: bool,
) -> Option<Printed> {
    let opt = |key| call.opts().get(key).filter(|v| !v.is_null());
    let flag = |key| opt(key).is_some_and(truthy);
    let list = flag("list");
    if list {
        if (!json && !ctx.answers(true)) || !root_locale(ctx) {
            return None;
        }
    } else if flag("global") || opt("project").is_some() {
        return super::add_install::install(call, ctx, source, owner, repo, json);
    } else if opt("harness").is_some() || (!flag("yes") && wizard(ctx, json)) {
        return None;
    }
    let skills = match checkout(ctx, owner, repo)? {
        Ok(skills) => skills,
        Err(out) => return Some(out),
    };
    let namespace = trim(source);
    if !list {
        // `getDb()` and `initializeSchema`, then `runAddPackageWizard` with no scope.
        super::harness::open(ctx.host)?;
        return Some(thrown("Scope required. Pass --global or --project."));
    }
    if json {
        let skills: Vec<Value> = skills
            .iter()
            .map(|s| {
                json!({
                    "name": s.name,
                    "description": s.description,
                    "category": s.category,
                    "skillDirRelative": s.dir,
                    "skillMdRelative": format!("{}/SKILL.md", s.dir),
                })
            })
            .collect();
        return Some(print_json(&json!({
            "source": source,
            "namespace": namespace,
            "primary": "skill-package",
            "skills": skills,
        })));
    }
    let theme = theme();
    let mut out = Printed::ui();
    out.log(&render_subheader(&theme, "DISCOVERED SKILLS"));
    out.log("");
    for skill in &skills {
        out.log(&format!(
            "  {} {}",
            theme.style(Token::Accent, &skill.name),
            theme.style(Token::Muted, &format!("[{}]", skill.category))
        ));
        let description = trim(&skill.description);
        if !description.is_empty() {
            out.info(&format!("    {description}"));
        }
    }
    Some(out)
}

/// Whether `localeCompare` sorts in the root order `collate_rs` has (`C`, `POSIX`, English):
/// it follows the locale.
pub(super) fn root_locale(ctx: &Ctx) -> bool {
    let root_order = |v: &str| {
        v.is_empty() || v == "C" || v == "POSIX" || v.starts_with("C.") || v.starts_with("en")
    };
    ["LC_ALL", "LC_COLLATE", "LC_MESSAGES", "LANG"]
        .iter()
        .all(|n| ctx.host.var(n).is_none_or(|v| root_order(&v)))
}

/// `resolveSkillPackageCheckout` of a GitHub shorthand: the skills, or what it throws.
fn checkout(ctx: &Ctx, owner: &str, repo: &str) -> Option<Result<Vec<Skill>, Printed>> {
    let token = github_token(ctx);
    let (url, target) = source_paths(ctx, owner, repo);
    let inspect = |root: &str| classify(root, repo);
    Some(
        match refresh(ctx, &url, &target, token.as_deref(), inspect)? {
            Refreshed::Failed(message) => Err(unreachable(&message)),
            Refreshed::Done(Err(primary)) => Err(not_a_package(primary)),
            Refreshed::Done(Ok(skills)) => Ok(skills),
        },
    )
}

/// The clone URL and the cache folder of `owner/repo`.
fn source_paths(ctx: &Ctx, owner: &str, repo: &str) -> (String, String) {
    let dir = db_rs::paths::harnesstap_dir(ctx);
    (
        format!("https://github.com/{owner}/{repo}.git"),
        format!("{dir}/cache/sources/{owner}/{repo}"),
    )
}

/// A clone that fails.
pub(super) fn unreachable(message: &str) -> Printed {
    fail(
        message,
        &["Check the URL, or sign in with ht github login if it's private."],
    )
}

fn not_a_package(primary: &str) -> Printed {
    thrown(&format!(
        "Source is not a skill package (detected: {primary}). Use a repo with skills/ or .agents/skills/ containing SKILL.md files."
    ))
}

/// [`checkout`] for a run that decides more before the checkout replaces the cache folder:
/// the staged checkout and its skills, or what the original throws (after the swap, as there).
/// Hands back on any link in the checkout (but its `.git`): such a run reads every skill folder.
pub(super) fn staged_checkout(
    ctx: &Ctx,
    owner: &str,
    repo: &str,
) -> Option<Result<(Staged, Vec<Skill>), Printed>> {
    let token = github_token(ctx);
    let (url, target) = source_paths(ctx, owner, repo);
    let staged = match stage(ctx, &url, &target, token.as_deref())? {
        Ok(staged) => staged,
        Err(message) => return Some(Err(unreachable(&message))),
    };
    let found = match has_link(staged.root(), 0) {
        Some(false) => classify(staged.root(), repo),
        _ => None,
    };
    match found {
        None => {
            staged.discard();
            None
        }
        Some(Err(primary)) => {
            staged.swap()?;
            Some(Err(not_a_package(primary)))
        }
        Some(Ok(skills)) => Some(Ok((staged, skills))),
    }
}

/// `plugin create <name> --from <source>` (`handlePluginCreateCommand`) past the name checks.
/// The database is opened first, as the original does, and removed by `scan::library` on a
/// hand-back. Then the option checks (`plugin_from_source::options`), an unrecognized source,
/// and with `--all` or `--skill` the import (`plugin_from_source::create`); without them and
/// no prompt, a clone that fails, a repository that is not a skill package and "No skills
/// selected". Handed back: a run that may prompt for the skills, a path and a Git URL.
pub(super) fn plugin_create_from(call: &ActionCall, ctx: &Ctx, json: bool) -> Option<Printed> {
    let opt = |key: &str| call.opts().get(key).filter(|v| !v.is_null());
    let flag = |key: &str| opt(key).is_some_and(truthy);
    if !ctx.answers(false) {
        return None;
    }
    let source = opt("from").and_then(Value::as_str)?;
    // `parseCommaSeparatedList(opts.skill)`.
    let skills = opt("skill")
        .and_then(Value::as_str)
        .is_some_and(|s| s.split(',').any(|e| !trim(e).is_empty()));
    let import = flag("all") || skills;
    let clone = import || flag("yes") || !wizard(ctx, json);
    super::scan::library(ctx, |db| {
        let options = match super::plugin_from_source::options(call)? {
            Ok(options) => options,
            Err(message) => return (!super::reworded(&message)).then(|| thrown(&message)),
        };
        let (owner, repo) = match super::init::github_source(ctx, source)? {
            Ok(pair) => pair,
            Err(out) => return (!super::reworded(&out.stderr)).then_some(out),
        };
        if import {
            let source = (source, owner, repo);
            return super::plugin_from_source::create(call, ctx, db, json, source, &options);
        }
        if !clone {
            return None;
        }
        Some(match checkout(ctx, owner, repo)? {
            Ok(_) => thrown("No skills selected. Pass --skill <names>, --all, or use the wizard."),
            Err(out) => out,
        })
    })
}

/// `classifyRepo(root).primary` when it is not `skill-package` (`Err`), else the skills
/// `discoverSkillPackage` finds. `root` is the staged checkout of `repo`, read before it
/// replaces the cache folder: `isPluginSourcePath` reads the folder's name.
fn classify(root: &str, repo: &str) -> Option<Result<Vec<Skill>, &'static str>> {
    let skills = discover(root, None)?;
    if !skills.is_empty() {
        return Some(Ok(skills));
    }
    // The layout checks below follow links out of the checkout, as the original does.
    if has_link(root, 0)? {
        return None;
    }
    let primary =
        if repo == "marketplace.json" || serializers_rs::scanner::has_plugin_source_layout(root) {
            "plugin-source"
        } else if fs::metadata(format!("{root}/apm.yml")).is_ok() {
            "project-config"
        } else if !harness_rs::scanner::detect_platforms(root).is_empty() {
            "harness-project"
        } else {
            "unknown"
        };
    Some(Err(primary))
}

/// Folders deeper than this hand back.
const MAX_DEPTH: usize = 64;
/// The same for [`discover`] when it follows links.
const MAX_LINKED_DEPTH: usize = 512;
/// How many entries [`discover`] reads in one checkout, hidden ones too, all its plugins
/// together. Each
/// 4 KiB of a `SKILL.md` counts as one more.
const MAX_STEPS: u64 = 100_000;

/// Whether the checkout (but its `.git`) holds a link; `None` past [`MAX_DEPTH`] or a folder
/// it cannot list.
fn has_link(dir: &str, depth: usize) -> Option<bool> {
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

/// `discoverSkillPackage`; `None` where the original throws (a folder it cannot list), reads
/// a name differently (not UTF-8, a lone surrogate), or follows a link (`statSync`,
/// `readFileSync`), which could lead out of the checkout: Rust never follows one, unless
/// `within` names the checkout. Then a link that stays inside it is followed and any other
/// counts as missing.
pub(super) fn discover(root: &str, within: Option<&Within>) -> Option<Vec<Skill>> {
    let mut found = Vec::new();
    for skill_root in SKILL_ROOTS {
        // `.agents` itself must not be a link either.
        if skill_root == ".agents/skills" && !is_dir(&format!("{root}/.agents"), within)? {
            continue;
        }
        let dir = format!("{root}/{skill_root}");
        if !is_dir(&dir, within)? {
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

/// `isDirectory` (`statSync`) of a path that is no link; `None` for a link without `within`.
fn is_dir(path: &str, within: Option<&Within>) -> Option<bool> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            let inside = real_within(path, &within?.real).is_some();
            // By the path itself: `realpath` may follow more links than a folder opens with.
            Some(inside && Path::new(path).is_dir())
        }
        Ok(m) => Some(m.is_dir()),
        Err(_) => Some(false),
    }
}

/// A checkout whose links are followed, and how much more of it may be read: links can lead
/// back to a folder above them.
pub(super) struct Within {
    /// The checkout's real path.
    pub(super) real: PathBuf,
    left: Cell<u64>,
}

impl Within {
    pub(super) fn new(real: PathBuf) -> Self {
        Within {
            real,
            left: Cell::new(MAX_STEPS),
        }
    }

    /// Counts `steps`; `None` once the checkout has used all of its own.
    fn spend(&self, steps: u64) -> Option<()> {
        self.left.set(self.left.get().checked_sub(steps)?);
        Some(())
    }
}

/// The real path of `path`, when that is inside `root` (itself a real path).
pub(super) fn real_within(path: &str, root: &Path) -> Option<PathBuf> {
    fs::canonicalize(path).ok().filter(|p| p.starts_with(root))
}

/// `readdirSync` without the dot entries, in libuv's byte order.
fn entries(dir: &str, within: Option<&Within>) -> Option<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir).ok()? {
        if let Some(within) = within {
            within.spend(1)?;
        }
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
    within: Option<&Within>,
) -> Option<()> {
    // A folder that links to one above it ends where the system stops following links.
    if depth > within.map_or(MAX_DEPTH, |_| MAX_LINKED_DEPTH) {
        return None;
    }
    if !is_dir(current, within)? {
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
fn read_skill_md(dir: &str, within: Option<&Within>) -> Option<Option<(String, String)>> {
    let path = format!("{dir}/SKILL.md");
    if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink())
        && real_within(&path, &within?.real).is_none()
    {
        return Some(None);
    }
    if let (Some(within), Ok(file)) = (within, fs::metadata(&path)) {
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
        // The `javascript` engine and what else the port does not reproduce.
        Err(frontmatter_rs::FrontmatterError::Unsupported(_)) => return None,
        Err(_) => fallback(&raw)?,
    };
    // A lone surrogate reads as U+FFFD here; the original keeps it.
    if name.contains('\u{FFFD}') || description.contains('\u{FFFD}') {
        return None;
    }
    let dir_name = dir.rsplit(['/', '\\']).next().unwrap_or("skill");
    let name = if name.is_empty() {
        dir_name.to_owned()
    } else {
        name
    };
    Some(Some((name, description)))
}

/// `parseSkillFrontmatterFallback`'s name and description. `None` when its UTF-16 slice
/// splits a character.
fn fallback(raw: &str) -> Option<(String, String)> {
    let (mut name, mut description) = (String::new(), String::new());
    if !raw.starts_with("---") {
        return Some((name, description));
    }
    let Some(end) = raw[3..].find("\n---").map(|i| i + 3) else {
        return Some((name, description));
    };
    // `raw.slice(4, end)`: past the first UTF-16 unit after `---`.
    let first = raw[3..].chars().next()?;
    if first.len_utf16() != 1 {
        return None;
    }
    let start = 3 + first.len_utf8();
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
    Some((name, description))
}

#[cfg(test)]
mod tests {
    use super::{discover, fallback, read_skill_md};

    #[test]
    fn a_javascript_frontmatter_hands_back() {
        let dir = std::env::temp_dir().join(format!("ht-add-js-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "---js\n{ name: 'x' }\n---\n").unwrap();
        assert!(read_skill_md(dir.to_str().unwrap(), None).is_none());
        std::fs::write(dir.join("SKILL.md"), "---\nname: x\n---\n").unwrap();
        assert!(read_skill_md(dir.to_str().unwrap(), None).is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_link_in_the_checkout_hands_back_without_being_followed() {
        let root = std::env::temp_dir().join(format!("ht-add-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let skill = root.join("skills/a");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(skill.join("SKILL.md"), "---\nname: a\n---\n").unwrap();
        let root_str = root.to_str().unwrap();
        assert_eq!(discover(root_str, None).map(|s| s.len()), Some(1));
        for (link, target) in [
            ("skills/out", "/etc"),
            ("skills/a/SKILL.md", "/etc/hostname"),
            ("skills/loop", "."),
        ] {
            let path = root.join(link);
            let _ = std::fs::remove_file(&path);
            std::os::unix::fs::symlink(target, &path).unwrap();
            assert!(discover(root_str, None).is_none(), "{link}");
            std::fs::remove_file(&path).unwrap();
            if link.ends_with("SKILL.md") {
                std::fs::write(&path, "---\nname: a\n---\n").unwrap();
            }
        }
        std::os::unix::fs::symlink("skills", root.join(".agents")).unwrap();
        assert!(discover(root_str, None).is_none(), ".agents");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_fallback_reads_flat_lines_like_the_original() {
        let raw = "---\nname: \"a: b\"\ndescription: x: y\n---\nbody";
        assert_eq!(fallback(raw), Some(("a: b".into(), "x: y".into())));
        assert_eq!(
            fallback("---\nname: \"\n---\n"),
            Some((String::new(), String::new()))
        );
        assert_eq!(fallback("---\u{1F600}name: a\n---\n"), None);
        assert_eq!(
            fallback("---é\nname: a\n---\n"),
            Some(("a".into(), String::new()))
        );
    }
}
