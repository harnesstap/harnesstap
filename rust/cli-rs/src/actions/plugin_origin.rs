//! `plugin check [name]` and `plugin update [name]`
//! (`src/cli/handlers/plugin-origin-update.ts`), for plugins without an origin, links to a
//! parent in the library, and origins and links in a catalog. Hands back, before any request and
//! any write, what reaches a marketplace or a git remote, an update another process holds the
//! lock of, the prompts, and a table on a terminal or with text other than printable ASCII.
//! Once a catalog was asked, nothing is handed back: text it sent is escaped instead.

use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use apm_bundle_rs::ap_package::parse_ap_package_files;
use apm_bundle_rs::parse_ap_envelope;
use cloud_rs::account::Run;
use cloud_rs::catalog::{Catalog, Latest, Query};
use emit_rs::js::truthy;
use node_semver_rs as semver;
use plugin_model_rs::origin_check::{
    OriginAsk, OriginCheckRow, OriginUpdateRow, UpdateStep, apply_catalog_origin,
    apply_failure_row, catalog_rows, frozen_row, plan_origins, update_row, update_step,
};
use plugin_model_rs::origin_locator::{
    OriginLocator, format_origin_locator, recover_origin_locator,
};
use plugin_model_rs::stamp_plugin_origin;
use plugin_model_rs::upstream_check::{
    CatalogQuery, UpstreamCheckRow, UpstreamLatest, catalog_queries, list_upstream_targets,
    run_upstream_check,
};
use serde_json::json;

use super::harness::ctx as model_ctx;
use super::mcp::undriven;
use super::plugin::{count, first_arg, strict_format};
use super::plugin_write::danger;
use super::scan::library;
use super::table::{printable, render_table};
use super::{Ctx, Format, Printed, fail, print_json};
use crate::catalog_config::CatalogConfig;
use crate::commander::ActionCall;

/// `confirmMode` of `plugin update --all` without `--yes`: it refuses, or prompts.
fn requires_yes(ctx: &Ctx) -> bool {
    let host = ctx.host;
    ctx.args.iter().any(|a| a == "--no-interactive")
        || host.var("HARNESSTAP_NO_INTERACTIVE").as_deref() == Some("1")
        || !(host.stdin_is_tty() && host.stdout_is_tty())
}

/// `ui.table.print`, or `None` where the table is the original's to print.
fn table<const N: usize>(
    ctx: &Ctx,
    columns: [(&str, usize); N],
    rows: &[[String; N]],
    summary: &str,
    empty: &str,
) -> Option<String> {
    if !rows.is_empty() && ctx.host.stdout_is_tty()
        || !rows.iter().flatten().all(|cell| printable(cell))
    {
        return None;
    }
    Some(render_table(columns, rows, Some(summary), empty))
}

/// `upstreamAvailable`.
fn available(row: &UpstreamCheckRow) -> String {
    match row.status.as_str() {
        "update" => row.latest_in_range.clone(),
        "major" => format!("{} (major)", row.latest_major),
        "unreachable" | "unpublished" => row.message.clone(),
        _ => String::new(),
    }
}

/// What a catalog said: the rows of its origins, and an answer per link.
type Answers = (Vec<OriginCheckRow>, Vec<(CatalogQuery, UpstreamLatest)>);

/// `go` with the catalog of the run. `None`, before any request but the renewal of a token,
/// where the original has to ask.
fn with_catalog<T>(ctx: &Ctx, go: impl FnOnce(&mut Catalog, &CatalogConfig) -> T) -> Option<T> {
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    let dir = db_rs::paths::harnesstap_dir(ctx);
    let cloud_url = host.var("HARNESSTAP_CLOUD_URL");
    let config = CatalogConfig::load(&dir)?;
    let root = config.base_url(None, cloud_url.as_deref());
    let version = crate::package_version();
    let run = Run {
        cli_version: &version,
        env: &env,
        now: SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64,
    };
    let accounts = db_rs::paths::posix_join(&[&dir, "cloud-accounts.json"]);
    let mut catalog = Catalog::open(&root, Path::new(&accounts), run).ok()?;
    Some(go(&mut catalog, &config))
}

