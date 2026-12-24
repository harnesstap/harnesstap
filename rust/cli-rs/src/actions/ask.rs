//! What a run on a terminal leaves out, asked before the action starts: the action then runs as
//! if it had been typed, so it has one path whether someone was asked or not.

use emit_rs::js::truthy;
use models_rs::environment::list_environments;
use models_rs::harness::get_harness_preference;
use models_rs::resource::{ListFilters, format_resource_selector, list_resources};
use plugin_model_rs::Plugin;
use plugin_model_rs::edit::EditRow;
use plugin_model_rs::profile::{active_profile_name, is_profile_plugin};
use serde_json::{Map, Value, json};

use super::harness::{ctx as model_ctx, open};
use super::prompt::{Asked, confirm, left, multi_select, select, text};
use super::resource::wizard;
use super::{Ctx, Format, Noted, Printed, fail, opt_str, output_format};
use crate::commander::ActionCall;

/// How a run goes on after the questions.
pub(super) enum Next {
    /// With this call. `settled`: nothing more is asked.
    Run { call: ActionCall, settled: bool },
    /// It ends here.
    Stop(Printed),
}

/// Takes the answer of a question, or ends the run of someone who left it.
macro_rules! answer {
    ($asked:expr) => {
        match $asked? {
            Asked::Answer(answer) => answer,
            Asked::Left => return Some(Next::Stop(left())),
        }
    };
}

/// A choice and the operand it stands for.
type Row = (String, String);

pub(super) enum Kind {
    Plugin,
    Profile,
    Resource,
    Environment,
}

fn plugin_rows(plugins: Vec<Plugin>) -> Vec<Row> {
    let alone = |plugin: &Plugin| plugins.iter().filter(|p| p.name == plugin.name).count() == 1;
    let row = |plugin: &Plugin| {
        let named = if alone(plugin) {
            &plugin.name
        } else {
            &plugin.id
        };
        (format!("{}@{}", plugin.name, plugin.version), named.clone())
    };
    plugins.iter().map(row).collect()
}

/// Everything of `kind` in the library.
fn rows(ctx: &Ctx, kind: &Kind) -> Option<Vec<Row>> {
    let db = open(ctx.host)?;
    let env = |name: &str| ctx.host.var(name);
    let mctx = model_ctx(&db, &env);
    Some(match kind {
        Kind::Plugin => plugin_rows(plugin_model_rs::list_plugins(&mctx).noted()?),
        Kind::Profile => {
            let mut plugins = plugin_model_rs::list_plugins(&mctx).noted()?;
            plugins.retain(is_profile_plugin);
            plugin_rows(plugins)
        }
        Kind::Resource => list_resources(&mctx, &ListFilters::default())
            .noted()?
            .iter()
            .map(|r| {
                let selector =
                    format_resource_selector(&r.resource_type, &r.name, &r.namespace, true);
                (selector.clone(), selector)
            })
            .collect(),
        Kind::Environment => list_environments(&mctx)
            .noted()?
            .into_iter()
            .map(|e| (e.name.clone(), e.name))
            .collect(),
    })
}

/// One of the library's `kind`. `Ok(None)` when it has none.
pub(super) fn pick(ctx: &Ctx, kind: &Kind, message: &str) -> Option<Asked<Option<Row>>> {
    let mut rows = rows(ctx, kind)?;
    if rows.is_empty() {
        return Some(Asked::Answer(None));
    }
    let labels: Vec<String> = rows.iter().map(|(label, _)| label.clone()).collect();
    Some(match select(ctx, message, &labels)? {
        Asked::Answer(place) => Asked::Answer(Some(rows.swap_remove(place))),
        Asked::Left => Asked::Left,
    })
}

fn set_operand(call: &mut ActionCall, value: &str) {
    match call.args.first_mut() {
        Some(first) => *first = json!(value),
        None => call.args.push(json!(value)),
    }
    if call.operands.is_empty() {
        call.operands.push(value.to_owned());
    }
}

fn options(call: &mut ActionCall) -> &mut Map<String, Value> {
    // INFALLIBLE: a call always has the root's level.
    call.opts.last_mut().expect("root level")
}

