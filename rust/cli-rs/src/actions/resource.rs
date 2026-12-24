//! `resource list` (`handleResourceListCommand` in `src/cli/commands/resource.ts`), with
//! `handlers/resource-list.ts`, the non-interactive tables of `ui/resource-list-render.ts`,
//! the names of `ui/resource-display.ts` and `ui/hook-display.ts`, and `formatRelativeTime`.
//! The wizard, a TTY, text other than printable ASCII in the table, and timestamps
//! this port does not read hand back. `resource delete` and `resource scope` live here too;
//! `show` is in `resource_show.rs`.

use std::time::{SystemTime, UNIX_EPOCH};

use agent_rs::dependency_sync::{Sync, SyncError, sync as sync_library};
use agent_rs::host_pins::shown;
use emit_rs::js::{trim, truthy, utf16_len};
use models_rs::resource::{
    ConflictPolicy, LISTABLE_RESOURCE_TYPES, ListFilters, ResolveMode, Resource, ResourceLookup,
    delete_resource, list_resources, resolve_resource,
};
use serde_json::Value;
use ui_rs::{Column, TableOptions, Token};

use super::audit::count as counted;
use super::harness::{ctx as model_ctx, open};
use super::mcp::{undriven, visible};
use super::profile::failed;
use super::sidecar::with_service;
use super::table::printable;
use super::{Ctx, Format, Printed, fail, opt_str, output_format, print_json, theme, uncolored};
use crate::commander::ActionCall;
use serializers_rs::resource_display::{display_name, duplicate_plugin_names, human_name};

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
    if !json && !ctx.answers(uncolored()) {
        return None;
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
            stdout: "No resources found.\n  → Run `ht scan` to import some.\n"
                .to_owned()
                .into(),
            stderr: Default::default(),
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
            // renderResourceTypeSubheader.
            lines.push(format!(
                "{} {}",
                theme().style_resource_type(t),
                theme().style(Token::Muted, &format!("({})", section.len()))
            ));
            let section: Vec<Row> = section.into_iter().cloned().collect();
            lines.push(render_section(&section, show_id, limit, &clock, None)?);
        }
        lines.push(String::new());
        lines.push(theme().style(Token::Info, &count(total)));
        lines.join("\n")
    };
    let mut out = Printed::styled();
    out.log(&text);
    Some(out)
}

