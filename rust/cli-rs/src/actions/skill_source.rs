//! Where `add` and `plugin create --from` take skills from: `resolveRemoteSource`
//! (`src/services/source-resolver.ts`) and `resolveSkillPackageCheckout`
//! (`src/services/skill-package-resolve.ts`).
//!
//! A git source is cloned beside its cache folder and read there. It replaces the cache folder,
//! which installed links lead to, only when a run installs or imports skills that stay inside
//! it. A link that leads out of a skill's source is refused, as in a plugin source (ADR-028).

use std::fs;
use std::path::Path;
use std::time::SystemTime;

use agent_rs::clone::{Staged, github_token, stage, without_user};
use agent_rs::marketplace_refresh::folder_name;
use agent_rs::skill_discovery::{Skill, Within, real_within};
use db_rs::paths::posix_join;
use emit_rs::js::trim;

use super::add::{classify, unreachable};
use super::mcp::undriven_lines;
use super::{Ctx, Noted, Printed, thrown};

/// `ResolvedRemoteSource`.
#[derive(Debug, PartialEq)]
enum Source {
    Git {
        url: String,
        /// Its folder in the cache.
        folder: String,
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
    let path = if os_rs::is_absolute(given) {
        given.to_owned()
    } else {
        format!("{}/{given}", ctx.resolve(".")?)
    };
    os_rs::canonicalize(path)
        .noted()?
        .to_str()
        .map(str::to_owned)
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
    if let Some((owner, repo)) = shorthand(trimmed) {
        let url = format!("https://github.com/{owner}/{repo}.git");
        return remote("github.com", trimmed, url);
    }
    let trimmed = trimmed.trim_end_matches('/');
    let url = match trimmed.ends_with(".git") {
        true => trimmed.to_owned(),
        false => format!("{trimmed}.git"),
    };
    let invalid = || format!("Invalid source: {}", without_user(trimmed));
    if let Some((host, path)) = trimmed
        .strip_prefix("git@")
        .and_then(|rest| rest.split_once(':'))
    {
        return remote(host, path, url);
    }
    if ["http://", "https://"]
        .iter()
        .any(|s| trimmed.starts_with(s))
    {
        let parsed = url::Url::parse(trimmed).map_err(|_| invalid())?;
        if parsed.query().is_some() || parsed.fragment().is_some() {
            return Err(invalid());
        }
        let host = parsed.host_str().unwrap_or_default();
        let host = match parsed.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        };
        return remote(&host, parsed.path(), url);
    }
    Err(format!(
        "Unrecognized source \"{}\". Use owner/repo, a Git URL, or a local path.",
        without_user(source)
    ))
}

/// The repository `path` of `host`. One of GitHub is known as `owner/repo`; the name and the
/// cache folder of any other say the host, so that no two repositories share them.
fn remote(host: &str, path: &str, url: String) -> Result<Source, String> {
    let path = path.trim_start_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let parts: Vec<&str> = path.split('/').collect();
    let github = matches!(host, "github.com" | "www.github.com");
    let host_name = |b: u8| b.is_ascii_alphanumeric() || b".-_:[]".contains(&b);
    // The folders of a refresh end so.
    let reserved = [".incoming", ".previous"].iter().any(|e| path.ends_with(e));
    if reserved
        || host.is_empty()
        || !host.bytes().all(host_name)
        || !parts.iter().all(|part| folder_name(part))
        || (github && parts.len() != 2)
    {
        return Err(format!("Invalid source: {}", without_user(&url)));
    }
    let (folder, label) = if github {
        (path.to_owned(), path.to_owned())
    } else {
        let name = path.replace('%', "%25").replace('/', "%2F");
        (format!("@{host}/{name}"), format!("{host}/{path}"))
    };
    Ok(Source::Git { url, folder, label })
}

/// `ResolvedSkillPackage`.
pub(super) struct Package {
    /// The folder installed links lead to.
    pub(super) root: String,
    /// Its label, the namespace of what it imports.
    pub(super) namespace: String,
    /// The clone URL, without credentials, and the checkout.
    pub(super) git: Option<(String, Checkout)>,
    pub(super) skills: Vec<Skill>,
}

/// A checkout beside its cache folder. Dropped without [`Package::place`], it is taken away.
pub(super) struct Checkout {
    staged: Staged,
    /// What tells its folder from one another run makes at the same path.
    made: Option<((u64, u64), SystemTime)>,
}

impl Checkout {
    fn identity(&self) -> Option<((u64, u64), SystemTime)> {
        let folder = fs::symlink_metadata(self.staged.root()).noted()?;
        let entry = os_rs::identity(self.staged.root())?;
        Some((entry, folder.created().noted()?))
    }

    fn is_own(&self) -> bool {
        self.made.is_some() && self.identity() == self.made
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        if self.is_own() {
            self.staged.discard();
        }
    }
}

impl Package {
    /// The package as the import reads it.
    pub(super) fn to_import(&self) -> agent_rs::skill_package::Package<'_> {
        let git = self.git.as_ref();
        agent_rs::skill_package::Package {
            read_from: git.map_or(&self.root, |(_, checkout)| checkout.staged.root()),
            root: self.root.clone(),
            git_url: git.map(|(url, _)| url.clone()),
            sha: git.map(|(_, checkout)| checkout.staged.sha.as_str()),
        }
    }

    /// Puts the checkout in the cache folder, which skills installed before lead to: only for a
    /// run that installs or imports.
    pub(super) fn place(&self) -> Result<(), String> {
        let Some((_, checkout)) = &self.git else {
            return Ok(());
        };
        if !checkout.is_own() {
            return Err("Another run took over the checkout. Try again.".into());
        }
        let placed = checkout.staged.swap();
        placed.ok_or_else(|| format!("Couldn't replace the cached checkout {}.", self.root))
    }

    /// A bound on what is read of it, and the folder it stays in. Once in place.
    pub(super) fn within(&self) -> Result<Within, String> {
        let real = os_rs::canonicalize(&self.root)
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
    let real = os_rs::canonicalize(root).map_err(|_| unreadable())?;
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

/// The skills `source` gives, or what the run ends with.
pub(super) fn open(ctx: &Ctx, source: &str) -> Result<Package, Printed> {
    // A message may hold a name of the source.
    let failed = |message: String| thrown(&undriven_lines(&message));
    let (url, folder, label) = match resolve(ctx, source).map_err(failed)? {
        Source::Local { path, label } => {
            return Ok(Package {
                skills: read(&path, &label).map_err(failed)?,
                root: path,
                namespace: label,
                git: None,
            });
        }
        Source::Git { url, folder, label } => (url, folder, label),
    };
    let dir = db_rs::paths::harnesstap_dir(ctx);
    let root = posix_join(&[&dir, "cache", "sources", &folder]);
    let token = github_token(ctx);
    let shown = without_user(&url);
    let staged = stage(ctx, &url, &root, token.as_deref())
        .ok_or_else(|| format!("Couldn't make the folder of the checkout {root}."))
        .map_err(failed)?
        .map_err(|_| unreachable(&format!("Couldn't reach {shown}.")))?;
    let mut checkout = Checkout { staged, made: None };
    checkout.made = checkout.identity();
    let name = label.rsplit('/').next().unwrap_or_default();
    Ok(Package {
        skills: read(checkout.staged.root(), name).map_err(failed)?,
        root,
        namespace: label,
        git: Some((shown, checkout)),
    })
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
