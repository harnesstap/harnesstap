//! `plugin create <name> --from <source>` (`handlePluginCreateCommand` in
//! `src/cli/commands/plugin.ts`, then `createPluginFromSource` in
//! `src/services/plugin-from-source.ts`): the source (`skill_source`), what the options leave
//! out, asked on a terminal (`src/services/wizards/plugin-create-from-source.ts`),
//! `resolveSelectedSkills`, `--dry-run`, `resolvePluginForConflict` (create, `merge` and
//! `replace`), `importSkillPackage`, `attachSkillsToPlugin`, and with `--install` the links or
//! copies, the install record and `installed_skill_names`, all on `add_install`'s helpers.
//!
//! The original clones twice (the handler, then `createPluginFromSource`); Rust clones once.
//! Where the original throws after a write (an import that fails leaves the plugin row; no
//! harness target leaves the plugin, the import and the attachments), Rust commits the same
//! rows and prints the error.

use agent_rs::clone::without_user;
use emit_rs::js::{trim, truthy};
use plugin_model_rs::profile::{PROFILE_PLUGIN_TAG, is_profile_plugin};
use plugin_model_rs::{
    CreatePluginInput, Plugin, create_plugin, delete_plugin, get_plugin, get_plugin_by_name,
    get_plugin_resources, set_plugin_tags,
};
use serde_json::{Value, json};
use ui_rs::Token;

use apm_rs::targets::assert_supported_harness_targets;
use db_rs::connection::Db;

use super::add::{ask_skills, list, project};
use super::add_install::{attach, plan_install, read_import, record_install, select};
use super::audit::count;
use super::mcp::{undriven, undriven_lines};
use super::pack::shell_quote;
use super::prompt::{Asked, left, select as choose};
use super::resource::wizard;
use super::skill_source::{self, Package};
use super::{Ctx, Printed, print_json, theme, thrown};
use crate::commander::ActionCall;

/// `PluginSourceConflictPolicy`.
#[derive(Clone, Copy, PartialEq)]
enum Policy {
    Cancel,
    Merge,
    Overwrite,
}

/// The options `handlePluginCreateCommand` checks before it resolves the source.
struct Options {
    install: bool,
    /// `--project`'s folder (`.` without one).
    project: Option<String>,
    copy: bool,
    policy: Option<Policy>,
    harnesses: Option<Vec<String>>,
    /// `--exclude-category`.
    excluded: Vec<String>,
    names: Option<Vec<String>>,
    all: bool,
}

/// The checks of `--install`, the scope, `--method`, `--on-conflict` and `--harness`, in the
/// original's order: the options, or the message thrown.
fn options(call: &ActionCall) -> Result<Options, String> {
    let opt = |key: &str| call.opts().get(key).filter(|v| !v.is_null());
    let flag = |key: &str| opt(key).is_some_and(truthy);
    let install = flag("install");
    let global = flag("global");
    let project = project(call);
    if install && !global && project.is_none() {
        return Err("Pass --global or --project when using --install.".into());
    }
    if global && project.is_some() {
        return Err("Pass only one of --global or --project.".into());
    }
    let copy = match opt("method").and_then(Value::as_str) {
        Some("copy") => true,
        None | Some("symlink" | "") => false,
        Some(m) => {
            return Err(format!("Invalid --method value: {m}. Use symlink or copy."));
        }
    };
    // `parsePluginSourceConflictPolicy`: `parseOnConflict` with merge, its aliases, then
    // `toPluginImportOnConflict`.
    let policy = match opt("onConflict").and_then(Value::as_str) {
        None | Some("") => None,
        Some("replace" | "overwrite") => Some(Policy::Overwrite),
        Some("skip" | "ignore" | "prompt" | "cancel" | "fail") => Some(Policy::Cancel),
        Some("merge") => Some(Policy::Merge),
        Some(v) => {
            return Err(format!(
                "Invalid --on-conflict value: {v}. Use replace, skip, prompt, cancel or merge."
            ));
        }
    };
    let harnesses = list(call, "harness");
    if let Some(Err(e)) = harnesses.as_deref().map(assert_supported_harness_targets) {
        return Err(e.message().to_owned());
    }
    let excluded = match opt("excludeCategory") {
        Some(Value::Array(entries)) => entries
            .iter()
            .filter_map(Value::as_str)
            .flat_map(|entry| entry.split(','))
            .map(|name| trim(name).to_owned())
            .filter(|name| !name.is_empty())
            .collect(),
        _ => Vec::new(),
    };
    Ok(Options {
        install,
        project,
        copy,
        policy,
        harnesses,
        excluded,
        names: list(call, "skill"),
        all: flag("all"),
    })
}

