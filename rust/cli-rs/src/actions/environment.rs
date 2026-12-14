//! The read-only `environment` subcommands (`src/cli/commands/environment.ts`): `list`
//! (`listEnvironmentsCommand`, `filterEnvironmentListRows`, `renderEnvironmentListTable`),
//! `show` (`showEnvironmentCommand`, `renderEnvironmentShow`) and `status`
//! (`detectEnvironmentStatus` in `services/environment-status.ts`, with the active names of
//! `services/environment-session.ts` and `resolveSecretRefsBestEffort`).
//! Hands back: wizards and prompts, a TTY for human output, table text other than
//! printable ASCII, `show --plugin` of an environment it finds (the plugin graph is not ported),
//! what the original throws past the action (an invalid `--format` for `show` and `status`, an
//! unknown `status --plugins` selector), a session file the original finds
//! through `process.ppid`, keychain secret refs (the original runs `security`), the values the
//! cascade port holds, and value metadata or expected values that are not strings (an
//! `env_var` key or value, a `model_config` model or provider, a `permission` action or
//! pattern).
//! For `edit`, `create` and `use`, only the refusals before the first write: an invalid
//! `--secret` entry, a missing or empty `edit` name, conflicting `create` modes, an empty
//! `--from-plugin` list, and a name no environment or a selector no plugin matches.

use std::path::Path;

use db_rs::paths::{db_path, harnesstap_dir, posix_join};
use emit_rs::js::{ordered_entries, trim, truthy};
use models_rs::environment::{
    Environment, EnvironmentLookup, get_environment, get_environment_by_name,
    get_environment_resources, get_environment_secret_refs, list_environment_references,
    list_environments, resolve_environment_selector,
};
use plugin_model_rs::{get_plugin_by_id, resolve_plugin_selector};
use serde_json::{Map, Value, json};
use serializers_rs::HELD_PREFIX;
use serializers_rs::environment_cascade::{
    fragment_from_environment_id, load_plugin_default_fragments, resolve_environment_cascade,
    resolve_secret_ref,
};
use ui_rs::{Column, TableOptions, Token, render_panel, render_subheader};

use super::harness::{ctx as model_ctx, open};
use super::pack::shell_quote;
use super::resource::wizard;
use super::table::{print, printable, render_table};
use super::{
    Ctx, Format, Printed, fail, opt_str, output_format, print_json, reworded, theme, uncolored,
};
use crate::commander::ActionCall;

fn db_exists(ctx: &Ctx) -> bool {
    Path::new(&db_path(ctx)).exists()
}

fn plain(stdout: String) -> Printed {
    Printed {
        stdout,
        stderr: String::new(),
        code: 0,
        themed: false,
    }
}

/// `filterEnvironmentsBySearch` with `parseListSearchQuery` and `matchesListSearchQuery`.
fn matches_search(environment: &Environment, search: &str) -> bool {
    let raw = trim(search);
    let (section, text) = match raw.find(':') {
        Some(i) if i > 0 => (Some(&raw[..i]), &raw[i + 1..]),
        _ => (None, raw),
    };
    let known = section.filter(|s| ["name", "desc", "description"].contains(s));
    // An unknown section searches for the whole query.
    let text = if section.is_some() && known.is_none() {
        raw
    } else {
        text
    };
    let haystack = match known {
        Some("name") => environment.name.clone(),
        Some(_) => environment.description.clone(),
        None => format!("{} {}", environment.name, environment.description),
    };
    let needle = trim(text).to_lowercase();
    needle.is_empty() || haystack.to_lowercase().contains(&needle)
}

