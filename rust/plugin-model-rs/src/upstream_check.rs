//! `services/upstream-check.ts` around its request: the targets, what to ask a catalog
//! ([`catalog_queries`]), how a version compares with its range, and the stored result
//! (`upstream_checks`, and the notification of each new version).

use models_rs::Ctx;
use node_semver_rs::{self as semver, Options};
use rusqlite::params;
use serde::Serialize;
use serde_json::json;

use crate::extends::{resolve_upstream_parent, upstream_range as upstream_ref_range};
use crate::upstream::{is_catalog_upstream_ref, upstream_range, upstream_ref_base};
use crate::{Result, err, list_plugins};

/// `UpstreamTarget`. `kind` is `extends`, `fork` or `catalog`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpstreamTarget {
    pub plugin_name: String,
    #[serde(rename = "ref")]
    pub reference: String,
    pub local_version: String,
    pub kind: String,
}

/// A row of `upstream_checks`, in column order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpstreamCheckRow {
    pub plugin_name: String,
    #[serde(rename = "ref")]
    pub reference: String,
    pub local_version: String,
    pub latest_in_range: String,
    pub latest_major: String,
    pub status: String,
    pub checked_at: String,
    pub dismissed_version: String,
    pub message: String,
}

fn valid(version: &str) -> bool {
    semver::valid(version, Options::STRICT).is_some()
}

/// `semver.gt` over versions [`valid`] accepted.
fn gt(a: &str, b: &str) -> bool {
    semver::compare(a, b, Options::STRICT).is_ok_and(|c| c > 0)
}

/// `listUpstreamTargets`.
pub fn list_upstream_targets(ctx: &Ctx) -> Result<Vec<UpstreamTarget>> {
    let mut by_key: Vec<((String, String), UpstreamTarget)> = Vec::new();
    for plugin in list_plugins(ctx)? {
        if plugin.frozen_at.as_deref().is_some_and(|f| !f.is_empty()) {
            continue;
        }
        let (target, tail) = if let Some(upstream) = &plugin.upstream {
            let parent = if upstream.kind == "extends" {
                resolve_upstream_parent(ctx, &plugin, false)?
            } else {
                None
            };
            let target = UpstreamTarget {
                plugin_name: plugin.name.clone(),
                reference: upstream.reference.clone(),
                local_version: parent.map_or(upstream.version_at_link.clone(), |p| p.version),
                kind: upstream.kind.clone(),
            };
            (target, upstream.reference.clone())
        } else if plugin.origin == "catalog" {
            let base = upstream_ref_base(plugin.origin_locator.as_deref().unwrap_or(""));
            if base.split('/').count() != 3 || !valid(&plugin.version) {
                continue;
            }
            let target = UpstreamTarget {
                plugin_name: plugin.name.clone(),
                reference: format!("{base}@{}", upstream_range(&plugin.version)),
                local_version: plugin.version.clone(),
                kind: "catalog".to_owned(),
            };
            (target, base.to_owned())
        } else {
            continue;
        };
        let key = (target.plugin_name.clone(), tail);
        match by_key.iter_mut().find(|(k, _)| *k == key) {
            None => by_key.push((key, target)),
            Some((_, existing)) => {
                if valid(&target.local_version)
                    && valid(&existing.local_version)
                    && gt(&target.local_version, &existing.local_version)
                {
                    *existing = target;
                }
            }
        }
    }
    let mut targets: Vec<UpstreamTarget> = by_key.into_iter().map(|(_, t)| t).collect();
    targets.sort_by(|a, b| {
        collate_rs::locale_compare(&a.plugin_name, &b.plugin_name)
            .then_with(|| collate_rs::locale_compare(&a.reference, &b.reference))
    });
    Ok(targets)
}

/// `pickLatest`: `(latest_in_range, latest_major)`.
pub fn pick_latest(versions: &[String], range: &str) -> Result<(String, String)> {
    let versions: Vec<&String> = versions.iter().filter(|v| valid(v)).collect();
    let in_range = semver::max_satisfying(&versions, range, Options::STRICT)?.unwrap_or_default();
    let floor = semver::min_version(range, Options::STRICT)?.map(|v| v.version);
    let mut above: Vec<String> = versions
        .into_iter()
        .filter(|v| !semver::satisfies(v.as_str(), range, Options::STRICT))
        .filter(|v| floor.as_deref().is_none_or(|f| gt(v, f)))
        .cloned()
        .collect();
    semver::rsort(&mut above, Options::STRICT)?;
    Ok((in_range, above.into_iter().next().unwrap_or_default()))
}

/// `classifyUpstream` on versions that were found.
pub fn classify_upstream(local: &str, latest_in_range: &str, latest_major: &str) -> &'static str {
    let newer = |candidate: &str| {
        !candidate.is_empty() && (!valid(local) || (valid(candidate) && gt(candidate, local)))
    };
    if newer(latest_in_range) {
        "update"
    } else if newer(latest_major) {
        "major"
    } else {
        "current"
    }
}

