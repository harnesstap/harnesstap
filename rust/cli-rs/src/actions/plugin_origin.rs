//! `plugin check [name]` and `plugin update [name]`
//! (`src/cli/handlers/plugin-origin-update.ts`). The origins in a marketplace or a git repository
//! are in `plugin_origin_git`. Hands back the prompts and output for a terminal it does not draw,
//! before any request and any write. In a table, text other than printable ASCII is escaped.

use std::io::{ErrorKind, Write};
use std::time::{Duration, Instant};

use apm_bundle_rs::ap_package::{ParsedApPackage, parse_ap_package_files};
use apm_bundle_rs::parse_ap_envelope;
use cloud_rs::catalog::{Catalog, Latest, Query};
use emit_rs::js::truthy;
use node_semver_rs as semver;
use plugin_model_rs::origin_check::{
    OriginAsk, OriginCheckRow, OriginUpdateRow, UpdateStep, apply_failure_row, apply_origin,
    catalog_rows, fetched_rows, frozen_row, plan_origins, update_row, update_step,
};
use plugin_model_rs::origin_locator::{
    OriginLocator, format_origin_locator, recover_origin_locator,
};
use plugin_model_rs::upstream_check::{
    CatalogQuery, UpstreamCheckRow, UpstreamLatest, catalog_queries, run_upstream_check,
};
use plugin_model_rs::{StampOrigin, stamp_plugin_origin};
use serde_json::json;

use super::harness::ctx as model_ctx;
use super::mcp::{undriven, undriven_lines};
use super::plugin::{count, first_arg, strict_format};
use super::plugin_origin_git::{Remotes, holds};
use super::plugin_write::danger;
use super::prompt::{Asked, confirm, left};
use super::remote::with_catalog;
use super::scan::library;
use super::table::render_table;
use super::{Ctx, Format, Printed, fail, print_json, uncolored};
use crate::catalog_config::CatalogConfig;
use crate::commander::ActionCall;

/// `confirmMode` of `plugin update --all` without `--yes`: it refuses, or prompts.
fn requires_yes(ctx: &Ctx) -> bool {
    let host = ctx.host;
    ctx.args.iter().any(|a| a == "--no-interactive")
        || host.var("HARNESSTAP_NO_INTERACTIVE").as_deref() == Some("1")
        || !(host.stdin_is_tty() && host.stdout_is_tty())
}