/// `environment list` (alias `ls`).
pub(super) fn list(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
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
    let search = opt_str(call, "search").filter(|s| !s.is_empty());
    // shouldUseInteractiveEnvironmentList; a TTY also sizes the table to the terminal.
    if (search.is_none() && wizard(ctx, json))
        || (!json && (host.stdout_is_tty() || !ctx.answers(uncolored())))
    {
        return None;
    }
    let db = open(host)?;
    let env = |name: &str| host.var(name);
    let mctx = model_ctx(&db, &env);
    let mut rows = Vec::new();
    for environment in list_environments(&mctx).ok()? {
        if search.is_some_and(|s| !matches_search(&environment, s)) {
            continue;
        }
        let values = get_environment_resources(&mctx, &environment.id)
            .ok()?
            .len();
        let secrets = get_environment_secret_refs(&mctx, &environment.id)
            .ok()?
            .len();
        let refs = list_environment_references(&mctx, &environment.id)
            .ok()?
            .plugins
            .len();
        rows.push((environment, values, secrets, refs));
    }
    if json {
        let items: Vec<Value> = rows
            .iter()
            .map(|(environment, values, secrets, refs)| {
                json!({
                    "environment": environment,
                    "value_count": values,
                    "secret_ref_count": secrets,
                    "reference_count": refs,
                })
            })
            .collect();
        return Some(print_json(&Value::Array(items)));
    }
    if rows.is_empty() {
        return Some(plain(
            "No environments found.\n  → Run `ht environment create <name>` to add one.\n".into(),
        ));
    }
    let cells: Vec<Vec<String>> = rows
        .iter()
        .map(|(environment, values, secrets, refs)| {
            vec![
                format!("  {}", environment.name),
                values.to_string(),
                secrets.to_string(),
                refs.to_string(),
            ]
        })
        .collect();
    if !cells.iter().flatten().all(|c| printable(c)) {
        return None;
    }
    let column = |header, width| Column {
        header,
        width,
        ..Default::default()
    };
    let columns = vec![
        column("NAME", 24),
        column("VALUES", 8),
        column("SECRETS", 8),
        column("REFS", 8),
    ];
    let mut out = Printed::styled();
    out.stdout = print(&TableOptions {
        columns,
        rows: cells,
        word_wrap: Some(true),
        ..Default::default()
    });
    Some(out)
}

/// `EnvironmentValuesPayload`: env vars by key, model configs and permissions by name.
struct Values {
    env_vars: Map<String, Value>,
    model_configs: Vec<(String, String, Option<String>)>,
    permissions: Vec<[String; 3]>,
}

/// `environmentValuesPayload`, or `None` for metadata the original would print otherwise.
fn values(mctx: &models_rs::Ctx, environment_id: &str) -> Option<Values> {
    let mut values = Values {
        env_vars: Map::new(),
        model_configs: Vec::new(),
        permissions: Vec::new(),
    };
    let text = |m: &Value, key: &str| m.get(key).and_then(Value::as_str).map(str::to_owned);
    for row in get_environment_resources(mctx, environment_id).ok()? {
        let r = row.resource;
        let m = &r.metadata;
        match r.resource_type.as_str() {
            "env_var" => {
                values
                    .env_vars
                    .insert(text(m, "key")?, text(m, "value")?.into());
            }
            "model_config" => {
                let provider = match m.get("provider") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) if s.is_empty() => None,
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(_) => return None,
                };
                values
                    .model_configs
                    .push((r.name, text(m, "model")?, provider));
            }
            "permission" => {
                values
                    .permissions
                    .push([r.name, text(m, "action")?, text(m, "pattern")?])
            }
            _ => {}
        }
    }
    values
        .model_configs
        .sort_by(|a, b| collate_rs::locale_compare(&a.0, &b.0));
    values
        .permissions
        .sort_by(|a, b| collate_rs::locale_compare(&a[0], &b[0]));
    Some(values)
}