/// `readUpstreamChecks`.
pub fn read_upstream_checks(ctx: &Ctx) -> Result<Vec<UpstreamCheckRow>> {
    let mut stmt = ctx
        .db
        .conn
        .prepare(
            "SELECT plugin_name, ref, local_version, latest_in_range, latest_major, status, \
             checked_at, dismissed_version, message \
             FROM upstream_checks ORDER BY plugin_name, ref",
        )
        .map_err(err)?;
    stmt.query_map([], |r| {
        Ok(UpstreamCheckRow {
            plugin_name: r.get(0)?,
            reference: r.get(1)?,
            local_version: r.get(2)?,
            latest_in_range: r.get(3)?,
            latest_major: r.get(4)?,
            status: r.get(5)?,
            checked_at: r.get(6)?,
            dismissed_version: r.get(7)?,
            message: r.get(8)?,
        })
    })
    .and_then(|rows| rows.collect())
    .map_err(err)
}

/// `isPendingUpdate`: the version on offer, unless "Not now" set it aside.
fn pending(row: &UpstreamCheckRow) -> Option<&str> {
    let version = match row.status.as_str() {
        "update" => &row.latest_in_range,
        "major" => &row.latest_major,
        _ => return None,
    };
    (row.dismissed_version != *version).then_some(version)
}

/// `UpstreamQuery`: what a catalog is asked about one ref.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogQuery {
    pub base: String,
    pub version: String,
    pub range: String,
}

/// `UpstreamLatest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpstreamLatest {
    Versions(Vec<String>),
    /// `unpublished` or `unreachable`, and why.
    None(&'static str, String),
}

/// The targets of `runUpstreamCheck({ name })`.
fn targets_of(ctx: &Ctx, name: Option<&str>) -> Result<Vec<UpstreamTarget>> {
    let mut targets = list_upstream_targets(ctx)?;
    targets.retain(|t| name.is_none_or(|n| t.plugin_name == n));
    Ok(targets)
}

/// The questions of `runUpstreamCheck({ name })`, one per ref and range. An error for a range
/// that no version can be compared with.
pub fn catalog_queries(ctx: &Ctx, name: Option<&str>) -> Result<Vec<CatalogQuery>> {
    let mut queries: Vec<CatalogQuery> = Vec::new();
    for target in targets_of(ctx, name)? {
        if !is_catalog_upstream_ref(&target.reference) {
            continue;
        }
        let query = CatalogQuery {
            base: upstream_ref_base(&target.reference).to_owned(),
            version: target.local_version,
            range: upstream_ref_range(&target.reference),
        };
        pick_latest(&[], &query.range)?;
        let same = |q: &&mut CatalogQuery| q.base == query.base && q.range == query.range;
        match queries.iter_mut().find(same) {
            Some(earlier) => *earlier = query,
            None => queries.push(query),
        }
    }
    Ok(queries)
}

/// `runUpstreamCheck({ name })` once the catalog has answered [`catalog_queries`]. The caller
/// holds the transaction.
pub fn run_upstream_check(
    ctx: &Ctx,
    name: Option<&str>,
    answers: &[(CatalogQuery, UpstreamLatest)],
) -> Result<Vec<UpstreamCheckRow>> {
    let targets = targets_of(ctx, name)?;
    let checked_at = ctx.clock.now_iso();
    let plugins = list_plugins(ctx)?;
    let previous = read_upstream_checks(ctx)?;
    for target in &targets {
        let base = upstream_ref_base(&target.reference);
        let range = upstream_ref_range(&target.reference);
        let latest = if is_catalog_upstream_ref(&target.reference) {
            let mut answers = answers.iter();
            let answer = answers.find(|(q, _)| q.base == base && q.range == range);
            answer.map(|(_, latest)| latest.clone()).unwrap_or_else(|| {
                UpstreamLatest::None("unreachable", "No answer for this ref.".to_owned())
            })
        } else {
            let of_parent = plugins.iter().filter(|p| p.name == base);
            let versions: Vec<String> = of_parent.map(|p| p.version.clone()).collect();
            if versions.is_empty() {
                UpstreamLatest::None("unpublished", format!("{base} is not in the Library."))
            } else {
                UpstreamLatest::Versions(versions)
            }
        };
        let (status, in_range, major, message) = match latest {
            UpstreamLatest::None(status, message) => {
                (status, String::new(), String::new(), message)
            }
            UpstreamLatest::Versions(versions) => {
                let (in_range, major) = pick_latest(&versions, &range)?;
                let status = classify_upstream(&target.local_version, &in_range, &major);
                (status, in_range, major, String::new())
            }
        };
        ctx.db.run(
            "INSERT INTO upstream_checks
               (plugin_name, ref, local_version, latest_in_range, latest_major, status, checked_at, message)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(plugin_name, ref) DO UPDATE SET
               local_version = excluded.local_version,
               latest_in_range = excluded.latest_in_range,
               latest_major = excluded.latest_major,
               status = excluded.status,
               checked_at = excluded.checked_at,
               message = excluded.message",
            params![
                target.plugin_name,
                target.reference,
                target.local_version,
                in_range,
                major,
                status,
                checked_at,
                message
            ],
        )?;
    }
    let of = |row: &UpstreamCheckRow| {
        targets
            .iter()
            .find(|t| t.plugin_name == row.plugin_name && t.reference == row.reference)
    };
    if name.is_none() {
        for row in previous.iter().filter(|row| of(row).is_none()) {
            ctx.db.run(
                "DELETE FROM upstream_checks WHERE plugin_name = ? AND ref = ?",
                [&row.plugin_name, &row.reference],
            )?;
        }
    }
    let mut rows = read_upstream_checks(ctx)?;
    rows.retain(|row| name.is_none_or(|n| row.plugin_name == n));
    for row in &rows {
        let extends = of(row).is_some_and(|t| t.kind == "extends");
        let before = previous
            .iter()
            .find(|p| p.plugin_name == row.plugin_name && p.reference == row.reference)
            .map(|p| p.local_version.as_str());
        notify(ctx, row, extends, before);
    }
    Ok(rows)
}

