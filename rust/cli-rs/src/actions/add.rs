//! `add <source>` (`handleAddCommand` in `src/cli/commands/init.ts`): the source
//! (`skill_source`), `--list`, then what the options leave out, asked on a terminal
//! (`src/services/wizards/add-package.ts`), and the install (`add_install`). Also what both
//! that and `plugin create --from` read of a source: `classifyRepo`
//! (`src/services/repo-profile.ts`) and `discoverSkillPackage`
//! (`src/services/skill-discovery.ts`).

use std::fs;

use agent_rs::clone::without_user;
use agent_rs::skill_discovery::{Skill, Within, discover};
use apm_rs::targets::assert_supported_harness_targets;
use collate_rs::locale_compare;
use emit_rs::js::{trim, truthy};
use models_rs::harness::{get_harness_preference, normalize_registered_harnesses};
use serde_json::{Value, json};
use ui_rs::{Token, render_subheader};

use super::add_install::{Request, install};
use super::mcp::{undriven, undriven_lines};
use super::prompt::{Asked, confirm, left, multi_select, select, text, text_or};
use super::resource::wizard;
use super::skill_source::{self, Package};
use super::{Ctx, Noted, Printed, fail, print_json, theme, thrown};
use crate::commander::ActionCall;

/// `parseCommaSeparatedList` of an option.
pub(super) fn list(call: &ActionCall, key: &str) -> Option<Vec<String>> {
    let text = call.opts().get(key).and_then(Value::as_str)?;
    let items: Vec<String> = text
        .split(',')
        .map(|e| trim(e).to_owned())
        .filter(|e| !e.is_empty())
        .collect();
    (!items.is_empty()).then_some(items)
}

/// `--project`'s folder (`.` without one).
pub(super) fn project(call: &ActionCall) -> Option<String> {
    match call.opts().get("project") {
        Some(Value::String(path)) => Some(path.clone()),
        Some(Value::Bool(true)) => Some(".".into()),
        _ => None,
    }
}

/// `add <source>` past its option checks.
pub(super) fn add(call: &ActionCall, ctx: &Ctx, source: &str, json: bool) -> Option<Printed> {
    let flag = |key| call.opts().get(key).is_some_and(truthy);
    let opt = |key: &str| call.opts().get(key).and_then(Value::as_str);
    let mut request = Request {
        source: without_user(source),
        names: list(call, "skill"),
        all: flag("all"),
        global: flag("global"),
        project: project(call),
        harnesses: list(call, "harness"),
        copy: opt("method") == Some("copy"),
        create: opt("createPlugin").map(str::to_owned),
        plugin: opt("plugin").map(str::to_owned),
        dry_run: flag("dryRun"),
    };
    let scoped = request.global || request.project.is_some();
    let named = request.all || request.names.is_some();
    let settled = flag("list") || flag("yes") || (scoped && named);
    let asks = !settled && wizard(ctx, json);
    if !ctx.answers(!json) || (asks && !ctx.host.prompts()) {
        return None;
    }
    let package = match skill_source::open(ctx, source) {
        Ok(package) => package,
        Err(out) => return Some(out),
    };
    if flag("list") {
        return Some(listed(&request.source, &package, json));
    }
    super::scan::library(ctx, |db| {
        if request.global && request.project.is_some() {
            return Some(thrown("Pass only one of --global or --project."));
        }
        let harnesses = request.harnesses.as_deref();
        if let Some(Err(e)) = harnesses.map(assert_supported_harness_targets) {
            return Some(thrown(e.message()));
        }
        let model = super::harness::ctx(db, ctx);
        if asks {
            match ask(ctx, &model, &package, &mut request)? {
                Ok(()) => {}
                Err(out) => return Some(out),
            }
        } else if !scoped {
            return Some(thrown("Scope required. Pass --global or --project."));
        }
        Some(
            install(ctx, db, &package, &request, json)
                .unwrap_or_else(|e| thrown(&undriven_lines(&e))),
        )
    })
}

/// `buildSkillChoices`: the skills by category, then by name, as a list shows them.
pub(super) fn choices(skills: &[Skill]) -> Vec<(String, &Skill)> {
    let category = |skill: &Skill| match skill.category.as_str() {
        "" => "general".to_owned(),
        category => category.to_owned(),
    };
    let mut sorted: Vec<&Skill> = skills.iter().collect();
    sorted.sort_by(|a, b| {
        locale_compare(&category(a), &category(b)).then_with(|| locale_compare(&a.name, &b.name))
    });
    sorted
        .into_iter()
        .map(|skill| (format!("[{}] {}", category(skill), skill.name), skill))
        .collect()
}

/// Takes the answer of a question, or ends the run of someone who left it.
macro_rules! answer {
    ($asked:expr) => {
        match $asked? {
            Asked::Answer(answer) => answer,
            Asked::Left => return Some(Err(left())),
        }
    };
}

/// The names of the skills to take, or that it is all of them.
type Picked = (Option<Vec<String>>, bool);