/// `environment show`. A name it does not find or finds ambiguous is thrown past the action
/// (`failCaught`). Hands back `--plugin` of an environment it finds, the wizard, and an invalid
/// `--format` (thrown past the action).
pub(super) fn show(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    let plugin = opt_str(call, "plugin").is_some_and(|p| !p.is_empty());
    let json = matches!(output_format(call).ok()?, Format::Json);
    let name = call.args.first().and_then(Value::as_str);
    let Some(name) = name.filter(|n| !n.is_empty()) else {
        // resolveOrPrompt prompts only for a missing name.
        if name.is_none() && wizard(ctx, json) {
            return None;
        }
        let db = open(host)?;
        let env = |name: &str| host.var(name);
        let any = !list_environments(&model_ctx(&db, &env)).ok()?.is_empty();
        return Some(fail(
            if any {
                "error: missing required argument 'name'"
            } else {
                "No environments found. Create one with `ht environment create <name>` first."
            },
            &[],
        ));
    };
    // `showEnvironmentCommand` throws before `analyzeEnvironmentGaps` reads the plugin graph (not
    // ported). Without a database nothing is found.
    if plugin || !db_exists(ctx) {
        return not_found(ctx, name);
    }
    if !json && (host.stdout_is_tty() || !ctx.answers(uncolored())) {
        return None;
    }
    let db = open(host)?;
    let env = |name: &str| host.var(name);
    let mctx = model_ctx(&db, &env);
    let EnvironmentLookup::Found { environment } =
        resolve_environment_selector(&mctx, name).ok()?
    else {
        return not_found(ctx, name);
    };
    let values = values(&mctx, &environment.id)?;
    let secret_refs: Map<String, Value> = get_environment_secret_refs(&mctx, &environment.id)
        .ok()?
        .into_iter()
        .map(|r| (r.key, json!({ "provider": r.provider, "ref": r.reference })))
        .collect();
    let references = list_environment_references(&mctx, &environment.id).ok()?;
    let env_vars = serializers_rs::environment_cascade::js_ordered(&values.env_vars);
    let secret_refs = serializers_rs::environment_cascade::js_ordered(&secret_refs);
    if json {
        let model_configs: Vec<Value> = values
            .model_configs
            .iter()
            .map(|(name, model, provider)| match provider {
                Some(p) => json!({ "name": name, "model": model, "provider": p }),
                None => json!({ "name": name, "model": model }),
            })
            .collect();
        let permissions: Vec<Value> = values
            .permissions
            .iter()
            .map(|[name, action, pattern]| {
                json!({ "name": name, "action": action, "pattern": pattern })
            })
            .collect();
        return Some(print_json(&json!({
            "environment": environment,
            "values": {
                "env_vars": env_vars,
                "model_configs": model_configs,
                "permissions": permissions,
            },
            "secret_refs": secret_refs,
            "references": references,
        })));
    }

    let mut out = Printed::styled();
    let description = if environment.description.is_empty() {
        "none"
    } else {
        environment.description.as_str()
    };
    let counts = [
        env_vars.len().to_string(),
        values.model_configs.len().to_string(),
        values.permissions.len().to_string(),
        secret_refs.len().to_string(),
    ];
    out.log(&render_panel(
        &theme(),
        &["ENVIRONMENT", &environment.name],
        &[
            ("Description", description),
            ("Env vars", &counts[0]),
            ("Model configs", &counts[1]),
            ("Permissions", &counts[2]),
            ("Secret refs", &counts[3]),
        ],
    ));
    let mut cells: Vec<String> = Vec::new();
    // renderSubheader, then the table.
    let section = |out: &mut Printed, title: &str, table: String| {
        out.log(&render_subheader(&theme(), title));
        out.stdout.push_str(&table);
    };
    if !env_vars.is_empty() {
        let rows: Vec<[String; 2]> = env_vars
            .iter()
            .map(|(k, v)| [k.clone(), v.as_str().unwrap_or_default().to_owned()])
            .collect();
        cells.extend(rows.iter().flatten().cloned());
        section(
            &mut out,
            "ENV VARS",
            render_table([("KEY", 28), ("VALUE", 60)], &rows, None, ""),
        );
    }
    if !values.model_configs.is_empty() {
        let rows: Vec<[String; 3]> = values
            .model_configs
            .iter()
            .map(|(name, model, provider)| {
                [
                    name.clone(),
                    model.clone(),
                    provider.clone().unwrap_or_else(|| ": ".into()),
                ]
            })
            .collect();
        cells.extend(rows.iter().flatten().cloned());
        section(
            &mut out,
            "MODEL CONFIGS",
            render_table(
                [("NAME", 24), ("MODEL", 28), ("PROVIDER", 20)],
                &rows,
                None,
                "",
            ),
        );
    }
    if !values.permissions.is_empty() {
        cells.extend(values.permissions.iter().flatten().cloned());
        section(
            &mut out,
            "PERMISSIONS",
            render_table(
                [("NAME", 30), ("ACTION", 10), ("PATTERN", 38)],
                &values.permissions,
                None,
                "",
            ),
        );
    }
    if !secret_refs.is_empty() {
        let rows: Vec<[String; 3]> = secret_refs
            .iter()
            .map(|(key, r)| {
                let field = |f: &str| r[f].as_str().unwrap_or_default().to_owned();
                [key.clone(), field("provider"), field("ref")]
            })
            .collect();
        cells.extend(rows.iter().flatten().cloned());
        section(
            &mut out,
            "SECRET REFS",
            render_table(
                [("KEY", 24), ("PROVIDER", 12), ("REF", 40)],
                &rows,
                None,
                "",
            ),
        );
    }
    if !references.plugins.is_empty() {
        let mut rows: Vec<[String; 1]> = Vec::new();
        for r in &references.plugins {
            rows.push([match get_plugin_by_id(&mctx, &r.id).ok()? {
                Some(p) => format!("{}@{}", p.name, p.version),
                None => r.name.clone(),
            }]);
        }
        cells.extend(rows.iter().flatten().cloned());
        section(
            &mut out,
            "REFERENCES",
            render_table([("PLUGIN", 40)], &rows, None, ""),
        );
    }
    if !cells.iter().all(|c| printable(c)) {
        return None;
    }
    Some(out)
}

