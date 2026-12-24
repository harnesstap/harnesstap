//! The `environment` subcommands that write (`src/cli/commands/environment.ts`): `create`
//! (`services/environment-create.ts`, `services/environment-capture.ts`), `edit`
//! (`services/environment-edit.ts` for its snapshot), `delete` and `use`
//! (`services/environment-session.ts`).
//!
//! Attached resources also write blob files, which a rollback leaves behind, so every hand-back
//! is decided before the first write; a database error after it is shown. Hands back: wizards and prompts, a colored run
//! Rust does not style, a message `failCaught` rewords, and what
//! [`super::environment::render_show`] and [`environment_capture`] hand back.

use std::path::Path;

use collate_rs::locale_compare;
use db_rs::paths::{harnesstap_dir, posix_join};
use emit_rs::js::truthy;
use models_rs::Ctx as ModelCtx;
use models_rs::environment::{
    Environment, EnvironmentLookup, add_secret_ref_to_environment, create_environment,
    delete_environment, get_environment, get_environment_by_name, get_environment_resources,
    get_environment_secret_refs, list_environment_references, remove_environment_env_var,
    remove_environment_model_config, remove_environment_permission,
    remove_secret_ref_from_environment, resolve_environment_selector, upsert_environment_env_var,
    upsert_environment_model_config, upsert_environment_permission,
};
use plugin_model_rs::set_plugin_default_environment;
use serde_json::{Value, json};
use serializers_rs::environment_capture::{self, Captured, Derived, Requirements, models_value};
use serializers_rs::environment_cascade::js_ordered;
use ui_rs::{Token, render_panel, render_subheader};

use super::environment::{
    db_exists, local_environment_path, missing_name, not_found, payload, render_show,
};
use super::harness::{ctx as model_ctx, open};
use super::resource::{quote_name, wizard};
use super::table::printable;
use super::{
    Ctx, Format, Printed, fail, opt_str, output_format, print_json, reworded, theme, uncolored,
};
use crate::commander::ActionCall;

/// The strings of an array option (`collectRepeatedOption`, or a variadic one).
pub(super) fn strings<'a>(call: &'a ActionCall, key: &str) -> Vec<&'a str> {
    call.opts()
        .get(key)
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

fn flag(call: &ActionCall, key: &str) -> bool {
    call.opts().get(key).is_some_and(truthy)
}

/// An error the original throws inside the action, or `None` when it would reword it.
fn refused(message: &str) -> Option<Printed> {
    (!reworded(message)).then(|| fail(message, &[]))
}

/// Whether a message quoting one of these would be reworded: checked before the database is
/// opened, which creates it.
fn rewords(quoted: &[&str]) -> bool {
    quoted.iter().any(|text| reworded(text))
}

/// A database error once writing has begun: shown, since a hand-back would run it all again.
fn failed(message: &str) -> Option<Printed> {
    Some(fail(message, &[]))
}

fn accent(text: &str) -> String {
    theme().style(Token::Accent, text)
}

/// `environment delete` (`handleEnvironmentDeleteCommand`).
pub(super) fn delete(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => {
            open(host)?;
            return Some(printed);
        }
    };
    let json = matches!(format, Format::Json);
    let force = flag(call, "force");
    let name = call.args.first().and_then(Value::as_str);
    let name = name.filter(|n| !n.is_empty());
    let prompts = !flag(call, "yes")
        && wizard(ctx, json)
        && (flag(call, "interactive") || name.is_none())
        && !(force && name.is_some());
    if prompts || rewords(name.as_slice()) {
        return None;
    }
    let Some(name) = name else {
        open(host)?;
        return Some(fail(
            "missing required argument 'name'",
            &["Run ht environment delete --help to see the options."],
        ));
    };
    if !json && !ctx.answers(uncolored()) {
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
    let references = list_environment_references(&mctx, &environment.id).ok()?;
    if !force && !references.plugins.is_empty() {
        return refused(&format!(
            "Environment \"{}\" is still referenced by configured plugins",
            environment.name
        ));
    }
    // With --force the database itself refuses one a plugin still refers to.
    let deleted = match delete_environment(&mctx, &environment.id) {
        Ok(deleted) => deleted,
        Err(message) => return refused(&message),
    };
    if json {
        return Some(print_json(
            &json!({ "deleted": deleted, "references": references }),
        ));
    }
    let mut out = Printed::styled();
    out.success(&format!(
        "Deleted environment {}",
        accent(&environment.name)
    ));
    Some(out)
}

