//! `resource list` (`handleResourceListCommand` in `src/cli/commands/resource.ts`), with
//! `handlers/resource-list.ts`, the non-interactive tables of `ui/resource-list-render.ts`,
//! the names of `ui/resource-display.ts` and `ui/hook-display.ts`, and `formatRelativeTime`.
//! The wizard, a TTY, colors, text other than printable ASCII in the table, and timestamps
//! this port does not read hand back. `resource delete` and `resource scope` live here too;
//! `show` is in `resource_show.rs`; `sync` stays in the original.

use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use emit_rs::js::{trim, truthy, utf16_len};
use models_rs::resource::{
    LISTABLE_RESOURCE_TYPES, ListFilters, ResolveMode, Resource, ResourceLookup, delete_resource,
    list_resources, resolve_resource,
};
use regex::Regex;
use serde_json::Value;

use super::harness::{ctx as model_ctx, open};
use super::table::{Column, printable, render_wrapped};
use super::{Ctx, Format, Printed, fail, opt_str, output_format, print_json};
use crate::commander::ActionCall;

/// `RESOURCE_TYPES`, in the same order as `LISTABLE_RESOURCE_TYPES`.
const RESOURCE_TYPES: [&str; 11] = LISTABLE_RESOURCE_TYPES;

/// `DEFAULT_RESOURCE_LIST_PER_TYPE_LIMIT`.
const PER_TYPE_LIMIT: usize = 10;

/// `quoteName` (`src/copy/cli.ts`).
pub(super) fn quote_name(name: &str) -> String {
    format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
}

/// What `resolveResourceListType` decided.
enum TypeFilter<'a> {
    All,
    One(&'a str),
    Invalid,
    Conflict,
}

/// `resolveResourceListType`.
fn resolve_type<'a>(positional: Option<&'a str>, flag: Option<&'a str>) -> TypeFilter<'a> {
    let set = |v: Option<&str>| v.is_some_and(|s| !s.is_empty());
    if set(positional) && set(flag) && positional != flag {
        return TypeFilter::Conflict;
    }
    let Some(value) = positional.or(flag).filter(|s| !s.is_empty()) else {
        return TypeFilter::All;
    };
    let value = if value == "plugin_pin" {
        "plugin"
    } else {
        value
    };
    match RESOURCE_TYPES.iter().find(|t| **t == value) {
        Some(t) => TypeFilter::One(t),
        None => TypeFilter::Invalid,
    }
}

