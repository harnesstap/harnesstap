//! `plugin check [name]` and `plugin update [name]`
//! (`src/cli/handlers/plugin-origin-update.ts`). `check` answers for plugins without an origin,
//! links to a parent in the library, and origins and links in a catalog; `update` for plugins
//! without an origin to ask. Hands back, before any request and any write, what reaches a
//! marketplace or a git remote, an update another process holds the lock of, the prompts, and a
//! table on a terminal or with text other than printable ASCII. Once a catalog was asked,
//! nothing is handed back: text it sent is escaped instead.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use cloud_rs::account::Run;
use cloud_rs::catalog::{Catalog, Latest, Query};
use emit_rs::js::truthy;
use node_semver_rs as semver;
use plugin_model_rs::origin_check::{
    Checked, OriginAsk, OriginCheckRow, catalog_rows, plan_origins, update_origins,
};
use plugin_model_rs::origin_locator::{OriginLocator, format_origin_locator};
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

/// Asks the catalog about `asks` (all in a catalog), stores the origins it confirms, then asks
/// about the links of `name`, which the stored origins add to. `None`, before any request,
/// where the original has to ask.
fn ask_catalog(
    ctx: &Ctx,
    db: &db_rs::connection::Db,
    mctx: &models_rs::Ctx,
    name: Option<&str>,
    asks: &[OriginAsk],
) -> Option<Result<Answers, String>> {
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    let dir = db_rs::paths::harnesstap_dir(ctx);
    let at = |name: &str| db_rs::paths::posix_join(&[&dir, name]);
    let cloud_url = host.var("HARNESSTAP_CLOUD_URL");
    let root = CatalogConfig::load(&dir)?.base_url(None, cloud_url.as_deref());
    let version = crate::package_version();
    let run = Run {
        cli_version: &version,
        env: &env,
        now: SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64,
    };
    let accounts = at("cloud-accounts.json");
    let mut catalog = Catalog::open(&root, Path::new(&accounts), run).ok()?;
    let mut answer = || {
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
    };
    Some(answer())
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
            let in_catalog = |a: &OriginAsk| matches!(a.locator, OriginLocator::Catalog { .. });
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

/// `plugin update [name]`. Nothing here writes, so the lock is only looked at.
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
        let lock = db_rs::paths::posix_join(&[&dir, "upstream-update.lock"]);
        if std::fs::symlink_metadata(lock).is_ok() {
            return None;
        }
        let rows = match update_origins(&model_ctx(db, &env), name).ok()? {
            Checked::Remote => return None,
            Checked::NotFound => {
                let name = undriven(name.unwrap_or_default());
                return answer(danger(&format!("Plugin not found: {name}"), &[]));
            }
            Checked::Rows(rows) => rows,
        };
        if json {
            let summary = json!({ "updated": 0, "skipped": rows.len(), "failed": 0 });
            return Some(print_json(&json!({ "results": rows, "summary": summary })));
        }
        // `maybePromptKeepUpToDate` asks once, on a terminal.
        if all && !requires_yes(ctx) && !settings_rs::load_update_settings(&dir).prompted {
            return None;
        }
        let cells: Vec<[String; 4]> = rows
            .iter()
            .map(|r| {
                [
                    r.name.clone(),
                    r.status.to_owned(),
                    r.local_version.clone(),
                    r.message.clone().unwrap_or_default(),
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
        out.info(&format!("0 updated · {} skipped · 0 failed", rows.len()));
        answer(out)
    })
}
