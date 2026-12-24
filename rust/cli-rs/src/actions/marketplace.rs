//! The read-only `marketplace` subcommands (`src/cli/commands/marketplace.ts`): `list`
//! (`handleMarketplaceListCommand`, `listMarketplaces`, `marketplaceRowFlavors`) and `show`
//! (`handleMarketplaceShowCommand`, `listCatalogPlugins`, `marketplaceCatalogWarnings`,
//! `catalogPluginDisplayVersion`). Both read only `config.jsonc` and the stored catalogs under
//! `cache/marketplaces/<name>/catalog.json`; Claude's `known_marketplaces.json` and the
//! built-in `cursor-public` entry are not part of them (the sidecar's `listVisibleMarketplaces`
//! is not on this path).
//! `plugin search` reads the same catalogs; its `--refresh` first clones every marketplace
//! (`marketplace_refresh`), works out the answer, then replaces the cached copies.
//! A stored catalog is listed as it is: one without `indexVersion` 2 is not rewritten, an entry
//! that is no object is left out, and a field that is no string is printed as `String` writes it
//! (ADR-033). Hands back the browse picker.

use db_rs::paths::{harnesstap_dir, posix_join};
use emit_rs::js::{trim, truthy};
use serde_json::{Map, Value, json};
use settings_rs::{PluginMarketplaceEntry, load_settings};
use ui_rs::{Column, TableOptions, render_table};

use super::marketplace_refresh;
use super::mcp::undriven;
use super::resource::wizard;
use super::{Ctx, Format, Printed, fail, output_format, print_json, theme, thrown, uncolored};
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

fn catalog_path(dir: &str, name: &str) -> String {
    posix_join(&[dir, "cache", "marketplaces", name, "catalog.json"])
}

/// `readStoredCatalog`: `None` when there is no readable catalog.
pub(super) fn stored_catalog(dir: &str, name: &str) -> Option<Map<String, Value>> {
    stored_catalog_at(&catalog_path(dir, name))
}

/// The catalog a check relies on: `None` when nothing is stored, an error when what is stored
/// does not hold the warnings of this version's index.
pub(super) fn checked_catalog(dir: &str, name: &str) -> Result<Option<Map<String, Value>>, String> {
    let path = catalog_path(dir, name);
    if std::fs::symlink_metadata(&path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        return Ok(None);
    }
    stored_catalog_at(&path)
        .filter(|raw| raw.get("indexVersion").and_then(Value::as_f64) == Some(2.0))
        .filter(|raw| match raw.get("warnings") {
            None | Some(Value::Null) => true,
            Some(Value::Array(warnings)) => warnings.iter().all(Value::is_string),
            Some(_) => false,
        })
        .map(Some)
        .ok_or_else(|| {
            format!(
                "Cannot attach a plugin of {0}: its stored catalog is out of date or cannot be read. Refresh it: ht marketplace show {0} --refresh",
                undriven(name)
            )
        })
}

fn stored_catalog_at(path: &str) -> Option<Map<String, Value>> {
    let bytes = std::fs::read(path).ok()?;
    let parsed = js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes))?.ok()?;
    match parsed.to_value()? {
        Value::Object(raw) if raw.get("plugins").is_some_and(Value::is_array) => Some(raw),
        _ => None,
    }
}

/// `listCatalogPlugins` on a [`stored_catalog`].
pub(super) fn plugins_of(stored: Option<&Map<String, Value>>) -> Vec<Value> {
    stored
        .and_then(|raw| raw["plugins"].as_array())
        .map(|plugins| plugins.iter().filter(|p| p.is_object()).cloned().collect())
        .unwrap_or_default()
}

/// `marketplaceRowFlavors`.
fn row_flavors(dir: &str, entry: &PluginMarketplaceEntry) -> Vec<String> {
    let mut flavors: Vec<String> = Vec::new();
    for plugin in plugins_of(stored_catalog(dir, &entry.name).as_ref()) {
        let flavor = text(&plugin, "flavor");
        if !flavor.is_empty() && !flavors.contains(&flavor) {
            flavors.push(flavor);
        }
    }
    if flavors.is_empty() {
        entry.platforms.clone()
    } else {
        flavors
    }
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
    let json = match output_format(call) {
        Ok(format) => matches!(format, Format::Json),
        Err(printed) => return Some(printed),
    };
    let (dir, marketplaces) = registered(ctx);
    let mut rows = Vec::new();
    for entry in &marketplaces {
        rows.push((entry, row_flavors(&dir, entry)));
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
                    vec![
                        undriven(&entry.name),
                        undriven(&entry.url),
                        undriven(&flavors.join(", ")),
                    ]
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

/// `String(plugin[key] ?? "")`.
fn text(plugin: &Value, key: &str) -> String {
    match plugin.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => emit_rs::js::to_string(other),
    }
}

/// [`text`] for a table: what a catalog says cannot drive the terminal.
fn cell(plugin: &Value, key: &str) -> String {
    undriven(&text(plugin, key))
}

/// `catalogPluginDisplayVersion`.
fn display_version(plugin: &Value) -> String {
    let commit_sha =
        |v: &str| (7..=40).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_hexdigit());
    let version = text(plugin, "version");
    let version = trim(&version);
    if !version.is_empty() && !commit_sha(version) {
        return version.to_owned();
    }
    trim(&text(plugin, "manifestVersion")).to_owned()
}