/// `resource list` (alias `ls`).
pub(super) fn list(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    let positional = call.args.first().and_then(Value::as_str);
    let flag = opt_str(call, "type");
    let search = opt_str(call, "search").filter(|s| !s.is_empty());
    // The original opens the database before printing either error.
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => {
            open(host)?;
            return Some(printed);
        }
    };
    let error = match resolve_type(positional, flag) {
        TypeFilter::Conflict => Some(format!(
            "Conflicting type filters: {} and {}.",
            quote_name(positional.unwrap_or("")),
            quote_name(flag.unwrap_or(""))
        )),
        TypeFilter::Invalid => Some(format!(
            "{} isn't a resource type. Valid: {}.",
            quote_name(positional.or(flag).unwrap_or("")),
            RESOURCE_TYPES.join(", ")
        )),
        TypeFilter::All | TypeFilter::One(_) => None,
    };
    if let Some(message) = error {
        open(host)?;
        return Some(fail(&message, &[]));
    }
    let json = matches!(format, Format::Json);
    if !json {
        // shouldUseInteractiveResourceList off a TTY: only HARNESSTAP_FORCE_WIZARD prompts.
        let ci = host
            .var("CI")
            .map(|v| trim(&v).to_lowercase())
            .is_some_and(|v| !v.is_empty() && v != "0" && v != "false" && v != "no");
        let wizard = search.is_none()
            && host.var("HARNESSTAP_FORCE_WIZARD").as_deref() == Some("1")
            && !ci
            && host.var("HARNESSTAP_NO_INTERACTIVE").as_deref() != Some("1")
            && !ctx.args.iter().any(|a| a == "--no-interactive");
        // A TTY sizes the table to the terminal (and may prompt); colors style it.
        if wizard || host.stdout_is_tty() || !ctx.answers(true) {
            return None;
        }
    }
    let resource_type = match resolve_type(positional, flag) {
        TypeFilter::One(t) => Some(t),
        _ => None,
    };
    let db = open(host)?;
    let env = |name: &str| host.var(name);
    let listed = list_resources(
        &model_ctx(&db, &env),
        &ListFilters {
            resource_type,
            search,
            origin_kind: None,
            include_composition: false,
        },
    )
    .ok()?;
    let mut rows = to_rows(listed)?;
    // sortResourcesByUpdatedAt: Date.parse, newest first, stable.
    rows.sort_by_key(|r| std::cmp::Reverse(r.updated_ms));
    if json {
        let items = rows
            .iter()
            .map(|r| {
                let mut value = serde_json::to_value(&r.resource).ok()?;
                value
                    .as_object_mut()?
                    .insert("display_name".into(), Value::String(r.display_name.clone()));
                Some(value)
            })
            .collect::<Option<Vec<_>>>()?;
        return Some(print_json(&Value::Array(items)));
    }
    if rows.is_empty() {
        return Some(Printed {
            stdout: "No resources found.\n  → Run `ht scan` to import some.\n".into(),
            stderr: String::new(),
            code: 0,
            themed: false,
        });
    }
    let show_id = call.opts().get("showId").is_some_and(truthy);
    let limit = (!call.opts().get("all").is_some_and(truthy)).then_some(PER_TYPE_LIMIT);
    let clock = Clock::now(host)?;
    let total = rows.len();
    let text = if resource_type.is_some() {
        render_section(&rows, show_id, limit, &clock, Some(&count(total)))?
    } else {
        let mut lines: Vec<String> = Vec::new();
        for t in RESOURCE_TYPES {
            let section: Vec<&Row> = rows
                .iter()
                .filter(|r| r.resource.resource_type == t)
                .collect();
            if section.is_empty() {
                continue;
            }
            if !lines.is_empty() {
                lines.push(String::new());
            }
            lines.push(format!("{t} ({})", section.len()));
            let section: Vec<Row> = section.into_iter().cloned().collect();
            lines.push(render_section(&section, show_id, limit, &clock, None)?);
        }
        lines.push(String::new());
        lines.push(count(total));
        lines.join("\n")
    };
    Some(Printed {
        stdout: format!("{text}\n"),
        stderr: String::new(),
        code: 0,
        themed: true,
    })
}

/// `shouldUseWizard({ format, missingRequiredArgs: true })`. ponytail: either TTY counts
/// (the original needs both), so a run that might prompt hands back.
pub(super) fn wizard(ctx: &Ctx, json: bool) -> bool {
    let host = ctx.host;
    let ci = host
        .var("CI")
        .map(|v| trim(&v).to_lowercase())
        .is_some_and(|v| !v.is_empty() && v != "0" && v != "false" && v != "no");
    (host.var("HARNESSTAP_FORCE_WIZARD").as_deref() == Some("1")
        || host.stdin_is_tty()
        || host.stdout_is_tty())
        && !ci
        && host.var("HARNESSTAP_NO_INTERACTIVE").as_deref() != Some("1")
        && !ctx.args.iter().any(|a| a == "--no-interactive")
        && !json
}

/// `resource delete`. Hands back the wizard; deletes only when Rust prints the outcome.
pub(super) fn delete(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    let selector = call
        .args
        .first()
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    // The original opens the database before parsing --format.
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => {
            open(host)?;
            return Some(printed);
        }
    };
    if selector.is_none() && wizard(ctx, matches!(format, Format::Json)) {
        return None;
    }
    let db = open(host)?;
    let Some(selector) = selector else {
        return Some(fail(
            "missing required argument 'resource'",
            &["Run ht resource delete --help to see the options."],
        ));
    };
    let env = |name: &str| host.var(name);
    let mctx = model_ctx(&db, &env);
    let not_found = || {
        fail(
            &format!("No resource named {}.", quote_name(selector)),
            &["Run ht resource list to see your resources."],
        )
    };
    match resolve_resource(&mctx, selector, ResolveMode::Display).ok()? {
        ResourceLookup::NotFound => Some(not_found()),
        ResourceLookup::Ambiguous { matches } => {
            let mut out = fail(
                &format!("Ambiguous resource name: {}.", quote_name(selector)),
                &[],
            );
            for m in matches {
                let pad = 14usize.saturating_sub(utf16_len(&m.resource_type));
                out.stdout.push_str(&format!(
                    "  {} {}{} {}\n",
                    m.id,
                    m.resource_type,
                    " ".repeat(pad),
                    m.name
                ));
            }
            out.themed = true;
            Some(out)
        }
        ResourceLookup::Found { resource } => {
            if !ctx.answers(true) {
                return None;
            }
            if !delete_resource(&mctx, &resource.id).ok()? {
                return Some(not_found());
            }
            let mut out = Printed::ui();
            out.success(&format!(
                "Deleted {} \"{}\"",
                resource.resource_type, resource.name
            ));
            Some(out)
        }
    }
}

