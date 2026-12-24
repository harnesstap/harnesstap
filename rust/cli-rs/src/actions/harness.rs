//! `harness list`, `set`, `status`, `sync`, `project set` and `project status`
//! (`src/cli/commands/harness.ts`). Prompts and a
//! project to move to its git origin hand back to the original too.

use db_rs::connection::Db;
use db_rs::paths::{harnesstap_dir, posix_resolve};
use harness_rs::project_identity::{
    Identity, ensure_project_for_root, find_project_for_root, resolve_project_identity,
};
use harness_rs::{SelectionInput, parse_harness_list, resolve_harness_selection};
use models_rs::harness::{
    ProjectHarnessInput, get_harness_preference, get_project_harness_config,
    set_harness_preference, set_project_harness_config,
};
use models_rs::{Ctx, SystemClock, UlidIds};
use serde_json::{Map, Value, json};

use super::table::render_table;
use super::{Format, Printed, Shown, fail, output_format, print_json, theme, thrown, uncolored};
use crate::Host;
use crate::commander::ActionCall;
use serializers_rs::harness_union_sync::{SyncError, SyncRequest, sync_configured};
use ui_rs::{Token, icons, render_panel};

/// `DEDICATED_SERIALIZER_PLATFORM_IDS` (`src/services/platform-serializers.ts`).
pub(super) const NATIVE_HARNESS_IDS: [&str; 12] = [
    "claude-code",
    "cursor",
    "codex",
    "goose",
    "opencode",
    "github-copilot",
    "copilot-cli",
    "gemini-cli",
    "grok-build",
    "deepseek-harness",
    "muse-code",
    "minimax-code",
];

/// `ui.success("<what> → <accented harnesses>")`.
fn success(what: &str, registered: &[String]) -> Printed {
    let mut out = Printed::styled();
    out.success(&format!(
        "{what} {} {}",
        icons::HINT,
        theme().style(Token::Accent, &registered.join(", "))
    ));
    out
}

/// `ui.dim`.
fn dim(message: &str) -> Printed {
    let mut out = Printed::styled();
    out.info(message);
    out
}

/// `ui.panel`.
fn panel(title: &[&str], rows: &[(&str, &str)]) -> Printed {
    let mut out = Printed::styled();
    out.log(&render_panel(&theme(), title, rows));
    out
}

fn opt<'a>(opts: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    opts.get(key).and_then(Value::as_str)
}

/// `getDb` + `initializeSchema`. `None` when either fails: the original's message is
/// the driver's own.
pub(super) fn open(host: &dyn Host) -> Option<Db> {
    let env = |name: &str| host.var(name);
    let db = db_rs::connection::open(&env).ok()?;
    db_rs::schema::initialize_schema(&db.conn, Default::default()).ok()?;
    Some(db)
}

pub(super) fn ctx<'a>(db: &'a Db, env: &'a dyn db_rs::paths::Env) -> Ctx<'a> {
    Ctx {
        db,
        env,
        clock: &SystemClock,
        ids: &UlidIds,
    }
}

/// `harness list`. A human table on a TTY is sized to the terminal: the original prints it.
pub(super) fn list(call: &ActionCall) -> Option<Printed> {
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => return Some(printed),
    };
    let supported = call
        .opts()
        .get("supported")
        .is_some_and(|v| v == &json!(true));
    let platforms: Vec<_> = platforms_rs::get_all_platforms()
        .iter()
        .filter(|p| !supported || NATIVE_HARNESS_IDS.contains(&p.id))
        .collect();
    if let Format::Json = format {
        let items: Vec<Value> = platforms
            .iter()
            .map(|p| {
                let mut supports = p.supports.to_vec();
                supports.sort_unstable();
                json!({ "id": p.id, "name": p.name, "supports": supports })
            })
            .collect();
        return Some(print_json(&Value::Array(items)));
    }
    let rows: Vec<[String; 3]> = platforms
        .iter()
        .map(|p| [p.id.to_owned(), p.name.to_owned(), p.supports.join(", ")])
        .collect();
    let mut out = Printed::styled();
    out.stdout.push_str(&render_table(
        [("ID", 20), ("NAME", 20), ("SUPPORTS", 40)],
        &rows,
        Some(&format!("{} harnesses", platforms.len())),
        "No harnesses found.",
    ));
    Some(out)
}

/// The harnesses that can be registered: slug and name.
pub(super) fn native() -> Vec<(&'static str, &'static str)> {
    let platforms = platforms_rs::get_all_platforms();
    let native = platforms
        .iter()
        .filter(|p| NATIVE_HARNESS_IDS.contains(&p.id));
    native.map(|p| (p.id, p.name)).collect()
}

