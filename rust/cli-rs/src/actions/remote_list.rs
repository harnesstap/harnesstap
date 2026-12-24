//! The catalog half of `plugin list` and `profile list` with `--remote` or `--remote-only`
//! (`collectRemotePlugins` and `handlePluginListCommand`): each of the user's catalogs is read
//! page by page; one that fails is a warning, the others are still listed.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use cloud_rs::ListOptions;
use cloud_rs::catalog::Catalog;
use emit_rs::js::trim;
use serde_json::{Value, json};
use ui_rs::{Column, TableOptions, render_subheader};

use super::mcp::undriven;
use super::plugin::count;
use super::remote::{scope_orgs, settings, with_run};
use super::resource::{Clock, parse_iso_ms};
use super::table::print;
use super::{Ctx, Printed, opt_str, theme};
use crate::catalog_config::{CatalogConfig, DEFAULT_ORG, plugin_selector};
use crate::commander::ActionCall;

/// `deadlineMs`, for all the catalogs together.
const DEADLINE: Duration = Duration::from_secs(30);

/// One of the user's catalogs, and what it answered.
struct Source {
    label: String,
    orgs: Vec<String>,
    selectors: Vec<String>,
    catalog: Option<String>,
    account: Option<String>,
    /// The plugins of each page.
    pages: Vec<Vec<Value>>,
    error: Option<String>,
}

impl Source {
    fn count(&self) -> usize {
        self.pages.iter().map(Vec::len).sum()
    }
}

/// The catalogs' plugins.
pub(super) struct Remote {
    sources: Vec<Source>,
    timed_out: bool,
    search: Option<String>,
}

/// `buildCatalogListSources`.
fn sources(config: &CatalogConfig) -> Vec<Source> {
    let source = |label: String, orgs, selectors, catalog, account| Source {
        label,
        orgs,
        selectors,
        catalog,
        account,
        pages: Vec::new(),
        error: None,
    };
    let orgs = scope_orgs(config);
    let connected = config.settings.connected_plugins.iter();
    let connected = connected.filter_map(|s| plugin_selector(s).ok()).collect();
    let mut all = vec![source(
        DEFAULT_ORG.to_owned(),
        orgs.clone(),
        connected,
        None,
        None,
    )];
    for entry in &config.settings.registered {
        let label = format!("{}/{}", entry.org, entry.catalog);
        if orgs.contains(&entry.org.to_lowercase()) || all.iter().any(|s| s.label == label) {
            continue;
        }
        all.push(source(
            label,
            vec![entry.org.clone()],
            Vec::new(),
            Some(entry.catalog.clone()),
            entry.account.clone(),
        ));
    }
    all
}

/// `normalizeCatalogPlugin`. `None` for a row that names no plugin.
fn normalized(row: &Value) -> Option<Value> {
    let text = |key: &str| row.get(key).and_then(Value::as_str);
    let slug = text("slug")?;
    let tags = row.get("tags").and_then(Value::as_array);
    let tags: Vec<&str> = tags
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut plugin = json!({
        "orgSlug": text("orgSlug")?,
        "catalogSlug": text("catalogSlug").unwrap_or("default"),
        "slug": slug,
        "name": text("name").unwrap_or(slug),
        "summary": text("summary").unwrap_or_default(),
        // Rows with no version to install are left out.
        "latestVersion": text("latestVersion").filter(|v| !v.is_empty())?,
        "updatedAt": text("updatedAt"),
        "tags": tags,
        "visibility": text("visibility").unwrap_or("public"),
    });
    for key in ["pluginId", "orgId"] {
        if let Some(value) = text(key) {
            plugin[key] = json!(value);
        }
    }
    if let Some(manageable) = row.get("manageable").and_then(Value::as_bool) {
        plugin["manageable"] = json!(manageable);
    }
    Some(plugin)
}

fn field<'v>(plugin: &'v Value, key: &str) -> &'v str {
    plugin[key].as_str().unwrap_or_default()
}

fn key(plugin: &Value) -> String {
    ["orgSlug", "catalogSlug", "slug"]
        .map(|k| field(plugin, k))
        .join("/")
}

/// `dedupePagePlugins`: a plugin seen already comes back only with a wider visibility.
fn unseen(rows: &[Value], seen: &mut HashMap<String, usize>) -> Vec<Value> {
    let rank = |p: &Value| match field(p, "visibility") {
        "organization" => 3,
        "shared" => 2,
        _ => 1,
    };
    let mut page = Vec::new();
    for plugin in rows.iter().filter_map(normalized) {
        let known = seen.entry(key(&plugin)).or_insert(0);
        if rank(&plugin) > *known {
            *known = rank(&plugin);
            page.push(plugin);
        }
    }
    page
}

