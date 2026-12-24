//! `plugin catalog` (`src/services/plugin-catalog.ts`, `plugin-catalog-bindings.ts` and
//! `plugin-publish-targets.ts`) and `plugin auto-update` (`src/cli/handlers/plugin-auto-update.ts`):
//! the user's own settings and the plugin's publish targets. `ask.rs` puts the questions.
//! Everything is worked out before the first write.

use serde_json::{Map, Value, json};
use settings_rs::{UpdateSettings, is_update_frequency, is_update_mode};

use super::harness::ctx as model_ctx;
use super::mcp::{undriven, undriven_lines};
use super::plugin::first_arg;
use super::remote::{settings, with_run};
use super::resource::wizard;
use super::scan::library;
use super::{Ctx, Format, Printed, fail, opt_str, output_format, print_json, theme};
use crate::catalog_config::{
    CatalogConfig, DEFAULT_ORG, OPEN_ORGS, RegisteredCatalog, parse_publish_selector,
    parse_with_account, plugin_selector, scope_label, slug,
};
use crate::commander::ActionCall;
use cloud_rs::ListOptions;
use cloud_rs::catalog::Catalog;
use db_rs::connection::Db;
use emit_rs::js::truthy;
use plugin_model_rs::get_plugin;
use ui_rs::Token;

fn flag(call: &ActionCall, key: &str) -> bool {
    call.opts().get(key).is_some_and(truthy)
}

fn accent(text: &str) -> String {
    theme().style(Token::Accent, text)
}

/// Makes the HarnessTap folder when there is none, as a first run does. `false` where a run off a
/// terminal and without telemetry leaves it out.
fn has_home(ctx: &Ctx, dir: &str) -> bool {
    let env = |name: &str| ctx.host.var(name);
    std::path::Path::new(dir).symlink_metadata().is_ok()
        || ((ctx.host.stdout_is_tty() || telemetry_rs::is_telemetry_enabled(&env, dir))
            && std::fs::create_dir_all(dir).is_ok())
}

/// Why `config` was not written.
fn unsaved(config: &CatalogConfig, error: &std::io::Error) -> Printed {
    fail(&format!("Could not save {}: {error}", config.path()), &[])
}

/// Saves `config`, then answers `out`, if `out` is printed.
fn saved(ctx: &Ctx, config: &CatalogConfig, out: Printed) -> Option<Printed> {
    if !ctx.answers(out.themed) {
        return None;
    }
    if !has_home(ctx, &db_rs::paths::harnesstap_dir(ctx)) {
        return Some(fail(
            &format!(
                "ENOENT: no such file or directory, open '{}'",
                config.path()
            ),
            &[],
        ));
    }
    Some(match config.save() {
        Ok(()) => out,
        Err(error) => unsaved(config, &error),
    })
}

/// The user's settings, or the answer about a file that cannot be used.
macro_rules! load {
    ($ctx:expr) => {
        match settings($ctx) {
            Ok(config) => config,
            Err(message) => return Some(fail(&message, &[])),
        }
    };
}

fn values(catalogs: &[RegisteredCatalog]) -> Vec<Value> {
    catalogs.iter().map(RegisteredCatalog::to_value).collect()
}

fn shown(catalog: &RegisteredCatalog) -> String {
    undriven(&catalog.selector())
}

/// The registered publish catalogs, as `--add` takes them, with whether the plugin `name` is
/// published there now, and whether it names its catalogs itself (`false`: all of them).
pub(super) fn choices(ctx: &Ctx, name: &str) -> Option<(Vec<(String, bool)>, bool)> {
    let registered = settings(ctx).ok()?.settings.registered;
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    let db = super::harness::open(host)?;
    let allowed = match get_plugin(&model_ctx(&db, &env), name).ok()? {
        Some(plugin) => targets(&db, &plugin.id)?,
        None => Vec::new(),
    };
    let held = |c: &RegisteredCatalog| {
        allowed.is_empty()
            || allowed
                .iter()
                .any(|t| slug(&t.org) == c.org && slug(&t.catalog) == c.catalog)
    };
    let rows = registered.iter().map(|c| (c.selector(), held(c))).collect();
    Some((rows, !allowed.is_empty()))
}