/// `resource scope <name> --add <harnesses>` (`addHarnessesToResourceScope` in
/// `services/resource-scope.ts`, `scopeLine` in `copy/scope.ts`). Every scope is worked out
/// before the writes, which run in one transaction once the outcome is known to be printed.
pub(super) fn scope(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    let selector = call.args.first().and_then(Value::as_str)?;
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => {
            open(host)?;
            return Some(printed);
        }
    };
    let raw = super::opt_str(call, "add")?;
    // parseHarnessIdList
    let mut ids: Vec<&str> = Vec::new();
    for id in raw.split(',').map(trim).filter(|id| !id.is_empty()) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let db = open(host)?;
    let env = |name: &str| host.var(name);
    let mctx = model_ctx(&db, &env);
    let error = |message: String| Some(fail(&message, &[]));
    let resource = match resolve_resource(&mctx, selector, ResolveMode::Display).ok()? {
        ResourceLookup::NotFound => {
            return error(format!("Error: \"{selector}\" isn't in your library."));
        }
        ResourceLookup::Ambiguous { .. } => {
            return error(format!(
                "Error: \"{selector}\" matches more than one resource."
            ));
        }
        ResourceLookup::Found { resource } => resource,
    };
    if let Some(unknown) = ids
        .iter()
        .find(|id| platforms_rs::get_platform(id).is_none())
    {
        return error(format!("Error: Unknown harness \"{unknown}\"."));
    }
    if ids.is_empty() {
        return error("Error: Pass at least one harness id.".into());
    }
    let added = serde_json::json!({ "kind": "subset", "harnesses": ids });
    let plugins = plugin_model_rs::list_plugins_attaching_resource(&mctx, &resource.id).ok()?;
    if plugins.is_empty() {
        return error(format!(
            "Error: \"{}\" isn't attached to a profile or plugin.",
            resource.name
        ));
    }
    let mut scopes = Vec::new();
    for plugin in &plugins {
        let current =
            plugin_model_rs::get_plugin_resource_harness_scope(&mctx, &plugin.id, &resource.id)
                .ok()?;
        let union = harness_scope_rs::port::union_harness_scopes(current, added.clone()).ok()?;
        scopes.push((plugin.id.as_str(), union));
    }
    let last = scopes.last()?.1.clone();
    let json = matches!(format, Format::Json);
    let out = if json {
        print_json(&serde_json::json!({
            "name": resource.name,
            "type": resource.resource_type,
            "scope": last,
            "plugins_updated": plugins.len(),
        }))
    } else {
        let mut out = Printed::ui();
        out.success(&format!(
            "Updated \"{}\" scope. {}.",
            resource.name,
            scope_line(&last)?
        ));
        out
    };
    let mut out = out;
    super::selector_notices(&mut out);
    if !ctx.answers(out.themed) {
        return None;
    }
    let tx = db.conn.unchecked_transaction().ok()?;
    for (plugin_id, scope) in &scopes {
        plugin_model_rs::set_plugin_resource_harness_scope(&mctx, plugin_id, &resource.id, scope)
            .ok()?;
    }
    tx.commit().ok()?;
    Some(out)
}

/// `scopeLine(scope)`.
fn scope_line(scope: &Value) -> Option<String> {
    if scope.get("kind")?.as_str()? == "all" {
        return Some("Applies to all your harnesses".into());
    }
    let ids = scope
        .get("harnesses")?
        .as_array()?
        .iter()
        .map(|v| v.as_str())
        .collect::<Option<Vec<_>>>()?;
    let name =
        |id: &&str| platforms_rs::get_platform(id).map_or((*id).to_owned(), |p| p.name.to_owned());
    Some(match ids.len() {
        0 => "Not set up for any harness yet".into(),
        1 => format!("Only on {}", name(&ids[0])),
        2 => format!("Only on {} and {}", name(&ids[0]), name(&ids[1])),
        3 => format!(
            "Only on {}, {} and {}",
            name(&ids[0]),
            name(&ids[1]),
            name(&ids[2])
        ),
        n => format!(
            "Only on {}, {}, {} and {} more",
            name(&ids[0]),
            name(&ids[1]),
            name(&ids[2]),
            n - 3
        ),
    })
}