/// `readActiveEnvironmentName`: the file's string `name`, when it parses and is not empty.
/// `None` holds: the file nests too deep to read.
pub(super) fn read_active_name(path: &str) -> Option<Option<String>> {
    let Ok(bytes) = std::fs::read(path) else {
        return Some(None);
    };
    let Ok(parsed) = js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes))? else {
        return Some(None);
    };
    Some(read_name(parsed))
}

fn read_name(parsed: js_json_rs::JsonValue) -> Option<String> {
    let js_json_rs::JsonValue::Object(members) = parsed else {
        return None;
    };
    // JSON.parse keeps the last of duplicate keys.
    match members.iter().rev().find(|(k, _)| k == "name") {
        Some((_, js_json_rs::JsonValue::String(name))) if !name.is_empty() => Some(name.clone()),
        _ => None,
    }
}

/// `environment status`. Hands back an invalid `--format` and an unknown `--plugins` selector
/// (thrown past the action), a session file named by `process.ppid`, keychain secret refs and
/// held values.
pub(super) fn status(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    let json = matches!(output_format(call).ok()?, Format::Json);
    // A TTY sizes the drift table to the terminal.
    if !json && (host.stdout_is_tty() || !ctx.answers(uncolored())) {
        return None;
    }
    let selectors: Vec<&str> = match call.opts().get("plugins") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.iter().map(Value::as_str).collect::<Option<_>>()?,
        Some(_) => return None,
    };
    if !selectors.is_empty() && !db_exists(ctx) {
        return None;
    }
    let dir = harnesstap_dir(ctx);
    let set = |name: &str| host.var(name).filter(|v| !v.is_empty());
    let local = match (
        set("HARNESSTAP_LOCAL_ENVIRONMENT"),
        set("HARNESSTAP_SESSION"),
    ) {
        (Some(name), _) => Some(name),
        (None, Some(key)) => read_active_name(&posix_join(&[
            &dir,
            "sessions",
            &key,
            "active-environment.json",
        ]))?,
        (None, None) if Path::new(&posix_join(&[&dir, "sessions"])).exists() => return None,
        (None, None) => None,
    };
    let global = read_active_name(&posix_join(&[&dir, "active-environment.json"]))?;
    let effective = local.clone().or_else(|| global.clone());

    let db = open(host)?;
    let env = |name: &str| host.var(name);
    let mctx = model_ctx(&db, &env);
    let mut plugin_ids = Vec::new();
    for selector in selectors {
        plugin_ids.push(resolve_plugin_selector(&mctx, selector).ok()??.id);
    }
    let home = match &effective {
        Some(name) => match get_environment_by_name(&mctx, name).ok()? {
            Some(environment) => Some(fragment_from_environment_id(&mctx, &environment.id).ok()?),
            None => None,
        },
        None => None,
    };
    let defaults = load_plugin_default_fragments(&mctx, &plugin_ids).ok()?;
    let resolved = resolve_environment_cascade(home.as_ref(), &defaults);

    // resolveSecretRefsBestEffort
    let mut expected = resolved.vars.clone();
    let mut warnings: Vec<(String, String)> = Vec::new();
    for (key, secret_ref) in ordered_entries(&resolved.secret_refs) {
        if secret_ref.get("provider").and_then(Value::as_str) == Some("keychain") {
            return None;
        }
        match resolve_secret_ref(&mctx, secret_ref) {
            Ok(value) => {
                expected.insert(key.clone(), value.into());
            }
            Err(e) if e.starts_with(HELD_PREFIX) => return None,
            Err(e) => {
                let message = e.strip_prefix("Error: ").unwrap_or(&e).to_owned();
                warnings.push((key.clone(), message));
            }
        }
    }

    // detectVarDrift
    let mut entries: Vec<(&String, &str)> = Vec::new();
    for (key, value) in ordered_entries(&expected) {
        entries.push((key, value.as_str()?));
    }
    entries.sort_by(|a, b| collate_rs::locale_compare(a.0, b.0));
    let drift: Vec<(String, String, Option<String>, &str)> = entries
        .into_iter()
        .filter_map(|(key, want)| match host.var(key) {
            None => Some((key.clone(), want.to_owned(), None, "missing")),
            Some(actual) if actual != want => {
                Some((key.clone(), want.to_owned(), Some(actual), "mismatch"))
            }
            Some(_) => None,
        })
        .collect();
    let code =
        u8::from(call.opts().get("check").is_some_and(emit_rs::js::truthy) && !drift.is_empty());

    if json {
        let mut plugin_defaults = Vec::new();
        for id in &plugin_ids {
            let environment_id = get_plugin_by_id(&mctx, id)
                .ok()?
                .and_then(|p| p.default_environment_id);
            let name = match environment_id {
                Some(environment_id) => get_environment(&mctx, &environment_id)
                    .ok()?
                    .map(|e| e.name),
                None => None,
            };
            plugin_defaults.push(json!({ "plugin_id": id, "environment_name": name }));
        }
        let mut out = print_json(&json!({
            "global_environment": global,
            "local_environment": local,
            "effective_environment": effective,
            "plugin_defaults": plugin_defaults,
            "resolved": resolved.to_value(),
            "secret_warnings": warnings
                .iter()
                .map(|(key, message)| json!({ "key": key, "message": message }))
                .collect::<Vec<_>>(),
            "has_drift": !drift.is_empty(),
            "drift": drift
                .iter()
                .map(|(key, expected, actual, kind)| {
                    json!({ "key": key, "expected": expected, "actual": actual, "kind": kind })
                })
                .collect::<Vec<_>>(),
        }));
        out.code = code;
        return Some(out);
    }

    let mut out = Printed::styled();
    out.code = code;
    for (key, message) in &warnings {
        out.warn(&format!("{key}: {message}"));
    }
    let Some(name) = effective else {
        out.info("No active environment set.");
        out.hint("Run ht environment use <name> to select one globally.");
        return Some(out);
    };
    if drift.is_empty() {
        out.success(&format!(
            "Terminal environment is in sync with {}.",
            theme().style(Token::Accent, &name)
        ));
        if let Some(local) = &local {
            out.info(&format!("Local session override: {local}"));
        }
        return Some(out);
    }
    out.warn(&format!(
        "Terminal environment is out of sync with {}.",
        theme().style(Token::Accent, &name)
    ));
    if let Some(local) = &local {
        out.info(&format!("Local session override: {local}"));
    }
    let rows: Vec<[String; 4]> = drift
        .into_iter()
        .map(|(key, expected, actual, kind)| {
            [
                key,
                kind.to_owned(),
                expected,
                actual.unwrap_or_else(|| "(unset)".into()),
            ]
        })
        .collect();
    if !rows.iter().flatten().all(|c| printable(c)) {
        return None;
    }
    out.stdout.push_str(&render_table(
        [("KEY", 24), ("KIND", 10), ("EXPECTED", 28), ("ACTUAL", 28)],
        &rows,
        None,
        "No drift detected.",
    ));
    out.hint(&format!(
        "Export expected values in your shell or run ht environment use {} after updating process env.",
        shell_quote(&name)
    ));
    Some(out)
}