/// `plugin auto-update`.
pub(super) fn auto_update(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => return Some(printed),
    };
    let refused = |message: &str| {
        let mut out = Printed::styled();
        out.danger(message);
        out.code = 1;
        Some(out)
    };
    let mut patch = Map::new();
    if let Some(mode) = opt_str(call, "mode") {
        if !is_update_mode(&json!(mode)) {
            return refused("--mode must be off, notify or install");
        }
        patch.insert("mode".into(), json!(mode));
    }
    if let Some(frequency) = opt_str(call, "frequency") {
        if !is_update_frequency(&json!(frequency)) {
            return refused("--frequency must be hourly, daily or weekly");
        }
        patch.insert("frequency".into(), json!(frequency));
    }
    let dir = db_rs::paths::harnesstap_dir(ctx);
    let changed = !patch.is_empty();
    let mut settings = settings_rs::load_update_settings(&dir);
    if let Some(mode) = patch.get("mode").and_then(Value::as_str) {
        settings.mode = mode.into();
    }
    if let Some(frequency) = patch.get("frequency").and_then(Value::as_str) {
        settings.frequency = frequency.into();
    }
    settings.prompted |= changed;
    let out = match format {
        Format::Json => print_json(&settings.to_value()),
        Format::Human => {
            let mut out = Printed::styled();
            if changed {
                out.success("Saved.");
            }
            out.info(&describe(&settings));
            out
        }
    };
    if changed {
        if !ctx.answers(out.themed) {
            return None;
        }
        has_home(ctx, &dir);
        patch.insert("prompted".into(), json!(true));
        if let Err(message) = settings_rs::save_update_settings(&dir, &patch) {
            return refused(&message);
        }
    }
    Some(out)
}

/// `describeUpdateSettings`.
fn describe(settings: &UpdateSettings) -> String {
    let what = match settings.mode.as_ref() {
        "off" => return "Plugin updates: off (no background checks).".into(),
        "install" => "install minor and patch versions in range automatically, never a major",
        _ => "notify only",
    };
    format!("Plugin updates: {what}, checked {}.", settings.frequency)
}

/// `plugin catalog list`.
pub(super) fn list(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => return Some(printed),
    };
    let config = load!(ctx);
    let settings = &config.settings;
    let env = ctx.host.var("HARNESSTAP_CLOUD_URL");
    let base_url = config.base_url(opt_str(call, "baseUrl"), env.as_deref());
    if matches!(format, Format::Json) {
        return Some(print_json(&json!({
            "defaultOrg": DEFAULT_ORG,
            "cloudBaseUrl": base_url,
            "connectedOrgs": settings.connected_orgs,
            "connectedPlugins": settings.connected_plugins,
            "registered": values(&settings.registered),
            "scopeLabel": scope_label(settings),
        })));
    }
    let registered: Vec<String> = settings
        .registered
        .iter()
        .map(|c| format!("{}/{}", c.org, c.catalog))
        .collect();
    let mut out = plain();
    let mut line = |label: &str, value: &str| out.log(&format!("{label}: {}", undriven(value)));
    let joined = |items: &[String]| match items {
        [] => ": ".to_owned(),
        items => items.join(", "),
    };
    line("Default catalog", DEFAULT_ORG);
    line("Cloud base URL", &base_url);
    line("Connected orgs", &joined(&settings.connected_orgs));
    line("Connected plugins", &joined(&settings.connected_plugins));
    line("Registered publish catalogs", &joined(&registered));
    Some(out)
}

/// Lines printed as they are, whatever the colors.
fn plain() -> Printed {
    Printed {
        themed: false,
        ..Printed::styled()
    }
}