/// `formatCount(n, "resource")`.
fn count(n: usize) -> String {
    format!("{n} {}", if n == 1 { "resource" } else { "resources" })
}

/// A `ResourceListRow`: the resource, its `display_name`, its parsed `updated_at`.
#[derive(Clone)]
struct Row {
    resource: Resource,
    display_name: String,
    human_name: String,
    updated_ms: i64,
}

/// `toResourceListRows`, with the names worked out once. `None` for a timestamp other than
/// `toISOString`'s form or a hook name this port does not read like JavaScript.
fn to_rows(listed: Vec<Resource>) -> Option<Vec<Row>> {
    let colliding = duplicate_plugin_names(&listed);
    listed
        .into_iter()
        .map(|resource| {
            let human_name = human_name(&resource)?;
            let display_name =
                display_name(&resource, &human_name, colliding.contains(&resource.name));
            let updated_ms = parse_iso_ms(&resource.updated_at)?;
            Some(Row {
                resource,
                display_name,
                human_name,
                updated_ms,
            })
        })
        .collect()
}

/// A flat table (`renderFlatResourceListTable`) or one type's table in the grouped list,
/// then the hidden-rows hint. `None` for a cell this port does not measure.
fn render_section(
    rows: &[Row],
    show_id: bool,
    limit: Option<usize>,
    clock: &Clock,
    summary: Option<&str>,
) -> Option<String> {
    let visible = &rows[..limit.map_or(rows.len(), |l| l.min(rows.len()))];
    let hidden = rows.len() - visible.len();
    let mut columns = Vec::new();
    if show_id {
        columns.push(Column {
            header: "ID",
            width: 13,
            min_width: Some(13),
            width_share: Some(0.18),
            fit_content: false,
            word_boundary: false,
        });
    }
    // hasListNamespace is always true: an empty namespace shows as "global".
    columns.extend([
        Column {
            header: "NAME",
            width: 28,
            min_width: None,
            width_share: Some(0.45),
            fit_content: false,
            word_boundary: false,
        },
        Column {
            header: "NAMESPACE",
            width: 20,
            min_width: None,
            width_share: Some(0.3),
            fit_content: false,
            word_boundary: true,
        },
        Column {
            header: "UPDATED",
            width: 16,
            min_width: None,
            width_share: None,
            fit_content: true,
            word_boundary: true,
        },
    ]);
    let cells = visible
        .iter()
        .map(|row| {
            let mut cells = Vec::new();
            if show_id {
                cells.push(shorten_id(&row.resource.id));
            }
            cells.push(format!("  {}", row.human_name));
            cells.push(list_namespace(&row.resource));
            cells.push(clock.relative(row.updated_ms)?);
            cells.iter().all(|c| printable(c)).then_some(cells)
        })
        .collect::<Option<Vec<_>>>()?;
    let mut text = render_wrapped(&columns, &cells, summary)?;
    if hidden > 0 {
        let noun = if hidden == 1 { "resource" } else { "resources" };
        text.push_str(&format!(
            "\n  ... and {hidden} more {noun} (use --all to show all)"
        ));
    }
    Some(text)
}

/// `shortenId` (`src/ui/format.ts`).
pub(super) fn shorten_id(id: &str) -> String {
    if id.chars().count() <= 10 || !id.is_ascii() {
        return id.to_owned();
    }
    format!("{}...{}", &id[..4], &id[id.len() - 4..])
}

/// `formatResourceListNamespace`.
fn list_namespace(resource: &Resource) -> String {
    let ns = trim(&resource.namespace);
    if ns.is_empty() {
        return "global".into();
    }
    if resource.origin_kind == "marketplace_link" {
        let mut parts = resource.origin_ref.split('@');
        if let (Some(plugin), Some(marketplace)) = (parts.next(), parts.next())
            && !plugin.is_empty()
            && !marketplace.is_empty()
            && ns == plugin
        {
            return format!("{marketplace}/{plugin}");
        }
    }
    ns.to_owned()
}

