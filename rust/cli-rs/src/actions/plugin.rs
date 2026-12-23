//! The read-only `plugin` subcommands (`src/cli/commands/plugin.ts`): `list` of local plugins
//! (`handlePluginListCommand` in `services/plugin-list.ts`), `show`
//! (`handlers/plugin-show-command.ts`, `services/plugin-show-render.ts`, with
//! `findLocalPluginBySelector` from `services/profile-use-target.ts`), `versions`
//! (`handlers/plugin-versions.ts`), `doctor --list-checks` and `why` without a lockfile or a
//! root (`handlers/plugin-why.ts`). For the writing subcommands (`edit`, `publish`, `cut`,
//! `fork`, `rollback`, `diff`, `doctor <name>`) only the "Plugin not found" refusal, once the
//! checks the original runs before its lookup pass; a plugin it finds goes to the original.
//! `list --remote-only` answers a catalog lookup refused before any connection.
//! Hands back: the rest of the remote catalog, wizards and prompts, a TTY, an invalid `--format`
//! where the original throws it past the action, a time zone other than UTC, timestamps not in
//! `toISOString`'s form, table text other than printable ASCII, a `show` the original would
//! report to telemetry, and a selector the original would match against an installed Agent
//! Plugins package's display name.

use std::path::Path;

use emit_rs::js::{trim, truthy};
use harness_scope_rs::js::sort as js_sort;
use models_rs::resource::LISTABLE_RESOURCE_TYPES;
use node_semver_rs::{Options, rcompare, valid};
use plugin_model_rs::dependency::{list_dependencies, parse_dependency_ref};
use plugin_model_rs::origin_locator::{OriginLocator, parse_origin_locator};
use plugin_model_rs::profile::is_profile_plugin as is_profile;
use plugin_model_rs::resolve::{ParsedPluginSelector, parse_plugin_selector};
use plugin_model_rs::{
    Plugin, get_plugin, get_plugin_by_id, get_plugin_resources, list_plugin_dependencies,
    list_plugins, resolve_plugin_selector,
};
use serde_json::{Value, json};

use super::harness::{ctx as model_ctx, open};
use super::resource::{Clock, parse_iso_ms, quote_name, shorten_id, wizard};
use ui_rs::{Token, render_danger, render_header, render_panel, render_subheader};

use super::table::{render_styled, render_table};
use super::{Ctx, Format, Printed, fail, opt_str, output_format, print_json, theme, uncolored};
use crate::commander::ActionCall;

/// `CLI_HINTS.pluginList`.
const SHOW_HINT: &str = "Run ht plugin list to see your plugins.";

/// `listPluginDoctorChecks`: id and description, in registration order.
const DOCTOR_CHECKS: [(&str, &str); 5] = [
    (
        "empty-plugin",
        "Detect plugins that do not contain any resources",
    ),
    (
        "duplicate-resources",
        "Detect duplicate resource type/name entries in a plugin",
    ),
    (
        "empty-content",
        "Detect resources whose definition is empty or incomplete",
    ),
    (
        "plugin-metadata",
        "Validate plugin refs, versions, and Claude plugin metadata",
    ),
    (
        "skipped-files",
        "Detect package files that import skipped (bad frontmatter, unsupported dirs)",
    ),
];

/// Text whose width this port measures like `renderTable`: printable ASCII and the profile
/// mark `◎` (one column for cli-table3, one UTF-16 unit for the widths).
pub(super) fn narrow(s: &str) -> bool {
    s.chars().all(|c| matches!(c, ' '..='~' | '◎'))
}

/// `formatCount`.
fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

/// `formatPluginVersionLabel`.
pub(super) fn version_label(plugin: &Plugin) -> String {
    plugin_model_rs::versioning::format_plugin_version_label(&plugin.version, plugin.dirty)
}

/// `formatPluginOriginDisplay(plugin.origin || "authored", plugin.origin_locator)`.
fn origin_display(plugin: &Plugin) -> String {
    let origin = if plugin.origin.is_empty() {
        "authored"
    } else {
        plugin.origin.as_str()
    };
    if origin == "authored" {
        return origin.to_owned();
    }
    match plugin
        .origin_locator
        .as_deref()
        .and_then(parse_origin_locator)
    {
        None => origin.to_owned(),
        Some(OriginLocator::Marketplace { reference }) => {
            let namespace = parse_dependency_ref(&reference).namespace;
            if namespace.is_empty() {
                reference
            } else {
                namespace
            }
        }
        Some(OriginLocator::Git { url, .. }) => url,
        Some(OriginLocator::Catalog { org, catalog, .. }) => format!("{org}/{catalog}"),
    }
}

/// A `--format` the original parses outside the action's `try`: an invalid one is thrown past
/// it, which this port leaves to the original.
pub(super) fn strict_format(call: &ActionCall) -> Option<Format> {
    output_format(call).ok()
}