/// `notifyUpstreamUpdates` for one row.
fn notify(ctx: &Ctx, row: &UpstreamCheckRow, extends: bool, before: Option<&str>) {
    let source = upstream_ref_base(&row.reference);
    let local = &row.local_version;
    if let Some(before) = before.filter(|b| extends && valid(b) && valid(local) && gt(local, b)) {
        add_notification(
            ctx,
            "parent_published",
            row,
            &format!("{} now uses {local}", row.plugin_name),
            &format!("Synced from {source} (was {before})."),
            &json!({ "version": local, "ref": row.reference, "from": before, "major": false }),
        );
    }
    let Some(version) = pending(row) else {
        return;
    };
    let major = row.status == "major";
    let (kind, title) = if extends {
        ("parent_published", format!("{source} published {version}"))
    } else {
        (
            "update_available",
            format!("{} {version} is available", row.plugin_name),
        )
    };
    let body = if major {
        format!("Major update, needs your OK. You have {local}.")
    } else {
        format!("You have {local}.")
    };
    add_notification(
        ctx,
        kind,
        row,
        &title,
        &body,
        &json!({ "version": version, "ref": row.reference, "from": local, "major": major }),
    );
}

fn add_notification(
    ctx: &Ctx,
    kind: &str,
    row: &UpstreamCheckRow,
    title: &str,
    body: &str,
    payload: &serde_json::Value,
) {
    notify_safely(ctx, (kind, &row.plugin_name), title, body, payload);
}

/// `notifySafely`: the same version is notified once, and a failure is not the caller's.
pub fn notify_safely(
    ctx: &Ctx,
    (kind, plugin_name): (&str, &str),
    title: &str,
    body: &str,
    payload: &serde_json::Value,
) {
    let _ = ctx.db.run(
        "INSERT OR IGNORE INTO notifications (id, kind, title, body, plugin_name, payload, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
        params![
            ctx.ids.ulid(),
            kind,
            title,
            body,
            plugin_name,
            payload.to_string(),
            ctx.clock.now_iso()
        ],
    );
}

#[cfg(test)]
mod tests {
    use super::{classify_upstream, pick_latest};

    fn latest(versions: &[&str], range: &str) -> (String, String) {
        let versions: Vec<String> = versions.iter().map(|v| v.to_string()).collect();
        pick_latest(&versions, range).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn the_newest_in_range_and_the_newest_above_it() {
        let all = ["1.0.0", "1.4.0", "0.9.0", "2.0.0", "3.1.0", "next"];
        assert_eq!(latest(&all, "^1.0.0"), ("1.4.0".into(), "3.1.0".into()));
        assert_eq!(latest(&["0.9.0"], "^1.0.0"), (String::new(), String::new()));
        assert_eq!(latest(&all, "*"), ("3.1.0".into(), String::new()));
    }

    #[test]
    fn an_update_in_range_comes_before_a_major_one() {
        assert_eq!(classify_upstream("1.0.0", "1.4.0", "2.0.0"), "update");
        assert_eq!(classify_upstream("1.4.0", "1.4.0", "2.0.0"), "major");
        assert_eq!(classify_upstream("1.4.0", "1.4.0", ""), "current");
        assert_eq!(classify_upstream("", "1.4.0", ""), "update");
    }
}
