//! The read-only `marketplace` subcommands (`src/cli/commands/marketplace.ts`): `list`
//! (`handleMarketplaceListCommand`, `listMarketplaces`, `marketplaceRowFlavors`) and `show`
//! (`handleMarketplaceShowCommand`, `listCatalogPlugins`, `marketplaceCatalogWarnings`,
//! `catalogPluginDisplayVersion`). Both read only `config.jsonc` and the stored catalogs under
//! `cache/marketplaces/<name>/catalog.json`; Claude's `known_marketplaces.json` and the
//! built-in `cursor-public` entry are not part of them (the sidecar's `listVisibleMarketplaces`
//! is not on this path).
//! `plugin search` reads the same catalogs; its `--refresh` first clones every marketplace
//! (`marketplace_refresh`), works out the answer, then replaces the cached copies.
//! Hands back: `show --refresh` (git over the network, ADR-016), the browse picker, what the
//! original throws past the action (an invalid `--format`, an unknown `show` name, a catalog
//! field it cannot read), a stored catalog without `indexVersion` 2 (`persistIndexedCatalog`
//! rewrites it), a catalog that is not UTF-8, holds a `\ud8xx` escape or an infinite number,
//! catalog fields that are not strings, and a table on a TTY.

use db_rs::paths::{harnesstap_dir, posix_join};
use emit_rs::js::{trim, truthy};
use serde_json::{Map, Value, json};
use settings_rs::{PluginMarketplaceEntry, load_settings};
use ui_rs::{Column, TableOptions, render_table};

use super::marketplace_refresh;
use super::mcp::undriven;
use super::resource::wizard;
use super::{Ctx, Format, Printed, fail, output_format, print_json, theme};
use crate::commander::ActionCall;

/// The marketplace `listCatalogSearchMarketplaces` adds to the registered ones.
const BUILTIN_MARKETPLACE: &str = "cursor-public";

fn registered(ctx: &Ctx) -> (String, Vec<PluginMarketplaceEntry>) {
    let dir = harnesstap_dir(ctx);
    let marketplaces = load_settings(&dir).marketplaces;
    (dir, marketplaces)
}

/// The marketplace every install has.
fn builtin() -> PluginMarketplaceEntry {
    PluginMarketplaceEntry {
        name: BUILTIN_MARKETPLACE.into(),
        url: "https://github.com/cursor/plugins.git".into(),
        platforms: vec!["cursor".into(), "claude-code".into()],
        tracked_branches: None,
    }
}

/// The marketplace of `name`: registered, else the built-in one, else a well-known one.
pub(super) fn known(ctx: &Ctx, name: &str) -> Option<PluginMarketplaceEntry> {
    let (_, marketplaces) = registered(ctx);
    let registered = marketplaces.into_iter().find(|m| m.name == name);
    registered
        .or_else(|| Some(builtin()).filter(|m| m.name == name))
        .or_else(|| {
            Some(PluginMarketplaceEntry {
                name: name.to_owned(),
                url: plugin_model_rs::resolve::well_known_marketplace_url(name)?.to_owned(),
                platforms: vec!["claude-code".into()],
                tracked_branches: None,
            })
        })
}

/// `readStoredCatalog`, then `persistIndexedCatalog`'s check: `Some(None)` when there is no
/// readable catalog, `None` (hand back) when the original would rewrite it or read it
/// differently.
pub(super) fn stored_catalog(dir: &str, name: &str) -> Option<Option<Map<String, Value>>> {
    stored_catalog_at(&posix_join(&[
        dir,
        "cache",
        "marketplaces",
        name,
        "catalog.json",
    ]))
}

fn stored_catalog_at(path: &str) -> Option<Option<Map<String, Value>>> {
    let Ok(bytes) = std::fs::read(path) else {
        return Some(None);
    };
    let text = String::from_utf8(bytes).ok()?;
    // js-json-rs reads a lone surrogate as U+FFFD; JSON.stringify writes it escaped.
    let lower = text.to_ascii_lowercase();
    if [
        "\\ud8", "\\ud9", "\\uda", "\\udb", "\\udc", "\\udd", "\\ude", "\\udf",
    ]
    .iter()
    .any(|s| lower.contains(s))
    {
        return None;
    }
    let Ok(parsed) = js_json_rs::parse_bounded(&text)? else {
        return Some(None);
    };
    let Value::Object(raw) = parsed.to_value()? else {
        return Some(None);
    };
    if !matches!(raw.get("plugins"), Some(Value::Array(_))) {
        return Some(None);
    }
    if raw.get("indexVersion").and_then(Value::as_f64) != Some(2.0) {
        return None;
    }
    Some(Some(raw))
}