/// `connect` and `disconnect`: the kind of target and its value, or the refusal.
fn target<'a>(call: &'a ActionCall, verb: &str) -> Result<(bool, &'a str), Printed> {
    let org = match first_arg(call) {
        Some("org") => true,
        Some("plugin") => false,
        _ => return Err(fail("error: target must be 'org' or 'plugin'", &[])),
    };
    let value = call.args.get(1).and_then(Value::as_str);
    value
        .filter(|v| !v.is_empty())
        .map(|v| (org, v))
        .ok_or_else(|| {
            let (name, kind) = if org {
                ("slug", "org")
            } else {
                ("org/catalog/plugin", "plugin")
            };
            fail(
                &format!("error: missing required argument '{name}' for {kind} {verb}"),
                &[],
            )
        })
}

/// `plugin catalog connect`: the public catalog is asked first, then the target is saved
/// whether it knows it or not.
pub(super) fn connect(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let (org, value) = match target(call, "connect") {
        Ok(target) => target,
        Err(printed) => return Some(printed),
    };
    Some(connected(call, ctx, org, value).unwrap_or_else(|e| fail(&undriven_lines(&e), &[])))
}

fn connected(call: &ActionCall, ctx: &Ctx, org: bool, value: &str) -> Result<Printed, String> {
    let mut config = settings(ctx)?;
    let wanted = if org {
        slug(value)
    } else {
        plugin_selector(value)?
    };
    let asked = [wanted.as_str()];
    let options = ListOptions {
        limit: Some(1),
        orgs: if org { &asked } else { &[] },
        selectors: if org { &[] } else { &asked },
        ..Default::default()
    };
    let rows = with_run(ctx, &config, opt_str(call, "baseUrl"), |root, _, run| {
        Catalog::public(root, run).list(&options)
    })?;
    let known = rows.iter().any(|row| {
        let text = |key: &str| row.get(key).and_then(Value::as_str);
        let catalog = text("catalogSlug").unwrap_or("default");
        let parts = [
            text("orgSlug").unwrap_or_default(),
            catalog,
            text("slug").unwrap_or_default(),
        ];
        org || parts.join("/") == wanted
    });
    let held = if org {
        &mut config.settings.connected_orgs
    } else {
        &mut config.settings.connected_plugins
    };
    // The default catalog is always read.
    let always = org && OPEN_ORGS.contains(&wanted.as_str());
    if !always && !held.contains(&wanted) {
        held.push(wanted.clone());
        held.sort();
    }
    config
        .save()
        .map_err(|e| format!("Could not save {}: {e}", config.path()))?;
    let name = undriven(&wanted);
    let mut out = Printed::styled();
    match (org, known) {
        (true, false) => out.warn(&format!(
            "No public plugins found for org {name} yet. Connection saved anyway."
        )),
        (false, false) => out.warn(&format!(
            "Public plugin {name} was not found. Connection saved anyway."
        )),
        (false, true) => out.success(&format!("Connected catalog plugin {}", accent(&name))),
        (true, true) => {}
    }
    if org {
        out.success(&format!("Connected catalog org {}", accent(&name)));
        if !config.settings.connected_orgs.is_empty() {
            let orgs = undriven(&config.settings.connected_orgs.join(", "));
            out.log(&theme().style(Token::Muted, &format!("Connected orgs: {orgs}")));
        }
    }
    Ok(out)
}

/// `plugin catalog disconnect`.
pub(super) fn disconnect(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let (org, value) = match target(call, "disconnect") {
        Ok(target) => target,
        Err(printed) => return Some(printed),
    };
    let mut out = Printed::styled();
    let mut config;
    if org {
        let wanted = slug(value);
        if OPEN_ORGS.contains(&wanted.as_str()) {
            return Some(fail(
                &format!("Cannot disconnect the default catalog org ({DEFAULT_ORG})."),
                &[],
            ));
        }
        config = load!(ctx);
        config.settings.connected_orgs.retain(|org| *org != wanted);
        out.success(&format!(
            "Disconnected catalog org {}",
            accent(&undriven(value))
        ));
        if config.settings.connected_orgs.is_empty() {
            out.info(&format!(
                "Only the default catalog ({DEFAULT_ORG}) remains."
            ));
        }
    } else {
        let wanted = match plugin_selector(value) {
            Ok(wanted) => wanted,
            Err(message) => return Some(fail(&undriven(&message), &[])),
        };
        config = load!(ctx);
        config.settings.connected_plugins.retain(|p| *p != wanted);
        out.success(&format!(
            "Disconnected catalog plugin {}",
            accent(&undriven(value))
        ));
    }
    saved(ctx, &config, out)
}