/// `DEFAULT_EXCLUDED_SKILL_CATEGORIES`.
const LEFT_OUT: &str = "dbt-migration";

/// What `--from` made, or what its dry run would make.
pub(super) struct Created {
    /// The plugin, or none in a dry run that would make one.
    pub(super) plugin: Option<Plugin>,
    pub(super) name: String,
    pub(super) version: String,
    /// The source without a password.
    source: String,
    pub(super) namespace: String,
    discovered: Vec<String>,
    pub(super) attached: Vec<String>,
    installed: Vec<String>,
    conflict: &'static str,
    snapshot: String,
}

/// `plugin create <name> --from <source>` past the name checks.
pub(super) fn plugin_create_from(call: &ActionCall, ctx: &Ctx, json: bool) -> Option<Printed> {
    let dry_run = call.opts().get("dryRun").is_some_and(truthy);
    super::scan::library(ctx, |db| {
        Some(match from_source(call, ctx, db, json) {
            Ok(created) => report(&created, dry_run, json),
            Err(out) => out,
        })
    })
}

/// Makes the plugin of a `create <name> --from <source>`. `Err`: what a run that ends there prints.
pub(super) fn from_source(
    call: &ActionCall,
    ctx: &Ctx,
    db: &Db,
    json: bool,
) -> Result<Created, Printed> {
    let flag = |key: &str| call.opts().get(key).is_some_and(truthy);
    let source = call.opts().get("from").and_then(Value::as_str);
    let source = source.unwrap_or_default();
    let named = flag("all") || list(call, "skill").is_some();
    let asks =
        !flag("yes") && (flag("interactive") || !named) && wizard(ctx, json) && ctx.host.prompts();
    let mut options = options(call).map_err(|message| thrown(&message))?;
    let package = skill_source::open(ctx, source)?;
    if asks {
        ask(call, ctx, db, &package, &mut options).unwrap_or_else(|| Err(left()))?;
    }
    let shown = without_user(source);
    create(call, ctx, db, &shown, &options, &package)
        .map_err(|message| thrown(&undriven_lines(&message)))
}

/// The name and version of the plugin to make.
fn named(call: &ActionCall) -> (&str, &str) {
    let name = call.args.first().and_then(Value::as_str);
    let version = call.opts().get("version").and_then(Value::as_str);
    (trim(name.unwrap_or_default()), version.unwrap_or("1.0.0"))
}