/// `handlePluginListCommand` with `--remote-only` (`plugin list`, and `profile list` with the
/// `profile` tag), when the catalog lookup is refused before any connection (`cloud_rs`): the
/// one scope source's `ui.warn`, then the empty listing. Hands back the remote search wizard, a
/// `cloud-accounts.json` (`ensureCloudAccountAccess` may refresh a token), a config with
/// `catalog` settings (registered catalogs, connected orgs and plugins, a base URL), and every
/// request that would go out.
pub(super) fn remote_only(call: &ActionCall, ctx: &Ctx, tag: Option<&str>) -> Option<Printed> {
    let host = ctx.host;
    // The action opens the database, then parses --format inside its `try`.
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => {
            open(host)?;
            return Some(printed);
        }
    };
    let json = matches!(format, Format::Json);
    let search = opt_str(call, "search");
    let searched = search.is_some_and(|q| !trim(q).is_empty());
    // shouldUseInteractiveRemoteSearch.
    if searched && wizard(ctx, json) {
        return None;
    }
    let catalog = crate::catalog::catalog(
        host,
        &db_rs::paths::harnesstap_dir(ctx),
        opt_str(call, "baseUrl"),
    )?;
    if !ctx.answers(!json && uncolored()) {
        return None;
    }
    let url = cloud_rs::public_plugins_url(
        &catalog.base_url,
        &cloud_rs::ListOptions {
            q: search,
            tag,
            limit: Some(if searched { 25 } else { 50 }),
            orgs: &cloud_rs::OPEN_CATALOG_ORG_ALIASES,
            ..Default::default()
        },
    );
    let error = cloud_rs::fetch_refused(&url)?;
    open(host)?;
    if json {
        return Some(print_json(&json!([])));
    }
    let mut out = Printed::styled();
    out.warn(&format!("{}: {error}", cloud_rs::DEFAULT_CATALOG_ORG_SLUG));
    if searched {
        out.info("No remote results.");
    }
    out.log("");
    out.info("0 remote plugins across 1 source");
    Some(out)
}

/// `plugin list` (alias `ls`) of local plugins.
pub(super) fn list(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let opts = call.opts();
    let flag = |key: &str| opts.get(key).is_some_and(truthy);
    if flag("remoteOnly") {
        return remote_only(call, ctx, opt_str(call, "tag"));
    }
    if flag("remote") {
        return None;
    }
    let host = ctx.host;
    // The action opens the database, then parses --format inside its `try`.
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => {
            open(host)?;
            return Some(printed);
        }
    };
    let json = matches!(format, Format::Json);
    if !json && (browses(call, ctx) || !ctx.answers(uncolored())) {
        return None;
    }
    let db = open(host)?;
    let env = |name: &str| host.var(name);
    let plugins = filter_local(list_plugins(&model_ctx(&db, &env)).ok()?, call);
    if json {
        return Some(print_json(&serde_json::to_value(&plugins).ok()?));
    }
    let show_id = flag("showId");
    let mut rows: Vec<[String; 5]> = plugins
        .iter()
        .map(|p| {
            let name = if is_profile(p) {
                format!("◎ {}", p.name)
            } else {
                p.name.clone()
            };
            // formatOriginCell styles an empty cell as "authored", narrower than the column.
            let origin = Some(origin_display(p))
                .filter(|o| !o.is_empty())
                .unwrap_or_else(|| "authored".into());
            [
                shorten_id(&p.id),
                name,
                origin,
                version_label(p),
                p.description.clone(),
            ]
        })
        .collect();
    if rows.iter().flatten().any(|c| !narrow(c)) {
        return None;
    }
    // formatLocalPluginListName: the profile mark is accented in the cell (its codes count in
    // the column's width, as `.length` does).
    let theme = theme();
    for (row, p) in rows.iter_mut().zip(&plugins) {
        if is_profile(p) {
            row[1] = format!("{} {}", theme.style(Token::Accent, "◎"), p.name);
        }
    }
    // formatOriginCell.
    let origin = |v: &str| match v {
        "upstream" | "catalog" => theme.style(Token::Muted, v),
        _ => v.to_owned(),
    };
    let summary = format!(
        "{} · run `ht plugin show <name>` for details",
        count(rows.len(), "plugin")
    );
    let empty = "No plugins found.";
    let table = if show_id {
        render_styled(
            [
                ("ID", 12, None),
                ("NAME", 26, None),
                ("ORIGIN", 12, Some(&origin)),
                ("VERSION", 12, None),
                ("DESCRIPTION", 44, None),
            ],
            &rows,
            Some(&summary),
            empty,
        )
    } else {
        let rows: Vec<[String; 4]> = rows
            .into_iter()
            .map(|[_, n, o, v, d]| [n, o, v, d])
            .collect();
        render_styled(
            [
                ("NAME", 26, None),
                ("ORIGIN", 12, Some(&origin)),
                ("VERSION", 12, None),
                ("DESCRIPTION", 44, None),
            ],
            &rows,
            Some(&summary),
            empty,
        )
    };
    let mut out = Printed::styled();
    out.log(&render_header(
        &theme,
        &format!("Local plugins ({})", plugins.len()),
    ));
    out.stdout.push_str(&table);
    Some(out)
}

