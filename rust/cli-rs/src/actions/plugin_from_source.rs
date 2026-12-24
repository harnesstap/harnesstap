//! `plugin create <name> --from <owner/repo>` with `--all` or `--skill`
//! (`handlePluginCreateCommand` in `src/cli/commands/plugin.ts`, then `createPluginFromSource`
//! in `src/services/plugin-from-source.ts`): `resolveSelectedSkills`, `--dry-run`,
//! `resolvePluginForConflict` (create, `merge` and `replace`), `importSkillPackage`,
//! `attachSkillsToPlugin`, and with `--install` the links, the install record and
//! `installed_skill_names`, all on `add_install`'s helpers.
//!
//! The original clones twice (the handler, then `createPluginFromSource`); Rust clones once and
//! decides on the staged checkout, before it replaces the cache folder. Where the original
//! throws after a write (an import that fails leaves the plugin row; no harness target leaves
//! the plugin, the import and the attachments), Rust commits the same rows and prints the error.
//!
//! Handed back before the clone: `--exclude-category`, `--install --method copy`, a locale
//! `localeCompare` follows, human output in color, and `--interactive` where it may prompt.
//! After it, before any write: what `add_install` hands back (a link in the checkout, a
//! frontmatter or a category it does not read, a link path it would not make), a message
//! `failCaught` rewords, and a plugin `getPlugin` does not find again.

use agent_rs::clone::Staged;
use agent_rs::skill_discovery::Skill;
use emit_rs::js::{trim, truthy};
use plugin_model_rs::composition::{AddAttachment, add_plugin_attachment};
use plugin_model_rs::{
    CreatePluginInput, create_plugin, delete_plugin, get_plugin, get_plugin_by_name,
    get_plugin_resources,
};
use serde_json::{Value, json};
use ui_rs::Token;

use apm_rs::targets::assert_supported_harness_targets;
use db_rs::connection::Db;

use super::add::{root_locale, staged_checkout};
use super::add_install::{
    Held, make_links, plan_install, raise, read_import, record_install, select,
};
use super::audit::count;
use super::pack::shell_quote;
use super::resource::wizard;
use super::{Ctx, Printed, print_json, reworded, theme, thrown};
use crate::commander::ActionCall;

/// `PluginSourceConflictPolicy`.
#[derive(Clone, Copy, PartialEq)]
enum Policy {
    Cancel,
    Merge,
    Overwrite,
}

/// The options `handlePluginCreateCommand` checks before it resolves the source.
pub(super) struct Options<'a> {
    install: bool,
    /// `--project`'s folder (`.` without one).
    project: Option<&'a str>,
    copy: bool,
    policy: Option<Policy>,
    harnesses: Option<Vec<String>>,
}

/// `parseCommaSeparatedList`; `None` for a value that is not a string.
fn list(call: &ActionCall, key: &str) -> Option<Option<Vec<String>>> {
    match call.opts().get(key).filter(|v| !v.is_null()) {
        None => Some(None),
        Some(Value::String(s)) => {
            let items: Vec<String> = s
                .split(',')
                .map(|e| trim(e).to_owned())
                .filter(|e| !e.is_empty())
                .collect();
            Some((!items.is_empty()).then_some(items))
        }
        Some(_) => None,
    }
}

/// The checks of `--install`, the scope, `--method`, `--on-conflict` and `--harness`, in the
/// original's order: the options, or the message thrown.
pub(super) fn options(call: &ActionCall) -> Option<Result<Options<'_>, String>> {
    let opt = |key: &str| call.opts().get(key).filter(|v| !v.is_null());
    let flag = |key: &str| opt(key).is_some_and(truthy);
    let install = flag("install");
    let global = flag("global");
    let project = match opt("project") {
        None => None,
        Some(Value::String(p)) => Some(p.as_str()),
        Some(Value::Bool(true)) => Some("."),
        Some(_) => return None,
    };
    if install && !global && project.is_none() {
        return Some(Err(
            "Pass --global or --project when using --install.".into()
        ));
    }
    if global && project.is_some() {
        return Some(Err("Pass only one of --global or --project.".into()));
    }
    let copy = match opt("method") {
        None => false,
        Some(Value::String(m)) => match m.as_str() {
            "copy" => true,
            "symlink" | "" => false,
            _ => {
                return Some(Err(format!(
                    "Invalid --method value: {m}. Use symlink or copy."
                )));
            }
        },
        Some(_) => return None,
    };
    // `parsePluginSourceConflictPolicy`: `parseOnConflict` with merge, its aliases, then
    // `toPluginImportOnConflict`.
    let policy = match opt("onConflict") {
        None => None,
        Some(Value::String(v)) => match v.as_str() {
            "" => None,
            "replace" | "overwrite" => Some(Policy::Overwrite),
            "skip" | "ignore" | "prompt" | "cancel" | "fail" => Some(Policy::Cancel),
            "merge" => Some(Policy::Merge),
            _ => {
                return Some(Err(format!(
                    "Invalid --on-conflict value: {v}. Use replace, skip, prompt, cancel or merge."
                )));
            }
        },
        Some(_) => return None,
    };
    let harnesses = list(call, "harness")?;
    if let Some(Err(e)) = harnesses.as_deref().map(assert_supported_harness_targets) {
        return Some(Err(e.message().to_owned()));
    }
    Some(Ok(Options {
        install,
        project,
        copy,
        policy,
        harnesses,
    }))
}

