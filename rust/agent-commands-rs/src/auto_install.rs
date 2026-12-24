//! `runAutoInstall` (`src/services/upstream-auto-install.ts`): with `updates.mode` on `install`, a
//! scheduled check brings the plugins pulled from a catalog to the newest minor or patch version of
//! their range. Never a major one, never over local edits; the version before stays as a frozen cut.
//!
//! The active profile is not applied again, the row and the notification say so.

use agent_rs::Ctx;
use agent_rs::boot::{model, open_library};
use apm_bundle_rs::ap_package::ParsedApPackage;
use cli_rs::actions::plugin_origin::read_package;
use cli_rs::actions::remote::with_catalog;
use cli_rs::catalog_config::CatalogConfig;
use cloud_rs::catalog::Catalog;
use fs_layer_rs::profile_apply_lock::ProfileApplyLock;
use node_semver_rs as semver;
use plugin_model_rs::extends::{list_composed_dependencies, upstream_range};
use plugin_model_rs::origin_check::{apply_origin, is_material, shared_resource_change};
use plugin_model_rs::origin_locator::{
    OriginLocator, format_origin_locator, recover_origin_locator,
};
use plugin_model_rs::profile::active_profile_name;
use plugin_model_rs::upstream::upstream_ref_base;
use plugin_model_rs::upstream_check::{UpstreamCheckRow, notify_safely, read_upstream_checks};
use plugin_model_rs::versioning::cut_plugin_version;
use plugin_model_rs::{
    Plugin, StampOrigin, get_plugin_by_id, get_plugin_resources, list_plugins, transaction,
};
use serde_json::{Value, json};

use crate::command::with_command;

/// `AutoInstallRow`, without its `applied`.
fn row_of(check: &UpstreamCheckRow, status: &str, message: Option<&str>) -> Value {
    let mut row = json!({
        "plugin_name": check.plugin_name,
        "from": check.local_version,
        "to": check.latest_in_range,
        "status": status,
    });
    if let Some(message) = message {
        row["message"] = json!(message);
    }
    row
}

/// `isAutoInstallable`.
fn installable(local: &str, target: &str, reference: &str) -> bool {
    let strict = semver::Options::STRICT;
    let major = |version: &str| semver::major(version, strict).ok();
    semver::valid(local, strict).is_some()
        && semver::valid(target, strict).is_some()
        && semver::prerelease(target, strict).is_none()
        && semver::gt(target, local, strict).unwrap_or(false)
        && major(target) == major(local)
        && semver::satisfies(target, &upstream_range(reference), strict)
}

/// `contentSignature` of a package.
fn published(package: &ParsedApPackage) -> Vec<[String; 3]> {
    let resources = package
        .resources
        .iter()
        .filter(|r| is_material(&r.resource_type));
    let mut lines: Vec<[String; 3]> = resources
        .map(|r| [r.resource_type.clone(), r.name.clone(), r.content.clone()])
        .chain(
            package
                .dependencies
                .iter()
                .map(|d| ["plugin".to_owned(), d.name.clone(), d.constraint.clone()]),
        )
        .collect();
    lines.sort();
    lines
}

/// `contentSignature` of what the library holds. The namespace is left out: the library may store
/// a resource under the plugin's own.
fn held(mctx: &models_rs::Ctx, plugin: &Plugin) -> Result<Vec<[String; 3]>, String> {
    let line = |resource: models_rs::resource::Resource| {
        let content = if resource.resource_type == "plugin" {
            let constraint = resource.metadata["version_constraint"].as_str();
            constraint
                .filter(|c| !c.is_empty())
                .unwrap_or(&resource.namespace)
                .to_owned()
        } else {
            resource.content
        };
        [resource.resource_type, resource.name, content]
    };
    let resources = get_plugin_resources(mctx, &plugin.id)?;
    let compared = |r: &models_rs::resource::Resource| {
        r.resource_type == "plugin" || is_material(&r.resource_type)
    };
    let resources = resources.into_iter().map(|r| r.resource);
    let mut lines: Vec<_> = resources.filter(compared).map(line).collect();
    lines.sort();
    Ok(lines)
}

/// What the storing step of an install came to.
enum Stored {
    Installed,
    Changed,
    /// The resource it would rewrite, and another plugin that uses it.
    Shared(String, String),
}