/// The strings of an array option (`collectRepeatedOption`).
fn strings<'a>(call: &'a ActionCall, key: &str) -> Vec<&'a str> {
    call.opts()
        .get(key)
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

/// `resolveEnvironmentOrThrow(selector)` when it throws, through `failCaught`; `None` when
/// it finds the environment, or when `failCaught` would reword the message (checked before
/// the database is opened).
fn not_found(ctx: &Ctx, selector: &str) -> Option<Printed> {
    let message = format!("Environment not found: {selector}");
    if reworded(&message) {
        return None;
    }
    let host = ctx.host;
    let db = open(host)?;
    let env = |name: &str| host.var(name);
    match resolve_environment_selector(&model_ctx(&db, &env), selector).ok()? {
        EnvironmentLookup::Found { .. } => None,
        EnvironmentLookup::NotFound => Some(fail(&message, &[])),
        EnvironmentLookup::Ambiguous { matches } => {
            let ids: Vec<&str> = matches.iter().map(|e| e.id.as_str()).collect();
            Some(fail(
                &format!(
                    "Environment selector is ambiguous: {selector} ({})",
                    ids.join(", ")
                ),
                &[],
            ))
        }
    }
}

/// `parseOutputFormat` and the `--secret` entries of `environment edit`: the first error.
fn edit_options(call: &ActionCall, secrets: &[&str]) -> Option<Printed> {
    if let Err(printed) = output_format(call) {
        return Some(printed);
    }
    for entry in secrets {
        let parts: Vec<&str> = entry.split(':').collect();
        let message = if parts.len() < 3 || parts[0].is_empty() || parts[1].is_empty() {
            format!("Invalid --secret entry \"{entry}\". Expected KEY:provider:ref.")
        } else if !["keychain", "env", "file"].contains(&parts[1]) {
            format!(
                "Invalid secret provider \"{}\". Use keychain, env, or file.",
                parts[1]
            )
        } else {
            continue;
        };
        return Some(fail(&message, &[]));
    }
    None
}