/// `ui.table.print`, with every cell as printable ASCII.
fn table<const N: usize>(
    columns: [(&str, usize); N],
    rows: &[[String; N]],
    summary: &str,
    empty: &str,
) -> String {
    let rows: Vec<[String; N]> = rows
        .iter()
        .map(|row| row.each_ref().map(|cell| ascii(cell)))
        .collect();
    render_table(columns, &rows, Some(summary), empty)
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
pub type Answers = (Vec<OriginCheckRow>, Vec<(CatalogQuery, UpstreamLatest)>);

/// The rows of `asks`, once the origins found current are stored.
pub fn ask_origins(
    ctx: &Ctx,
    catalog: &mut Catalog,
    db: &db_rs::connection::Db,
    mctx: &models_rs::Ctx,
    asks: &[OriginAsk],
) -> Result<Vec<OriginCheckRow>, String> {
    ask_each(catalog, &mut Remotes::new(ctx), db, mctx, asks, false)
}

fn ask_each(
    catalog: &mut Catalog,
    remotes: &mut Remotes,
    db: &db_rs::connection::Db,
    mctx: &models_rs::Ctx,
    asks: &[OriginAsk],
    force: bool,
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
            let fetched = remotes.fetch(&ask.locator, force);
            let sha = fetched.as_ref().map(|f| f.sha.as_str());
            let sha = sha.map_err(|message| undriven(message));
            let same = || fetched.as_ref().is_ok_and(|f| holds(mctx, &ask.target, f));
            let (of_ask, stamp) = fetched_rows(ask, sha, same);
            rows.extend(of_ask);
            stamps.extend(stamp.map(|stamp| (&ask.target.id, stamp)));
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

/// `updatePluginOrigins` after its check: one row per row of `checks` and per ask.
pub fn update_origins(
    ctx: &Ctx,
    (catalog, config): (&mut Catalog, &CatalogConfig),
    db: &db_rs::connection::Db,
    mctx: &models_rs::Ctx,
    mut checks: Vec<OriginCheckRow>,
    asks: &[OriginAsk],
    force: bool,
) -> Result<Vec<OriginUpdateRow>, String> {
    let mut remotes = Remotes::new(ctx);
    checks.extend(ask_each(catalog, &mut remotes, db, mctx, asks, force)?);
    let mut rows = Vec::new();
    for check in &checks {
        rows.push(match update_step(mctx, check, force)? {
            UpdateStep::Done(row) => row,
            UpdateStep::Apply(plugin) => {
                let latest = check.origin_version.as_deref().unwrap_or_default();
                // The scope message has lines of its own.
                apply(catalog, config, &mut remotes, mctx, &plugin, latest)
                    .unwrap_or_else(|message| apply_failure_row(&plugin, &undriven_lines(&message)))
            }
        });
    }
    Ok(rows)
}

/// Asks about `asks`, then about the links of `name`, which the stored origins add
/// to.
pub fn ask_catalog(
    ctx: &Ctx,
    db: &db_rs::connection::Db,
    mctx: &models_rs::Ctx,
    name: Option<&str>,
    asks: &[OriginAsk],
) -> Result<Answers, String> {
    let dir = db_rs::paths::harnesstap_dir(ctx);
    let at = |name: &str| db_rs::paths::posix_join(&[&dir, name]);
    with_catalog(ctx, None, None, |catalog, _| {
        let rows = ask_origins(ctx, catalog, db, mctx, asks)?;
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

/// `text` as printable ASCII, for a table.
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
        let Some(plan) = given!(plan_origins(&mctx, name)) else {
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
            if !ctx.answers(!json && uncolored()) {
                return None;
            }
            match ask_catalog(ctx, db, &mctx, name, &plan.asks) {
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
            ));
            if !upstream.is_empty() {
                let rows: Vec<[String; 5]> = upstream
                    .iter()
                    .map(|r| {
                        [
                            r.plugin_name.clone(),
                            r.reference.clone(),
                            r.status.clone(),
                            r.local_version.clone(),
                            available(r),
                        ]
                    })
                    .collect();
                let mut summary = count(rows.len(), "upstream link");
                if upstream.iter().any(|r| r.status == "major") {
                    summary.push_str(". A major version is never installed automatically.");
                }
                out.stdout.push_str(&table(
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
                ));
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

/// `UPDATE_LOCK_WAIT_MS`.
const LOCK_WAIT: Duration = Duration::from_secs(5 * 60);

/// The lock of `withUpstreamUpdateLock`, held until it is dropped.
struct UpdateLock(String);

impl UpdateLock {
    /// The lock, and whether another update had it: it is waited for up to `limit`. The lock of
    /// a process that is gone is cleared.
    fn take(path: String, limit: Duration) -> Result<(Self, bool), String> {
        let (start, mut waited) = (Instant::now(), false);
        loop {
            let mut options = std::fs::OpenOptions::new();
            match options.write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    let lock = UpdateLock(path);
                    writeln!(file, "{}", std::process::id()).map_err(|e| e.to_string())?;
                    return Ok((lock, waited));
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(format!("Cannot create {path}: {e}")),
            }
            if left_behind(&path) && std::fs::remove_file(&path).is_ok() {
                continue;
            }
            if start.elapsed() >= limit {
                return Err(format!(
                    "Another plugin update is in progress ({path}). Try again when it finishes."
                ));
            }
            waited = true;
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}

/// Whether the process that made the lock at `path` is gone.
fn left_behind(path: &str) -> bool {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let Some(pid) = text.trim().parse::<i32>().ok().filter(|pid| *pid > 0) else {
        return false;
    };
    // SAFETY: signal 0 only asks whether the process exists.
    let alive = unsafe { libc::kill(pid, 0) } == 0;
    !alive && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

impl Drop for UpdateLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A version of a catalog's plugin, downloaded and checked whole.
pub fn read_package(
    catalog: &mut Catalog,
    config: &CatalogConfig,
    [org, c, slug]: [&str; 3],
    version: &str,
) -> Result<ParsedApPackage, String> {
    let in_scope = config.in_scope(org, c, slug);
    let package = catalog.download([org, c, slug], version, in_scope)?;
    let files = parse_ap_envelope(&package.text, &package.url).map_err(|e| e.message())?;
    parse_ap_package_files(&files).map_err(|e| e.message())
}

/// `applyCheckedPluginOrigin`. For a catalog the package is read and checked whole, then stored.
fn apply(
    catalog: &mut Catalog,
    config: &CatalogConfig,
    remotes: &mut Remotes,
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
        return remotes.apply(mctx, plugin, &locator);
    };
    let parsed = read_package(catalog, config, [org, c, slug], latest)?;
    let (version, resources) = (&parsed.version, &parsed.resources);
    let stamp = StampOrigin {
        locator: format_origin_locator(&locator),
        fingerprint: Some(latest.to_owned()),
        fingerprint_kind: Some("catalog_version".to_owned()),
    };
    let after = apply_origin(mctx, plugin, &stamp, version, resources)?;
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
            if requires_yes(ctx) {
                return answer(danger("Pass --yes to update without a prompt.", &[]));
            }
            match confirm(ctx, "Update every plugin that has a newer version?", false)? {
                Asked::Answer(true) => {}
                Asked::Answer(false) | Asked::Left => return Some(left()),
            }
        }
        let dir = db_rs::paths::harnesstap_dir(ctx);
        if !ctx.answers(!json && uncolored()) {
            return None;
        }
        let lock = db_rs::paths::posix_join(&[&dir, "upstream-update.lock"]);
        let (_lock, waited) = match UpdateLock::take(lock, LOCK_WAIT) {
            Ok(taken) => taken,
            Err(message) => return Some(danger(&undriven(&message), &[])),
        };
        let mctx = model_ctx(db, &env);
        let Some(plan) = given!(plan_origins(&mctx, name)) else {
            let name = undriven(name.unwrap_or_default());
            return answer(danger(&format!("Plugin not found: {name}"), &[]));
        };
        let asked = !plan.asks.is_empty();
        let rows = if asked {
            let force = set("force");
            let updated = with_catalog(ctx, None, None, |catalog, config| {
                update_origins(
                    ctx,
                    (catalog, config),
                    db,
                    &mctx,
                    plan.rows,
                    &plan.asks,
                    force,
                )
            });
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
                match given!(update_step(&mctx, check, false)) {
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
        if waited {
            out.info("Waiting for another plugin update to finish.");
        }
        out.stdout.push_str(&table(
            [("NAME", 22), ("STATUS", 12), ("LOCAL", 12), ("MESSAGE", 40)],
            &cells,
            &count(rows.len(), "plugin"),
            "No plugins updated.",
        ));
        out.info(&format!(
            "{updated} updated · {skipped} skipped · {failed} failed"
        ));
        out.code = code;
        if asked { Some(out) } else { answer(out) }
    })
}

#[cfg(test)]
mod tests {
    use super::{Duration, UpdateLock};

    #[test]
    fn the_lock_of_a_running_update_is_waited_for_and_a_dead_one_cleared() {
        let path = std::env::temp_dir().join(format!("ht-update-lock-{}", std::process::id()));
        let path = path.to_str().unwrap().to_owned();
        let take = |limit| UpdateLock::take(path.clone(), limit);
        let (held, waited) = take(Duration::ZERO).unwrap();
        assert!(!waited);
        let busy = take(Duration::from_millis(1)).err().unwrap();
        assert!(busy.contains("Another plugin update is in progress"));
        let other = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(held);
        });
        assert!(take(Duration::from_secs(30)).unwrap().1);
        other.join().unwrap();
        std::fs::write(&path, "4000000\n").unwrap();
        assert!(!take(Duration::ZERO).unwrap().1);
        assert!(!std::path::Path::new(&path).exists());
    }
}
