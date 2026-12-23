//! The read-only `plugin` subcommands (`src/cli/commands/plugin.ts`): `list` of local plugins
//! (`handlePluginListCommand` in `services/plugin-list.ts`), `show`
//! (`handlers/plugin-show-command.ts`, `services/plugin-show-render.ts`, with
//! `findLocalPluginBySelector` from `services/profile-use-target.ts`), `versions`
//! (`handlers/plugin-versions.ts`), `doctor --list-checks` and `why`
//! (`handlers/plugin-why.ts`). For `publish` only the "Plugin not found" refusal, once the
//! checks the original runs before its lookup pass; a plugin it finds goes to the original.
//! `list --remote-only` answers a catalog lookup refused before any connection.
//! Hands back: the rest of the remote catalog, wizards and prompts, a TTY, a `TZ` that names no
//! zone file, timestamps not in `toISOString`'s form, table text other than printable ASCII and a
//! `show` the original would report to telemetry.

use std::path::Path;

use apm_bundle_rs::ap_import::plugin_install_root_path;
use emit_rs::js::{trim, truthy};
use harness_scope_rs::js::sort as js_sort;
use lockfile_rs::LockError;
use models_rs::resource::LISTABLE_RESOURCE_TYPES;
use node_semver_rs::{Options, rcompare, valid};
use plugin_model_rs::dependency::{list_dependencies, parse_dependency_ref};
use plugin_model_rs::origin_locator::{OriginLocator, parse_origin_locator};
use plugin_model_rs::profile::is_profile_plugin as is_profile;
use plugin_model_rs::resolve::{ParsedPluginSelector, parse_plugin_selector, resolve_composition};
use plugin_model_rs::{
    Plugin, get_plugin, get_plugin_by_id, get_plugin_resources, list_plugin_dependencies,
    list_plugins, resolve_plugin_selector,
};
use serde_json::{Value, json};

use super::harness::{ctx as model_ctx, open};
use super::mcp::{undriven, undriven_lines};
use super::plugin_check;
use super::resource::{Clock, parse_iso_ms, quote_name, shorten_id, wizard};
use ui_rs::{Token, render_danger, render_header, render_panel, render_subheader};

use super::table::{render_styled, render_table};
use super::{Ctx, Format, Printed, fail, opt_str, output_format, print_json, theme, uncolored};
use crate::Host;
use crate::apply_resolve::ApplyError;
use crate::commander::ActionCall;

/// `CLI_HINTS.pluginList`.
const SHOW_HINT: &str = "Run ht plugin list to see your plugins.";