/// `shouldUseWizard({ format, missingRequiredArgs: true })`: a run that would prompt hands back.
pub(super) fn wizard(ctx: &Ctx, json: bool) -> bool {
    let host = ctx.host;
    let ci = host
        .var("CI")
        .map(|v| trim(&v).to_lowercase())
        .is_some_and(|v| !v.is_empty() && v != "0" && v != "false" && v != "no");
    (host.var("HARNESSTAP_FORCE_WIZARD").as_deref() == Some("1")
        || (host.stdin_is_tty() && host.stdout_is_tty()))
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
                out.info(&format!(
                    "  {} {}{} {}",
                    m.id,
                    m.resource_type,
                    " ".repeat(pad),
                    m.name
                ));
            }
            out.themed = uncolored();
            Some(out)
        }
        ResourceLookup::Found { resource } => {
            if !ctx.answers(uncolored()) {
                return None;
            }
            if !delete_resource(&mctx, &resource.id).ok()? {
                return Some(not_found());
            }
            let mut out = Printed::styled();
            out.success(&format!(
                "Deleted {} {}",
                resource.resource_type,
                theme().style(Token::Accent, &format!("\"{}\"", resource.name))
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
        let mut out = Printed::styled();
        out.success(&format!(
            "Updated \"{}\" scope. {}.",
            resource.name,
            scope_line(&last)?
        ));
        out
    };
    let mut out = out;
    super::selector_notices(&mut out, true);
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
pub(super) fn scope_line(scope: &Value) -> Option<String> {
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
    let theme = theme();
    let path = |v: &str| {
        if v.is_empty() {
            theme.style(Token::Muted, ": ")
        } else {
            theme.style(Token::Path, v)
        }
    };
    let muted = |v: &str| theme.style(Token::Muted, v);
    let mut columns = Vec::new();
    if show_id {
        columns.push(Column {
            header: "ID",
            width: 13,
            min_width: Some(13),
            width_share: Some(0.18),
            wrap_on_word_boundary: Some(false),
            ..Default::default()
        });
    }
    // hasListNamespace is always true: an empty namespace shows as "global". No row is
    // selected, so the NAME column is not styled.
    columns.extend([
        Column {
            header: "NAME",
            width: 28,
            width_share: Some(0.45),
            wrap_on_word_boundary: Some(false),
            ..Default::default()
        },
        Column {
            header: "NAMESPACE",
            width: 20,
            width_share: Some(0.3),
            style: Some(&path),
            ..Default::default()
        },
        Column {
            header: "UPDATED",
            width: 16,
            fit_content: true,
            style: Some(&muted),
            ..Default::default()
        },
    ]);
    let rows = visible
        .iter()
        .map(|row| {
            let mut cells = Vec::new();
            if show_id {
                cells.push(shorten_id(&row.resource.id));
            }
            cells.push(format!("  {}", row.human_name));
            cells.push(list_namespace(&row.resource));
            cells.push(clock.relative(row.updated_ms));
            cells.iter().all(|c| printable(c)).then_some(cells)
        })
        .collect::<Option<Vec<_>>>()?;
    let mut text = ui_rs::render_table(
        &theme,
        &TableOptions {
            columns,
            rows,
            summary,
            word_wrap: Some(true),
            ..Default::default()
        },
    );
    if hidden > 0 {
        let noun = if hidden == 1 { "resource" } else { "resources" };
        text.push('\n');
        text.push_str(&theme.style(
            Token::Muted,
            &format!("  ... and {hidden} more {noun} (use --all to show all)"),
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

/// `Date.parse` of `toISOString`'s form (`YYYY-MM-DDTHH:MM:SS[.sss]Z`), in milliseconds.
pub(crate) fn parse_iso_ms(value: &str) -> Option<i64> {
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

/// `Date.now()` and the local time zone.
pub(super) struct Clock {
    now_ms: i64,
    utc: bool,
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
            utc: matches!(host.var("TZ").as_deref(), Some("" | "UTC" | "Etc/UTC")),
        })
    }

    /// `formatAbsoluteTime(ms, { includeTime: true })`: `YYYY-MM-DD HH:MM:SS` in the machine's
    /// time zone, read through SQLite's `localtime` (the C library's); UTC for a year it does
    /// not cover.
    pub(super) fn absolute(&self, ms: i64) -> String {
        const DAY: i64 = 86_400_000;
        let (y, m, d) = civil_from_days(ms.div_euclid(DAY));
        let local = || {
            rusqlite::Connection::open_in_memory()
                .ok()?
                .query_row(
                    "SELECT strftime('%Y-%m-%d %H:%M:%S', ?1, 'unixepoch', 'localtime')",
                    [ms.div_euclid(1000)],
                    |row| row.get(0),
                )
                .ok()
        };
        if !self.utc
            && (1971..2037).contains(&y)
            && let Some(text) = local()
        {
            return text;
        }
        let secs = ms.rem_euclid(DAY) / 1000;
        format!(
            "{y}-{m:02}-{d:02} {:02}:{:02}:{:02}",
            secs / 3600,
            secs / 60 % 60,
            secs % 60
        )
    }

    /// `formatRelativeTime`.
    pub(super) fn relative(&self, ms: i64) -> String {
        const MINUTE: i64 = 60_000;
        const HOUR: i64 = 60 * MINUTE;
        const DAY: i64 = 24 * HOUR;
        let diff = self.now_ms - ms;
        let ago = |n: i64, noun: &str| format!("{n} {noun}{} ago", if n == 1 { "" } else { "s" });
        if diff < MINUTE {
            ago((diff.div_euclid(1000)).max(1), "second")
        } else if diff < HOUR {
            ago(diff / MINUTE, "minute")
        } else if diff < DAY {
            ago(diff / HOUR, "hour")
        } else if diff <= 30 * DAY {
            ago(diff / DAY, "day")
        } else {
            self.absolute(ms)[..10].to_owned()
        }
    }
}

/// `resource sync [selector]`: the marketplace resources of the library, read again from what is
/// installed (`agent_rs::dependency_sync`).
pub(super) fn sync(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let json = match output_format(call) {
        Ok(format) => matches!(format, Format::Json),
        Err(refused) => return Some(refused),
    };
    let on_conflict = opt_str(call, "onConflict");
    if let Some(message) = super::apply::on_conflict_error(on_conflict) {
        return Some(fail(&message, &[]));
    }
    let set = |key: &str| super::migrate::set(call, key);
    let selector = call.args.first().and_then(Value::as_str).map(trim);
    let options = Sync {
        selector: selector.filter(|s| !s.is_empty()),
        policy: match on_conflict {
            Some("replace" | "overwrite") => Some(ConflictPolicy::Overwrite),
            Some("skip" | "ignore") => Some(ConflictPolicy::Skip),
            _ if set("overwrite") => Some(ConflictPolicy::Overwrite),
            _ => None,
        },
        force: set("force"),
        dry_run: set("dryRun"),
    };
    super::scan::library(ctx, |db| {
        let env = |name: &str| ctx.host.var(name);
        let model = model_ctx(db, &env);
        let report = match with_service(ctx, |service| sync_library(service, &model, &options)) {
            Ok(report) => report,
            Err(e) => {
                let named = quote_name(&visible(options.selector.unwrap_or_default()));
                return Some(match e {
                    SyncError::NotFound => fail(
                        &format!("Resource not found: {named}."),
                        &["Run ht resource list to see your resources."],
                    ),
                    SyncError::Ambiguous(matches) => {
                        let mut out = fail(&format!("Ambiguous resource name: {named}."), &[]);
                        for found in matches {
                            let line = format!(
                                "  {} {:<14} {}",
                                found.id,
                                found.resource_type,
                                visible(&found.name)
                            );
                            let line = theme().style(Token::Muted, &line);
                            out.stderr.push_str(&format!("{line}\n"));
                        }
                        out
                    }
                    SyncError::NotLinked(found) => fail(
                        &format!(
                            "{} {} does not come from a marketplace, so there is nothing to sync.",
                            found.resource_type,
                            quote_name(&visible(&found.name))
                        ),
                        &[],
                    ),
                    SyncError::Failed(message) => fail(&visible(&message), &[]),
                });
            }
        };
        let stale = set("check") && !report.stale.is_empty();
        if json {
            let mut out = print_json(&report.to_value());
            out.code = u8::from(stale || !report.failed.is_empty());
            return Some(out);
        }
        let mut out = Printed::styled();
        for (name, url) in &report.added {
            out.info(&undriven(&format!(
                "Added marketplace {name} ({})",
                shown(url)
            )));
        }
        let sentence = |reason: &str| visible(reason).trim_end_matches('.').to_owned();
        if report.checked == 0 && !report.failed.is_empty() {
            let lines = report.failed.iter().map(|f| {
                format!(
                    "Could not install {}: {}.",
                    visible(&f.reference),
                    sentence(&f.reason)
                )
            });
            let lines = lines.collect::<Vec<_>>().join("\n");
            return Some(failed(out, &lines, &[]));
        }
        out.success(&format!(
            "Checked {} \u{b7} {} updated, {} unchanged, {} skipped, {} stale",
            counted(report.checked, "resource"),
            report.updated.len(),
            report.unchanged.len(),
            report.skipped.len(),
            report.stale.len()
        ));
        for (row, reason) in &report.stale {
            out.warn(&visible(&format!(
                "{}:{}: {reason}",
                row.resource_type, row.name
            )));
        }
        for f in &report.failed {
            if !report.stale.iter().any(|(_, reason)| *reason == f.reason) {
                out.warn(&visible(&format!("{}: {}", f.reference, f.reason)));
            }
        }
        if !report.failed.is_empty() {
            let mut names: Vec<String> = Vec::new();
            for f in &report.failed {
                let name = visible(&f.reference);
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            let verb = if report.failed.iter().all(|f| f.install) {
                "install"
            } else {
                "sync"
            };
            let message = format!("Could not {verb} {}.", names.join(", "));
            return Some(failed(out, &message, &[]));
        }
        if stale {
            let stale = report.stale.len();
            let verb = if stale == 1 { "is" } else { "are" };
            let message = format!("{} {verb} stale.", counted(stale, "linked resource"));
            return Some(failed(out, &message, &[]));
        }
        Some(out)
    })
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
        assert!(!prompts(&[], (true, false), &[], false));
        assert!(!prompts(&[], (false, true), &[], false));
        assert!(prompts(&[], (true, true), &[], false));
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
        assert_eq!(clock(at - 5_000, true).relative(at), "1 second ago");
        assert_eq!(clock(at + 59_999, true).relative(at), "59 seconds ago");
        assert_eq!(clock(at + 60_000, true).relative(at), "1 minute ago");
        assert_eq!(clock(at + 7_200_000, true).relative(at), "2 hours ago");
        let day = 86_400_000;
        assert_eq!(clock(at + 30 * day, false).relative(at), "30 days ago");
        assert_eq!(clock(at + 31 * day, true).relative(at), "2026-03-01");
        let local = clock(at + 31 * day, false).absolute(at);
        assert!(local.starts_with("2026-0") && local.len() == 19, "{local}");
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
}