/// Asks for what `call` leaves out. `None` when there is nothing to ask, or nobody to answer.
pub(super) fn fill(call: &ActionCall, ctx: &Ctx) -> Option<Next> {
    let format = output_format(call);
    if !matches!(format, Ok(Format::Human)) || !wizard(ctx, false) || !ctx.host.prompts() {
        return None;
    }
    let path: Vec<&str> = call.path.iter().map(String::as_str).collect();
    let bare = call.args.first().is_none_or(Value::is_null);
    let flag = |key: &str| call.opts().get(key).is_some_and(truthy);
    let set = |key: &str| match call.opts().get(key) {
        Some(Value::Array(items)) => !items.is_empty(),
        Some(value) => truthy(value),
        None => false,
    };
    let mut filled = call.clone();
    let (kind, message) = match path[..] {
        ["plugin", "show"] if bare => (Kind::Plugin, "Which plugin do you want to show?"),
        ["plugin", "delete"] if bare => (Kind::Plugin, "Which plugin do you want to delete?"),
        ["plugin", "editor"] if bare => (Kind::Plugin, "Which plugin do you want to open?"),
        ["plugin", "doctor"] if bare && !flag("listChecks") => {
            (Kind::Plugin, "Which plugin do you want to check?")
        }
        ["plugin", "validate"] if bare => (Kind::Plugin, "Which plugin do you want to validate?"),
        ["plugin", "edit"] if bare && !scripted(call) => {
            (Kind::Plugin, "Which plugin do you want to edit?")
        }
        ["profile", "show"] if bare => (Kind::Profile, "Which profile do you want to show?"),
        ["profile", "use"] if bare && !set("profile") => {
            (Kind::Profile, "Which profile do you want to use?")
        }
        ["profile", "preview"] if bare && active_profile_name(ctx)?.is_none() => {
            (Kind::Profile, "Which profile do you want to preview?")
        }
        ["resource", "show"] if bare => (Kind::Resource, "Which resource do you want to show?"),
        ["resource", "delete"] if bare => (Kind::Resource, "Which resource do you want to delete?"),
        ["environment", "show"] if bare => {
            (Kind::Environment, "Which environment do you want to show?")
        }
        ["environment", "delete"] if !flag("yes") && (bare || flag("interactive")) => {
            if !bare {
                let name = call.args[0].as_str()?;
                return delete(ctx, filled, name);
            }
            (
                Kind::Environment,
                "Which environment do you want to delete?",
            )
        }
        ["environment", "edit"] if !flag("yes") && !ENVIRONMENT_EDITS.iter().any(|e| set(e.1)) => {
            if !bare {
                return environment_edits(ctx, filled);
            }
            (Kind::Environment, "Which environment do you want to edit?")
        }
        ["plugin", "catalog"] => {
            filled.path.push("bindings".into());
            filled.opts.push(Map::new());
            (Kind::Plugin, "Which plugin do you want to publish?")
        }
        ["plugin", "catalog", "bindings"]
            if !["add", "remove", "clear"].into_iter().any(set)
                && (bare || flag("interactive")) =>
        {
            if !bare {
                return bindings(ctx, filled);
            }
            (Kind::Plugin, "Which plugin do you want to publish?")
        }
        ["plugin", "from-project"] if bare => {
            let name = answer!(text(ctx, "New plugin name"));
            set_operand(&mut filled, &name);
            return Some(Next::Run {
                call: filled,
                settled: true,
            });
        }
        ["migrate", "import"] if bare => {
            let file = answer!(text(ctx, "Import file path"));
            set_operand(&mut filled, &file);
            return Some(Next::Run {
                call: filled,
                settled: true,
            });
        }
        ["migrate", "export"]
            if bare
                && !["plugin", "resource", "environment", "workspace", "file"]
                    .into_iter()
                    .any(set) =>
        {
            return export(ctx, filled);
        }
        ["harness", "set"] | ["harness", "project", "set"] | ["init"]
            if flag("interactive") || !["harnesses", "main", "aliases"].into_iter().any(set) =>
        {
            return harnesses(ctx, filled);
        }
        ["environment", "create"]
            if !flag("yes") && !["blank", "fromProject", "fromPlugin"].into_iter().any(set) =>
        {
            return environment_source(ctx, filled);
        }
        _ => return None,
    };
    let Some((label, operand)) = answer!(pick(ctx, &kind, message)) else {
        // Nothing to pick from: the action says so.
        return Some(Next::Run {
            call: filled,
            settled: true,
        });
    };
    set_operand(&mut filled, &operand);
    match path[..] {
        [_, "delete"] => delete(ctx, filled, &label),
        ["environment", "edit"] => environment_edits(ctx, filled),
        ["plugin", "catalog", ..] => bindings(ctx, filled),
        _ => Some(Next::Run {
            call: filled,
            settled: false,
        }),
    }
}

