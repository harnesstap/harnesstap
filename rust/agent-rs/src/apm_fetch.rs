//! The git packages of `dependencies.apm` (`resolveAndFetchApmGitDependency` in
//! `src/services/apm-git-resolve.ts`), kept in `cache/packages/git/<url digest>/<commit>`, and the
//! scan of a plugin folder.

use apm_rs::dependencies::ParsedApmDependency;
use apm_rs::git_resolve::{
    ApmGitResolution, CommandResult, Git, ResolveOptions, is_full_sha, resolve_apm_git_dependency,
};
use db_rs::paths::{Env, posix_join};
use emit_rs::js::trim;
use lockfile_rs::Lockfile;
use models_rs::Ctx as Model;
use models_rs::package_cache_entry::{PackageCacheInput, upsert_package_cache_entry};
use models_rs::resource::UpsertResourceInput;

use crate::{git, resource_sync};

/// git for the resolver, which only lists refs.
struct Remote<'a>(&'a dyn Env);

impl Git for Remote<'_> {
    fn authorized_remote(&mut self, url: &str) -> String {
        url.to_owned()
    }

    fn run(&mut self, args: &[String]) -> CommandResult {
        let output = match args {
            [list, tags, url] if list == "ls-remote" && tags == "--tags" => {
                git::ls_remote_tags(self.0, url)
            }
            [list, url, refs @ ..] if list == "ls-remote" => git::ls_remote_refs(self.0, url, refs),
            _ => git::Output::failed("git was asked for something else than the refs"),
        };
        CommandResult {
            stdout: output.stdout,
            stderr: output.stderr,
            exit_code: i32::from(!output.ok),
        }
    }
}

/// The package `dependency` names, resolved (from `lock` unless `update`) and checked out: what
/// it resolved to and the checkout's folder.
pub fn fetch(
    env: &dyn Env,
    mctx: &Model,
    dependency: &ParsedApmDependency,
    dir: &str,
    update: bool,
    lock: Option<&Lockfile>,
) -> Result<(ApmGitResolution, String), String> {
    let options = ResolveOptions {
        update,
        lock: lock.map(|lock| lock.plugins.as_slice()),
    };
    let now = mctx.clock.now_iso();
    let resolution = resolve_apm_git_dependency(dependency, options, &mut Remote(env), &now)
        .map_err(|e| e.message)?;
    // It names a folder.
    if !is_full_sha(&resolution.commit) {
        return Err(format!(
            "Could not resolve {} to a commit",
            git::shown(&resolution.clone_url)
        ));
    }
    let commit = resolution.commit.to_lowercase();
    let digest = fs_layer_rs::hash::sha256_hex(resolution.repo_url.as_bytes());
    let relative = posix_join(&["cache/packages/git", &digest, &commit]);
    let target = posix_join(&[dir, &relative]);
    let held = !git::link_below(dir, &target) && {
        let head = git::in_dir(env, &target, &["rev-parse", "HEAD"]);
        head.ok && trim(&head.stdout) == commit
            // Not the answer of a repository above the folder.
            && std::path::Path::new(&posix_join(&[&target, ".git"])).exists()
    };
    if !held {
        git::stage(env, &resolution.clone_url, Some(&commit), dir, &target)?.swap()?;
    }
    upsert_package_cache_entry(
        mctx,
        &PackageCacheInput {
            kind: "apm_git",
            origin_ref: &resolution.clone_url,
            resolved_key: &commit,
            relative_path: &relative,
            ..Default::default()
        },
    )?;
    Ok((resolution, target))
}

/// What `scanPluginSource` finds in a plugin folder.
pub struct Scanned {
    pub name: Option<String>,
    pub version: Option<String>,
    pub resources: Vec<UpsertResourceInput>,
}

/// The plugin in the folder `root`, read and not stored.
pub fn scan(mctx: &Model, root: &str) -> Result<Scanned, String> {
    let scans = resource_sync::scan(mctx, root)?;
    let first = scans
        .first()
        .ok_or_else(|| format!("No supported plugin resources found in {root}"))?;
    let text = |key: &str| {
        let value = first[key].as_str().filter(|s| !s.is_empty());
        value.map(str::to_owned)
    };
    Ok(Scanned {
        name: text("plugin_name"),
        version: text("plugin_version"),
        resources: serializers_rs::scan_persist::scanned_resources(first)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boot::{model, open_library};
    use crate::git::tests::{commit, repository};
    use crate::test_support::Home;

    fn dependency(url: &str, reference: Option<&str>) -> ParsedApmDependency {
        let spec = match reference {
            Some(reference) => serde_json::json!({ "git": url, "ref": reference }),
            None => serde_json::json!({ "git": url }),
        };
        apm_rs::dependencies::parse_apm_dependency_entry(&spec).unwrap()
    }

    #[test]
    fn a_package_is_checked_out_at_its_commit_and_kept() {
        let home = Home::new("apm-fetch");
        let repo = home.at("pkg");
        let first = repository(&repo, &[("SKILL.md", "one")]);
        let url = format!("file://{}", repo.display());
        let dir = home.dot().to_string_lossy().into_owned();
        home.with(&Default::default(), |ctx| {
            let db = open_library(ctx.env).unwrap();
            let mctx = model(&db, ctx.env);
            let get = |reference: Option<&str>| {
                fetch(
                    ctx.env,
                    &mctx,
                    &dependency(&url, reference),
                    &dir,
                    false,
                    None,
                )
            };
            let read = |root: &str| std::fs::read_to_string(format!("{root}/SKILL.md")).unwrap();

            let (resolution, root) = get(None).unwrap();
            assert_eq!(resolution.commit, first);
            assert!(root.ends_with(&first));
            let second = commit(&repo, &[("SKILL.md", "two")]);
            let (resolution, newer) = get(Some("main")).unwrap();
            assert_eq!(resolution.commit, second);
            assert_eq!((read(&root), read(&newer)), ("one".into(), "two".into()));

            // A branch that is named like a commit does not stand for it.
            git::tests::run(&repo, &["branch", &first, &second]);
            assert_eq!(get(Some(&first)).unwrap().0.commit, first);

            assert!(get(Some("no-such-branch")).is_err());
            assert!(get(Some("--upload-pack=x")).is_err());
        });
    }
}