/// `filterLocalPlugins(plugins, opts.search)`.
pub(super) fn filter_local(plugins: Vec<Plugin>, call: &ActionCall) -> Vec<Plugin> {
    let search = opt_str(call, "search").map(|s| trim(s).to_lowercase());
    plugins
        .into_iter()
        .filter(|p| match search.as_deref().filter(|s| !s.is_empty()) {
            None => true,
            Some(s) => {
                let mut words = vec![p.name.clone(), p.description.clone()];
                words.extend(p.tags.iter().cloned());
                words.join(" ").to_lowercase().contains(s)
            }
        })
        .collect()
}

/// What `findLocalPluginBySelector` found.
pub(super) enum Local {
    Found(Box<Plugin>),
    Missing,
    /// `LocalPluginSelectorError`: message and hints.
    Ambiguous(String, String),
}

/// `/^[0-9A-Z]{26}$/`.
fn is_ulid(s: &str) -> bool {
    s.len() == 26
        && s.bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
}

/// `semver.valid(version)`.
fn semver_valid(version: &str) -> Option<String> {
    valid(version, Options::STRICT)
}

/// `findLocalPluginBySelector(selector, { command: "ht plugin show" })`, or with
/// `preferProfiles` (`profile show`: the ambiguity message is then the original's to throw).
/// `None` where it would read an installed Agent Plugins package's `plugin.json`
/// (`installedSourceName`), not ported.
pub(super) fn find_local(
    mctx: &models_rs::Ctx,
    selector: &str,
    prefer_profiles: bool,
) -> Option<Local> {
    if let Some(exact) = resolve_plugin_selector(mctx, selector).ok()? {
        return Some(Local::Found(Box::new(exact)));
    }
    let Ok(parsed) = parse_plugin_selector(selector) else {
        return Some(Local::Missing);
    };
    let all = list_plugins(mctx).ok()?;
    let (candidates, version): (Vec<Plugin>, Option<String>) = match parsed {
        ParsedPluginSelector::Published {
            org,
            catalog,
            name,
            version,
        } => {
            let locator = format!("{org}/{catalog}/{name}");
            let matches = all
                .into_iter()
                .filter(|p| {
                    p.origin_locator.as_deref() == Some(locator.as_str())
                        || (p.org_slug == org && p.catalog_slug == catalog && p.name == name)
                })
                .collect();
            (matches, version)
        }
        ParsedPluginSelector::Local { name, version } => {
            let wanted = trim(&name).to_lowercase();
            let mut matches = Vec::new();
            for p in all {
                let segments: Vec<&str> = p
                    .origin_locator
                    .as_deref()
                    .map(|l| l.split('/').collect())
                    .unwrap_or_default();
                let slug = (segments.len() == 3).then(|| segments[2].to_lowercase());
                if slug.as_deref() == Some(wanted.as_str()) || p.name.to_lowercase() == wanted {
                    matches.push(p);
                } else if has_install_rows(mctx, &p)? {
                    return None;
                }
            }
            (matches, version)
        }
    };
    let versioned: Vec<Plugin> = match version {
        Some(v) => candidates.into_iter().filter(|p| p.version == v).collect(),
        None => candidates,
    };
    if versioned.is_empty() {
        return Some(Local::Missing);
    }
    let profiles: Vec<Plugin> = versioned
        .iter()
        .filter(|p| prefer_profiles && is_profile(p))
        .cloned()
        .collect();
    let mut pool = if profiles.is_empty() {
        versioned
    } else {
        profiles
    };
    // compareNewestFirst
    js_sort(&mut pool, |l, r| {
        match (semver_valid(&l.version), semver_valid(&r.version)) {
            (Some(a), Some(b)) => {
                f64::from(rcompare(a.as_str(), b.as_str(), Options::STRICT).unwrap_or(0))
            }
            (Some(_), None) => -1.0,
            (None, Some(_)) => 1.0,
            (None, None) => 0.0,
        }
    });
    let first = &pool[0].name;
    if pool.iter().any(|p| &p.name != first) {
        let lines: Vec<String> = pool
            .iter()
            .map(|p| {
                let base = p.origin_locator.as_deref().unwrap_or(&p.name);
                format!("  {base}@{}", p.version)
            })
            .collect();
        return Some(Local::Ambiguous(
            format!("Ambiguous plugin name: {selector}\n{}", lines.join("\n")),
            "Use the full catalog ref: ht plugin show org/catalog/slug@version".into(),
        ));
    }
    Some(Local::Found(Box::new(pool.swap_remove(0))))
}

/// Whether `recordedPluginInstallRoot` may find this plugin's install folder.
fn has_install_rows(mctx: &models_rs::Ctx, plugin: &Plugin) -> Option<bool> {
    mctx.db
        .conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM plugin_install_files WHERE plugin_name = ? AND plugin_version = ?)",
            [&plugin.name, &plugin.version],
            |r| r.get(0),
        )
        .ok()
}