/// `duplicatePluginNames`: trimmed plugin names listed twice or more.
fn duplicate_plugin_names(resources: &[Resource]) -> HashSet<String> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for r in resources.iter().filter(|r| r.resource_type == "plugin") {
        let name = trim(&r.name);
        if !name.is_empty() {
            *counts.entry(name).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .filter(|(_, n)| *n >= 2)
        .map(|(name, _)| name.to_owned())
        .collect()
}

/// `formatResourceDisplayName` with `disambiguatePlugin`.
pub(super) fn display_name(resource: &Resource, human: &str, disambiguate: bool) -> String {
    if resource.resource_type == "instruction" || is_agents_md(resource) {
        return human.to_owned();
    }
    let ns = trim(&resource.namespace);
    if resource.resource_type == "plugin" {
        if !disambiguate {
            return human.to_owned();
        }
        let origin = trim(&resource.origin_ref);
        if origin.contains('@') {
            return origin.to_owned();
        }
    }
    if ns.is_empty() {
        human.to_owned()
    } else {
        format!("{human}@{ns}")
    }
}

/// `isAgentsMdResource`.
fn is_agents_md(resource: &Resource) -> bool {
    if resource.name == "agents-instructions" {
        return true;
    }
    let source = resource.source.replace('\\', "/");
    let source = source.trim_end_matches('/');
    !source.is_empty() && (source == "AGENTS.md" || source.ends_with("/AGENTS.md"))
}

/// `resourceHumanName`. `None` for a hook whose text is not ASCII, where JavaScript's
/// regular expressions and case mapping are not ported.
pub(super) fn human_name(resource: &Resource) -> Option<String> {
    if resource.resource_type == "instruction" || is_agents_md(resource) {
        return Some(instruction_label(resource));
    }
    if resource.resource_type == "hook" {
        return hook_label(resource);
    }
    Some(resource.name.clone())
}

/// `formatInstructionInventoryLabel`.
fn instruction_label(resource: &Resource) -> String {
    let source = resource.source.replace('\\', "/");
    let file = source
        .split('/')
        .rfind(|p| !p.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            let name = resource.name.as_str();
            if is_agents_md(resource) {
                Some("AGENTS.md".into())
            } else if name == "claude-instructions" {
                Some("CLAUDE.md".into())
            } else if name.ends_with("-instructions") {
                Some("AGENTS.md".into())
            } else {
                None
            }
        });
    let Some(file) = file else {
        return resource.name.clone();
    };
    let ns = trim(&resource.namespace);
    let qualifier = if !ns.is_empty() && ns != "global" {
        ns
    } else {
        instruction_platform(&resource.name).unwrap_or("shared")
    };
    format!("{file} ({qualifier})")
}

/// `platformForInstructionResource`: the harness name.
fn instruction_platform(name: &str) -> Option<&'static str> {
    let prefix = name.strip_suffix("-instructions")?;
    if name == "agents-instructions" {
        return None;
    }
    let platforms = platforms_rs::get_all_platforms();
    let cli = format!("{prefix}-cli");
    let code = format!("{prefix}-code");
    let dashed = format!("{prefix}-");
    platforms
        .iter()
        .find(|p| p.id == prefix)
        .or_else(|| platforms.iter().find(|p| p.id == cli))
        .or_else(|| {
            platforms
                .iter()
                .find(|p| p.id == code || p.id.starts_with(&dashed))
        })
        .map(|p| p.name)
}

const KNOWN_HOOK_EVENTS: [&str; 11] = [
    "SessionStart",
    "SessionEnd",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "Notification",
    "PermissionRequest",
    "PreCompact",
    "Stop",
    "SubagentStop",
    "Setup",
];

const LAUNCHERS: [&str; 26] = [
    "node",
    "nodejs",
    "bun",
    "deno",
    "python",
    "python3",
    "python2",
    "bash",
    "sh",
    "zsh",
    "fish",
    "cmd",
    "cmd.exe",
    "powershell",
    "powershell.exe",
    "pwsh",
    "npx",
    "pnpm",
    "yarn",
    "bunx",
    "ts-node",
    "tsx",
    "env",
    "uvx",
    // LAUNCHER_FOLLOWERS
    "dlx",
    "exec",
];

/// A metadata string field, trimmed (`stringField`).
fn string_field<'a>(metadata: &'a Value, key: &str) -> &'a str {
    metadata.get(key).and_then(Value::as_str).map_or("", trim)
}

