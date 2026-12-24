//! Where `add` and `plugin create --from` take skills from: `resolveRemoteSource`
//! (`src/services/source-resolver.ts`) and `resolveSkillPackageCheckout`
//! (`src/services/skill-package-resolve.ts`).
//!
//! A git source is cloned beside its cache folder and read there; it replaces the cache folder,
//! which installed links lead to, only once it holds skills that stay inside it. A link that
//! leads out of a skill's source is refused, as in a plugin source (ADR-028).

use std::fs;
use std::path::Path;

use db_rs::paths::posix_join;
use emit_rs::js::trim;

use super::add::{classify, unreachable};
use super::{Ctx, Printed, thrown};
use agent_rs::clone::{Refreshed, github_token, refresh, without_password};
use agent_rs::marketplace_refresh::folder_name;
use agent_rs::skill_discovery::{Skill, Within, real_within};

/// `ResolvedRemoteSource`.
#[derive(Debug, PartialEq)]
enum Source {
    Git {
        url: String,
        owner: String,
        repo: String,
        label: String,
    },
    Local {
        path: String,
        label: String,
    },
}

/// `GITHUB_SHORTHAND`.
fn shorthand(text: &str) -> Option<(&str, &str)> {
    let part = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    };
    text.split_once('/')
        .filter(|(owner, repo)| part(owner) && part(repo))
}

/// A local source: the path as given when it has no `..`, which a link may take elsewhere.
fn local(ctx: &Ctx, given: &str) -> Option<String> {
    if given.is_empty() {
        return None;
    }
    if !given.split('/').any(|part| part == "..") {
        return ctx.resolve(given).filter(|path| Path::new(path).exists());
    }
    let path = if given.starts_with('/') {
        given.to_owned()
    } else {
        format!("{}/{given}", ctx.resolve(".")?)
    };
    fs::canonicalize(path).ok()?.to_str().map(str::to_owned)
}

fn resolve(ctx: &Ctx, source: &str) -> Result<Source, String> {
    let trimmed = trim(source);
    if let Some(path) = local(ctx, trimmed) {
        let label = path.rsplit('/').next().unwrap_or_default().to_owned();
        if label.is_empty() {
            return Err(format!("Invalid source: {path}"));
        }
        return Ok(Source::Local { path, label });
    }
    let git = |owner: &str, repo: &str, label: String, url: String| {
        // They name the cache folder. The folders of a refresh end so.
        let reserved = [".incoming", ".previous"].iter().any(|e| repo.ends_with(e));
        if reserved || !folder_name(owner) || !folder_name(repo) {
            return Err(format!("Invalid source: {label}"));
        }
        Ok(Source::Git {
            url,
            owner: owner.to_owned(),
            repo: repo.to_owned(),
            label,
        })
    };
    if let Some((owner, repo)) = shorthand(trimmed) {
        let url = format!("https://github.com/{owner}/{repo}.git");
        return git(owner, repo, trimmed.to_owned(), url);
    }
    if ["git@", "http://", "https://"]
        .iter()
        .any(|scheme| trimmed.starts_with(scheme))
    {
        let trimmed = trimmed.trim_end_matches('/');
        let label = harness_rs::project_identity::project_name_from_url(&without_password(trimmed));
        let (owner, repo) = label.split_once('/').unwrap_or_default();
        if repo.split('/').any(|part| !folder_name(part)) {
            return Err(format!("Invalid source: {label}"));
        }
        // A repository in a group of a group has a cache folder of its own.
        let repo = repo.replace('/', "--");
        let url = if trimmed.ends_with(".git") {
            trimmed.to_owned()
        } else {
            format!("{trimmed}.git")
        };
        return git(owner, &repo, label.clone(), url);
    }
    Err(format!(
        "Unrecognized source \"{source}\". Use owner/repo, a Git URL, or a local path."
    ))
}

/// `ResolvedSkillPackage`.
pub(super) struct Package {
    /// The folder its skills are read from and installed links lead to.
    pub(super) root: String,
    /// Its label, the namespace of what it imports.
    pub(super) namespace: String,
    /// The clone URL, without credentials, and the commit.
    pub(super) git: Option<(String, String)>,
    pub(super) skills: Vec<Skill>,
}

impl Package {
    /// What an import records it came from.
    pub(super) fn origin_ref(&self) -> String {
        let sha = self.git.as_ref().map_or("local", |(_, sha)| sha);
        format!("{}@{sha}", self.namespace)
    }

    /// A bound on what is read of it, and the folder it stays in.
    pub(super) fn within(&self) -> Result<Within, String> {
        let real = fs::canonicalize(&self.root)
            .map_err(|_| format!("Couldn't read the folder {}.", self.root))?;
        Ok(Within::new(real))
    }
}