/// `resolveConfiguredPlugin(selector, plugin)`.
fn configured(mctx: &models_rs::Ctx, selector: &str, plugin: &Plugin) -> Option<Option<Plugin>> {
    if is_ulid(selector) {
        return get_plugin_by_id(mctx, selector).ok();
    }
    if selector.rfind('@').is_some_and(|at| at > 0) {
        return resolve_plugin_selector(mctx, selector).ok();
    }
    resolve_plugin_selector(mctx, &format!("{}@{}", plugin.name, plugin.version)).ok()
}

/// The default environment a configured plugin shows: its name, else its id.
fn default_environment(mctx: &models_rs::Ctx, plugin: &Plugin) -> Option<Option<String>> {
    let Some(id) = plugin
        .default_environment_id
        .as_deref()
        .filter(|i| !i.is_empty())
    else {
        return Some(None);
    };
    let env = models_rs::environment::get_environment(mctx, id).ok()?;
    Some(Some(env.map_or_else(|| id.to_owned(), |e| e.name)))
}

/// `plugin show <name>`.
pub(super) fn show(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    // Without a name (or an empty one) the original may prompt for one.
    let name = call
        .args
        .first()
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())?;
    let json = matches!(strict_format(call)?, Format::Json);
    if !json && !ctx.answers(uncolored()) {
        return None;
    }
    let db = open(host)?;
    let env = |n: &str| host.var(n);
    show_named(call, ctx, &model_ctx(&db, &env), name, json, None)
}

/// `handlePluginShowCommand(name, opts, profileExtras)` once the database is open and the
/// format parsed: `active` is `profileExtras.active`.
pub(super) fn show_named(
    call: &ActionCall,
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    name: &str,
    json: bool,
    active: Option<bool>,
) -> Option<Printed> {
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    let plugin = match get_plugin(mctx, name).ok()? {
        Some(p) => p,
        None => match find_local(mctx, name, false)? {
            Local::Found(p) => *p,
            Local::Missing => {
                return Some(fail(
                    &format!("No plugin named {}.", quote_name(name)),
                    &[SHOW_HINT],
                ));
            }
            Local::Ambiguous(message, hint) => return Some(fail(&message, &[hint.as_str()])),
        },
    };
    // trackPluginUsed sends an event when telemetry is on.
    let harnesstap_dir = db_rs::paths::harnesstap_dir(ctx);
    if telemetry_rs::is_telemetry_enabled(&env, &harnesstap_dir) {
        return None;
    }
    let exact =
        plugin.name == name || plugin.id == name || name.starts_with(&format!("{}@", plugin.name));
    if json {
        return show_json(mctx, &plugin, name, exact, active);
    }
    let selector = if exact { name } else { plugin.id.as_str() };
    let mut out = Printed::styled();
    let show_id = call.opts().get("showId").is_some_and(truthy);
    out.log(&render_show(
        host, mctx, &plugin, selector, show_id, active,
    )?);
    Some(out)
}

/// `plugin show --format json`.
fn show_json(
    mctx: &models_rs::Ctx,
    plugin: &Plugin,
    name: &str,
    exact: bool,
    active: Option<bool>,
) -> Option<Printed> {
    let resources: Vec<_> = get_plugin_resources(mctx, &plugin.id)
        .ok()?
        .into_iter()
        .filter(|r| r.resource.resource_type != "plugin")
        .collect();
    let pins: Vec<Value> =
        plugin_model_rs::composition::list_attached_plugin_pins(mctx, &plugin.id)
            .ok()?
            .into_iter()
            .enumerate()
            .map(|(i, pin)| {
                json!({
                    "plugin_id": plugin.id,
                    "ref": pin.reference,
                    "version_constraint": pin.version_constraint,
                    "order": i,
                    "embed_on_export": pin.embed_on_export,
                })
            })
            .collect();
    let dependencies = list_plugin_dependencies(mctx, &plugin.id).ok()?;
    let configured = if exact {
        configured(mctx, name, plugin)?
    } else {
        Some(plugin.clone())
    };
    let mut out = serde_json::Map::new();
    out.insert("id".into(), json!(plugin.id));
    out.insert("name".into(), json!(plugin.name));
    out.insert("version".into(), json!(plugin.version));
    out.insert("dirty".into(), json!(plugin.dirty));
    out.insert("description".into(), json!(plugin.description));
    out.insert("tags".into(), json!(plugin.tags));
    if let Some(claude) = &plugin.claude {
        out.insert("claude".into(), claude.clone());
    }
    if let Some(upstream) = &plugin.upstream {
        out.insert("upstream".into(), serde_json::to_value(upstream).ok()?);
        if upstream.kind == "extends" {
            let excludes = plugin_model_rs::extends::list_plugin_excludes(mctx, &plugin.id).ok()?;
            out.insert("excludes".into(), json!(excludes));
        }
    }
    out.insert("created_at".into(), json!(plugin.created_at));
    out.insert("updated_at".into(), json!(plugin.updated_at));
    out.insert("resources".into(), serde_json::to_value(&resources).ok()?);
    out.insert("plugin_pins".into(), Value::Array(pins));
    out.insert(
        "dependencies".into(),
        serde_json::to_value(&dependencies).ok()?,
    );
    if let Some(c) = configured {
        out.insert(
            "configured_plugin".into(),
            json!({
                "id": c.id,
                "name": c.name,
                "version": c.version,
                "default_environment": default_environment(mctx, &c)?,
            }),
        );
    }
    if let Some(active) = active {
        out.insert("active".into(), json!(active));
    }
    Some(print_json(&Value::Object(out)))
}

