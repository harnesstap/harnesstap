//! The port of `src/utils/plugin-origin-locator.ts` and the plugin half of
//! `src/services/plugin-origin-locator.ts`: where a plugin came from, as a locator the
//! update commands can fetch again.

use crate::dependency::parse_dependency_ref;
use crate::{Plugin, get_plugin_resources, list_plugins};
use models_rs::{Ctx, Result};
use node_semver_rs::{Options, valid};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

/// `OriginLocator`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum OriginLocator {
    Marketplace {
        #[serde(rename = "ref")]
        reference: String,
    },
    Git {
        url: String,
        #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
        git_ref: Option<String>,
    },
    Catalog {
        org: String,
        catalog: String,
        slug: String,
    },
}

/// `formatOriginLocator`.
pub fn format_origin_locator(locator: &OriginLocator) -> String {
    match locator {
        OriginLocator::Marketplace { reference } => reference.clone(),
        // `locator.ref ? ... : url`: an empty ref counts as none.
        OriginLocator::Git {
            url,
            git_ref: Some(r),
        } if !r.is_empty() => format!("{url}#{r}"),
        OriginLocator::Git { url, .. } => url.clone(),
        OriginLocator::Catalog { org, catalog, slug } => format!("{org}/{catalog}/{slug}"),
    }
}

/// JavaScript's `String#trim`.
fn js_trim(s: &str) -> &str {
    emit_rs::js::trim(s)
}

/// `parseOriginLocator`.
pub fn parse_origin_locator(raw: &str) -> Option<OriginLocator> {
    let trimmed = js_trim(raw);
    if trimmed.is_empty() {
        return None;
    }
    if parse_dependency_ref(trimmed).source_kind == "git" {
        return Some(split_git_locator(trimmed));
    }
    let parts: Vec<&str> = trimmed.split('/').collect();
    if let [org, catalog, slug] = parts[..]
        && !trimmed.contains('@')
        && !org.is_empty()
        && !catalog.is_empty()
        && !slug.is_empty()
    {
        return Some(OriginLocator::Catalog {
            org: org.to_owned(),
            catalog: catalog.to_owned(),
            slug: slug.to_owned(),
        });
    }
    if trimmed.contains('@') {
        return Some(OriginLocator::Marketplace {
            reference: trimmed.to_owned(),
        });
    }
    None
}

/// `splitGitLocator`: `<url>#<ref>` pins a git origin; a `#` at the start or an empty
/// ref leaves the whole text as the url (minus an empty trailing ref).
pub fn split_git_locator(raw: &str) -> OriginLocator {
    match raw.rfind('#') {
        Some(hash) if hash > 0 => {
            let url = raw[..hash].to_owned();
            let git_ref = js_trim(&raw[hash + 1..]);
            OriginLocator::Git {
                url,
                git_ref: (!git_ref.is_empty()).then(|| git_ref.to_owned()),
            }
        }
        _ => OriginLocator::Git {
            url: raw.to_owned(),
            git_ref: None,
        },
    }
}

/// `recoverOriginLocator(plugin)`.
pub fn recover_origin_locator(ctx: &Ctx, plugin: &Plugin) -> Result<Option<OriginLocator>> {
    if plugin.origin == "authored" {
        return Ok(None);
    }
    if let Some(locator) = plugin.origin_locator.as_deref().filter(|l| !l.is_empty()) {
        return Ok(parse_origin_locator(locator));
    }
    if !plugin.org_slug.is_empty() && !plugin.catalog_slug.is_empty() {
        let slug = plugin
            .ap_name
            .as_deref()
            .filter(|n| !n.is_empty())
            .unwrap_or(&plugin.name);
        return Ok(Some(OriginLocator::Catalog {
            org: plugin.org_slug.clone(),
            catalog: plugin.catalog_slug.clone(),
            slug: slug.to_owned(),
        }));
    }
    for attached in get_plugin_resources(ctx, &plugin.id)? {
        let resource = &attached.resource;
        if resource.origin_kind != "marketplace_link" || resource.origin_ref.is_empty() {
            continue;
        }
        match parse_dependency_ref(&resource.origin_ref).source_kind {
            "marketplace" => {
                return Ok(Some(OriginLocator::Marketplace {
                    reference: resource.origin_ref.clone(),
                }));
            }
            "git" => return Ok(Some(split_git_locator(&resource.origin_ref))),
            _ => {}
        }
    }
    Ok(None)
}

/// `listOriginUpdateCandidates`: plugins not frozen whose origin is `upstream` or `catalog`.
pub fn list_origin_update_candidates(ctx: &Ctx) -> Result<Vec<Plugin>> {
    Ok(list_plugins(ctx)?
        .into_iter()
        .filter(|p| {
            p.frozen_at.as_deref().is_none_or(str::is_empty)
                && (p.origin == "upstream" || p.origin == "catalog")
        })
        .collect())
}

/// `compareOriginUpdateVersions`: valid versions newest first, then the invalid ones by
/// name and id (`localeCompare`).
fn compare_origin_update_versions(left: &Plugin, right: &Plugin) -> Ordering {
    let lv = valid(left.version.as_str(), Options::STRICT);
    let rv = valid(right.version.as_str(), Options::STRICT);
    match (lv, rv) {
        (Some(l), Some(r)) => {
            let c = node_semver_rs::rcompare(l.as_str(), r.as_str(), Options::STRICT).unwrap_or(0);
            c.cmp(&0)
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => collate_rs::locale_compare(&left.name, &right.name)
            .then_with(|| collate_rs::locale_compare(&left.id, &right.id)),
    }
}

/// One group of `selectOriginUpdateTarget`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OriginUpdateTarget {
    pub target: Plugin,
    pub skipped: Vec<Plugin>,
}

/// `selectOriginUpdateTarget(candidates)`: candidates grouped by formatted locator (in
/// first-seen order), each group's newest as the target.
pub fn select_origin_update_target(
    ctx: &Ctx,
    candidates: &[Plugin],
) -> Result<Vec<OriginUpdateTarget>> {
    let mut groups: Vec<(String, Vec<Plugin>)> = Vec::new();
    for plugin in candidates {
        let Some(locator) = recover_origin_locator(ctx, plugin)? else {
            continue;
        };
        let key = format_origin_locator(&locator);
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, list)) => list.push(plugin.clone()),
            None => groups.push((key, vec![plugin.clone()])),
        }
    }
    Ok(groups
        .into_iter()
        .map(|(_, mut plugins)| {
            plugins.sort_by(compare_origin_update_versions);
            let target = plugins.remove(0);
            OriginUpdateTarget {
                target,
                skipped: plugins,
            }
        })
        .collect())
}