/// The rows of `asks`, all in a catalog, once the origins it confirms are stored.
fn ask_origins(
    catalog: &mut Catalog,
    db: &db_rs::connection::Db,
    mctx: &models_rs::Ctx,
    asks: &[OriginAsk],
) -> Result<Vec<OriginCheckRow>, String> {
    let mut rows = Vec::new();
    let mut stamps = Vec::new();
    for ask in asks {
        let OriginLocator::Catalog {
            org,
            catalog: c,
            slug,
        } = &ask.locator
        else {
            continue;
        };
        let latest = catalog.latest_version(org, c, slug).and_then(|version| {
            if semver::valid(version.as_str(), semver::Options::STRICT).is_some() {
                return Ok(version);
            }
            Err("The catalog's latest version is not a valid version".to_owned())
        });
        let latest = latest.map_err(|message| undriven(&message));
        let (of_ask, stamp) = catalog_rows(ask, latest.as_deref().map_err(String::as_str));
        rows.extend(of_ask);
        stamps.extend(stamp.map(|stamp| (&ask.target.id, stamp)));
    }
    if !stamps.is_empty() {
        let tx = db.conn.unchecked_transaction().map_err(|e| e.to_string())?;
        for (id, stamp) in &stamps {
            stamp_plugin_origin(mctx, id, stamp)?;
        }
        tx.commit().map_err(|e| e.to_string())?;
    }
    Ok(rows)
}

/// Asks the catalog about `asks`, then about the links of `name`, which the stored origins add
/// to.
fn ask_catalog(
    ctx: &Ctx,
    db: &db_rs::connection::Db,
    mctx: &models_rs::Ctx,
    name: Option<&str>,
    asks: &[OriginAsk],
) -> Option<Result<Answers, String>> {
    let dir = db_rs::paths::harnesstap_dir(ctx);
    let at = |name: &str| db_rs::paths::posix_join(&[&dir, name]);
    with_catalog(ctx, |catalog, _| {
        let rows = ask_origins(catalog, db, mctx, asks)?;
        let queries = catalog_queries(mctx, name)?;
        if queries.is_empty() {
            return Ok((rows, Vec::new()));
        }
        let query = |q: &CatalogQuery| Query {
            base: q.base.clone(),
            version: q.version.clone(),
            range: q.range.clone(),
        };
        let sent: Vec<Query> = queries.iter().map(query).collect();
        let cache = at("cache/updates-since.json");
        let stored = std::fs::read_to_string(&cache).ok();
        let (latest, changed) = catalog.updates_since(&sent, stored.as_deref());
        if let Some(text) = changed {
            // The original ignores a cache it cannot write too.
            let _ =
                std::fs::create_dir_all(at("cache")).and_then(|()| std::fs::write(&cache, text));
        }
        let latest = latest.into_iter().map(|latest| match latest {
            Latest::Versions(versions) => UpstreamLatest::Versions(versions),
            Latest::Unpublished(message) => UpstreamLatest::None("unpublished", undriven(&message)),
            Latest::Unreachable(message) => UpstreamLatest::None("unreachable", undriven(&message)),
        });
        Ok((rows, queries.into_iter().zip(latest).collect()))
    })
}

fn in_catalog(ask: &OriginAsk) -> bool {
    matches!(ask.locator, OriginLocator::Catalog { .. })
}

/// Whether the two tables can hold what the library has for `name`.
fn local_text_prints(
    mctx: &models_rs::Ctx,
    rows: &[OriginCheckRow],
    asks: &[OriginAsk],
) -> Option<bool> {
    let row = |r: &OriginCheckRow| {
        printable(&r.name) && printable(&r.origin_locator) && printable(&r.local_version)
    };
    let ask = |a: &OriginAsk| {
        let mut plugins = std::iter::once(&a.target).chain(&a.skipped);
        printable(&format_origin_locator(&a.locator))
            && plugins.all(|p| printable(&p.name) && printable(&p.version))
    };
    let links = list_upstream_targets(mctx).ok()?;
    Some(
        rows.iter().all(row)
            && asks.iter().all(ask)
            && links.iter().all(|t| {
                printable(&t.plugin_name) && printable(&t.reference) && printable(&t.local_version)
            }),
    )
}

/// `text` as printable ASCII, for a table that may not be handed back any more.
fn ascii(text: &str) -> String {
    let escape = |c: char| -> String {
        if matches!(c, ' '..='~') {
            c.to_string()
        } else {
            c.escape_unicode().collect()
        }
    };
    text.chars().map(escape).collect()
}