/// One change of `environment edit`'s scripting flags.
enum Edit<'a> {
    Var(&'a str, &'a str),
    UnsetVar(&'a str),
    Model(&'a str, Option<&'a str>),
    UnsetModel(&'a str),
    Permission(&'a str, &'a str),
    UnsetPermission(&'a str, &'a str),
    UnsetPermissionNamed(&'a str),
    Secret(&'a str, &'a str, &'a str),
    UnsetSecret(&'a str),
}

impl Edit<'_> {
    /// Whether the tables can show what this change adds.
    fn printable(&self) -> bool {
        let added: &[&str] = match self {
            Edit::Var(key, value) => &[key, value],
            Edit::Model(model, provider) => &[model, provider.unwrap_or_default()],
            Edit::Permission(action, pattern) => &[action, pattern],
            Edit::Secret(key, provider, reference) => &[key, provider, reference],
            _ => &[],
        };
        added.iter().all(|text| printable(text))
    }

    fn run(&self, ctx: &ModelCtx, id: &str) -> models_rs::Result<()> {
        match *self {
            Edit::Var(key, value) => upsert_environment_env_var(ctx, id, key, value).map(drop),
            Edit::UnsetVar(key) => remove_environment_env_var(ctx, id, key).map(drop),
            Edit::Model(model, provider) => {
                upsert_environment_model_config(ctx, id, model, provider, None).map(drop)
            }
            Edit::UnsetModel(name) => {
                remove_environment_model_config(ctx, id, Some(name)).map(drop)
            }
            Edit::Permission(action, pattern) => {
                upsert_environment_permission(ctx, id, action, pattern, None).map(drop)
            }
            Edit::UnsetPermission(action, pattern) => {
                remove_environment_permission(ctx, id, None, Some(action), Some(pattern)).map(drop)
            }
            Edit::UnsetPermissionNamed(name) => {
                remove_environment_permission(ctx, id, Some(name), None, None).map(drop)
            }
            Edit::Secret(key, provider, reference) => {
                add_secret_ref_to_environment(ctx, id, key, provider, reference)
            }
            Edit::UnsetSecret(key) => remove_secret_ref_from_environment(ctx, id, key).map(drop),
        }
    }
}

/// `parsePermissionPattern`.
fn permission(raw: &str) -> Result<(&str, &str), String> {
    match raw.split_once(':') {
        Some((action, pattern)) if !action.is_empty() && !pattern.is_empty() => {
            if ["allow", "deny", "ask"].contains(&action) {
                Ok((action, pattern))
            } else {
                Err(format!(
                    "Invalid permission action \"{action}\". Use allow, deny, or ask."
                ))
            }
        }
        _ => Err(format!(
            "Invalid permission \"{raw}\". Expected action:pattern."
        )),
    }
}

/// `parseVarAssignment`.
fn assignment(raw: &str) -> Result<(&str, &str), String> {
    raw.split_once('=')
        .filter(|(key, _)| !key.is_empty())
        .ok_or_else(|| format!("Invalid --var entry \"{raw}\". Expected KEY=VALUE."))
}

/// A `--secret` entry, `KEY:provider:ref`.
fn secret(entry: &str) -> Result<(&str, &str, &str), String> {
    let mut parts = entry.splitn(3, ':');
    let (Some(key), Some(provider), Some(reference)) = (parts.next(), parts.next(), parts.next())
    else {
        return Err(format!(
            "Invalid --secret entry \"{entry}\". Expected KEY:provider:ref."
        ));
    };
    if key.is_empty() || provider.is_empty() {
        return Err(format!(
            "Invalid --secret entry \"{entry}\". Expected KEY:provider:ref."
        ));
    }
    if !["keychain", "env", "file"].contains(&provider) {
        return Err(format!(
            "Invalid secret provider \"{provider}\". Use keychain, env, or file."
        ));
    }
    Ok((key, provider, reference))
}

/// The changes in the order the original makes them, up to the first entry it cannot parse:
/// it keeps the changes before that one, and says what is wrong with it.
fn edits<'a>(
    call: &'a ActionCall,
    secrets: Vec<(&'a str, &'a str, &'a str)>,
) -> (Vec<Edit<'a>>, Option<String>) {
    let mut edits = Vec::new();
    for entry in strings(call, "var") {
        match assignment(entry) {
            Ok((key, value)) => edits.push(Edit::Var(key, value)),
            Err(message) => return (edits, Some(message)),
        }
    }
    edits.extend(strings(call, "unsetVar").into_iter().map(Edit::UnsetVar));
    if let Some(model) = opt_str(call, "model").filter(|m| !m.is_empty()) {
        edits.push(Edit::Model(model, opt_str(call, "modelProvider")));
    }
    if call.opts().get("unsetModel").is_some_and(|v| !v.is_null()) {
        let name = opt_str(call, "unsetModel").filter(|n| !n.is_empty());
        edits.push(Edit::UnsetModel(name.unwrap_or("default")));
    }
    for entry in strings(call, "permission") {
        match permission(entry) {
            Ok((action, pattern)) => edits.push(Edit::Permission(action, pattern)),
            Err(message) => return (edits, Some(message)),
        }
    }
    for entry in strings(call, "unsetPermission") {
        edits.push(match permission(entry) {
            Ok((action, pattern)) => Edit::UnsetPermission(action, pattern),
            Err(_) => Edit::UnsetPermissionNamed(entry),
        });
    }
    let secrets = secrets.into_iter();
    edits.extend(secrets.map(|(key, provider, reference)| Edit::Secret(key, provider, reference)));
    let unset = strings(call, "unsetSecret").into_iter();
    edits.extend(unset.map(Edit::UnsetSecret));
    (edits, None)
}

/// `buildEnvironmentEditRows`, or `None` for metadata the original would print otherwise.
fn edit_rows(ctx: &ModelCtx, environment_id: &str) -> Option<Vec<Value>> {
    // (kind order, sort key, row)
    let mut rows: Vec<(u8, String, Value)> = Vec::new();
    for attached in get_environment_resources(ctx, environment_id).ok()? {
        let r = attached.resource;
        let text = |key: &str| r.metadata.get(key).and_then(Value::as_str);
        match r.resource_type.as_str() {
            "env_var" => {
                let (key, value) = (text("key")?, text("value")?);
                let row = json!({ "kind": "env_var", "key": key, "value": value });
                rows.push((0, key.to_owned(), row));
            }
            "model_config" => {
                let model = text("model")?;
                let mut row = json!({ "kind": "model_config", "name": r.name, "model": model });
                match r.metadata.get("provider") {
                    Some(Value::String(provider)) if !provider.is_empty() => {
                        row["provider"] = provider.as_str().into();
                    }
                    None | Some(Value::Null | Value::String(_)) => {}
                    Some(_) => return None,
                }
                rows.push((2, r.name.clone(), row));
            }
            "permission" => {
                let (action, pattern) = (text("action")?, text("pattern")?);
                let row = json!({
                    "kind": "permission", "name": r.name, "action": action, "pattern": pattern,
                });
                rows.push((3, r.name.clone(), row));
            }
            _ => {}
        }
    }
    for r in get_environment_secret_refs(ctx, environment_id).ok()? {
        let row = json!({
            "kind": "secret_ref", "key": r.key, "provider": r.provider, "ref": r.reference,
        });
        rows.push((1, r.key, row));
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| locale_compare(&a.1, &b.1)));
    Some(rows.into_iter().map(|(_, _, row)| row).collect())
}

/// `environment edit` (`handleEnvironmentEditCommand`): its scripting flags, the JSON snapshot
/// and what it refuses without a terminal.
pub(super) fn edit(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    let opts = call.opts();
    let set = |key: &str| opts.get(key).is_some_and(|v| !v.is_null());
    // The action opens the database, then parses --format and each --secret entry; the
    // errors go through renderCliError.
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => {
            open(host)?;
            return Some(printed);
        }
    };
    let json = matches!(format, Format::Json);
    let parsed: Result<Vec<_>, String> = strings(call, "secret").into_iter().map(secret).collect();
    let secrets = match parsed {
        Ok(secrets) => secrets,
        Err(message) => {
            let printed = refused(&message)?;
            open(host)?;
            return Some(printed);
        }
    };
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
    let prompts = !flag(call, "yes") && wizard(ctx, json);
    let name = call.args.first().and_then(Value::as_str);
    if rewords(name.as_slice()) {
        return None;
    }
    if !scripting && prompts && name != Some("") {
        // The name is looked up before the editor opens.
        let name = name?;
        return if ctx.answers(uncolored()) && find(ctx, name)?.is_none() {
            not_found(ctx, name)
        } else {
            None
        };
    }
    if scripting && !json && !ctx.answers(uncolored()) {
        return None;
    }
    let (edits, invalid) = edits(call, secrets);
    let invalid = match invalid {
        Some(message) => Some(refused(&message)?),
        None => None,
    };
    let db = open(host)?;
    let env = |name: &str| host.var(name);
    let mctx = model_ctx(&db, &env);
    let Some(name) = name.filter(|n| !n.is_empty()) else {
        return missing_name(&mctx, scripting);
    };
    let EnvironmentLookup::Found { environment } =
        resolve_environment_selector(&mctx, name).ok()?
    else {
        return not_found(ctx, name);
    };
    if !scripting {
        if !json {
            return Some(fail(
                "environment edit requires an interactive terminal. Use scripting flags such as `ht environment edit <name> --var KEY=VALUE` or `ht environment edit <name> --format json` for a snapshot.",
                &[],
            ));
        }
        return Some(print_json(&json!({
            "environment": { "id": environment.id, "name": environment.name },
            "rows": edit_rows(&mctx, &environment.id)?,
        })));
    }
    if invalid.is_none() {
        // What the changes leave is what is there now and what they add.
        let current = payload(&mctx, get_environment(&mctx, &environment.id).ok()??)?;
        if !json {
            render_show(&mctx, &current, None)?;
            if !edits.iter().all(Edit::printable) {
                return None;
            }
        }
    }
    let tx = db.conn.unchecked_transaction().ok()?;
    for edit in &edits {
        if let Err(message) = edit.run(&mctx, &environment.id) {
            return failed(&message);
        }
    }
    let out = if let Some(printed) = invalid {
        printed
    } else {
        // The original reads the environment again after each change.
        let shown = payload(&mctx, get_environment(&mctx, &environment.id).ok()??)?;
        if json {
            print_json(&shown.to_value())
        } else {
            render_show(&mctx, &shown, None)?
        }
    };
    match tx.commit() {
        Ok(()) => Some(out),
        Err(error) => failed(&error.to_string()),
    }
}

fn already_exists(name: &str) -> Printed {
    fail(
        &format!("An environment named {} already exists.", quote_name(name)),
        &["Use --on-conflict replace to replace it."],
    )
}

/// The environment a selector finds, without making a database: a run that may still hand back
/// must not.
fn find(ctx: &Ctx, selector: &str) -> Option<Option<Environment>> {
    if !db_exists(ctx) {
        return Some(None);
    }
    let db = open(ctx.host)?;
    let env = |name: &str| ctx.host.var(name);
    Some(
        match resolve_environment_selector(&model_ctx(&db, &env), selector).ok()? {
            EnvironmentLookup::Found { environment } => Some(environment),
            _ => None,
        },
    )
}

/// The panel of `printEnvironmentCreateResult` and the keys nothing gave a value to.
fn create_panel(
    title: &str,
    rows: &[(&str, &str)],
    requirements: &Requirements,
    missing: &[String],
) -> Printed {
    let mut out = Printed::styled();
    out.log(&render_panel(&theme(), &["ENVIRONMENT", title], rows));
    if !missing.is_empty() {
        out.log(&render_subheader(&theme(), "MISSING KEYS"));
        for key in missing {
            out.warn(&format!("{key} ({})", requirements.sources(key).join(", ")));
        }
    }
    out
}

/// Exit code 1 of a `--strict` run with missing keys, with its message in human output.
fn strict_failure(out: &mut Printed, json: bool) {
    out.code = 1;
    if !json {
        let failed = fail(
            "Strict mode failed: missing required environment keys.",
            &[],
        );
        out.stderr.push_str(&failed.stderr);
    }
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

/// `environment create` (`handleEnvironmentCreateCommand`, `runEnvironmentCreate`). Hands back
/// the wizard: no mode, or `--interactive`, where a prompt can ask.
pub(super) fn create(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let name = call.args.first().and_then(Value::as_str)?;
    let given = strings(call, "fromPlugin");
    let from_project = opt_str(call, "fromProject").filter(|p| !p.is_empty());
    let host = ctx.host;
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => {
            open(host)?;
            return Some(printed);
        }
    };
    let json = matches!(format, Format::Json);
    // resolveCreateMode
    let modes = usize::from(flag(call, "blank"))
        + usize::from(from_project.is_some())
        + usize::from(!given.is_empty());
    let prompts =
        !flag(call, "yes") && wizard(ctx, json) && (flag(call, "interactive") || modes == 0);
    if !json && !ctx.answers(uncolored()) {
        return None;
    }
    if prompts {
        // A taken name is refused before the wizard opens.
        let taken = !flag(call, "refresh")
            && !flag(call, "dryRun")
            && !rewords(&[name])
            && find(ctx, name)?.is_some_and(|environment| environment.name == name);
        return taken.then(|| already_exists(name));
    }
    let root = match from_project {
        Some(path) => Some(ctx.resolve(path)?),
        None => None,
    };
    let plugins = strings(call, "plugins");
    if rewords(&[name])
        || rewords(root.as_deref().as_slice())
        || rewords(&given)
        || rewords(&plugins)
    {
        return None;
    }
    let db = open(host)?;
    let env = |name: &str| host.var(name);
    let mctx = model_ctx(&db, &env);
    let existing = get_environment_by_name(&mctx, name).ok()?;
    if !flag(call, "refresh") && !flag(call, "dryRun") && existing.is_some() {
        return Some(already_exists(name));
    }
    if modes > 1 {
        return Some(fail(
            "Specify exactly one of --blank, --from-project, or --from-plugin.",
            &[],
        ));
    }
    let run = Create {
        call,
        ctx,
        json,
        name,
        existing,
        strict: flag(call, "strict"),
        dry_run: flag(call, "dryRun"),
    };
    let tx = db.conn.unchecked_transaction().ok()?;
    let out = match root {
        Some(root) => run.capture(&mctx, &root, &plugins)?,
        None if !given.is_empty() => run.derive(&mctx, &given)?,
        None => run.blank(&mctx)?,
    };
    match tx.commit() {
        Ok(()) => Some(out),
        Err(error) => failed(&error.to_string()),
    }
}

/// What the modes of `environment create` share.
struct Create<'a> {
    call: &'a ActionCall,
    ctx: &'a Ctx<'a>,
    json: bool,
    name: &'a str,
    existing: Option<Environment>,
    strict: bool,
    dry_run: bool,
}