/// `renderPluginShow(plugin, selector, { showId, profileExtras })`.
fn render_show(
    host: &dyn crate::Host,
    mctx: &models_rs::Ctx,
    plugin: &Plugin,
    selector: &str,
    show_id: bool,
    active: Option<bool>,
) -> Option<String> {
    let resources: Vec<_> = get_plugin_resources(mctx, &plugin.id)
        .ok()?
        .into_iter()
        .map(|r| r.resource)
        .filter(|r| r.resource_type != "plugin")
        .collect();
    let dependencies = list_dependencies(mctx, &plugin.id).ok()?;
    let configured = configured(mctx, selector, plugin)?;
    let clock = Clock::now(host)?;
    let updated = parse_iso_ms(&plugin.updated_at)?;

    // summarizeResourceTypes
    let summary: Vec<String> = LISTABLE_RESOURCE_TYPES
        .iter()
        .map(|t| {
            (
                t,
                resources.iter().filter(|r| &r.resource_type == t).count(),
            )
        })
        .filter(|(_, n)| *n > 0)
        .map(|(t, n)| count(n, t))
        .collect();
    let summary = if summary.is_empty() {
        "none".to_owned()
    } else {
        summary.join(", ")
    };
    let or_none = |v: &str| {
        if v.is_empty() {
            "none".to_owned()
        } else {
            v.to_owned()
        }
    };
    let mut rows: Vec<(&str, String)> = vec![
        ("Description", or_none(&plugin.description)),
        ("Tags", or_none(&plugin.tags.join(", "))),
        ("Origin", origin_display(plugin)),
    ];
    if let Some(upstream) = &plugin.upstream {
        let label = plugin_model_rs::upstream::format_upstream_label(upstream);
        if upstream.kind == "fork" {
            rows.push(("Forked from", label));
        } else {
            let hidden = plugin_model_rs::extends::list_plugin_excludes(mctx, &plugin.id).ok()?;
            let inherited = match plugin_model_rs::extends::list_composed_items(mctx, &plugin.id) {
                Ok(items) => {
                    let n = items.iter().filter(|i| i.source == "parent").count();
                    format!(
                        "{n} {} from the parent",
                        if n == 1 { "item" } else { "items" }
                    )
                }
                Err(_) => "parent not installed".to_owned(),
            };
            rows.push(("Extends", label));
            rows.push(("Inherited", inherited));
            if !hidden.is_empty() {
                rows.push(("Hidden", hidden.join(", ")));
            }
        }
    }
    if let Some(active) = active {
        rows.push(("Active", if active { "yes" } else { "no" }.to_owned()));
    }
    rows.push(("Resources", format!("{} ({summary})", resources.len())));
    rows.push((
        "Dependencies",
        if dependencies.is_empty() {
            "(none)".to_owned()
        } else {
            dependencies.len().to_string()
        },
    ));
    if let Some(c) = &configured {
        rows.push((
            "Default environment",
            default_environment(mctx, c)?.unwrap_or_else(|| "none".into()),
        ));
    }
    rows.push((
        "Updated",
        format!(
            "{} ({})",
            clock.relative(updated)?,
            clock.absolute(updated)?
        ),
    ));

    let theme = theme();
    let label = format!("{}@{}", plugin.name, version_label(plugin));
    let rows: Vec<(&str, &str)> = rows.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let mut lines = vec![
        render_panel(&theme, &["PLUGIN", &label], &rows),
        render_subheader(&theme, "RESOURCES"),
    ];
    let cells: Vec<[String; 3]> = resources
        .iter()
        .map(|r| [shorten_id(&r.id), r.resource_type.clone(), r.name.clone()])
        .collect();
    if cells.iter().flatten().any(|c| !narrow(c)) {
        return None;
    }
    let empty = "No resources in this plugin.";
    let kind = |v: &str| theme.style_resource_type(v);
    let table = if show_id {
        render_styled(
            [
                ("ID", 12, None),
                ("TYPE", 14, Some(&kind)),
                ("NAME", 26, None),
            ],
            &cells,
            None,
            empty,
        )
    } else {
        let rows: Vec<[String; 2]> = cells.into_iter().map(|[_, t, n]| [t, n]).collect();
        render_styled(
            [("TYPE", 14, Some(&kind)), ("NAME", 26, None)],
            &rows,
            None,
            empty,
        )
    };
    lines.push(table.trim_end_matches('\n').to_owned());
    if !dependencies.is_empty() {
        let rows = dependencies
            .iter()
            .map(|d| {
                let constraint = d.version_constraint.as_str()?;
                let constraint = if trim(constraint).is_empty() {
                    "*".to_owned()
                } else {
                    trim(constraint).to_owned()
                };
                let source = d.source_kind.as_str()?.to_owned();
                Some([d.name.clone(), constraint, source])
            })
            .collect::<Option<Vec<[String; 3]>>>()?;
        if rows.iter().flatten().any(|c| !narrow(c)) {
            return None;
        }
        lines.push(render_subheader(&theme, "DEPENDENCIES"));
        let table = render_table(
            [("NAME", 22), ("CONSTRAINT", 12), ("SOURCE", 14)],
            &rows,
            None,
            "",
        );
        lines.push(table.trim_end_matches('\n').to_owned());
    }
    Some(lines.join("\n"))
}