/// `installOne`: the row, of status `installed`, `skipped` or `failed`.
fn install(
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    (catalog, config): (&mut Catalog, &CatalogConfig),
    check: &UpstreamCheckRow,
) -> Result<Value, String> {
    let skipped = |message: &str| Ok(row_of(check, "skipped", Some(message)));
    let failed = |message: &str| Ok(row_of(check, "failed", Some(message)));
    let target = &check.latest_in_range;
    if !installable(&check.local_version, target, &check.reference) {
        let mut row = row_of(
            check,
            "skipped",
            Some("major version; never installed automatically"),
        );
        if !check.latest_major.is_empty() {
            row["to"] = json!(check.latest_major);
        }
        return Ok(row);
    }
    let not_pulled = "not a pulled catalog plugin";
    let working = |p: &Plugin| {
        p.name == check.plugin_name && p.frozen_at.as_deref().is_none_or(str::is_empty)
    };
    let Some(plugin) = list_plugins(mctx)?.into_iter().find(working) else {
        return skipped(not_pulled);
    };
    if plugin.upstream.is_some() || plugin.origin != "catalog" {
        return skipped(not_pulled);
    }
    let changed = "changed since the last check; install skipped";
    if plugin.version != check.local_version {
        return skipped(changed);
    }
    let Some(locator) = recover_origin_locator(mctx, &plugin)? else {
        return skipped(not_pulled);
    };
    let OriginLocator::Catalog {
        org,
        catalog: c,
        slug,
    } = &locator
    else {
        return skipped(not_pulled);
    };
    let at = [org.as_str(), c.as_str(), slug.as_str()];
    let before = held(mctx, &plugin)?;
    match read_package(catalog, config, at, &plugin.version) {
        Ok(package) if published(&package) != before => {
            return skipped("has local edits; install skipped");
        }
        Ok(_) => {}
        Err(message) => {
            return skipped(&format!(
                "could not compare with the published {} ({message}); install skipped",
                plugin.version
            ));
        }
    }
    let package = match read_package(catalog, config, at, target) {
        Ok(package) => package,
        Err(message) => return failed(&message),
    };
    if package.version != *target {
        return failed(&format!(
            "the catalog sent {} instead of {target}; nothing installed",
            package.version
        ));
    }
    if package.stricter {
        return failed("the new version holds a part HarnessTap refuses; nothing installed");
    }
    // No apply and no switch reads the plugin while it changes.
    let Ok(_lock) = ProfileApplyLock::acquire(ctx.env) else {
        return skipped("a profile apply is running; install skipped");
    };
    let stored = transaction(mctx, || {
        let Some(head) = get_plugin_by_id(mctx, &plugin.id)? else {
            return Ok(Stored::Changed);
        };
        if head.version != plugin.version || held(mctx, &head)? != before {
            return Ok(Stored::Changed);
        }
        if let Some((key, owner)) =
            shared_resource_change(mctx, &head, &locator, &package.resources)?
        {
            return Ok(Stored::Shared(key, owner));
        }
        let kept = "SELECT EXISTS (SELECT 1 FROM plugins WHERE name = ? AND org_slug = ?
             AND catalog_slug = ? AND version = ? AND frozen_at IS NOT NULL)";
        let identity = [
            &head.name,
            &head.org_slug,
            &head.catalog_slug,
            &head.version,
        ];
        let kept = mctx.db.conn.query_row(kept, identity, |row| row.get(0));
        if !kept.map_err(|e| e.to_string())? {
            cut_plugin_version(mctx, &head.id, target)?;
        }
        let head = get_plugin_by_id(mctx, &head.id)?.unwrap_or(head);
        let stamp = StampOrigin {
            locator: format_origin_locator(&locator),
            fingerprint: Some(target.to_owned()),
            fingerprint_kind: Some("catalog_version".to_owned()),
        };
        apply_origin(mctx, &head, &stamp, target, &package.resources)?;
        mctx.db.run(
            "UPDATE upstream_checks SET local_version = ?, status = 'current'
             WHERE plugin_name = ? AND ref = ?",
            [target, &check.plugin_name, &check.reference],
        )?;
        Ok(Stored::Installed)
    });
    match stored {
        Ok(Stored::Installed) => Ok(row_of(check, "installed", None)),
        Ok(Stored::Changed) => skipped(changed),
        Ok(Stored::Shared(key, owner)) => skipped(&format!(
            "would change {key}, which {owner} also uses; install skipped"
        )),
        Err(message) => failed(&message),
    }
}

/// `activeProfileUses`.
fn active_uses(mctx: &models_rs::Ctx, active: &str, check: &UpstreamCheckRow) -> bool {
    let base = upstream_ref_base(&check.reference);
    active == check.plugin_name
        || list_plugins(mctx)
            .ok()
            .and_then(|plugins| {
                plugins
                    .into_iter()
                    .find(|p| p.name == active && p.frozen_at.as_deref().is_none_or(str::is_empty))
            })
            .and_then(|profile| list_composed_dependencies(mctx, &profile.id).ok())
            .is_some_and(|used| {
                used.iter()
                    .any(|d| d.name == check.plugin_name || d.name == base)
            })
}

/// `runAutoInstall`, from the stored check. The caller holds the lock of the plugin updates.
pub(crate) fn run(ctx: &Ctx) -> Result<Vec<Value>, String> {
    let db = open_library(ctx.env)?;
    let mctx = model(&db, ctx.env);
    let mut checks = read_upstream_checks(&mctx)?;
    checks.retain(|check| check.status == "update" || check.status == "major");
    if checks.is_empty() {
        return Ok(Vec::new());
    }
    let mut rows = with_command(ctx, |command| {
        with_catalog(command, None, None, |catalog, config| {
            let each = |check| {
                install(ctx, &mctx, (&mut *catalog, config), check)
                    .unwrap_or_else(|message| row_of(check, "failed", Some(&message)))
            };
            Ok(checks.iter().map(each).collect::<Vec<Value>>())
        })
    })?;
    let active = active_profile_name(ctx.env).flatten();
    for (check, row) in checks.iter().zip(&mut rows) {
        if row["status"] != "installed" {
            continue;
        }
        let (from, to) = (&check.local_version, &check.latest_in_range);
        let mut body = format!("Installed automatically. {from} kept so you can roll back.");
        if active
            .as_deref()
            .is_some_and(|a| active_uses(&mctx, a, check))
        {
            row["applied"] = json!(false);
            row["message"] = json!("installed; the active profile was not applied again");
            body.push_str(" Apply the active profile again to use it.");
        }
        notify_safely(
            &mctx,
            ("auto_installed", &check.plugin_name),
            &format!("{} updated to {to}", check.plugin_name),
            &body,
            &json!({ "version": to, "from": from, "applied": false }),
        );
    }
    Ok(rows)
}