/// `formatHookInventoryLabel(hookDisplayInputFromResource(resource))` for a stored hook.
fn hook_label(resource: &Resource) -> Option<String> {
    // asHookMetadata: only a plain object.
    let empty = Value::Null;
    let metadata = if resource.metadata.is_object() {
        &resource.metadata
    } else {
        &empty
    };
    let event = string_field(metadata, "event");
    let script = string_field(metadata, "script");
    if ![resource.name.as_str(), &resource.content, event, script]
        .iter()
        .all(|s| s.is_ascii())
    {
        return None;
    }
    let command = if script.is_empty() {
        trim(&resource.content)
    } else {
        script
    };
    let short = command_short_token(command);
    let raw = if event.is_empty() {
        event_from_name(&resource.name)
    } else {
        Some(event.to_owned())
    };
    let event = raw
        .filter(|e| !e.is_empty())
        .map(|e| normalize_event(&e))
        .unwrap_or_default();
    Some(if short.is_empty() {
        let name = trim(&resource.name);
        if name.is_empty() {
            event
        } else {
            name.to_owned()
        }
    } else if event.is_empty() {
        short
    } else {
        format!("{event}: {short}")
    })
}

fn compact_event_key(value: &str) -> String {
    value
        .chars()
        .filter(|c| !(*c == '_' || *c == '-' || c.is_ascii_whitespace() || *c == '\x0b'))
        .collect::<String>()
        .to_ascii_lowercase()
}

fn capitalize_first(value: &str) -> String {
    let mut chars = value.chars();
    chars.next().map_or(String::new(), |c| {
        format!("{}{}", c.to_ascii_uppercase(), chars.as_str())
    })
}

/// `/[_\-\s]/` on ASCII.
fn is_separator(c: char) -> bool {
    c == '_' || c == '-' || c.is_ascii_whitespace() || c == '\x0b'
}

/// `normalizeHookEventName`.
fn normalize_event(event: &str) -> String {
    let trimmed = trim(event);
    if trimmed.is_empty() {
        return String::new();
    }
    let compact = compact_event_key(trimmed);
    if let Some(known) = KNOWN_HOOK_EVENTS
        .iter()
        .find(|e| e.to_ascii_lowercase() == compact)
    {
        return (*known).to_owned();
    }
    let mut chars = trimmed.chars();
    if chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric())
    {
        return capitalize_first(trimmed);
    }
    trimmed
        .split(is_separator)
        .filter(|p| !p.is_empty())
        .map(capitalize_first)
        .collect()
}

/// `eventFromHookResourceName`.
fn event_from_name(name: &str) -> Option<String> {
    let trimmed = trim(name);
    if trimmed.is_empty() {
        return None;
    }
    let compact = compact_event_key(trimmed);
    let mut known = KNOWN_HOOK_EVENTS;
    known.sort_by_key(|e| std::cmp::Reverse(e.len()));
    if let Some(event) = known
        .iter()
        .find(|e| compact.starts_with(&e.to_ascii_lowercase()))
    {
        return Some((*event).to_owned());
    }
    match trimmed.find(is_separator) {
        Some(dash) if dash > 0 => Some(normalize_event(&trimmed[..dash])),
        _ => Some(normalize_event(trimmed)),
    }
}

/// `stripWrappingQuotes`.
fn strip_wrapping_quotes(token: &str) -> &str {
    let quoted = |q: char| token.starts_with(q) && token.ends_with(q);
    if quoted('"') || quoted('\'') {
        token.get(1..token.len() - 1).unwrap_or("")
    } else {
        token
    }
}

/// `pathBasename`.
fn path_basename(path: &str) -> String {
    let trimmed = strip_wrapping_quotes(trim(path)).trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed
        .split(['/', '\\'])
        .rfind(|p| !p.is_empty())
        .unwrap_or(trimmed)
        .to_owned()
}