/// `plugin pull` and `profile pull` (`handlePluginInstallCommand`) for a selector
/// `parsePluginSelector` rejects: every path through `resolveInstallSelector` parses it before
/// any catalog call, and the action prints it with `ui.danger`. A selector that parses goes on
/// to [`pull_refused`].
pub(super) fn pull(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let selector = call.args.first().and_then(Value::as_str)?;
    // An invalid --format is printed with ui.danger in its own words; left to the original.
    output_format(call).ok()?;
    let Err(message) = parse_plugin_selector(selector) else {
        return pull_refused(call, ctx, selector);
    };
    let mut out = Printed::styled();
    out.danger(&message);
    out.code = 1;
    if !ctx.answers(out.themed) {
        return None;
    }
    open(ctx.host)?;
    Some(out)
}

/// `parsePublishCatalogSelector`: org, catalog and account, or `None` where it throws.
fn parse_publish_catalog(selector: &str) -> Option<(String, String, Option<String>)> {
    let trimmed = trim(selector);
    let mut account = None;
    let mut path = trimmed;
    if let Some(at) = trimmed.find('@').filter(|&at| at > 0) {
        let (before, after) = (&trimmed[..at], &trimmed[at + 1..]);
        if !before.contains('/') && after.contains('/') {
            account = Some(trim(before).to_string()).filter(|a| !a.is_empty());
            path = after;
        }
    }
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let [org, catalog] = parts[..] else {
        return None;
    };
    Some((
        trim(org).to_lowercase(),
        trim(catalog).to_lowercase(),
        account,
    ))
}

/// `plugin catalog register <selector>` (`handlePluginCatalogRegisterCommand`,
/// `registerPublishCatalog`): a selector either parse rejects, and the `ENOENT` of
/// `saveCatalogSettings` when the HarnessTap folder does not exist. The original reaches that
/// write after its telemetry prologue, so a run where the prologue could make the folder (a
/// TTY, telemetry on) goes to the original, as does every run that registers.
pub(super) fn catalog_register(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    const INVALID: &str =
        "Invalid catalog selector. Use org/catalog (e.g. acme/internal) or account@org/catalog.";
    let selector = call.args.first().and_then(Value::as_str)?;
    // The action parses --format inside its `try` and prints any error with `fail`.
    if let Err(printed) = output_format(call) {
        return Some(printed);
    }
    let Some((org, catalog, account)) = parse_publish_catalog(selector) else {
        return Some(fail(INVALID, &[]));
    };
    let account = opt_str(call, "account")
        .map(trim)
        .filter(|a| !a.is_empty())
        .map(str::to_string)
        .or(account);
    let formatted = match account {
        Some(account) => format!("{account}@{org}/{catalog}"),
        None => format!("{org}/{catalog}"),
    };
    // registerPublishCatalog parses the formatted selector again.
    if parse_publish_catalog(&formatted).is_none() {
        return Some(fail(INVALID, &[]));
    }
    let dir = db_rs::paths::harnesstap_dir(ctx);
    let env = |name: &str| ctx.host.var(name);
    if std::path::Path::new(&dir).symlink_metadata().is_ok()
        || ctx.host.stdout_is_tty()
        || telemetry_rs::is_telemetry_enabled(&env, &dir)
    {
        return None;
    }
    let path = db_rs::paths::posix_join(&[&dir, "config.jsonc"]);
    Some(fail(
        &format!("ENOENT: no such file or directory, open '{path}'"),
        &[],
    ))
}