/// `plugin catalog register`.
pub(super) fn register(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => return Some(printed),
    };
    let parsed = match parse_with_account(first_arg(call)?, opt_str(call, "account")) {
        Ok(parsed) => parsed,
        Err(message) => return Some(fail(&message, &[])),
    };
    let mut config = load!(ctx);
    let (catalog, created, changed) = config.register(parsed);
    let out = match format {
        Format::Json => print_json(&json!({ "catalog": catalog.to_value(), "created": created })),
        Format::Human => {
            let mut out = Printed::styled();
            let name = accent(&shown(&catalog));
            if created {
                out.success(&format!("Registered publish catalog {name}"));
            } else {
                out.info(&format!("Publish catalog {name} is already registered."));
            }
            out
        }
    };
    if changed {
        saved(ctx, &config, out)
    } else {
        Some(out)
    }
}

/// `plugin catalog unregister`.
pub(super) fn unregister(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => return Some(printed),
    };
    let parsed = match parse_publish_selector(first_arg(call)?)
        // `unregisterPublishCatalog` parses the formatted selector again.
        .and_then(|parsed| parse_publish_selector(&parsed.selector()).map(|_| parsed))
    {
        Ok(parsed) => parsed,
        Err(message) => return Some(fail(&message, &[])),
    };
    let mut config = load!(ctx);
    config.settings.registered.retain(|c| !c.same(&parsed));
    let out = match format {
        Format::Json => print_json(&json!({ "removed": parsed.to_value() })),
        Format::Human => {
            let mut out = Printed::styled();
            out.success(&format!(
                "Unregistered publish catalog {}",
                accent(&shown(&parsed))
            ));
            out
        }
    };
    saved(ctx, &config, out)
}

/// `plugin catalog registered`.
pub(super) fn registered(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => return Some(printed),
    };
    let registered = load!(ctx).settings.registered;
    if matches!(format, Format::Json) {
        return Some(print_json(&json!({ "registered": values(&registered) })));
    }
    if registered.is_empty() {
        let mut out = Printed::styled();
        out.info("No publish catalogs registered.");
        out.hint("Register one: ht plugin catalog register org/catalog");
        return Some(out);
    }
    let mut out = plain();
    for catalog in &registered {
        out.log(&shown(catalog));
    }
    Some(out)
}

const NO_NAME: &str = "Plugin name is required in non-interactive mode. Pass a plugin name or use an interactive terminal.";

/// `plugin catalog` without a plugin, asked for or not.
pub(super) fn bare(ctx: &Ctx) -> Option<Printed> {
    unnamed(ctx, wizard(ctx, false))
}

/// A run that could ask got here because the library has no plugin to pick.
fn unnamed(ctx: &Ctx, asks: bool) -> Option<Printed> {
    if !asks {
        return Some(fail(NO_NAME, &[]));
    }
    ctx.host.prompts().then(|| {
        let hint = "Create one: ht plugin create <name>";
        fail("There is no plugin to publish yet.", &[hint])
    })
}

/// `buildPluginCatalogBindingsView`.
struct Bindings<'a> {
    plugin: &'a str,
    registered: &'a [RegisteredCatalog],
    allowed: Vec<RegisteredCatalog>,
}