/// The skills of the folder `root`, named `name`, or why it has none to give.
fn read(root: &str, name: &str) -> Result<Vec<Skill>, String> {
    let unreadable = || {
        format!(
            "Couldn't read the skills of {name}: a folder cannot be listed, or they hold too many files."
        )
    };
    let real = fs::canonicalize(root).map_err(|_| unreadable())?;
    let within = Within::new(real);
    let skills = classify(root, name, &within)
        .ok_or_else(unreadable)?
        .map_err(|primary| {
            format!("Source is not a skill package (detected: {primary}). Use a repo with skills/ or .agents/skills/ containing SKILL.md files.")
        })?;
    for skill in &skills {
        let dir = posix_join(&[root, &skill.dir]);
        stays_inside(&dir, &skill.dir, &within, 0)?;
    }
    Ok(skills)
}

/// Folders deeper than this are refused.
const MAX_DEPTH: usize = 64;

/// Refuses a skill with a link that leads out of its source, or nowhere.
fn stays_inside(dir: &str, shown: &str, within: &Within, depth: usize) -> Result<(), String> {
    let unreadable = || format!("Couldn't read the folder {shown} of the source.");
    if depth > MAX_DEPTH {
        return Err(unreadable());
    }
    for entry in fs::read_dir(dir).map_err(|_| unreadable())? {
        within.spend(1).ok_or_else(unreadable)?;
        let entry = entry.map_err(|_| unreadable())?;
        let name = entry.file_name();
        let name = name.to_str().ok_or_else(unreadable)?;
        let (path, shown) = (format!("{dir}/{name}"), format!("{shown}/{name}"));
        let kind = entry.file_type().map_err(|_| unreadable())?;
        if kind.is_symlink() && real_within(&path, &within.real).is_none() {
            return Err(format!(
                "Refusing to read a skill that leads outside its source: {shown}"
            ));
        }
        if fs::metadata(&path).is_ok_and(|m| m.is_dir()) {
            stays_inside(&path, &shown, within, depth + 1)?;
        }
    }
    Ok(())
}

/// The skills `source` gives, with its checkout in place, or what the run ends with.
pub(super) fn open(ctx: &Ctx, source: &str) -> Result<Package, Printed> {
    let failed = |message: String| thrown(&message);
    match resolve(ctx, source).map_err(failed)? {
        Source::Local { path, label } => Ok(Package {
            skills: read(&path, &label).map_err(failed)?,
            root: path,
            namespace: label,
            git: None,
        }),
        Source::Git {
            url,
            owner,
            repo,
            label,
        } => {
            let dir = db_rs::paths::harnesstap_dir(ctx);
            let root = posix_join(&[&dir, "cache", "sources", &owner, &repo]);
            let token = github_token(ctx);
            let mut refused = None;
            let found = refresh(
                ctx,
                &url,
                &root,
                token.as_deref(),
                |staged, sha| match read(staged, &repo) {
                    Ok(skills) => Some((skills, sha.to_owned())),
                    Err(message) => {
                        refused = Some(message);
                        None
                    }
                },
            );
            match found {
                Some(Refreshed::Done((skills, sha))) => Ok(Package {
                    root,
                    namespace: label,
                    git: Some((without_password(&url), sha)),
                    skills,
                }),
                Some(Refreshed::Failed(message)) => Err(unreachable(&message)),
                None => Err(failed(refused.unwrap_or_else(|| {
                    format!("Couldn't replace the cached checkout {root}.")
                }))),
            }
        }
    }
}

/// Copies the folder `from`, which stays in `within`, into `to`, over what is there. A link is
/// copied as what it leads to, and nothing is written through a link found in `to`.
pub(super) fn copy(from: &str, to: &Path, within: &Within, depth: usize) -> Result<(), String> {
    let unreadable = || format!("Couldn't read the folder {from}.");
    let unwritten = |path: &Path| format!("Couldn't write {}.", path.display());
    if depth > MAX_DEPTH {
        return Err(unreadable());
    }
    let unlink = |path: &Path| match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => fs::remove_file(path).map_err(|_| unwritten(path)),
        _ => Ok(()),
    };
    unlink(to)?;
    fs::create_dir_all(to).map_err(|_| unwritten(to))?;
    for entry in fs::read_dir(from).map_err(|_| unreadable())? {
        within.spend(1).ok_or_else(unreadable)?;
        let name = entry.map_err(|_| unreadable())?.file_name();
        let path = posix_join(&[from, name.to_str().ok_or_else(unreadable)?]);
        // Checked again: the source may have changed since it was read.
        let real = real_within(&path, &within.real).ok_or_else(|| {
            format!("Refusing to read a skill that leads outside its source: {path}")
        })?;
        let target = to.join(&name);
        if real.is_dir() {
            copy(&path, &target, within, depth + 1)?;
        } else if real.is_file() {
            unlink(&target)?;
            fs::copy(&real, &target).map_err(|_| unwritten(&target))?;
        }
    }
    Ok(())
}