fn delete(ctx: &Ctx, call: ActionCall, label: &str) -> Option<Next> {
    Some(
        if answer!(confirm(ctx, &format!("Delete {label}?"), false)) {
            Next::Run {
                call,
                settled: true,
            }
        } else {
            Next::Stop(left())
        },
    )
}

fn harnesses(ctx: &Ctx, mut call: ActionCall) -> Option<Next> {
    let current = {
        let db = open(ctx.host)?;
        let env = |name: &str| ctx.host.var(name);
        get_harness_preference(&model_ctx(&db, &env)).noted()?
    };
    let current = current.map(|c| c.registered_harnesses).unwrap_or_default();
    let known = super::harness::native();
    let labels: Vec<String> = known.iter().map(|(_, name)| (*name).to_owned()).collect();
    let checked: Vec<usize> = (0..known.len())
        .filter(|i| current.iter().any(|slug| slug == known[*i].0))
        .collect();
    let picked = answer!(multi_select(
        ctx,
        "Which harnesses do you use?",
        &labels,
        &checked
    ));
    if picked.is_empty() {
        return Some(Next::Stop(fail("Pick at least one harness.", &[])));
    }
    let slugs: Vec<&str> = picked.iter().map(|i| known[*i].0).collect();
    options(&mut call).insert("harnesses".into(), json!(slugs.join(",")));
    Some(Next::Run {
        call,
        settled: true,
    })
}

fn environment_source(ctx: &Ctx, mut call: ActionCall) -> Option<Next> {
    let sources = [
        "Nothing: start empty".to_owned(),
        "The harness configuration of this project".to_owned(),
        "What some plugins need".to_owned(),
    ];
    match answer!(select(
        ctx,
        "What should the environment start from?",
        &sources
    )) {
        0 => options(&mut call).insert("blank".into(), json!(true)),
        1 => options(&mut call).insert("fromProject".into(), json!(".")),
        _ => {
            let rows = rows(ctx, &Kind::Plugin)?;
            let labels: Vec<String> = rows.iter().map(|(label, _)| label.clone()).collect();
            let picked = answer!(multi_select(ctx, "Which plugins?", &labels, &[]));
            if picked.is_empty() {
                return Some(Next::Stop(fail("Pick at least one plugin.", &[])));
            }
            let names: Vec<&str> = picked.iter().map(|i| rows[*i].1.as_str()).collect();
            options(&mut call).insert("fromPlugin".into(), json!(names))
        }
    };
    Some(Next::Run {
        call,
        settled: true,
    })
}

/// What `environment edit` can change: the choice, its option and what to type.
const ENVIRONMENT_EDITS: [(&str, &str, &str); 8] = [
    ("Set a variable", "var", "Variable (KEY=VALUE)"),
    ("Remove a variable", "unsetVar", "Variable to remove"),
    ("Set the default model", "model", "Model name"),
    ("Remove the default model", "unsetModel", ""),
    (
        "Set a permission",
        "permission",
        "Permission (action:pattern)",
    ),
    (
        "Remove a permission",
        "unsetPermission",
        "Permission to remove",
    ),
    (
        "Set a secret reference",
        "secret",
        "Secret (KEY:provider:ref)",
    ),
    (
        "Remove a secret reference",
        "unsetSecret",
        "Secret to remove",
    ),
];

fn environment_edits(ctx: &Ctx, mut call: ActionCall) -> Option<Next> {
    let mut choices: Vec<String> = ENVIRONMENT_EDITS.iter().map(|e| e.0.to_owned()).collect();
    choices.push("Save".to_owned());
    let mut changed = false;
    loop {
        let place = answer!(select(ctx, "What do you want to change?", &choices));
        let Some((_, option, question)) = ENVIRONMENT_EDITS.get(place) else {
            return Some(if changed {
                Next::Run {
                    call,
                    settled: true,
                }
            } else {
                Next::Stop(left())
            });
        };
        changed = true;
        let value = if question.is_empty() {
            json!(true)
        } else {
            json!(answer!(text(ctx, question)))
        };
        let all = options(&mut call);
        if matches!(*option, "model" | "unsetModel") {
            all.insert((*option).into(), value);
        } else if let Some(Value::Array(given)) = all.get_mut(*option) {
            given.push(value);
        } else {
            all.insert((*option).into(), json!([value]));
        }
    }
}