/// `runPluginCreateFromSourceWizard` on a terminal: fills in what `options` leaves out.
fn ask(
    call: &ActionCall,
    ctx: &Ctx,
    db: &Db,
    package: &Package,
    options: &mut Options,
) -> Option<Result<(), Printed>> {
    if !options.all && options.names.is_none() {
        let excluded = &options.excluded;
        let checked = |skill: &agent_rs::skill_discovery::Skill| match excluded.is_empty() {
            true => skill.category != LEFT_OUT,
            false => !excluded.contains(&skill.category),
        };
        let message = "Which skills should this plugin include?";
        match ask_skills(ctx, message, &package.skills, checked)? {
            Ok((names, all)) => (options.names, options.all) = (names, all),
            Err(out) => return Some(Err(out)),
        }
    }
    let (name, version) = named(call);
    let model = super::harness::ctx(db, ctx);
    let existing = match get_plugin_by_name(&model, name, Some(version)) {
        Ok(existing) => existing,
        Err(error) => return Some(Err(thrown(&undriven_lines(&error.to_string())))),
    };
    if options.policy.is_some() || existing.is_none() {
        return Some(Ok(()));
    }
    let message =
        format!("Plugin \"{name}@{version}\" already exists. How do you want to proceed?");
    let choices = [
        "Merge new skills into existing plugin",
        "Replace plugin (replace attachments from this import)",
        "Cancel",
    ]
    .map(str::to_owned);
    options.policy = match choose(ctx, &message, &choices)? {
        Asked::Answer(0) => Some(Policy::Merge),
        Asked::Answer(1) => Some(Policy::Overwrite),
        _ => return Some(Err(left())),
    };
    Some(Ok(()))
}