impl Create<'_> {
    fn created(&self, out: &mut Printed) {
        out.success(&format!("Created environment {}", accent(self.name)));
    }

    /// `--blank`, or no mode. It creates the environment even with `--dry-run`, as the original
    /// does.
    fn blank(&self, mctx: &ModelCtx) -> Option<Printed> {
        if self.existing.is_some() {
            // The UNIQUE failure, as `mapSqliteUnique` words it.
            return Some(fail(
                "An environment with that name already exists.",
                &["Use --on-conflict replace to replace it."],
            ));
        }
        let description = opt_str(self.call, "description");
        let environment = create_environment(mctx, self.name, description).ok()?;
        if self.json {
            return Some(print_json(&json!(environment)));
        }
        let mut out = Printed::styled();
        self.created(&mut out);
        Some(out)
    }

    /// `--from-project` (`captureOrRefreshEnvironment`).
    fn capture(&self, mctx: &ModelCtx, root: &str, plugins: &[&str]) -> Option<Printed> {
        let cwd = self.ctx.host.cwd()?;
        let refresh = flag(self.call, "refresh");
        let include_permissions = flag(self.call, "includePermissions");
        let Captured {
            requirements,
            harness,
            material: found,
            models,
            permissions,
        } = match environment_capture::capture(mctx, &cwd, root, plugins, include_permissions)? {
            Ok(captured) => captured,
            Err(message) => return refused(&message),
        };
        let strict_failed = self.strict && !found.missing.is_empty();
        let persisted = !strict_failed && !self.dry_run;
        let mut environment_id = None;
        if persisted {
            if refresh && self.existing.is_none() {
                return refused(&format!("Environment not found for refresh: {}", self.name));
            }
            let save = || -> models_rs::Result<String> {
                let id = if let Some(existing) = &self.existing {
                    existing.id.clone()
                } else {
                    let description = format!("captured environment {}", self.name);
                    create_environment(mctx, self.name, Some(&description))?.id
                };
                found.persist(mctx, &id, &models)?;
                for [action, pattern, name] in &permissions {
                    upsert_environment_permission(mctx, &id, action, pattern, Some(name))?;
                }
                Ok(id)
            };
            match save() {
                Ok(id) => environment_id = Some(id),
                Err(message) => return failed(&message),
            }
        }
        let mut out = if self.json {
            let permissions = permissions.iter();
            let mut value = json!({
                "mode": if refresh { "refresh" } else { "capture" },
                "environment_name": self.name,
                "configured_plugin_ids": requirements.configured_plugin_ids,
                "harness": harness,
                "requirements": requirements.to_value(),
                "values": js_ordered(&found.values),
                "secret_refs": found.secret_refs(),
                "model_configs": models_value(&models),
                "permissions": permissions
                    .map(|[action, pattern, name]| {
                        json!({ "action": action, "pattern": pattern, "name": name })
                    })
                    .collect::<Vec<_>>(),
                "missing_keys": found.missing_keys(&requirements, self.strict),
                "warnings": found
                    .missing
                    .iter()
                    .map(|key| format!("Missing required key: {key}"))
                    .collect::<Vec<_>>(),
                "strict_failed": strict_failed,
                "persisted": persisted,
            });
            if let Some(id) = environment_id {
                value["environment_id"] = id.into();
            }
            print_json(&value)
        } else {
            create_panel(
                &format!(
                    "{} {}",
                    if refresh { "refresh" } else { "create" },
                    self.name
                ),
                &[
                    ("Project", root),
                    ("Harness", &harness),
                    (
                        "Configured plugins",
                        &requirements.configured_plugin_ids.len().to_string(),
                    ),
                    ("Persisted", yes_no(persisted)),
                    ("Missing keys", &found.missing.len().to_string()),
                ],
                &requirements,
                &found.missing,
            )
        };
        if strict_failed {
            strict_failure(&mut out, self.json);
        }
        Some(out)
    }

    /// `--from-plugin` (`runFromPluginCreate`).
    fn derive(&self, mctx: &ModelCtx, given: &[&str]) -> Option<Printed> {
        let Derived {
            requirements,
            material: found,
            models,
        } = match environment_capture::derive(mctx, given)? {
            Ok(derived) => derived,
            Err(message) => return refused(&message),
        };
        let strict_failed = self.strict && !found.missing.is_empty();
        let persisted = !strict_failed && !self.dry_run;
        let description = opt_str(self.call, "description").unwrap_or_default();
        let mut bound: &[String] = &[];
        let environment = match &self.existing {
            Some(existing) => existing.clone(),
            None if persisted => match create_environment(mctx, self.name, Some(description)) {
                Ok(environment) => environment,
                Err(message) => return failed(&message),
            },
            None => Environment {
                id: String::new(),
                name: self.name.to_owned(),
                description: description.to_owned(),
                created_at: String::new(),
                updated_at: String::new(),
            },
        };
        if persisted {
            if flag(self.call, "bind") {
                bound = &requirements.configured_plugin_ids;
            }
            let save = || -> models_rs::Result<()> {
                found.persist(mctx, &environment.id, &models)?;
                for id in bound {
                    set_plugin_default_environment(mctx, id, Some(&environment.id))?;
                }
                Ok(())
            };
            if let Err(message) = save() {
                return failed(&message);
            }
        }
        let mut out = if self.json {
            print_json(&json!({
                "mode": "from-plugin",
                "environment_name": self.name,
                "configured_plugin_ids": requirements.configured_plugin_ids,
                "values": js_ordered(&found.values),
                "secret_refs": found.secret_refs(),
                "model_configs": models_value(&models),
                "missing_keys": found.missing_keys(&requirements, self.strict),
                "strict_failed": strict_failed,
                "bound_plugin_ids": bound,
                "environment": environment,
                "persisted": persisted,
            }))
        } else {
            create_panel(
                &format!("create {} from plugin", self.name),
                &[
                    (
                        "Configured plugins",
                        &requirements.configured_plugin_ids.len().to_string(),
                    ),
                    ("Persisted", yes_no(persisted)),
                    ("Missing keys", &found.missing.len().to_string()),
                    ("Bound plugins", &bound.len().to_string()),
                ],
                &requirements,
                &found.missing,
            )
        };
        if persisted && !self.json {
            self.created(&mut out);
        }
        if strict_failed {
            strict_failure(&mut out, self.json);
        }
        Some(out)
    }
}