/// `createPluginFromSource` of `owner/repo` with `--all` or `--skill`, on the opened library.
pub(super) fn create(
    call: &ActionCall,
    ctx: &Ctx,
    db: &Db,
    json: bool,
    (source, owner, repo): (&str, &str, &str),
    options: &Options,
) -> Option<Printed> {
    let opt = |key: &str| call.opts().get(key).filter(|v| !v.is_null());
    let flag = |key: &str| opt(key).is_some_and(truthy);
    let excluded = match opt("excludeCategory") {
        None => false,
        Some(Value::Array(a)) => !a.is_empty(),
        Some(_) => true,
    };
    if excluded
        || (options.install && options.copy)
        || !root_locale(ctx)
        || (!json && !ctx.answers(true))
        || (flag("interactive") && !flag("yes") && wizard(ctx, json))
    {
        return None;
    }
    let (staged, skills) = match staged_checkout(ctx, owner, repo)? {
        Ok(found) => found,
        Err(out) => return Some(out),
    };
    let printed = decide(
        call,
        ctx,
        db,
        json,
        (source, owner, repo),
        options,
        &staged,
        &skills,
    );
    if printed.is_none() {
        staged.discard();
    }
    printed
}

/// [`create`] on the staged checkout: the checkout replaces the cache folder only once the run
/// answers.
#[allow(clippy::too_many_arguments)]
fn decide(
    call: &ActionCall,
    ctx: &Ctx,
    db: &Db,
    json: bool,
    (source, owner, repo): (&str, &str, &str),
    options: &Options,
    staged: &Staged,
    skills: &[Skill],
) -> Option<Printed> {
    let opt = |key: &str| call.opts().get(key).filter(|v| !v.is_null());
    let flag = |key: &str| opt(key).is_some_and(truthy);
    let text = |key: &str| opt(key).and_then(Value::as_str);
    let done = |out: Printed| staged.swap().map(|()| out);
    let name = trim(call.args.first().and_then(Value::as_str)?);
    let version = text("version")?;
    let mut tags: Vec<String> = text("tags")
        .map(|t| {
            t.split(',')
                .map(trim)
                .filter(|t| !t.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if flag("profile") {
        tags.push("profile".into());
    }
    let description = text("description");
    let namespace = trim(source);

    let selected = match select(skills, list(call, "skill")?.as_deref(), flag("all")) {
        Ok(selected) => selected,
        Err(message) => return raise(&message).and_then(done),
    };
    let names: Vec<&str> = selected.iter().map(|s| s.name.as_str()).collect();
    let discovered: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
    let model = super::harness::ctx(db, ctx);
    let existing = get_plugin_by_name(&model, name, Some(version)).ok()?;
    let policy = options.policy.unwrap_or(Policy::Cancel);
    let conflict = match (&existing, policy) {
        (None, _) => "create",
        (Some(_), Policy::Merge) => "merge",
        (Some(_), Policy::Overwrite) => "overwrite",
        (Some(_), Policy::Cancel) => {
            return raise(&format!(
                "A plugin named \"{name}\" already exists. Use --on-conflict replace to replace it."
            ))
            .and_then(done);
        }
    };
    let accent = |text: &str| theme().style(Token::Accent, text);

    if flag("dryRun") {
        let (shown, shown_version) = existing
            .as_ref()
            .map_or((name, version), |p| (p.name.as_str(), p.version.as_str()));
        let installed: &[&str] = if options.install { &names } else { &[] };
        if json {
            return done(print_json(&json!({
                "plugin": shown,
                "version": shown_version,
                "source": source,
                "namespace": namespace,
                "discovered": discovered,
                "attached": names,
                "installed": installed,
                "conflict_policy": conflict,
                "snapshot_id": "",
            })));
        }
        let mut out = Printed::ui();
        out.success(&format!(
            "Dry run → would configure plugin {} with {} from {namespace}",
            accent(&format!("{shown}@{shown_version}")),
            count(names.len(), "skill")
        ));
        return done(out);
    }

    // Read before anything is written: the import, then the install plan.
    let import = match read_import(ctx, staged, skills, namespace, (owner, repo))? {
        Err(message) if reworded(&message) => return None,
        read => read,
    };
    let install = match (&import, options.install) {
        (Ok(import), true) => Some(plan_install(
            ctx,
            &model,
            options.harnesses.as_deref(),
            options.project,
            &import.root,
            &selected,
        )?),
        _ => None,
    };
    if let Some((Err(message), _)) = &install
        && reworded(message)
    {
        return None;
    }

    let tx = db.conn.unchecked_transaction().ok()?;
    // `resolvePluginForConflict`.
    let new_plugin = |description: Option<String>| {
        let input = CreatePluginInput {
            name: name.to_owned(),
            version: Some(version.to_owned()),
            description,
            tags: Some(tags.clone()),
            ..Default::default()
        };
        create_plugin(&model, &input).ok()
    };
    let plugin = match (existing, policy) {
        (None, _) => new_plugin(description.map(str::to_owned))?,
        (Some(found), Policy::Merge) => found,
        (Some(found), _) => {
            let kept = match description {
                Some(d) if !d.is_empty() => d.to_owned(),
                _ => found.description.clone(),
            };
            delete_plugin(&model, &found.id).ok()?;
            new_plugin(Some(kept))?
        }
    };
    let import = match import {
        Ok(import) => import,
        // What the original throws past a write: the rows so far stay.
        Err(message) => {
            staged.swap()?;
            tx.commit().ok()?;
            return Some(thrown(&message));
        }
    };
    let snapshot = import.write(&model)?;
    // `attachSkillsToPlugin`: a skill the plugin has already is skipped.
    let mut attached: Vec<&str> = Vec::new();
    for skill in &names {
        let resources = get_plugin_resources(&model, &plugin.id).ok()?;
        if resources.iter().any(|r| {
            r.resource.resource_type == "skill"
                && r.resource.name == *skill
                && r.resource.namespace == namespace
        }) {
            continue;
        }
        let input = AddAttachment {
            selector: &format!("skill:{skill}@{namespace}"),
            resource_type: Some("skill"),
            ..Default::default()
        };
        add_plugin_attachment(&model, &Held, &plugin, &input).ok()?;
        attached.push(skill);
    }
    let mut links = None;
    if let Some((plan, _)) = install {
        let plan = match plan {
            Ok(plan) => plan,
            Err(message) => {
                staged.swap()?;
                tx.commit().ok()?;
                return Some(thrown(&message));
            }
        };
        record_install(
            &model,
            &snapshot,
            options.project.is_none(),
            &plan.files,
            &names,
        )?;
        links = Some(plan.links);
    }
    let installed: &[&str] = if links.is_some() { &names } else { &[] };
    let plugin = get_plugin(&model, &plugin.name).ok()??;
    // Links first, then the swap and the commit, as `add_install` does.
    let made = match &links {
        Some(links) => Some(make_links(links)?),
        None => None,
    };
    if staged.swap().is_none() || tx.commit().is_err() {
        if let Some(made) = made {
            made.undo();
        }
        return None;
    }

    if json {
        return Some(print_json(&json!({
            "plugin": plugin.name,
            "version": plugin.version,
            "source": source,
            "namespace": namespace,
            "discovered": discovered,
            "attached": attached,
            "installed": installed,
            "conflict_policy": conflict,
            "snapshot_id": snapshot.id,
        })));
    }
    let action = match conflict {
        "merge" => "Updated",
        "overwrite" => "Replaced",
        _ => "Created",
    };
    let mut out = Printed::ui();
    out.success(&format!(
        "{action} plugin {} · {} attached from {namespace}",
        accent(&format!("{}@{}", plugin.name, plugin.version)),
        count(attached.len(), "skill")
    ));
    out.log("");
    let joined = attached.join(", ");
    out.kv("Attached", if joined.is_empty() { "-" } else { &joined });
    if !installed.is_empty() {
        out.kv("Installed", &installed.join(", "));
    }
    out.kv(
        "Run",
        &format!("ht plugin show {}", shell_quote(&plugin.name)),
    );
    Some(out)
}