/// `createPluginFromSource`. A `profile create` tags the plugin as a profile.
fn create(
    call: &ActionCall,
    ctx: &Ctx,
    db: &Db,
    source: &str,
    options: &Options,
    package: &Package,
) -> Result<Created, String> {
    let opt = |key: &str| call.opts().get(key).filter(|v| !v.is_null());
    let flag = |key: &str| opt(key).is_some_and(truthy);
    let profile = flag("profile") || call.path[0] == "profile";
    let text = |key: &str| opt(key).and_then(Value::as_str);
    let (name, version) = named(call);
    let mut tags: Vec<String> = text("tags")
        .map(|t| {
            t.split(',')
                .map(trim)
                .filter(|t| !t.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if profile {
        tags.push(PROFILE_PLUGIN_TAG.into());
    }
    let description = text("description");
    let namespace = package.namespace.as_str();

    let selected = select(
        &package.skills,
        options.names.as_deref(),
        options.all,
        &options.excluded,
    )?;
    let names: Vec<&str> = selected.iter().map(|s| s.name.as_str()).collect();
    let discovered: Vec<&str> = package.skills.iter().map(|s| s.name.as_str()).collect();
    let model = super::harness::ctx(db, ctx);
    let existing = get_plugin_by_name(&model, name, Some(version))?;
    let policy = options.policy.unwrap_or(Policy::Cancel);
    let conflict = match (&existing, policy) {
        (None, _) => "create",
        (Some(_), Policy::Merge) => "merge",
        (Some(_), Policy::Overwrite) => "overwrite",
        (Some(_), Policy::Cancel) => {
            return Err(format!(
                "A plugin named \"{name}\" already exists. Use --on-conflict replace to replace it."
            ));
        }
    };
    let owned = |names: &[&str]| -> Vec<String> { names.iter().map(|n| (*n).to_owned()).collect() };
    let mut created = Created {
        plugin: None,
        name: name.to_owned(),
        version: version.to_owned(),
        source: source.to_owned(),
        namespace: namespace.to_owned(),
        discovered: owned(&discovered),
        attached: owned(&names),
        installed: match options.install {
            true => owned(&names),
            false => Vec::new(),
        },
        conflict,
        snapshot: String::new(),
    };
    if flag("dryRun") {
        if let Some(found) = existing {
            (created.name, created.version) = (found.name.clone(), found.version.clone());
            created.plugin = Some(found);
        }
        return Ok(created);
    }

    // Read before anything is written: the import, then the install plan.
    let import = read_import(package);
    let install = match options.install {
        true if import.is_ok() => Some(plan_install(
            ctx,
            &model,
            options.harnesses.as_deref(),
            options.project.as_deref(),
            package,
            &selected,
            options.copy,
        )?),
        _ => None,
    };

    package.place()?;
    let tx = db.conn.unchecked_transaction().map_err(|e| e.to_string())?;
    // `resolvePluginForConflict`.
    let new_plugin = |description: Option<String>| {
        let input = CreatePluginInput {
            name: name.to_owned(),
            version: Some(version.to_owned()),
            description,
            tags: Some(tags.clone()),
            ..Default::default()
        };
        create_plugin(&model, &input)
    };
    let plugin = match (existing, policy) {
        (None, _) => new_plugin(description.map(str::to_owned))?,
        (Some(found), Policy::Merge) => found,
        (Some(found), _) => {
            let kept = match description {
                Some(d) if !d.is_empty() => d.to_owned(),
                _ => found.description.clone(),
            };
            delete_plugin(&model, &found.id)?;
            new_plugin(Some(kept))?
        }
    };
    if profile && !is_profile_plugin(&plugin) {
        let mut tags = plugin.tags.clone();
        tags.push(PROFILE_PLUGIN_TAG.into());
        set_plugin_tags(&model, &plugin.id, &tags)?;
    }
    let import = match import {
        Ok(import) => import,
        // What the original throws past a write: the rows so far stay.
        Err(message) => {
            tx.commit().map_err(|e| e.to_string())?;
            return Err(message);
        }
    };
    let snapshot = import.write(&model)?;
    // `attachSkillsToPlugin`: a skill the plugin has already is skipped.
    let mut attached: Vec<&str> = Vec::new();
    for skill in &names {
        let resources = get_plugin_resources(&model, &plugin.id)?;
        if resources.iter().any(|r| {
            r.resource.resource_type == "skill"
                && r.resource.name == *skill
                && r.resource.namespace == namespace
        }) {
            continue;
        }
        attach(&model, &plugin, skill, namespace)?;
        attached.push(skill);
    }
    let mut links = None;
    if let Some((plan, _)) = install {
        let plan = match plan {
            Ok(plan) => plan,
            Err(message) => {
                tx.commit().map_err(|e| e.to_string())?;
                return Err(message);
            }
        };
        record_install(
            &model,
            &snapshot,
            options.project.is_none(),
            &plan.files,
            &names,
        )?;
        links = Some(plan);
    }
    let plugin = get_plugin(&model, &plugin.id)?
        .ok_or_else(|| format!("Plugin not found: {}", plugin.name))?;
    let made = links.as_ref().map(|plan| plan.make()).transpose()?;
    if let Err(message) = tx.commit().map_err(|e| e.to_string()) {
        if let Some(made) = made {
            made.undo();
        }
        return Err(message);
    }

    (created.name, created.version) = (plugin.name.clone(), plugin.version.clone());
    created.plugin = Some(plugin);
    created.attached = owned(&attached);
    created.snapshot = snapshot.id;
    Ok(created)
}

/// What `plugin create --from` prints.
fn report(created: &Created, dry_run: bool, json: bool) -> Printed {
    if json {
        return print_json(&json!({
            "plugin": created.name,
            "version": created.version,
            "source": created.source,
            "namespace": created.namespace,
            "discovered": created.discovered,
            "attached": created.attached,
            "installed": created.installed,
            "conflict_policy": created.conflict,
            "snapshot_id": created.snapshot,
        }));
    }
    let label = theme().style(
        Token::Accent,
        &format!("{}@{}", created.name, created.version),
    );
    let skills = count(created.attached.len(), "skill");
    let namespace = undriven(&created.namespace);
    let mut out = Printed::ui();
    if dry_run {
        out.success(&format!(
            "Dry run → would configure plugin {label} with {skills} from {namespace}"
        ));
        return out;
    }
    let action = match created.conflict {
        "merge" => "Updated",
        "overwrite" => "Replaced",
        _ => "Created",
    };
    out.success(&format!(
        "{action} plugin {label} · {skills} attached from {namespace}"
    ));
    out.log("");
    let joined = undriven(&created.attached.join(", "));
    out.kv("Attached", if joined.is_empty() { "-" } else { &joined });
    if !created.installed.is_empty() {
        out.kv("Installed", &undriven(&created.installed.join(", ")));
    }
    out.kv(
        "Run",
        &format!("ht plugin show {}", shell_quote(&created.name)),
    );
    out
}