/// `plugin check [name]`.
pub(super) fn check(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let json = matches!(strict_format(call)?, Format::Json);
    let name = first_arg(call).filter(|n| !n.is_empty());
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    library(ctx, |db| {
        let mctx = model_ctx(db, &env);
        let Some(plan) = plan_origins(&mctx, name).ok()? else {
            let out = fail(
                &format!("Plugin not found: {}", undriven(name.unwrap_or_default())),
                &[],
            );
            return ctx.answers(out.themed).then_some(out);
        };
        let asked = !plan.asks.is_empty() || !catalog_queries(&mctx, name).ok()?.is_empty();
        let failed = |message: String| fail(&undriven(&message), &[]);
        let mut results = plan.rows;
        let mut links = Vec::new();
        if asked {
            if !plan.asks.iter().all(in_catalog)
                || !ctx.answers(!json)
                || !json
                    && (host.stdout_is_tty() || !local_text_prints(&mctx, &results, &plan.asks)?)
            {
                return None;
            }
            match ask_catalog(ctx, db, &mctx, name, &plan.asks)? {
                Ok((rows, answers)) => {
                    results.extend(rows);
                    links = answers;
                }
                Err(message) => return Some(failed(message)),
            }
        }
        let store = || {
            let tx = db.conn.unchecked_transaction().map_err(|e| e.to_string())?;
            Ok::<_, String>((tx, run_upstream_check(&mctx, name, &links)?))
        };
        let (tx, upstream) = match store() {
            Ok(stored) => stored,
            Err(message) if asked => return Some(failed(message)),
            Err(_) => return None,
        };
        let text = |s: &str| if asked { ascii(s) } else { s.to_owned() };
        let mut out = if json {
            print_json(&json!({ "results": results, "upstream": upstream }))
        } else {
            let mut out = Printed::styled();
            let rows: Vec<[String; 5]> = results
                .iter()
                .map(|r| {
                    [
                        r.name.clone(),
                        r.origin_locator.clone(),
                        r.status.to_owned(),
                        r.local_version.clone(),
                        r.origin_version.clone().unwrap_or_default(),
                    ]
                })
                .collect();
            out.stdout.push_str(&table(
                ctx,
                [
                    ("NAME", 22),
                    ("ORIGIN", 28),
                    ("STATUS", 12),
                    ("LOCAL", 12),
                    ("ORIGIN REF", 16),
                ],
                &rows,
                &count(rows.len(), "plugin"),
                "No syncable working heads.",
            )?);
            if !upstream.is_empty() {
                let rows: Vec<[String; 5]> = upstream
                    .iter()
                    .map(|r| {
                        [
                            text(&r.plugin_name),
                            text(&r.reference),
                            text(&r.status),
                            text(&r.local_version),
                            text(&available(r)),
                        ]
                    })
                    .collect();
                let mut summary = count(rows.len(), "upstream link");
                if upstream.iter().any(|r| r.status == "major") {
                    summary.push_str(". A major version is never installed automatically.");
                }
                out.stdout.push_str(&table(
                    ctx,
                    [
                        ("NAME", 18),
                        ("UPSTREAM", 30),
                        ("STATUS", 11),
                        ("LOCAL", 8),
                        ("AVAILABLE", 16),
                    ],
                    &rows,
                    &summary,
                    "",
                )?);
            }
            out
        };
        if !asked && !ctx.answers(out.themed) {
            return None;
        }
        if let Err(error) = tx.commit() {
            return asked.then(|| failed(error.to_string()));
        }
        if results.iter().any(|r| r.status == "error") {
            out.code = 1;
        }
        Some(out)
    })
}

/// The lock of `withUpstreamUpdateLock`, held until it is dropped.
struct UpdateLock(String);

impl UpdateLock {
    /// `None` when there is a lock already, which the original waits for or clears.
    fn take(path: String) -> Option<Self> {
        let mut options = std::fs::OpenOptions::new();
        let mut file = options.write(true).create_new(true).open(&path).ok()?;
        let lock = UpdateLock(path);
        writeln!(file, "{}", std::process::id()).ok()?;
        Some(lock)
    }
}

impl Drop for UpdateLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// `applyCheckedPluginOrigin` for a catalog: the package is read and checked whole, then stored.
fn apply(
    catalog: &mut Catalog,
    config: &CatalogConfig,
    mctx: &models_rs::Ctx,
    plugin: &plugin_model_rs::Plugin,
    latest: &str,
) -> Result<OriginUpdateRow, String> {
    let Some(locator) = recover_origin_locator(mctx, plugin)? else {
        return Err("Cannot apply origin update without a locator".to_owned());
    };
    let OriginLocator::Catalog {
        org,
        catalog: c,
        slug,
    } = &locator
    else {
        return Err("The origin is no longer in a catalog".to_owned());
    };
    let in_scope = config.in_scope(org, c, slug);
    let package = catalog.download([org, c, slug], latest, in_scope)?;
    let files = parse_ap_envelope(&package.text, &package.url).map_err(|e| e.message())?;
    let parsed = parse_ap_package_files(&files).map_err(|e| e.message())?;
    let (version, resources) = (&parsed.version, &parsed.resources);
    let after = apply_catalog_origin(mctx, plugin, &locator, latest, version, resources)?;
    // The original would store a server the checks refuse (ADR-021): the row says it is left out.
    let skipped = parsed.load_report.skipped.iter();
    let skipped = skipped.map(|s| format!("{} skipped: {}", s.name, s.reason));
    let left_out: Vec<String> = skipped.filter(|_| parsed.stricter).collect();
    let message = (!left_out.is_empty()).then(|| undriven(&left_out.join("; ")));
    Ok(update_row(&after, "updated", message))
}