/// `environment use` (`handleEnvironmentUseCommand`): names the active environment in a file,
/// the terminal session's with `--local`. An unknown name is thrown past the action, so it
/// skips the update notice; the front door's notice returns early on the exit code 1 as well.
pub(super) fn use_environment(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    let name = call.args.first().and_then(Value::as_str)?;
    // An invalid --format is thrown before the lookup.
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => {
            open(host)?;
            return Some(printed);
        }
    };
    let json = matches!(format, Format::Json);
    if rewords(&[name]) || (!json && !ctx.answers(uncolored())) {
        return None;
    }
    let local = flag(call, "local");
    let path = if local {
        local_environment_path(ctx)?
    } else {
        posix_join(&[&harnesstap_dir(ctx), "active-environment.json"])
    };
    let db = open(host)?;
    let env = |name: &str| host.var(name);
    let EnvironmentLookup::Found { environment } =
        resolve_environment_selector(&model_ctx(&db, &env), name).ok()?
    else {
        return not_found(ctx, name);
    };
    let mut text = print_json(&json!({ "name": environment.name }))
        .stdout
        .to_string();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    std::fs::create_dir_all(Path::new(&path).parent()?).ok()?;
    std::fs::write(&path, text).ok()?;
    if json {
        return Some(print_json(&json!({
            "environment_id": environment.id,
            "environment_name": environment.name,
            "scope": if local { "local" } else { "global" },
            "active_environment_file": path,
        })));
    }
    let mut out = Printed::styled();
    out.success(&format!(
        "Set {} environment {}",
        if local { "local session" } else { "global" },
        accent(&environment.name)
    ));
    if local {
        out.hint(&format!(
            "Session override is active for this terminal. Global environment remains {}.",
            theme().style(Token::Muted, "unchanged")
        ));
    }
    Some(out)
}