/// `shouldUseWizard` for `harness set` and `harness project set`.
fn prompts(call: &ActionCall, cli: &super::Ctx) -> bool {
    let given = |name: &str| opt(call.opts(), name).is_some_and(|v| !v.is_empty());
    let interactive = call
        .opts()
        .get("interactive")
        .is_some_and(emit_rs::js::truthy);
    (interactive || !["harnesses", "main", "aliases"].into_iter().any(given))
        && super::resource::wizard(cli, false)
}

/// `harness set`. Hands back when the wizard prompts or when its success would not be printed.
pub(super) fn set(call: &ActionCall, cli: &super::Ctx) -> Option<Printed> {
    let host = cli.host;
    if prompts(call, cli) || !cli.answers(uncolored()) {
        return None;
    }
    let db = open(host)?;
    let env = |name: &str| host.var(name);
    let ctx = ctx(&db, &env);
    let opts = call.opts();
    let harnesses = parse_harness_list(opt(opts, "harnesses"));
    let aliases = parse_harness_list(opt(opts, "aliases"));
    let current = get_harness_preference(&ctx).ok()?;
    let selection = resolve_harness_selection(&SelectionInput {
        harnesses: harnesses.as_deref(),
        main: opt(opts, "main"),
        aliases: aliases.as_deref(),
        current: current.as_ref().map(|c| c.registered_harnesses.as_slice()),
        detected: &[],
    });
    let registered = match selection {
        Ok(registered) => registered,
        Err(message) => return Some(thrown(&message)),
    };
    let saved = set_harness_preference(&ctx, &registered).ok()?;
    Some(success(
        "Set harness preference",
        &saved.registered_harnesses,
    ))
}

/// The format, or the error to print once the database is open (the original opens it
/// first). `None` when a success would not be printed.
fn checked_format(call: &ActionCall, shown: Shown) -> Option<Result<Format, Printed>> {
    let format = output_format(call);
    match &format {
        Ok(f) if !shown(0, matches!(f, Format::Human) && uncolored()) => None,
        _ => Some(format),
    }
}

/// `harness status`.
pub(super) fn status(call: &ActionCall, host: &dyn Host, shown: Shown) -> Option<Printed> {
    let format = checked_format(call, shown)?;
    let db = open(host)?;
    let format = match format {
        Ok(format) => format,
        Err(printed) => return Some(printed),
    };
    let env = |name: &str| host.var(name);
    let preference = get_harness_preference(&ctx(&db, &env)).ok()?;
    if let Format::Json = format {
        let value = match &preference {
            Some(p) => serde_json::to_value(p).ok()?,
            None => json!({ "registered_harnesses": [] }),
        };
        return Some(print_json(&value));
    }
    let Some(preference) = preference else {
        return Some(dim("No harness preference configured."));
    };
    let registered = preference.registered_harnesses.join(", ");
    let resources = settings_rs::load_settings(&harnesstap_dir(&env)).plugin_resources;
    Some(panel(
        &["HARNESS"],
        &[
            ("Registered", or_none(&registered)),
            ("Plugin resources", &resources),
        ],
    ))
}

/// `formatCount`.
fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

/// `harness sync`. Every hold is decided before the first write.
pub(super) fn sync(call: &ActionCall, cli: &super::Ctx) -> Option<Printed> {
    let host = cli.host;
    let format = checked_format(call, cli.shown)?;
    let opts = call.opts();
    let given = |key: &str| opt(opts, key).filter(|v| !v.is_empty());
    let mode = given("pluginResources");
    let refused = match (&format, mode) {
        (Err(_), _) => None,
        (Ok(_), Some(mode)) if !settings_rs::is_plugin_resource_mode(&json!(mode)) => Some(thrown(
            &format!("Invalid plugin resource mode: {mode}. Use symlink, copy, or clone."),
        )),
        _ => None,
    };
    let cwd = host.cwd()?;
    let identity = given("project")
        .filter(|_| format.is_ok() && refused.is_none())
        .map(|p| resolve_project_identity(&cwd, &posix_resolve(&cwd, p)));
    let db = open(host)?;
    let format = match format {
        Ok(format) => format,
        Err(printed) => return Some(printed),
    };
    if refused.is_some() {
        return refused;
    }
    let env = |name: &str| host.var(name);
    let dry_run = opts.get("dryRun").is_some_and(emit_rs::js::truthy);
    let mut stderr = Vec::new();
    let answer = sync_configured(
        &ctx(&db, &env),
        &SyncRequest {
            project: identity.as_ref(),
            dry_run,
            plugin_resource_mode: mode,
            cwd: &cwd,
        },
        &mut stderr,
    );
    // Printed while the sync ran, so before its answer.
    let mut before = super::Stream::default();
    if !stderr.is_empty() {
        before.push_str(&format!("{}\n", stderr.join("\n")));
    }
    let mut out = match (&answer, format) {
        (Err(SyncError::Held), _) => return None,
        (Err(e), _) => fail(e.message(), &["ht harness set --harnesses <slugs>"]),
        (Ok(payload), Format::Json) => print_json(payload),
        (Ok(payload), Format::Human) => sync_summary(payload, dry_run),
    };
    if !before.is_empty() {
        before.push_str(&out.stderr);
        out.stderr = before;
    }
    Some(out)
}