/// `listCatalogPlugins` on a [`stored_catalog`].
pub(super) fn plugins_of(stored: Option<&Map<String, Value>>) -> Vec<Value> {
    stored
        .and_then(|raw| raw["plugins"].as_array().cloned())
        .unwrap_or_default()
}

/// `marketplaceRowFlavors`. `None` hands back.
fn row_flavors(dir: &str, entry: &PluginMarketplaceEntry) -> Option<Vec<String>> {
    let mut flavors: Vec<String> = Vec::new();
    for plugin in plugins_of(stored_catalog(dir, &entry.name)?.as_ref()) {
        // `plugin.flavor` throws on null; other values the port does not print.
        let flavor = plugin.as_object()?.get("flavor");
        if !flavor.is_some_and(truthy) {
            continue;
        }
        let flavor = flavor?.as_str()?;
        if !flavors.iter().any(|f| f == flavor) {
            flavors.push(flavor.to_owned());
        }
    }
    Some(if flavors.is_empty() {
        entry.platforms.clone()
    } else {
        flavors
    })
}

fn column(header: &str, width: i64, truncate: bool) -> Column<'_> {
    Column {
        header,
        width,
        truncate,
        ..Column::default()
    }
}

/// `formatCount`.
fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

/// `marketplace list` (alias `ls`).
pub(super) fn list(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let json = matches!(output_format(call).ok()?, Format::Json);
    let (dir, marketplaces) = registered(ctx);
    let mut rows = Vec::new();
    for entry in &marketplaces {
        rows.push((entry, row_flavors(&dir, entry)?));
    }
    if json {
        let items: Vec<Value> = rows
            .iter()
            .map(|(entry, flavors)| {
                let mut item = entry.to_value();
                item["flavors"] = json!(flavors);
                item
            })
            .collect();
        return Some(print_json(&json!({ "marketplaces": items })));
    }
    if rows.is_empty() {
        let mut out = Printed::styled();
        out.info("No marketplaces configured.");
        return Some(out);
    }
    let summary = count(rows.len(), "marketplace");
    let table = render_table(
        &theme(),
        &TableOptions {
            columns: vec![
                column("NAME", 24, false),
                column("URL", 48, false),
                column("PLATFORMS", 24, false),
            ],
            rows: rows
                .iter()
                .map(|(entry, flavors)| {
                    vec![entry.name.clone(), entry.url.clone(), flavors.join(", ")]
                })
                .collect(),
            summary: Some(&summary),
            empty: Some("No marketplaces configured."),
            ..TableOptions::default()
        },
    );
    let mut out = Printed::styled();
    out.log(&table);
    Some(out)
}

/// `String(plugin[key] ?? "")` for a string or nothing; `None` hands back.
fn text(plugin: &Map<String, Value>, key: &str) -> Option<String> {
    match plugin.get(key) {
        None | Some(Value::Null) => Some(String::new()),
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => None,
    }
}

/// `plugin[key]?.trim()` (it throws on a value that is not a string).
fn trimmed(plugin: &Map<String, Value>, key: &str) -> Option<Option<String>> {
    match plugin.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(Value::String(s)) => Some(Some(trim(s).to_owned())),
        Some(_) => None,
    }
}

/// `catalogPluginDisplayVersion`. `None` hands back.
fn display_version(plugin: &Map<String, Value>) -> Option<String> {
    let commit_sha =
        |v: &str| (7..=40).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_hexdigit());
    if let Some(version) = trimmed(plugin, "version")?.filter(|v| !v.is_empty() && !commit_sha(v)) {
        return Some(version);
    }
    Some(trimmed(plugin, "manifestVersion")?.unwrap_or_default())
}