/// `plugin versions <plugin>`.
pub(super) fn versions(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    let name = call.args.first().and_then(Value::as_str)?;
    let json = matches!(strict_format(call)?, Format::Json);
    // Not found is themed in both formats.
    if !ctx.answers(uncolored()) {
        return None;
    }
    let db = open(host)?;
    let env = |n: &str| host.var(n);
    let versions =
        plugin_model_rs::versioning::list_plugin_version_history(&model_ctx(&db, &env), name)
            .ok()?;
    if versions.is_empty() {
        let mut out = Printed::styled();
        out.danger(&format!("Plugin not found: {name}"));
        out.code = 1;
        return Some(out);
    }
    if json {
        return Some(print_json(&json!({ "versions": versions })));
    }
    let rows: Vec<[String; 3]> = versions
        .iter()
        .map(|v| {
            [
                if v.dirty {
                    format!("{}*", v.version)
                } else {
                    v.version.clone()
                },
                if v.is_head { "Working head" } else { "Frozen" }.to_owned(),
                v.frozen_at.clone().unwrap_or_default(),
            ]
        })
        .collect();
    if rows.iter().flatten().any(|c| !narrow(c)) {
        return None;
    }
    let mut out = Printed::styled();
    out.stdout.push_str(&render_table(
        [("VERSION", 12), ("STATE", 16), ("FROZEN", 24)],
        &rows,
        None,
        "",
    ));
    Some(out)
}

/// `plugin doctor --list-checks`, and `plugin doctor <name>` for a plugin not in the library;
/// the checks themselves stay in the original.
pub(super) fn doctor(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    if !call.opts().get("listChecks").is_some_and(truthy) {
        strict_format(call)?;
        // Without a name (or an empty one) the original may prompt for one.
        let name = first_arg(call).filter(|n| !n.is_empty())?;
        let db = open(host)?;
        let env = |n: &str| host.var(n);
        let mctx = model_ctx(&db, &env);
        // `getPlugin(name) ?? findLocalPluginBySelector(name)`, then `runPluginDoctor` throws.
        if get_plugin(&mctx, name).ok()?.is_some()
            || !matches!(find_local(&mctx, name, false)?, Local::Missing)
        {
            return None;
        }
        return Some(fail(&format!("Plugin not found: {name}"), &[]));
    }
    let json = matches!(strict_format(call)?, Format::Json);
    if !json && !ctx.answers(uncolored()) {
        return None;
    }
    open(host)?;
    if json {
        let checks: Vec<Value> = DOCTOR_CHECKS
            .iter()
            .map(|(id, description)| json!({ "id": id, "description": description }))
            .collect();
        return Some(print_json(&Value::Array(checks)));
    }
    let rows: Vec<[String; 2]> = DOCTOR_CHECKS
        .iter()
        .map(|(id, d)| [(*id).to_owned(), (*d).to_owned()])
        .collect();
    let mut out = Printed::styled();
    out.stdout.push_str(&render_table(
        [("CHECK", 24), ("DESCRIPTION", 56)],
        &rows,
        Some(&count(rows.len(), "check")),
        "",
    ));
    Some(out)
}

/// `plugin why <target>` with no lockfile in the project and no `--root`: the error. A root
/// to resolve stays in the original.
pub(super) fn why(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    strict_format(call)?;
    if opt_str(call, "root").is_some_and(|r| !r.is_empty()) || !ctx.answers(uncolored()) {
        return None;
    }
    let project = ctx.resolve(opt_str(call, "project").unwrap_or("."))?;
    if lockfile_rs::read_lockfile(&project).ok()?.is_some() {
        return None;
    }
    open(host)?;
    let mut out = Printed::styled();
    out.stderr.push_str(&format!(
        "{}\n",
        render_danger(
            &theme(),
            "No lockfile found and no --root given.",
            None,
            Some(&[
                "ht apply <plugin>",
                "ht plugin why <target> --root <plugin>"
            ]),
        )
    ));
    out.code = 1;
    Some(out)
}

/// The first positional argument, when it is a string.
fn first_arg(call: &ActionCall) -> Option<&str> {
    call.args.first().and_then(Value::as_str)
}

/// Opens the database (`getDb`, `initializeSchema`) and whether `getPlugin(selector)`, or
/// `resolvePluginSelector(selector)` when `resolve`, finds nothing.
fn missing(ctx: &Ctx, selector: &str, resolve: bool) -> Option<bool> {
    let host = ctx.host;
    let db = open(host)?;
    let env = |n: &str| host.var(n);
    let mctx = model_ctx(&db, &env);
    let found = if resolve {
        resolve_plugin_selector(&mctx, selector).ok()?
    } else {
        get_plugin(&mctx, selector).ok()?
    };
    Some(found.is_none())
}

/// `shouldUseInteractivePluginListBrowse` of a human run: a search prints a list instead.
pub(super) fn browses(call: &ActionCall, ctx: &Ctx) -> bool {
    opt_str(call, "search").is_none_or(|q| trim(q).is_empty()) && wizard(ctx, false)
}

/// `ui.danger("Plugin not found: <selector>")`, exit code 1.
fn danger_not_found(selector: &str) -> Printed {
    let mut out = Printed::styled();
    out.danger(&format!("Plugin not found: {selector}"));
    out.code = 1;
    out
}

/// `plugin publish <plugin>` (`handlePluginPublishCommand`) for a plugin not in the library.
pub(super) fn publish(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let name = first_arg(call)?;
    if !ctx.answers(uncolored()) || !missing(ctx, name, false)? {
        return None;
    }
    Some(danger_not_found(name))
}

