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

use std::fs;

use agent_rs::clone::{Refreshed, Staged, github_token, refresh, stage};
use agent_rs::skill_discovery::{Skill, discover, has_link};
use emit_rs::js::{trim, truthy};
use serde_json::{Value, json};
use ui_rs::{Token, render_subheader};

use super::resource::wizard;
use super::{Ctx, Printed, fail, print_json, theme, thrown};
use crate::commander::ActionCall;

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
    let token = github_token(ctx)?;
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
fn unreachable(message: &str) -> Printed {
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
    let token = github_token(ctx)?;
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