/// `refreshMarketplaceCatalog({ name, force: true })`: its result, or what `show` throws.
fn refreshed(ctx: &Ctx, dir: &str, entry: &PluginMarketplaceEntry) -> Result<Value, Printed> {
    let token = super::clone::github_token(ctx);
    let prepared = marketplace_refresh::prepare(ctx, dir, entry, token.as_deref());
    if prepared.commit().is_none() {
        prepared.discard();
        return Err(thrown(
            "The cached copy of the marketplace cannot be replaced.",
        ));
    }
    if let Some(message) = &prepared.failure {
        let message = undriven(message);
        return Err(if message.starts_with("Couldn't reach") {
            super::add::unreachable(&message)
        } else {
            thrown(&message)
        });
    }
    let mut done = json!({ "ok": true, "message": "Refreshed from git" });
    if let Some(sha) = prepared.sha().filter(|sha| !sha.is_empty()) {
        done["sha"] = json!(sha);
    }
    Ok(done)
}

/// `marketplace show <name>`.
pub(super) fn show(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let json = match output_format(call) {
        Ok(format) => matches!(format, Format::Json),
        Err(printed) => return Some(printed),
    };
    let name = call.args.first()?.as_str()?;
    let (dir, marketplaces) = registered(ctx);
    let Some(entry) = marketplaces.iter().find(|e| e.name == name) else {
        return Some(thrown(&format!(
            "Marketplace not found: {}",
            undriven(name)
        )));
    };
    if wizard(ctx, json) {
        return None;
    }
    let mut refresh = None;
    if call.opts().get("refresh").is_some_and(truthy) {
        if !ctx.answers(!json && uncolored()) {
            return None;
        }
        match refreshed(ctx, &dir, entry) {
            Ok(done) => refresh = Some(done),
            Err(printed) => return Some(printed),
        }
    }
    let stored = stored_catalog(&dir, name);
    let plugins = plugins_of(stored.as_ref());
    let warnings = stored.as_ref().and_then(|s| s.get("warnings"));
    let warnings: Vec<&str> = warnings
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if json {
        let mut out = Map::new();
        out.insert("name".into(), json!(name));
        out.insert("plugins".into(), Value::Array(plugins));
        if !warnings.is_empty() {
            out.insert("warnings".into(), json!(warnings));
        }
        if let Some(mut refresh) = refresh {
            if !warnings.is_empty() {
                refresh["warnings"] = json!(warnings);
            }
            out.insert("refresh".into(), refresh);
        }
        return Some(print_json(&Value::Object(out)));
    }
    if plugins.is_empty() {
        let mut out = Printed::styled();
        for warning in &warnings {
            out.warn(&undriven(warning));
        }
        out.info(&format!(
            "No plugins in catalog for \"{name}\". Try: marketplace show {name} --refresh"
        ));
        return Some(out);
    }
    let mut rows = Vec::new();
    for plugin in &plugins {
        rows.push(vec![
            cell(plugin, "name"),
            cell(plugin, "flavor"),
            cell(plugin, "ref"),
            undriven(&display_version(plugin)),
            cell(plugin, "description"),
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
        out.warn(&undriven(warning));
    }
    out.log(&table);
    Some(out)
}

/// What `pluginMatchesQuery` compares, lower case.
fn haystack(plugin: &Value) -> Vec<String> {
    let mut words: Vec<String> = ["name", "ref", "description"]
        .iter()
        .map(|key| text(plugin, key))
        .collect();
    let items = |key: &str| plugin.get(key).and_then(Value::as_array);
    for tag in items("tags").into_iter().flatten() {
        words.extend(tag.as_str().map(str::to_owned));
    }
    for content in items("contents").into_iter().flatten() {
        words.push(text(content, "name"));
        words.push(text(content, "description"));
    }
    words.iter().map(|word| word.to_lowercase()).collect()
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
    if wizard(ctx, json) || !ctx.answers(!json) {
        return None;
    }
    let token = super::clone::github_token(ctx);
    let mut prepared: Vec<marketplace_refresh::Prepared> = Vec::new();
    for (i, entry) in marketplaces.iter().enumerate() {
        let same = |other: &PluginMarketplaceEntry| other.name.eq_ignore_ascii_case(&entry.name);
        prepared.push(if marketplaces[..i].iter().any(same) {
            let message = "Another marketplace has the same cache folder.";
            marketplace_refresh::Prepared::failed(&entry.name, message, None)
        } else {
            marketplace_refresh::prepare(ctx, &dir, entry, token.as_deref())
        });
    }
    let mut failures: Vec<String> = Vec::new();
    for next in &prepared {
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
    let mut out = search_in(call, ctx, json, &marketplaces, |name| {
        stored_catalog(&dir, name)
    })?;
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
    stored: impl Fn(&str) -> Option<Map<String, Value>>,
) -> Option<Printed> {
    let query = trim(super::plugin::first_arg(call).unwrap_or("")).to_lowercase();
    let mut plugins = Vec::new();
    for entry in marketplaces {
        for plugin in plugins_of(stored(&entry.name).as_ref()) {
            if query.is_empty() || haystack(&plugin).iter().any(|w| w.contains(&query)) {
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
        rows.push([
            cell(plugin, "name"),
            cell(plugin, "ref"),
            undriven(&display_version(plugin)),
            cell(plugin, "description"),
        ]);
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