impl Bindings<'_> {
    /// `resolvePublishTargets`.
    fn effective(&self) -> Vec<RegisteredCatalog> {
        if self.allowed.is_empty() {
            return self.registered.to_vec();
        }
        let entry = |target: &RegisteredCatalog| {
            let found = self
                .registered
                .iter()
                .find(|c| slug(&target.org) == c.org && slug(&target.catalog) == c.catalog);
            found.cloned()
        };
        self.allowed.iter().filter_map(entry).collect()
    }

    fn json(&self) -> Printed {
        print_json(&json!({
            "plugin": self.plugin,
            "mode": if self.allowed.is_empty() { "all_registered" } else { "explicit" },
            "registered": values(self.registered),
            "effective": values(&self.effective()),
            "allowList": values(&self.allowed),
        }))
    }

    /// `renderBindingsView`.
    fn text(&self) -> Printed {
        let effective = self.effective();
        let (name, count) = (accent(&undriven(self.plugin)), effective.len());
        let mut out = Printed::styled();
        out.info(&if self.allowed.is_empty() {
            format!("Plugin {name} publishes to all registered catalogs ({count}).")
        } else {
            let total = self.registered.len();
            format!("Plugin {name} publishes to {count} of {total} registered catalogs.")
        });
        if effective.is_empty() {
            out.info("No effective publish catalogs.");
        }
        for catalog in &effective {
            out.log(&format!("  {}", shown(catalog)));
        }
        out
    }
}

/// `plugin catalog bindings`.
pub(super) fn bindings(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => return Some(printed),
    };
    let opts = call.opts();
    let list = |key: &str| -> Vec<&str> {
        let items = opts.get(key).and_then(Value::as_array);
        items
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect()
    };
    let (add, remove, clear) = (list("add"), list("remove"), flag(call, "clear"));
    let used: Vec<&str> = [
        ("--clear", clear),
        ("--add", !add.is_empty()),
        ("--remove", !remove.is_empty()),
    ]
    .into_iter()
    .filter_map(|(name, used)| used.then_some(name))
    .collect();
    let name = first_arg(call).filter(|name| !name.is_empty());
    if name.is_none() && !used.is_empty() {
        return Some(fail(
            "Plugin name is required when using --add, --remove, or --clear.",
            &[],
        ));
    }
    if used.len() > 1 {
        return Some(fail(
            &format!("Use only one of {} per invocation.", used.join(", ")),
            &[],
        ));
    }
    let asks = wizard(ctx, matches!(format, Format::Json));
    let Some(name) = name else {
        return unnamed(ctx, asks);
    };
    // `ask.rs` has asked by now, unless nobody can answer.
    if used.is_empty() && flag(call, "interactive") && asks && !ctx.host.prompts() {
        return None;
    }
    // Nothing is made to look for a plugin.
    if !std::path::Path::new(&db_rs::paths::db_path(ctx)).exists() {
        return Some(fail(&format!("Plugin not found: {}", undriven(name)), &[]));
    }
    let mut config = load!(ctx);
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    library(ctx, |db| {
        let mctx = model_ctx(db, &env);
        let Some(plugin) = given!(get_plugin(&mctx, name)) else {
            return Some(fail(&format!("Plugin not found: {}", undriven(name)), &[]));
        };
        let tx = given!(db.conn.unchecked_transaction());
        // What was printed and changed before an error stays, as in the original.
        let mut out = Printed::styled();
        let mut error = None;
        let mut save = false;
        if clear {
            clear_targets(db, &plugin.id)?;
            out.success(&format!(
                "Plugin {} will publish to all registered catalogs.",
                accent(&undriven(&plugin.name))
            ));
        } else if !add.is_empty() {
            let mut targets: Vec<RegisteredCatalog> = Vec::new();
            for selector in &add {
                match parse_with_account(selector, opt_str(call, "account")) {
                    Err(message) => {
                        error = Some(message);
                        break;
                    }
                    Ok(parsed) => {
                        let (catalog, created, changed) = config.register(parsed);
                        save |= changed;
                        if created {
                            out.info(&format!("Registered publish catalog {}", shown(&catalog)));
                        }
                        targets.push(catalog);
                    }
                }
            }
            if error.is_none() {
                set_targets(db, &plugin.id, &targets, &mctx.clock.now_iso())?;
                let names: Vec<String> = targets.iter().map(shown).collect();
                out.success(&format!(
                    "Plugin {} publish targets: {}",
                    accent(&undriven(&plugin.name)),
                    names.join(", ")
                ));
            }
        } else {
            for selector in &remove {
                match parse_publish_selector(selector) {
                    Err(message) => {
                        error = Some(message);
                        break;
                    }
                    Ok(target) => {
                        tx.execute(
                            "DELETE FROM plugin_publish_targets
                             WHERE plugin_id = ?1 AND org_slug = ?2 AND catalog_slug = ?3",
                            [&plugin.id, &target.org, &target.catalog],
                        )
                        .ok()?;
                    }
                }
            }
        }
        let json = matches!(format, Format::Json);
        if let Some(message) = error {
            let failed = fail(&message, &[]);
            if json {
                out = failed;
            } else {
                out.stderr = failed.stderr;
                out.code = failed.code;
            }
        } else if json || (!clear && add.is_empty()) {
            let view = Bindings {
                plugin: &plugin.name,
                registered: &config.settings.registered,
                allowed: targets(db, &plugin.id)?,
            };
            out = if json { view.json() } else { view.text() };
        }
        if used.is_empty() {
            return Some(out);
        }
        if !ctx.answers(out.themed) {
            return None;
        }
        if save && let Err(error) = config.save() {
            return Some(unsaved(&config, &error));
        }
        match tx.commit() {
            Ok(()) => Some(out),
            // The registrations are written: too late for the original.
            Err(error) if save => Some(fail(&error.to_string(), &[])),
            Err(_) => None,
        }
    })
}