/// Asks which skills to take.
pub(super) fn ask_skills(
    ctx: &Ctx,
    message: &str,
    skills: &[Skill],
    checked: impl Fn(&Skill) -> bool,
) -> Option<Result<Picked, Printed>> {
    let choices = choices(skills);
    let labels: Vec<String> = choices.iter().map(|(label, _)| label.clone()).collect();
    let checked: Vec<usize> = (0..choices.len())
        .filter(|i| checked(choices[*i].1))
        .collect();
    let picked = answer!(multi_select(ctx, message, &labels, &checked));
    Some(match picked.len() {
        0 => Err(thrown("No skills selected.")),
        n if n == skills.len() => Ok((None, true)),
        _ => {
            let names = picked.iter().map(|i| choices[*i].1.name.clone());
            Ok((Some(names.collect()), false))
        }
    })
}

/// `runAddPackageWizard` on a terminal: fills in what `request` leaves out.
fn ask(
    ctx: &Ctx,
    model: &models_rs::Ctx,
    package: &Package,
    request: &mut Request,
) -> Option<Result<(), Printed>> {
    if !request.all && request.names.is_none() {
        let message = "Which skills do you want to install?";
        match ask_skills(ctx, message, &package.skills, |_| true)? {
            Ok((names, all)) => (request.names, request.all) = (names, all),
            Err(out) => return Some(Err(out)),
        }
    }
    if request.harnesses.is_none() {
        let platforms = platforms_rs::get_all_platforms();
        let registered = get_harness_preference(model)
            .noted()?
            .map(|p| normalize_registered_harnesses(&p.registered_harnesses))
            .unwrap_or_default();
        let labels: Vec<String> = platforms
            .iter()
            .map(|p| format!("{} ({})", p.name, p.id))
            .collect();
        let checked: Vec<usize> = (0..platforms.len())
            .filter(|i| registered.iter().any(|id| id == platforms[*i].id))
            .collect();
        let message = "Which harnesses should receive the installed skills?";
        let picked = answer!(multi_select(ctx, message, &labels, &checked));
        let picked: Vec<String> = picked.iter().map(|i| platforms[*i].id.to_owned()).collect();
        request.harnesses = (!picked.is_empty()).then_some(picked);
    }
    if !request.global && request.project.is_none() {
        let choices = ["Global (user home)", "Project directory"].map(str::to_owned);
        let scope = answer!(select(ctx, "Where should skills be installed?", &choices));
        request.global = scope == 0;
        if !request.global {
            request.project = Some(answer!(text_or(ctx, "Project directory", ".")));
        }
    }
    let named = |name: &Option<String>| name.as_deref().is_some_and(|n| !n.is_empty());
    if !named(&request.create) && !named(&request.plugin) {
        let choices =
            ["Skip", "Create a new plugin", "Add to an existing plugin"].map(str::to_owned);
        match answer!(select(ctx, "Attach skills to a plugin?", &choices)) {
            0 => {}
            1 => {
                let mut name = String::new();
                for c in package.namespace.chars() {
                    match c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                        true => name.push(c),
                        false if name.ends_with('-') => {}
                        false => name.push('-'),
                    }
                }
                let default = name.trim_matches('-');
                request.create = Some(answer!(text_or(ctx, "New plugin name", default)));
            }
            _ => {
                let plugins = plugin_model_rs::list_plugins(model).noted()?;
                request.plugin = Some(if plugins.is_empty() {
                    answer!(text(ctx, "Existing plugin name"))
                } else {
                    let labels: Vec<String> = plugins
                        .iter()
                        .map(|p| format!("{}@{}", p.name, p.version))
                        .collect();
                    plugins[answer!(select(ctx, "Which plugin?", &labels))]
                        .name
                        .clone()
                });
            }
        }
    }
    if !answer!(confirm(ctx, "Proceed with installation?", true)) {
        let mut out = Printed::styled();
        out.warn("Installation cancelled.");
        return Some(Err(out));
    }
    Some(Ok(()))
}

/// `add <source> --list`.
fn listed(source: &str, package: &Package, json: bool) -> Printed {
    let skills = &package.skills;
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
        return print_json(&json!({
            "source": source,
            "namespace": package.namespace,
            "primary": "skill-package",
            "skills": skills,
        }));
    }
    let theme = theme();
    let mut out = Printed::ui();
    out.log(&render_subheader(&theme, "DISCOVERED SKILLS"));
    out.log("");
    for skill in skills {
        out.log(&format!(
            "  {} {}",
            theme.style(Token::Accent, &undriven(&skill.name)),
            theme.style(Token::Muted, &format!("[{}]", undriven(&skill.category)))
        ));
        let description = trim(&skill.description);
        if !description.is_empty() {
            out.info(&format!("    {}", undriven_lines(description)));
        }
    }
    out
}

/// A clone that fails.
pub(super) fn unreachable(message: &str) -> Printed {
    fail(
        message,
        &["Check the URL, or sign in with ht github login if it's private."],
    )
}

/// `classifyRepo(root).primary` when it is not `skill-package` (`Err`), else the skills
/// `discoverSkillPackage` finds. `name` is the folder's once in place: `isPluginSourcePath`
/// reads it. `None` as [`discover`].
pub(super) fn classify(
    root: &str,
    name: &str,
    within: &Within,
) -> Option<Result<Vec<Skill>, &'static str>> {
    let skills = discover(root, within)?;
    if !skills.is_empty() {
        return Some(Ok(skills));
    }
    let primary =
        if name == "marketplace.json" || serializers_rs::scanner::has_plugin_source_layout(root) {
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