/// `marketplace show <name>`.
pub(super) fn show(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let json = matches!(output_format(call).ok()?, Format::Json);
    let name = call.args.first()?.as_str()?;
    let (dir, marketplaces) = registered(ctx);
    // requireMarketplaceEntry throws past the action; --refresh runs git.
    if !marketplaces.iter().any(|e| e.name == name)
        || call.opts().get("refresh").is_some_and(truthy)
    {
        return None;
    }
    let stored = stored_catalog(&dir, name)?;
    let plugins = plugins_of(stored.as_ref());
    let warnings: Vec<String> = match stored.as_ref().and_then(|s| s.get("warnings")) {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|w| w.as_str().map(str::to_owned))
            .collect::<Option<_>>()?,
        Some(_) => return None,
    };
    if wizard(ctx, json) {
        return None;
    }
    if json {
        let mut out = Map::new();
        out.insert("name".into(), json!(name));
        out.insert("plugins".into(), Value::Array(plugins));
        if !warnings.is_empty() {
            out.insert("warnings".into(), json!(warnings));
        }
        return Some(print_json(&Value::Object(out)));
    }
    if plugins.is_empty() {
        let mut out = Printed::styled();
        for warning in &warnings {
            out.warn(warning);
        }
        out.info(&format!(
            "No plugins in catalog for \"{name}\". Try: marketplace show {name} --refresh"
        ));
        return Some(out);
    }
    let mut rows = Vec::new();
    for plugin in &plugins {
        let plugin = plugin.as_object()?;
        rows.push(vec![
            text(plugin, "name")?,
            text(plugin, "flavor")?,
            text(plugin, "ref")?,
            display_version(plugin)?,
            text(plugin, "description")?,
        ]);
    }
    let summary = count(plugins.len(), "plugin");
    let empty = format!("No plugins in catalog for \"{name}\".");
    let table = render_table(
        &theme(),
        &TableOptions {
            columns: vec![
                column("NAME", 24, false),
                column("FLAVOR", 16, false),
                column("REF", 32, false),
                column("VERSION", 12, false),
                column("DESCRIPTION", 40, true),
            ],
            rows,
            summary: Some(&summary),
            empty: Some(&empty),
            ..TableOptions::default()
        },
    );
    let mut out = Printed::styled();
    for warning in &warnings {
        out.warn(warning);
    }
    out.log(&table);
    Some(out)
}

/// A string a query is compared with, lower case. `None` hands back.
fn searched(plugin: &Map<String, Value>, key: &str, words: &mut Vec<String>) -> Option<()> {
    match plugin.get(key) {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) => words.push(s.to_lowercase()),
        Some(_) => return None,
    }
    Some(())
}

/// What `pluginMatchesQuery` compares. `None` hands back a field it cannot read.
fn haystack(plugin: &Map<String, Value>) -> Option<Vec<String>> {
    let mut words = vec![
        plugin.get("name")?.as_str()?.to_lowercase(),
        plugin.get("ref")?.as_str()?.to_lowercase(),
    ];
    searched(plugin, "description", &mut words)?;
    for key in ["tags", "contents"] {
        let items = match plugin.get(key) {
            None | Some(Value::Null) => continue,
            Some(Value::Array(items)) => items,
            Some(_) => return None,
        };
        for item in items {
            if key == "tags" {
                words.push(item.as_str()?.to_lowercase());
            } else {
                let item = item.as_object()?;
                words.push(item.get("name")?.as_str()?.to_lowercase());
                searched(item, "description", &mut words)?;
            }
        }
    }
    Some(words)
}