/// What a sync prints for people.
fn sync_summary(payload: &Value, dry_run: bool) -> Printed {
    let list = |value: &Value| {
        let items = value.as_array().into_iter().flatten();
        items
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let size = |key: &str| payload[key].as_array().map_or(0, Vec::len);
    let mut out = Printed::styled();
    out.success(&format!(
        "{} {} {} {}",
        if dry_run { "Would sync" } else { "Synced" },
        list(&payload["platforms_synced"]),
        icons::HINT,
        count(
            payload["files_written"].as_u64().unwrap_or(0) as usize,
            "file"
        ),
    ));
    if size("conflicts") > 0 {
        out.info(&format!(
            "{} resolved with last-write (newest on-disk copy)",
            count(size("conflicts"), "conflict")
        ));
    }
    for warning in payload["surface_warnings"].as_array().into_iter().flatten() {
        let text = |key: &str| warning[key].as_str().unwrap_or_default();
        out.warn(&format!(
            "{} surface {} is not rematerialized to {}: {}",
            text("harness"),
            text("path"),
            list(&warning["alias_harnesses"]),
            text("message"),
        ));
    }
    out
}

fn or_none(value: &str) -> &str {
    if value.is_empty() { "(none)" } else { value }
}

/// `resolve(opts.project)` and its identity.
fn project_identity(call: &ActionCall, host: &dyn Host) -> Option<(String, Identity)> {
    let cwd = host.cwd()?;
    let root = posix_resolve(&cwd, opt(call.opts(), "project").unwrap_or("."));
    let identity = resolve_project_identity(&cwd, &root);
    Some((root, identity))
}

/// `harness project set`.
pub(super) fn project_set(call: &ActionCall, cli: &super::Ctx) -> Option<Printed> {
    let host = cli.host;
    if prompts(call, cli) || !cli.answers(uncolored()) {
        return None;
    }
    let (root, identity) = project_identity(call, host)?;
    let db = open(host)?;
    let env = |name: &str| host.var(name);
    let ctx = ctx(&db, &env);
    let project = ensure_project_for_root(&ctx, &identity)?.ok()?;
    let opts = call.opts();
    let harnesses = parse_harness_list(opt(opts, "harnesses"));
    let aliases = parse_harness_list(opt(opts, "aliases"));
    let current = get_project_harness_config(&ctx, &project.id).ok()?;
    let detected: Vec<String> = harness_rs::scanner::detect_platforms(&root)
        .into_iter()
        .map(str::to_owned)
        .collect();
    let selection = resolve_harness_selection(&SelectionInput {
        harnesses: harnesses.as_deref(),
        main: opt(opts, "main"),
        aliases: aliases.as_deref(),
        current: current.as_ref().map(|c| c.registered_harnesses.as_slice()),
        detected: &detected,
    });
    let registered = match selection {
        Ok(registered) => registered,
        Err(message) => return Some(thrown(&message)),
    };
    let strategy = opt(opts, "materializationStrategy")
        .filter(|s| !s.is_empty())
        .map(|s| {
            if s == "copy" {
                "copy"
            } else {
                "symlink-preferred"
            }
        });
    let saved = set_project_harness_config(
        &ctx,
        &ProjectHarnessInput {
            project_id: &project.id,
            registered_harnesses: &registered,
            materialization_strategy: strategy,
            cursor_skill_mode: None,
        },
    )
    .ok()?;
    Some(success(
        "Set project harness preference",
        &saved.registered_harnesses,
    ))
}

/// `harness project status`.
pub(super) fn project_status(call: &ActionCall, host: &dyn Host, shown: Shown) -> Option<Printed> {
    let format = checked_format(call, shown)?;
    let format = match format {
        Ok(format) => format,
        Err(printed) => {
            open(host)?;
            return Some(printed);
        }
    };
    let (_, identity) = project_identity(call, host)?;
    let db = open(host)?;
    let env = |name: &str| host.var(name);
    let ctx = ctx(&db, &env);
    let project = find_project_for_root(&ctx, &identity)?.ok()?;
    let config = match project {
        Some(p) => get_project_harness_config(&ctx, &p.id).ok()?,
        None => None,
    };
    if let Format::Json = format {
        let value = match &config {
            Some(c) => serde_json::to_value(c).ok()?,
            None => {
                json!({ "registered_harnesses": [], "materialization_strategy": "symlink-preferred" })
            }
        };
        return Some(print_json(&value));
    }
    let Some(config) = config else {
        return Some(dim("No project harness preference configured."));
    };
    let registered = config.registered_harnesses.join(", ");
    Some(panel(
        &["HARNESS", "project"],
        &[
            ("Registered", or_none(&registered)),
            ("Materialization", &config.materialization_strategy),
        ],
    ))
}