/// `listPluginDoctorChecks`: id and description, in registration order.
pub(super) const DOCTOR_CHECKS: [(&str, &str); 5] = [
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
pub(super) fn count(n: usize, noun: &str) -> String {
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

/// For an invalid `--format`: whether the original refuses it before anything else but opening
/// the library (`Some(false)` when that fails here), or `None` where `command` parses it later.
pub(super) fn refuses_format(command: &str, call: &ActionCall, host: &dyn Host) -> Option<bool> {
    match command {
        "validate" | "validate-package" => Some(true),
        // Without a name it may ask for one first.
        "show" if first_arg(call).is_none_or(str::is_empty) => None,
        "check" | "cut" | "diff" | "doctor" | "fork" | "rollback" | "show" | "update"
        | "versions" | "why" => Some(open(host).is_some()),
        _ => None,
    }
}

/// A `--format` the original parses outside the action's `try`: an invalid one was answered
/// already, by [`refuses_format`], for the commands it knows.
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
    // shouldUseInteractivePluginListBrowse; a TTY also sizes the table to the terminal.
    if !json && (wizard(ctx, false) || host.stdout_is_tty() || !ctx.answers(uncolored())) {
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
                if slug.as_deref() == Some(wanted.as_str())
                    || p.name.to_lowercase() == wanted
                    || installed_source_name(mctx, &p)?
                        .is_some_and(|source| source.to_lowercase() == wanted)
                {
                    matches.push(p);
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

/// `installedSourceName`: the display name in an installed package's `plugin.json`. A package
/// is untrusted, so what it holds never causes a hand-back: a file nested too deep to read has
/// no display name, like one that is no JSON.
fn installed_source_name(mctx: &models_rs::Ctx, plugin: &Plugin) -> Option<Option<String>> {
    if !has_install_rows(mctx, plugin)? {
        return Some(None);
    }
    let root = plugin_install_root_path(mctx, &plugin.name, &plugin.version);
    let Ok(bytes) = std::fs::read(Path::new(&root).join("plugin.json")) else {
        return Some(None);
    };
    let Some(Ok(manifest)) = js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes)) else {
        return Some(None);
    };
    let name = manifest
        .get("extensions")
        .and_then(|e| e.get("com.harnesstap"))
        .and_then(|e| e.get("sourceName"));
    let name = match name {
        Some(js_json_rs::JsonValue::String(name)) => Some(trim(name)).filter(|n| !n.is_empty()),
        _ => None,
    };
    Some(name.map(str::to_owned))
}

/// Whether `recordedPluginInstallRoot` may find this plugin's install folder.
pub(super) fn has_install_rows(mctx: &models_rs::Ctx, plugin: &Plugin) -> Option<bool> {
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
    if !json && (host.stdout_is_tty() || !ctx.answers(uncolored())) {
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
    let plugin = match get_plugin(mctx, name) {
        // `mine@bogus`: the original throws the resolver's message.
        Err(e) => {
            let message = undriven_lines(&plugin_check::selector_message(e)?);
            return Some(super::thrown(&message));
        }
        Ok(Some(p)) => p,
        Ok(None) => match find_local(mctx, name, false)? {
            Local::Found(p) => *p,
            Local::Missing => {
                return Some(fail(
                    &format!("No plugin named {}.", quote_name(name)),
                    &[SHOW_HINT],
                ));
            }
            Local::Ambiguous(message, hint) => {
                return Some(fail(&undriven_lines(&message), &[hint.as_str()]));
            }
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
    let clock = Clock::local(host, mctx.db)?;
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
    // A package's text never drives the terminal; the original prints it as it is.
    let label = undriven(&label);
    let rows: Vec<(&str, String)> = rows.iter().map(|(k, v)| (*k, undriven_lines(v))).collect();
    let rows: Vec<(&str, &str)> = rows.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let mut lines = vec![
        render_panel(&theme, &["PLUGIN", &label], &rows),
        render_subheader(&theme, "RESOURCES"),
    ];
    let cells: Vec<[String; 3]> = resources
        .iter()
        .map(|r| [&shorten_id(&r.id), &r.resource_type, &r.name].map(|cell| undriven(cell)))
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
                Some([&d.name, &constraint, &source].map(|cell| undriven(cell)))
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
    if host.stdout_is_tty() || rows.iter().flatten().any(|c| !narrow(c)) {
        return None;
    }
    let mut out = Printed::styled();
    out.stdout = render_table(
        [("VERSION", 12), ("STATE", 16), ("FROZEN", 24)],
        &rows,
        None,
        "",
    );
    Some(out)
}

/// `plugin doctor`: `--list-checks` here, the checks of a plugin in [`plugin_check`].
pub(super) fn doctor(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    if !call.opts().get("listChecks").is_some_and(truthy) {
        return plugin_check::doctor(call, ctx);
    }
    let json = matches!(strict_format(call)?, Format::Json);
    if !json && (host.stdout_is_tty() || !ctx.answers(uncolored())) {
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
    out.stdout = render_table(
        [("CHECK", 24), ("DESCRIPTION", 56)],
        &rows,
        Some(&count(rows.len(), "check")),
        "",
    );
    Some(out)
}

/// `handlePluginWhyCommand`. The lockfile is the project's: what it holds is printed with its
/// control and direction characters written out. Hands back a lockfile
/// that isn't readable YAML.
pub(super) fn why(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let format = strict_format(call)?;
    let target = first_arg(call)?;
    if !ctx.answers(uncolored()) {
        return None;
    }
    let host = ctx.host;
    let db = open(host)?;
    let env = |n: &str| host.var(n);
    let mctx = model_ctx(&db, &env);
    let project = ctx.resolve(opt_str(call, "project").unwrap_or("."))?;
    let told = |message: &str, hints: &[String]| {
        let message = undriven_lines(message);
        let hints: Vec<String> = hints.iter().map(|hint| undriven(hint)).collect();
        let hints: Vec<&str> = hints.iter().map(String::as_str).collect();
        (!super::reworded(&message)).then(|| fail(&message, &hints))
    };
    let lock = match lockfile_rs::read_lockfile(&project) {
        Ok(lock) => lock,
        Err(LockError::Invalid(message)) => return told(&message, &[]),
        Err(_) => return None,
    };
    let refused = |message: &str, hints: Option<&[&str]>| {
        let mut out = Printed::styled();
        out.stderr = format!("{}\n", render_danger(&theme(), message, None, hints));
        out.code = 1;
        Some(out)
    };
    let root = opt_str(call, "root").or(lock.as_ref().map(|l| l.root.as_str()));
    let Some(root) = root.filter(|r| !r.is_empty()) else {
        return refused(
            "No lockfile found and no --root given.",
            Some(&[
                "ht apply <plugin>",
                "ht plugin why <target> --root <plugin>",
            ]),
        );
    };
    let resolution = match resolve_composition(&mctx, &[root.to_owned()], None) {
        Ok(resolution) => resolution,
        Err(error) => {
            return match ApplyError::from(error) {
                ApplyError::Thrown { message, hints, .. } => told(&message, &hints),
                ApplyError::Held(_) => None,
            };
        }
    };
    let (root_shown, target_shown) = (undriven(root), undriven(target));
    let json = matches!(format, Format::Json);
    let muted = |text: &str| theme().style(Token::Muted, &undriven(text));
    let mut out = Printed::styled();
    if target.contains(':') {
        let Some(decision) = resolution.decisions.iter().find(|d| d.key == target) else {
            return refused(
                &format!("No resolved resource named {target_shown} in {root_shown}."),
                None,
            );
        };
        let value = serde_json::to_value(decision).ok()?;
        if json {
            let mut printed = json!({ "kind": "resource" });
            let fields = printed.as_object_mut()?;
            fields.extend(value.as_object()?.clone());
            fields.insert("root".into(), json!(root));
            return Some(print_json(&printed));
        }
        let winner = &decision.winner;
        out.log(&undriven(&format!(
            "{target} \u{2192} {}@{} ({})",
            winner.plugin_name,
            winner.plugin_version,
            value["reason"].as_str()?
        )));
        for loser in &decision.losers {
            out.log(&muted(&format!(
                "  lost: {}@{} (depth {})",
                loser.plugin_name, loser.plugin_version, loser.depth
            )));
        }
        return Some(out);
    }
    let Some(plugin) = resolution.selected.iter().find(|p| p.name == target) else {
        return refused(
            &format!("{target_shown} is not part of the resolved set for {root_shown}."),
            None,
        );
    };
    let locked = lock.as_ref().is_some_and(|lock| {
        if plugin.depth == 0.0 {
            return lock.root == plugin.name;
        }
        let same =
            |e: &lockfile_rs::LockEntry| e.name == plugin.name && e.version == plugin.version;
        lock.plugins.iter().any(same)
    });
    let value = serde_json::to_value(plugin).ok()?;
    if json {
        let constraint = |record: &Value| json!({ "requirer": record["requirer"], "constraint": record["constraint"] });
        let constraints: Vec<Value> = value["constraints"]
            .as_array()?
            .iter()
            .map(constraint)
            .collect();
        return Some(print_json(&json!({
            "kind": "plugin",
            "name": plugin.name,
            "version": plugin.version,
            "depth": value["depth"],
            "reason": value["reason"],
            "path": plugin.path,
            "constraints": constraints,
            "locked": locked,
            "root": root,
        })));
    }
    out.log(&format!(
        "{}  {}",
        undriven(&format!("{}@{}", plugin.name, plugin.version)),
        muted(value["reason"].as_str()?)
    ));
    out.log(&muted(&format!(
        "  path: {}",
        plugin.path.join(" \u{2192} ")
    )));
    for record in &plugin.constraints {
        let wanted = match record.constraint.as_str() {
            "" => "*",
            wanted => wanted,
        };
        out.log(&muted(&format!(
            "  {} \u{2192} {} {wanted}",
            record.requirer, plugin.name
        )));
    }
    if !locked {
        out.warn("This selection is not in the lockfile. Run `ht apply` to record it.");
    }
    Some(out)
}

/// The first positional argument, when it is a string.
pub(super) fn first_arg(call: &ActionCall) -> Option<&str> {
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

/// `ui.danger("Plugin not found: <selector>")`, exit code 1.
fn danger_not_found(selector: &str) -> Printed {
    let mut out = Printed::ui();
    out.danger(&format!("Plugin not found: {selector}"));
    out.code = 1;
    out
}

/// `plugin publish <plugin>` (`handlePluginPublishCommand`) for a plugin not in the library.
pub(super) fn publish(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let name = first_arg(call)?;
    if !ctx.answers(true) || !missing(ctx, name, false)? {
        return None;
    }
    Some(danger_not_found(name))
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