/// `plugin update [name]`.
pub(super) fn update(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let json = matches!(strict_format(call)?, Format::Json);
    let name = first_arg(call).filter(|n| !n.is_empty());
    let opts = call.opts();
    let set = |key: &str| opts.get(key).is_some_and(truthy);
    let all = set("all");
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    library(ctx, |db| {
        let answer = |out: Printed| ctx.answers(out.themed).then_some(out);
        match (name, all) {
            (None, false) => return answer(danger("pass a name or --all", &[])),
            (Some(_), true) => return answer(danger("pass a name or --all, not both", &[])),
            _ => {}
        }
        if all && !set("yes") {
            if !requires_yes(ctx) {
                return None;
            }
            return answer(danger("Pass --yes to update without a prompt.", &[]));
        }
        let dir = db_rs::paths::harnesstap_dir(ctx);
        let _lock = UpdateLock::take(db_rs::paths::posix_join(&[&dir, "upstream-update.lock"]))?;
        let mctx = model_ctx(db, &env);
        let Some(plan) = plan_origins(&mctx, name).ok()? else {
            let name = undriven(name.unwrap_or_default());
            return answer(danger(&format!("Plugin not found: {name}"), &[]));
        };
        let asked = !plan.asks.is_empty();
        // `maybePromptKeepUpToDate` asks once, on a terminal.
        if all && !json && !requires_yes(ctx) && !settings_rs::load_update_settings(&dir).prompted {
            return None;
        }
        let rows = if asked {
            if !plan.asks.iter().all(in_catalog)
                || !ctx.answers(!json)
                || !json
                    && (host.stdout_is_tty() || !local_text_prints(&mctx, &plan.rows, &plan.asks)?)
            {
                return None;
            }
            let force = set("force");
            let updated = with_catalog(ctx, |catalog, config| {
                let mut checks = plan.rows;
                checks.extend(ask_origins(catalog, db, &mctx, &plan.asks)?);
                let mut rows = Vec::new();
                for check in &checks {
                    rows.push(match update_step(&mctx, check, force)? {
                        UpdateStep::Done(row) => row,
                        UpdateStep::Apply(plugin) => {
                            let latest = check.origin_version.as_deref().unwrap_or_default();
                            apply(catalog, config, &mctx, &plugin, latest).unwrap_or_else(
                                |message| {
                                    // The scope message has lines of its own.
                                    let lines: Vec<String> =
                                        message.split('\n').map(undriven).collect();
                                    apply_failure_row(&plugin, &lines.join("\n"))
                                },
                            )
                        }
                    });
                }
                Ok::<_, String>(rows)
            })?;
            match updated {
                Ok(rows) => rows,
                Err(message) => return Some(danger(&undriven(&message), &[])),
            }
        } else {
            let frozen = match name.filter(|_| plan.rows.is_empty()) {
                Some(name) => frozen_row(&mctx, name).ok()?,
                None => None,
            };
            let mut rows: Vec<OriginUpdateRow> = frozen.into_iter().collect();
            for check in &plan.rows {
                match update_step(&mctx, check, false).ok()? {
                    UpdateStep::Done(row) => rows.push(row),
                    UpdateStep::Apply(_) => return None,
                }
            }
            rows
        };
        let of = |status: &str| rows.iter().filter(|r| r.status == status).count();
        let (updated, skipped, failed) = (of("updated"), of("skipped"), of("failed"));
        let code = u8::from(failed > 0);
        if json {
            let summary = json!({ "updated": updated, "skipped": skipped, "failed": failed });
            let mut out = print_json(&json!({ "results": rows, "summary": summary }));
            out.code = code;
            return Some(out);
        }
        let text = |s: &str| if asked { ascii(s) } else { s.to_owned() };
        let cells: Vec<[String; 4]> = rows
            .iter()
            .map(|r| {
                [
                    r.name.clone(),
                    r.status.to_owned(),
                    r.local_version.clone(),
                    text(r.message.as_deref().unwrap_or_default()),
                ]
            })
            .collect();
        let mut out = Printed::styled();
        out.stdout.push_str(&table(
            ctx,
            [("NAME", 22), ("STATUS", 12), ("LOCAL", 12), ("MESSAGE", 40)],
            &cells,
            &count(rows.len(), "plugin"),
            "No plugins updated.",
        )?);
        out.info(&format!(
            "{updated} updated · {skipped} skipped · {failed} failed"
        ));
        out.code = code;
        if asked { Some(out) } else { answer(out) }
    })
}