/// `hookCommandShortToken`.
fn command_short_token(command: &str) -> String {
    let trimmed = trim(command);
    if trimmed.is_empty() {
        return String::new();
    }
    // INFALLIBLE: literal patterns.
    let token_re = Regex::new(r#""([^"]*)"|'([^']*)'|(\S+)"#).expect("pattern");
    let assign_re = Regex::new(r"^\w+=").expect("pattern");
    let tokens: Vec<&str> = token_re
        .captures_iter(trimmed)
        .filter_map(|c| c.get(1).or_else(|| c.get(2)).or_else(|| c.get(3)))
        .map(|m| m.as_str())
        .filter(|t| !t.is_empty() && !assign_re.is_match(t))
        .collect();
    let Some(first) = tokens.first() else {
        return path_basename(trimmed);
    };
    tokens
        .iter()
        .find(|t| {
            !t.starts_with('-') && !LAUNCHERS.contains(&path_basename(t).to_lowercase().as_str())
        })
        .map_or_else(|| path_basename(first), |t| path_basename(t))
}

/// `Date.parse` of `toISOString`'s form (`YYYY-MM-DDTHH:MM:SS[.sss]Z`), in milliseconds.
pub(super) fn parse_iso_ms(value: &str) -> Option<i64> {
    let b = value.as_bytes();
    let digits = |range: std::ops::Range<usize>| -> Option<i64> {
        let part = value.get(range)?;
        part.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| part.parse().ok())?
    };
    let shape = matches!(b.len(), 20 | 24)
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b'T'
        && b[13] == b':'
        && b[16] == b':'
        && b[b.len() - 1] == b'Z'
        && (b.len() == 20 || b[19] == b'.');
    if !shape {
        return None;
    }
    let (y, m, d) = (digits(0..4)?, digits(5..7)?, digits(8..10)?);
    let (h, min, s) = (digits(11..13)?, digits(14..16)?, digits(17..19)?);
    let ms = if b.len() == 24 { digits(20..23)? } else { 0 };
    if !(1..=12).contains(&m) || d < 1 || d > days_in_month(y, m) || h > 23 || min > 59 || s > 59 {
        return None;
    }
    Some(((days_from_civil(y, m, d) * 24 + h) * 60 + min) * 60_000 + s * 1000 + ms)
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 (Howard Hinnant's `days_from_civil`).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `(year, month, day)` of a day count since 1970-01-01 (`civil_from_days`).
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// `Date.now()` and whether the local time zone is UTC.
pub(super) struct Clock {
    now_ms: i64,
    pub(super) utc: bool,
}

impl Clock {
    pub(super) fn now(host: &dyn crate::Host) -> Option<Clock> {
        Some(Clock {
            now_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_millis()
                .try_into()
                .ok()?,
            utc: matches!(host.var("TZ").as_deref(), Some("UTC" | "Etc/UTC")),
        })
    }

    /// `formatAbsoluteTime(ms, { includeTime: true })`. `None` outside UTC.
    pub(super) fn absolute(&self, ms: i64) -> Option<String> {
        const DAY: i64 = 86_400_000;
        if !self.utc {
            return None;
        }
        let (y, m, d) = civil_from_days(ms.div_euclid(DAY));
        let secs = ms.rem_euclid(DAY) / 1000;
        Some(format!(
            "{y}-{m:02}-{d:02} {:02}:{:02}:{:02}",
            secs / 3600,
            secs / 60 % 60,
            secs % 60
        ))
    }

    /// `formatRelativeTime`. `None` for an absolute date outside UTC: the original prints
    /// it in the local time zone, which is not ported.
    pub(super) fn relative(&self, ms: i64) -> Option<String> {
        const MINUTE: i64 = 60_000;
        const HOUR: i64 = 60 * MINUTE;
        const DAY: i64 = 24 * HOUR;
        let diff = self.now_ms - ms;
        let ago = |n: i64, noun: &str| format!("{n} {noun}{} ago", if n == 1 { "" } else { "s" });
        Some(if diff < MINUTE {
            ago((diff.div_euclid(1000)).max(1), "second")
        } else if diff < HOUR {
            ago(diff / MINUTE, "minute")
        } else if diff < DAY {
            ago(diff / HOUR, "hour")
        } else if diff <= 30 * DAY {
            ago(diff / DAY, "day")
        } else if self.utc {
            let (y, m, d) = civil_from_days(ms.div_euclid(DAY));
            format!("{y}-{m:02}-{d:02}")
        } else {
            return None;
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        vars: Vec<(&'static str, &'static str)>,
        stdin: bool,
        stdout: bool,
    }

    impl crate::Host for Fake {
        fn var(&self, name: &str) -> Option<String> {
            self.vars
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_owned())
        }
        fn stdout_is_tty(&self) -> bool {
            self.stdout
        }
        fn stderr_is_tty(&self) -> bool {
            false
        }
        fn stdin_is_tty(&self) -> bool {
            self.stdin
        }
        fn profile_names(&mut self) -> crate::ProfileNames {
            crate::ProfileNames::Failed
        }
        fn telemetry_prologue(&mut self, _: &[String]) {}
    }

    fn prompts(
        vars: &[(&'static str, &'static str)],
        tty: (bool, bool),
        args: &[&str],
        json: bool,
    ) -> bool {
        let host = Fake {
            vars: vars.to_vec(),
            stdin: tty.0,
            stdout: tty.1,
        };
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        let shown = |_: u8, _: bool| true;
        wizard(
            &Ctx {
                host: &host,
                args: &args,
                shown: &shown,
            },
            json,
        )
    }

    #[test]
    fn wizard_like_should_use_wizard() {
        const FORCE: (&str, &str) = ("HARNESSTAP_FORCE_WIZARD", "1");
        assert!(!prompts(&[], (false, false), &[], false));
        assert!(prompts(&[FORCE], (false, false), &[], false));
        assert!(prompts(&[], (true, false), &[], false));
        assert!(prompts(&[], (false, true), &[], false));
        assert!(!prompts(
            &[("HARNESSTAP_FORCE_WIZARD", "yes")],
            (false, false),
            &[],
            false
        ));
        for ci in ["0", "false", "no", " ", "FALSE"] {
            assert!(
                prompts(&[FORCE, ("CI", ci)], (false, false), &[], false),
                "{ci}"
            );
        }
        assert!(!prompts(
            &[FORCE, ("CI", " 1 ")],
            (false, false),
            &[],
            false
        ));
        assert!(!prompts(
            &[FORCE, ("HARNESSTAP_NO_INTERACTIVE", "1")],
            (false, false),
            &[],
            false
        ));
        assert!(prompts(
            &[FORCE, ("HARNESSTAP_NO_INTERACTIVE", "0")],
            (false, false),
            &[],
            false
        ));
        assert!(!prompts(
            &[FORCE],
            (false, false),
            &["--no-interactive"],
            false
        ));
        assert!(!prompts(&[FORCE], (false, false), &[], true));
    }

    #[test]
    fn relative_time_like_format_ts() {
        let at = parse_iso_ms("2026-03-01T12:00:00.000Z").unwrap();
        let clock = |now_ms, utc| Clock { now_ms, utc };
        assert_eq!(
            clock(at - 5_000, true).relative(at).unwrap(),
            "1 second ago"
        );
        assert_eq!(
            clock(at + 59_999, true).relative(at).unwrap(),
            "59 seconds ago"
        );
        assert_eq!(
            clock(at + 60_000, true).relative(at).unwrap(),
            "1 minute ago"
        );
        assert_eq!(
            clock(at + 7_200_000, true).relative(at).unwrap(),
            "2 hours ago"
        );
        let day = 86_400_000;
        assert_eq!(
            clock(at + 30 * day, false).relative(at).unwrap(),
            "30 days ago"
        );
        assert_eq!(
            clock(at + 31 * day, true).relative(at).unwrap(),
            "2026-03-01"
        );
        assert!(clock(at + 31 * day, false).relative(at).is_none());
    }

    #[test]
    fn parses_iso_strings_only() {
        assert_eq!(parse_iso_ms("1970-01-01T00:00:01Z"), Some(1000));
        assert_eq!(
            parse_iso_ms("2024-02-29T00:00:00.000Z"),
            Some(1_709_164_800_000)
        );
        assert_eq!(
            civil_from_days(1_709_164_800_000 / 86_400_000),
            (2024, 2, 29)
        );
        for bad in [
            "2023-02-29T00:00:00Z",
            "2024-01-01 00:00:00",
            "2024-01-01T00:00:00+01:00",
            "",
        ] {
            assert_eq!(parse_iso_ms(bad), None, "{bad}");
        }
    }

    #[test]
    fn hook_short_tokens() {
        assert_eq!(
            command_short_token("FOO=1 node ./scripts/check.js --x"),
            "check.js"
        );
        assert_eq!(
            command_short_token("\"/usr/bin/python3\" -u 'a b/run.py'"),
            "run.py"
        );
        assert_eq!(command_short_token("npx -y"), "npx");
        assert_eq!(
            event_from_name("pre_tool_use-lint").as_deref(),
            Some("PreToolUse")
        );
        assert_eq!(event_from_name("on-save").as_deref(), Some("On"));
        assert_eq!(normalize_event("before_build step"), "BeforeBuildStep");
    }
}