/// `plugin search [query]` (`handlePluginSearchCommand`) over the stored catalogs, refreshed
/// first with `--refresh`. Hands back the browse picker, and a refresh on a terminal.
pub(super) fn search(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let json = match output_format(call) {
        Ok(format) => matches!(format, Format::Json),
        Err(printed) => return ctx.answers(printed.themed).then_some(printed),
    };
    let (dir, mut marketplaces) = registered(ctx);
    if !marketplaces.iter().any(|m| m.name == BUILTIN_MARKETPLACE) {
        marketplaces.push(builtin());
    }
    if !call.opts().get("refresh").is_some_and(truthy) {
        let stored = |name: &str| stored_catalog(&dir, name);
        return search_in(call, ctx, json, &marketplaces, stored);
    }
    if wizard(ctx, json) || !ctx.answers(!json) || !super::add::root_locale(ctx) {
        return None;
    }
    marketplace_refresh::supported(&marketplaces)?;
    let token = super::clone::github_token(ctx)?;
    let mut prepared: Vec<marketplace_refresh::Prepared> = Vec::new();
    for entry in &marketplaces {
        match marketplace_refresh::prepare(ctx, &dir, entry, token.as_deref()) {
            Some(next) => prepared.push(next),
            None => {
                prepared.iter().for_each(|p| p.discard());
                return None;
            }
        }
    }
    // A catalog a checkout brings is refused, never handed back, when it cannot be listed.
    let one = |entry: &PluginMarketplaceEntry, path: &str| {
        let entry = std::slice::from_ref(entry);
        search_in(call, ctx, json, entry, |_| stored_catalog_at(path)).is_some()
    };
    let mut unlisted: Vec<&str> = Vec::new();
    for (entry, next) in marketplaces.iter().zip(&mut prepared) {
        if next.catalog().is_some_and(|path| !one(entry, &path)) {
            next.refuse();
        }
        let cached = [&dir, "cache", "marketplaces", &entry.name, "catalog.json"];
        if next.refused && !one(entry, &posix_join(&cached)) {
            unlisted.push(&entry.name);
        }
    }
    // What the original reads once every refresh is in place.
    let stored = |name: &str| {
        if unlisted.contains(&name) {
            return Some(None);
        }
        let fresh = prepared.iter().find(|p| p.name == name)?.catalog();
        fresh.map_or_else(|| stored_catalog(&dir, name), |p| stored_catalog_at(&p))
    };
    let Some(mut out) = search_in(call, ctx, json, &marketplaces, stored) else {
        prepared.iter().for_each(|p| p.discard());
        return None;
    };
    let mut failures: Vec<String> = Vec::new();
    for next in &prepared {
        // The original's refreshes are over: from here on nothing is handed back.
        if next.commit().is_none() {
            next.discard();
            failures.push(format!(
                "{}: Could not replace the cached copy.",
                undriven(&next.name)
            ));
        } else if let Some(message) = &next.failure {
            failures.push(undriven(&format!("{}: {message}", next.name)));
        }
    }
    if !failures.is_empty() {
        let failures = failures.join("; ");
        out.stderr.prepend(&format!(
            "[ht-agent] marketplace search refresh failed: {failures}\n"
        ));
    }
    Some(out)
}

/// `searchCatalogPlugins` past the refresh and `printPluginSearchResults`. `stored` reads a
/// marketplace's catalog.
fn search_in(
    call: &ActionCall,
    ctx: &Ctx,
    json: bool,
    marketplaces: &[PluginMarketplaceEntry],
    stored: impl Fn(&str) -> Option<Option<Map<String, Value>>>,
) -> Option<Printed> {
    let query = trim(super::plugin::first_arg(call).unwrap_or("")).to_lowercase();
    let mut plugins = Vec::new();
    for entry in marketplaces {
        for plugin in plugins_of(stored(&entry.name)?.as_ref()) {
            if query.is_empty()
                || haystack(plugin.as_object()?)?
                    .iter()
                    .any(|w| w.contains(&query))
            {
                plugins.push(plugin);
            }
        }
    }
    if wizard(ctx, json) {
        // With nothing to pick from, the original does not ask. It asks only where both ends
        // are a terminal, and prints the table elsewhere.
        let both = ctx.host.stdin_is_tty() == ctx.host.stdout_is_tty();
        let out = fail(
            "No plugins found. Try plugin search <query> --refresh.",
            &[],
        );
        return (plugins.is_empty() && both && ctx.answers(out.themed)).then_some(out);
    }
    if json {
        return Some(print_json(&json!({ "plugins": plugins })));
    }
    const EMPTY: &str = "No plugins matched your search.";
    let mut out = Printed::styled();
    if plugins.is_empty() {
        out.muted(EMPTY);
        return Some(out);
    }
    let mut rows = Vec::new();
    for plugin in &plugins {
        let plugin = plugin.as_object()?;
        rows.push([
            text(plugin, "name")?,
            text(plugin, "ref")?,
            display_version(plugin)?,
            text(plugin, "description")?,
        ]);
    }
    if !rows
        .iter()
        .flatten()
        .all(|cell| super::table::printable(cell))
    {
        return None;
    }
    out.stdout.push_str(&super::table::render_table(
        [
            ("NAME", 24),
            ("REF", 32),
            ("VERSION", 12),
            ("DESCRIPTION", 40),
        ],
        &rows,
        Some(&count(rows.len(), "plugin")),
        EMPTY,
    ));
    Some(out)
}