/// `environment edit` (`handleEnvironmentEditCommand`) up to `resolveEnvironmentOrThrow`:
/// an invalid `--format` or `--secret` entry, a missing name with scripting flags or an empty
/// one, and a name no environment matches. A missing name without scripting flags (the
/// original may prompt) and an environment it finds go to the original.
pub(super) fn edit(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let opts = call.opts();
    let set = |key: &str| opts.get(key).is_some_and(|v| !v.is_null());
    let secrets = strings(call, "secret");
    let scripting = [
        "var",
        "unsetVar",
        "permission",
        "unsetPermission",
        "unsetSecret",
    ]
    .iter()
    .any(|key| !strings(call, key).is_empty())
        || set("model")
        || set("unsetModel")
        || !secrets.is_empty();
    let name = call.args.first().and_then(Value::as_str);
    if name.is_none() && !scripting {
        return None;
    }
    // The action opens the database, then parses --format and each --secret entry; the
    // errors go through renderCliError.
    if let Some(printed) = edit_options(call, &secrets) {
        if reworded(&printed.stderr) {
            return None;
        }
        open(ctx.host)?;
        return Some(printed);
    }
    match name.filter(|n| !n.is_empty()) {
        Some(name) => not_found(ctx, name),
        None => {
            let db = open(ctx.host)?;
            let env = |name: &str| ctx.host.var(name);
            let any = !list_environments(&model_ctx(&db, &env)).ok()?.is_empty();
            Some(fail(
                if scripting || any {
                    "error: missing required argument 'name'"
                } else {
                    "No environments found. Create one with `ht environment create <name>` first."
                },
                &[],
            ))
        }
    }
}