/// `plugin cut <plugin>` (`handlePluginCutCommand`) for a plugin not in the library.
pub(super) fn cut(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let name = first_arg(call)?;
    strict_format(call)?;
    if !missing(ctx, name, false)? {
        return None;
    }
    Some(fail(&format!("Plugin not found: {name}"), &[]))
}

/// `plugin fork` (`handlePluginForkCommand`, `forkPlugin`) and `plugin rollback`
/// (`handlePluginRollbackCommand`) for a selector `resolvePluginSelector` does not find.
pub(super) fn fork_or_rollback(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let selector = first_arg(call)?;
    strict_format(call)?;
    if !ctx.answers(uncolored()) || !missing(ctx, selector, true)? {
        return None;
    }
    Some(danger_not_found(selector))
}

/// `plugin diff <left> <right>` (`handlePluginDiffCommand`, `diffPlugins`) when `left` is
/// neither a package path nor a plugin in the library. A path that exists is handed back.
pub(super) fn diff(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let left = first_arg(call)?;
    strict_format(call)?;
    // isPackagePath: an `.ap.json` envelope or a folder with a plugin.json.
    if left.to_lowercase().ends_with(".ap.json")
        || Path::new(&ctx.resolve(left)?).symlink_metadata().is_ok()
        || !missing(ctx, left, false)?
    {
        return None;
    }
    Some(fail(&format!("Plugin not found: {left}"), &[]))
}

/// `plugin edit <name>` (`handlePluginEditCommand`) for a plugin not in the library, once the
/// checks before the lookup pass.
pub(super) fn edit(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let opts = call.opts();
    let list = |key: &str| opts.get(key).and_then(Value::as_array).map_or(0, Vec::len);
    let text = |key: &str| opt_str(call, key).filter(|s| !s.is_empty());
    // handlePluginHideOptions runs instead of the edit.
    if list("hide") > 0 || list("unhide") > 0 {
        return None;
    }
    let clear = opts.get("clearEnvironment").is_some_and(truthy);
    // Conflicting options are rendered with renderCliError.
    if text("environment").is_some() && clear {
        return None;
    }
    let scripting = list("add") > 0
        || list("remove") > 0
        || text("apply").is_some()
        || text("environment").is_some()
        || clear
        || opts.get("profile").is_some_and(Value::is_boolean);
    match opts.get("type") {
        None | Some(Value::Null) => {}
        // validatePluginAttachmentType
        Some(Value::String(t))
            if scripting
                && (t.is_empty()
                    || t == "plugin_pin"
                    || LISTABLE_RESOURCE_TYPES.contains(&t.as_str())) => {}
        Some(_) => return None,
    }
    // Without a name the original prompts, or says it is missing; an empty one is missing.
    let name = first_arg(call).filter(|n| !n.is_empty())?;
    // The action opens the database, then parses --format inside its `try`.
    if let Err(printed) = output_format(call) {
        open(ctx.host)?;
        return Some(printed);
    }
    if !missing(ctx, name, false)? {
        return None;
    }
    Some(fail(&format!("Plugin not found: {name}"), &[]))
}

/// `plugin pull` and `profile pull` of a selector that parses, when a bare name's catalog lookup
/// (`resolveInstallSelector`) fails in a way `crate::catalog` answers, a published selector's
/// download (`installPluginFromCatalog`) is refused before any connection, or the selector is
/// out of the catalog scope: the `ui.danger` line and its hints, exit code 1
/// (`handleProfilePullCommand` stops there too). Hands back `--org`, `--catalog` or `--version`,
/// a published selector whose name the library holds (`assertInstallPluginNameAvailable`), and
/// everything else.
fn pull_refused(call: &ActionCall, ctx: &Ctx, selector: &str) -> Option<Printed> {
    let opts = call.opts();
    if ["org", "catalog", "version"]
        .iter()
        .any(|key| opts.get(*key).is_some_and(truthy))
    {
        return None;
    }
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    let catalog = crate::catalog::catalog(
        host,
        &db_rs::paths::harnesstap_dir(ctx),
        opt_str(call, "baseUrl"),
    )?;
    if !ctx.answers(uncolored()) {
        return None;
    }
    let refused = |error: &str, hints: &[String]| {
        let mut out = Printed::styled();
        let hints: Vec<&str> = hints.iter().map(String::as_str).collect();
        let line = render_danger(&theme(), error, None, Some(&hints));
        out.stderr.push_str(&format!("{line}\n"));
        out.code = 1;
        out
    };
    if let ParsedPluginSelector::Published {
        org,
        catalog: slug,
        name,
        version,
    } = parse_plugin_selector(selector).ok()?
    {
        return super::scan::library(ctx, |db| {
            if get_plugin(&model_ctx(db, &env), &name).ok()?.is_some() {
                return None;
            }
            let error = catalog.download_refused(&org, &slug, &name, version.as_deref())?;
            Some(refused(&error, &[]))
        });
    }
    let (error, hints) = crate::catalog::install_selector_error(&catalog, selector)?;
    open(host)?;
    Some(refused(&error, &hints))
}