/// `listPluginPublishTargets`.
pub fn targets(db: &Db, plugin_id: &str) -> Option<Vec<RegisteredCatalog>> {
    let mut statement = db
        .conn
        .prepare(
            "SELECT org_slug, catalog_slug FROM plugin_publish_targets
             WHERE plugin_id = ?1 ORDER BY org_slug, catalog_slug",
        )
        .ok()?;
    let rows = statement.query_map([plugin_id], |row| {
        Ok(RegisteredCatalog {
            org: row.get(0)?,
            catalog: row.get(1)?,
            account: None,
        })
    });
    rows.ok()?.collect::<Result<_, _>>().ok()
}

/// `resolvePublishTargets` for a plugin: where it is published, and what it names that is not
/// registered.
pub(super) fn publish_targets(
    db: &Db,
    plugin_id: &str,
    registered: &[RegisteredCatalog],
) -> Option<(Vec<RegisteredCatalog>, Vec<String>)> {
    let bindings = Bindings {
        plugin: "",
        registered,
        allowed: targets(db, plugin_id)?,
    };
    let effective = bindings.effective();
    let unregistered = |target: &&RegisteredCatalog| {
        !effective
            .iter()
            .any(|c| slug(&target.org) == c.org && slug(&target.catalog) == c.catalog)
    };
    let skipped = bindings.allowed.iter().filter(unregistered);
    let skipped = skipped.map(RegisteredCatalog::selector).collect();
    Some((effective, skipped))
}

/// `clearPluginPublishTargets`.
pub fn clear_targets(db: &Db, plugin_id: &str) -> Option<()> {
    db.conn
        .execute(
            "DELETE FROM plugin_publish_targets WHERE plugin_id = ?1",
            [plugin_id],
        )
        .ok()
        .map(|_| ())
}

/// `setPluginPublishTargets`.
pub fn set_targets(
    db: &Db,
    plugin_id: &str,
    targets: &[RegisteredCatalog],
    now: &str,
) -> Option<()> {
    clear_targets(db, plugin_id)?;
    for (i, target) in targets.iter().enumerate() {
        if targets[..i].iter().any(|seen| seen.same(target)) {
            continue;
        }
        db.conn
            .execute(
                "INSERT INTO plugin_publish_targets (plugin_id, org_slug, catalog_slug, created_at)
             VALUES (?1, ?2, ?3, ?4)",
                [plugin_id, &target.org, &target.catalog, now],
            )
            .ok()?;
    }
    Some(())
}