/// `environment create` (`handleEnvironmentCreateCommand`, `runEnvironmentCreate`) for
/// `--from-plugin`, up to `collectPluginRequirements`: conflicting modes, an empty selector
/// list and a selector no plugin matches. Hands back `--interactive`, a single other mode or
/// none (the wizard, or a write), an existing name and a run that resolves every selector.
pub(super) fn create(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let opts = call.opts();
    let flag = |key: &str| opts.get(key).is_some_and(truthy);
    let name = call.args.first().and_then(Value::as_str)?;
    let given = strings(call, "fromPlugin");
    let from_project = opt_str(call, "fromProject").is_some_and(|p| !p.is_empty());
    // resolveCreateMode
    let modes =
        usize::from(flag("blank")) + usize::from(from_project) + usize::from(!given.is_empty());
    if flag("interactive") || modes == 0 || (modes == 1 && given.is_empty()) {
        return None;
    }
    let selectors: Vec<&str> = given
        .iter()
        .flat_map(|entry| entry.split(','))
        .map(trim)
        .filter(|s| !s.is_empty())
        .collect();
    let missing = |selector: &str| format!("Configured plugin not found: {selector}");
    if selectors.iter().any(|s| reworded(&missing(s))) {
        return None;
    }
    let host = ctx.host;
    let db = open(host)?;
    if let Err(printed) = output_format(call) {
        return Some(printed);
    }
    let env = |name: &str| host.var(name);
    let mctx = model_ctx(&db, &env);
    if !flag("refresh") && !flag("dryRun") && get_environment_by_name(&mctx, name).ok()?.is_some() {
        return None;
    }
    if modes > 1 {
        return Some(fail(
            "Specify exactly one of --blank, --from-project, or --from-plugin.",
            &[],
        ));
    }
    if selectors.is_empty() {
        return Some(fail(
            "--from-plugin requires at least one configured plugin selector.",
            &[],
        ));
    }
    for selector in selectors {
        if resolve_plugin_selector(&mctx, selector).ok()?.is_none() {
            return Some(fail(&missing(selector), &[]));
        }
    }
    None
}

/// `environment use` (`handleEnvironmentUseCommand`) for a name no environment matches. The
/// original throws it past the action, so it skips the update notice; the front door's notice
/// returns early on the exit code 1 as well.
pub(super) fn use_environment(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let name = call.args.first().and_then(Value::as_str)?;
    // An invalid --format is thrown before the lookup.
    output_format(call).ok()?;
    not_found(ctx, name)
}