/// Asks where the plugin is published. The catalogs it goes to now are checked, and only a
/// changed answer is written, as a list: opening a plugin to every catalog stays `--clear`.
fn bindings(ctx: &Ctx, mut call: ActionCall) -> Option<Next> {
    let name = call.args.first().and_then(Value::as_str).unwrap_or("");
    let (catalogs, listed) = super::plugin_catalog::choices(ctx, name)?;
    if !catalogs.is_empty() {
        let labels: Vec<String> = catalogs.iter().map(|(name, _)| name.clone()).collect();
        let held: Vec<usize> = (0..catalogs.len()).filter(|i| catalogs[*i].1).collect();
        let message = if listed {
            "Where should it be published?"
        } else {
            "Where should it be published? (now: every registered catalog)"
        };
        let mut picked = answer!(multi_select(ctx, message, &labels, &held));
        picked.sort_unstable();
        if picked.is_empty() {
            return Some(Next::Stop(fail("Pick at least one catalog.", &[])));
        }
        if picked == held {
            let mut out = Printed::styled();
            out.info("Nothing changed.");
            return Some(Next::Stop(out));
        }
        let some: Vec<&String> = picked.iter().map(|i| &labels[*i]).collect();
        options(&mut call).insert("add".into(), json!(some));
    }
    Some(Next::Run {
        call,
        settled: true,
    })
}

fn export(ctx: &Ctx, mut call: ActionCall) -> Option<Next> {
    let scopes = [
        "Workspace (full local library)".to_owned(),
        "Plugin".to_owned(),
        "Resource".to_owned(),
    ];
    let (option, kind, message) = match answer!(select(ctx, "What should be exported?", &scopes)) {
        0 => {
            options(&mut call).insert("workspace".into(), json!(true));
            let file = answer!(text(ctx, "Output path"));
            set_operand(&mut call, &file);
            return Some(Next::Run {
                call,
                settled: true,
            });
        }
        1 => (
            "plugin",
            Kind::Plugin,
            "Which plugin do you want to export?",
        ),
        _ => (
            "resource",
            Kind::Resource,
            "Which resource do you want to export?",
        ),
    };
    let Some((_, operand)) = answer!(pick(ctx, &kind, message)) else {
        return Some(Next::Stop(fail(
            "The library is empty. Nothing to export.",
            &[],
        )));
    };
    options(&mut call).insert(option.into(), json!(operand));
    Some(Next::Run {
        call,
        settled: true,
    })
}

/// Whether `plugin edit` was told what to change.
fn scripted(call: &ActionCall) -> bool {
    ["add", "remove", "hide", "unhide"]
        .into_iter()
        .any(|key| matches!(call.opts().get(key), Some(Value::Array(items)) if !items.is_empty()))
        || opt_str(call, "apply").is_some()
        || opt_str(call, "environment").is_some()
        || call.opts().get("clearEnvironment").is_some_and(truthy)
        || call.opts().get("profile").is_some_and(Value::is_boolean)
}

/// `plugin edit <name>` told what to add and remove, from the resources left checked. `Err`
/// is what the run prints when there is nothing to do.
pub(super) fn plugin_edits(
    call: &ActionCall,
    ctx: &Ctx,
    candidates: &[EditRow],
) -> Option<Result<ActionCall, Printed>> {
    let wanted = opt_str(call, "type").filter(|t| !t.is_empty());
    let rows: Vec<(&EditRow, String)> = candidates
        .iter()
        .filter(|row| wanted.is_none_or(|t| t == row.resource_type))
        .map(|row| {
            // The namespace of a plugin here is the version it is held to.
            let namespace = if row.dependency { "" } else { &row.namespace };
            let selector = format_resource_selector(&row.resource_type, &row.name, namespace, true);
            (row, selector)
        })
        .collect();
    if rows.is_empty() {
        return Some(Err(fail(
            "The library has nothing to add to this plugin.",
            &[],
        )));
    }
    let labels: Vec<String> = rows.iter().map(|(_, selector)| selector.clone()).collect();
    let checked: Vec<usize> = (0..rows.len()).filter(|i| rows[*i].0.checked).collect();
    let picked = match multi_select(ctx, "What should the plugin contain?", &labels, &checked)? {
        Asked::Answer(picked) => picked,
        Asked::Left => return Some(Err(left())),
    };
    let differs = |held: bool| -> Vec<&String> {
        (0..rows.len())
            .filter(|i| rows[*i].0.checked == held && picked.contains(i) != held)
            .map(|i| &labels[i])
            .collect()
    };
    let (add, remove) = (differs(false), differs(true));
    if add.is_empty() && remove.is_empty() {
        let mut out = Printed::styled();
        out.info("Nothing changed.");
        return Some(Err(out));
    }
    let mut filled = call.clone();
    let all = options(&mut filled);
    all.insert("add".into(), json!(add));
    all.insert("remove".into(), json!(remove));
    Some(Ok(filled))
}