/// Asks every catalog. `Err`: nothing was asked.
pub(super) fn collect(call: &ActionCall, ctx: &Ctx, tag: Option<&str>) -> Result<Remote, String> {
    let config = settings(ctx)?;
    let search = opt_str(call, "search");
    let searched = search.filter(|q| !trim(q).is_empty());
    let deadline = Instant::now() + DEADLINE;
    let mut all = sources(&config);
    let (mut seen, mut timed_out) = (HashMap::new(), false);
    for source in &mut all {
        let orgs: Vec<&str> = source.orgs.iter().map(String::as_str).collect();
        let selectors: Vec<&str> = source.selectors.iter().map(String::as_str).collect();
        let account = source.account.as_deref().or(opt_str(call, "account"));
        let options = ListOptions {
            q: search,
            tag,
            catalog: source.catalog.as_deref(),
            limit: Some(if searched.is_some() { 25 } else { 50 }),
            orgs: &orgs,
            selectors: &selectors,
            ..Default::default()
        };
        let pages = &mut source.pages;
        let done = with_run(ctx, &config, opt_str(call, "baseUrl"), |root, path, run| {
            let account = account.filter(|a| !a.is_empty());
            Catalog::open(root, path, account, run).pages(&options, deadline, |rows| {
                pages.push(unseen(&rows, &mut seen))
            })
        });
        match done {
            Ok(finished) => timed_out |= !finished,
            Err(message) => source.error = Some(message),
        }
    }
    Ok(Remote {
        sources: all,
        timed_out,
        search: searched.map(str::to_owned),
    })
}

impl Remote {
    /// The plugins of every catalog, the best matches of a search first.
    pub(super) fn plugins(&self) -> Vec<&Value> {
        let pages = self.sources.iter().flat_map(|s| &s.pages);
        let mut plugins: Vec<&Value> = pages.flatten().collect();
        if let Some(search) = &self.search {
            let q = trim(search).to_lowercase();
            plugins.sort_by_cached_key(|p| {
                let updated = parse_iso_ms(field(p, "updatedAt")).unwrap_or(0);
                (rank(p, &q), Reverse(updated), field(p, "slug").to_owned())
            });
        }
        plugins
    }

    /// `sources` of the JSON answer.
    pub(super) fn stats(&self) -> Value {
        let stats = self
            .sources
            .iter()
            .map(|s| json!({ "label": s.label, "pluginCount": s.count(), "error": s.error }));
        stats.collect()
    }

    pub(super) fn timed_out(&self) -> bool {
        self.timed_out
    }

    /// The catalogs' tables and the total, after the `local` plugins when they were listed.
    pub(super) fn print(&self, ctx: &Ctx, out: &mut Printed, local: Option<usize>) {
        if local.is_some() {
            out.log("");
        }
        let clock = Clock::now(ctx.host);
        for source in &self.sources {
            for (index, page) in source.pages.iter().enumerate() {
                if page.is_empty() {
                    continue;
                }
                let more = if index > 0 { " (continued)" } else { "" };
                let title = format!("Remote catalog · {}{more}", undriven(&source.label));
                out.log(&render_subheader(&theme(), &title));
                out.stdout.push_str(&table(page, clock.as_ref()));
                out.log("");
            }
            if let Some(error) = &source.error {
                out.warn(&undriven(&format!("{}: {error}", source.label)));
            }
        }
        if self.timed_out {
            out.warn("Remote listing stopped after 30s (partial results shown)");
        }
        let total: usize = self.sources.iter().map(Source::count).sum();
        if local.is_none() && self.search.is_some() && total == 0 {
            out.info("No remote results.");
        }
        let local = local.map_or(String::new(), |n| format!("{n} local · "));
        out.log("");
        out.info(&format!(
            "{local}{} across {}",
            count(total, "remote plugin"),
            count(self.sources.len(), "source")
        ));
    }
}

/// `catalogSearchRank`.
fn rank(plugin: &Value, q: &str) -> usize {
    let [slug, name, summary] =
        ["slug", "name", "summary"].map(|k| field(plugin, k).to_lowercase());
    let tags = plugin["tags"].as_array().into_iter().flatten();
    let tags: Vec<String> = tags
        .filter_map(Value::as_str)
        .map(str::to_lowercase)
        .collect();
    [
        slug == q,
        slug.starts_with(q),
        name == q,
        name.contains(q),
        slug.contains(q),
        tags.iter().any(|t| t == q),
        tags.iter().any(|t| t.contains(q)),
        summary.contains(q),
    ]
    .iter()
    .position(|hit| *hit)
    .unwrap_or(8)
}

/// `renderCatalogListTable`.
fn table(plugins: &[Value], clock: Option<&Clock>) -> String {
    let rows = plugins.iter().map(|p| {
        let at = field(p, "updatedAt");
        let updated = parse_iso_ms(at).and_then(|ms| Some(clock?.relative(ms)));
        let updated = updated.unwrap_or_else(|| if at.is_empty() { ": " } else { at }.to_owned());
        [
            key(p),
            field(p, "name").to_owned(),
            field(p, "visibility").to_owned(),
            updated,
        ]
        .map(|cell| undriven(&cell))
        .to_vec()
    });
    let column = |header, width, fit_content| Column {
        header,
        width,
        fit_content,
        ..Default::default()
    };
    print(&TableOptions {
        columns: vec![
            column("ORG/CATALOG/PLUGIN", 40, false),
            column("NAME", 22, false),
            column("VIS", 8, true),
            column("UPDATED", 16, true),
        ],
        rows: rows.collect(),
        summary: Some(&count(plugins.len(), "plugin")),
        word_wrap: Some(true),
        ..Default::default()
    })
}
