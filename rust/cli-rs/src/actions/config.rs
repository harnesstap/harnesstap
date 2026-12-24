//! `config show`, `config validate` and `config init` (`src/cli/commands/config.ts`,
//! `services/config-command.ts`, `services/config-init.ts`, `project-config-write.ts`, and
//! the parts of `ensure-default-profile.ts`, `ensure-default-environment.ts`,
//! `active-profile.ts` and `environment-session.ts` that `config init` reaches).

use std::path::Path;

pub(crate) use apm_rs::project_config::faithful;
use apm_rs::project_config::{
    ProfileSource, ProjectConfig, ProjectProfileEntry, ResolvedProjectConfig, find_project_config,
    resolve_profile_environment, summary_json, validate_project_config,
};
use serde_json::{Value, json};

use super::mcp::{undriven, undriven_lines};
use super::prompt::{Asked, select};
use super::table::render_table;
use super::{Ctx, Format, Noted, Printed, opt_str, output_format, print_json, uncolored};
use crate::commander::ActionCall;

const MISSING_PROJECT_CONFIG_MESSAGE: &str =
    "No project config found. Run `ht config init` to create `apm.yml`.";
const PROJECT_CONFIG_EXISTS_MESSAGE: &str =
    "Project config already exists. Pass --force to overwrite, or edit `apm.yml` directly.";
const GLOBAL_DEFAULT_PROFILE_NAME: &str = "global default";
const LEGACY_DEFAULT_PROFILE_NAME: &str = "default";
const PROFILE_PLUGIN_TAG: &str = "profile";

enum Found {
    Config(Box<ResolvedProjectConfig>),
    Missing,
    Error(String),
}

/// `findProjectConfig(resolve(opts.project ?? process.cwd()))`; `None` when its error text is
/// one the port does not reproduce (YAML and TOML parser messages, file system errors).
fn find(call: &ActionCall, ctx: &Ctx<'_>) -> Option<Found> {
    let start = ctx.resolve(opt_str(call, "project").unwrap_or("."))?;
    match find_project_config(Path::new(&start)) {
        Ok(Some(config)) => Some(Found::Config(Box::new(config))),
        Ok(None) => Some(Found::Missing),
        Err(e) => faithful(&e).then_some(Found::Error(e.message)),
    }
}

fn path_str(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn json_error(value: Value) -> Printed {
    let mut printed = print_json(&value);
    printed.code = 1;
    printed
}

fn danger(message: &str) -> Printed {
    let mut printed = Printed::styled();
    printed.danger(message);
    printed.code = 1;
    printed
}

/// `use` (`handleUseCommand`): a profile of the project's `apm.yml` becomes the active one.
/// `--list` shows them.
pub(super) fn use_project(call: &ActionCall, ctx: &Ctx<'_>) -> Option<Printed> {
    let json = match output_format(call) {
        Ok(format) => matches!(format, Format::Json),
        Err(refused) => return Some(refused),
    };
    let flag = |key: &str| call.opts().get(key).is_some_and(emit_rs::js::truthy);
    let given = opt_str(call, "profile").filter(|p| !p.is_empty());
    if !flag("list") && given.is_some_and(|p| emit_rs::js::trim(p) == "empty") {
        return super::profile::use_in_project(call, ctx, "empty", false);
    }
    super::harness::open(ctx.host)?;
    let start = ctx.resolve(opt_str(call, "project").unwrap_or("."))?;
    let resolved = match find_project_config(Path::new(&start)) {
        Ok(Some(resolved)) => resolved,
        Ok(None) => return Some(danger(MISSING_PROJECT_CONFIG_MESSAGE)),
        Err(e) => return Some(danger(&undriven_lines(&e.message))),
    };
    let config = &resolved.config;
    if flag("list") {
        return Some(list_profiles(config, json));
    }
    let names: Vec<String> = config.profiles.iter().map(|p| p.name.clone()).collect();
    let asked;
    let key = match (given, names.as_slice()) {
        (Some(key), _) => key,
        (None, []) => return Some(danger("Project config has no profiles")),
        (None, [one]) => one,
        (None, _) if super::resource::wizard(ctx, json) && ctx.host.prompts() => {
            match select(ctx, "Which profile should be active?", &names) {
                Some(Asked::Answer(picked)) => {
                    asked = &names[picked];
                    asked
                }
                _ => return Some(super::prompt::left()),
            }
        }
        (None, _) => {
            return Some(danger(
                "multiple profiles configured; pass --profile <name>",
            ));
        }
    };
    super::profile::use_in_project(call, ctx, key, false)
}

/// The profiles of a project, as `config show` and `use --list` show them.
fn profile_rows(config: &ProjectConfig) -> Vec<[String; 5]> {
    let row = |entry: &ProjectProfileEntry| {
        let target = match entry.source {
            ProfileSource::Catalog | ProfileSource::Local => entry.selector.clone(),
            ProfileSource::Inline => entry.plugin.clone(),
        };
        let default = config.default_profile.as_deref() == Some(entry.name.as_str());
        [
            entry.name.clone(),
            entry.source.as_str().to_owned(),
            target.unwrap_or_default(),
            resolve_profile_environment(config, entry)
                .unwrap_or("")
                .to_owned(),
            if default { "*" } else { "" }.to_owned(),
        ]
    };
    config.profiles.iter().map(row).collect()
}

fn profile_table(rows: &[[String; 5]]) -> String {
    let rows: Vec<[String; 5]> = rows
        .iter()
        .map(|row| row.each_ref().map(|cell| undriven(cell)))
        .collect();
    let n = rows.len();
    render_table(
        [
            ("PROFILE", 16),
            ("SOURCE", 10),
            ("SELECTOR/PLUGIN", 24),
            ("ENVIRONMENT", 16),
            ("", 2),
        ],
        &rows,
        Some(&format!("{n} profile{}", if n == 1 { "" } else { "s" })),
        "",
    )
}

/// `listProjectProfiles`.
fn list_profiles(config: &ProjectConfig, json: bool) -> Printed {
    let rows = profile_rows(config);
    if json {
        let rows = rows
            .iter()
            .map(|[profile, source, target, environment, default]| {
                let mut row = json!({
                    "profile": profile, "source": source, "selector_or_plugin": target,
                });
                if !environment.is_empty() {
                    row["environment"] = json!(environment);
                }
                row["default"] = json!(default == "*");
                row
            });
        return print_json(&rows.collect());
    }
    let mut out = Printed::styled();
    if rows.is_empty() {
        out.muted("No profiles configured in project config.");
    } else {
        out.stdout.push_str(&profile_table(&rows));
    }
    out
}

/// `config show` (`handleConfigShowCommand`).
pub(super) fn show(call: &ActionCall, ctx: &Ctx<'_>) -> Option<Printed> {
    let format = match output_format(call) {
        Ok(f) => f,
        Err(printed) => return Some(printed),
    };
    let resolved = match (find(call, ctx)?, format) {
        (Found::Config(c), _) => c,
        (Found::Missing, Format::Json) => {
            return Some(json_error(
                json!({ "error": MISSING_PROJECT_CONFIG_MESSAGE }),
            ));
        }
        (Found::Error(m), Format::Json) => return Some(json_error(json!({ "error": m }))),
        (Found::Missing, Format::Human) => return Some(danger(MISSING_PROJECT_CONFIG_MESSAGE)),
        (Found::Error(m), Format::Human) => return Some(danger(&m)),
    };
    if let Format::Json = format {
        return Some(print_json(&summary_json(&resolved)));
    }

    let config = &resolved.config;
    let mut out = Printed::styled();
    for warning in &resolved.warnings {
        out.warn(warning);
    }
    out.kv("Config", &path_str(&resolved.config_path));
    out.kv("Root", &path_str(&resolved.root_path));
    for (key, value) in [
        ("Name", &config.apm_name),
        ("Version", &config.apm_version),
        ("Default profile", &config.default_profile),
        ("Default environment", &config.default_environment),
    ] {
        if let Some(v) = value.as_deref().filter(|v| !v.is_empty()) {
            out.kv(key, v);
        }
    }
    out.kv("Environments", &config.environments.len().to_string());
    out.kv("Inline plugins", &config.plugins.len().to_string());

    if config.profiles.is_empty() {
        out.info("No profiles configured.");
        return Some(out);
    }
    out.stdout.push_str(&profile_table(&profile_rows(config)));
    Some(out)
}

/// `config validate` (`handleConfigValidateCommand`).
pub(super) fn validate(call: &ActionCall, ctx: &Ctx<'_>) -> Option<Printed> {
    let format = match output_format(call) {
        Ok(f) => f,
        Err(printed) => return Some(printed),
    };
    let error = |message: &str| match format {
        Format::Json => json_error(json!({ "valid": false, "errors": [message] })),
        Format::Human => danger(message),
    };
    let resolved = match find(call, ctx)? {
        Found::Config(c) => c,
        Found::Missing => return Some(error(MISSING_PROJECT_CONFIG_MESSAGE)),
        Found::Error(m) => return Some(error(&m)),
    };
    let result = validate_project_config(&resolved.config);
    let code = u8::from(!result.valid);
    if let Format::Json = format {
        let mut printed = print_json(&json!({ "valid": result.valid, "errors": result.errors }));
        printed.code = code;
        return Some(printed);
    }
    let path = path_str(&resolved.config_path);
    let mut out = Printed::styled();
    if result.valid {
        out.success(&format!("Project config is valid ({path})."));
        return Some(out);
    }
    out.code = 1;
    out.danger(&format!("Project config validation failed ({path}):"));
    for error in &result.errors {
        out.log(&format!("  - {error}"));
    }
    Some(out)
}

/// `JSON.parse(readFileSync(path)).name` when it is a non-empty string. `None` holds: the
/// file nests too deep to read, or the name holds U+FFFD, which may stand for a lone surrogate.
pub(super) fn read_name_file(path: &str) -> Option<Option<String>> {
    let name = super::environment::read_active_name(path)?;
    if name.as_deref().is_some_and(|n| n.contains('\u{FFFD}')) {
        return None;
    }
    Some(name)
}

/// `migrateLegacyDefaultProfile`: the profile `default` gets its new name, in the pointer of the
/// active profile too.
pub(super) fn rename_legacy_profile(model: &models_rs::Ctx, home: &str) -> Result<(), String> {
    let pointer = "active-profile.json";
    if agent_rs::boot::rename_legacy_default_profile(model)?
        && read_name_file(&db_rs::paths::posix_join(&[home, pointer])).flatten()
            == Some(LEGACY_DEFAULT_PROFILE_NAME.to_owned())
    {
        write_name_file(home, pointer, GLOBAL_DEFAULT_PROFILE_NAME).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// `JSON.stringify({ name }, null, 2)` and a newline, after `mkdirSync(dir, { recursive })`.
pub(super) fn write_name_file(dir: &str, file: &str, name: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(
        db_rs::paths::posix_join(&[dir, file]),
        emit_rs::json::to_file_string(&json!({ "name": name })),
    )
}

/// What `writeFileSync(configPath)` throws, as Node words it; `None` when it should succeed,
/// `Some(None)` for any other error.
fn write_error(root: &str, config_path: &str) -> Option<Option<String>> {
    let node = |code: &str, text: &str| Some(Some(format!("{code}: {text}, open '{config_path}'")));
    match std::fs::metadata(root) {
        Ok(m) if m.is_dir() => {
            if std::fs::metadata(config_path).is_ok_and(|m| m.is_dir()) {
                return node("EISDIR", "illegal operation on a directory");
            }
            None
        }
        Ok(_) => node("ENOTDIR", "not a directory"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut dir = Path::new(root);
            while let Some(parent) = dir.parent() {
                dir = parent;
                if let Ok(m) = std::fs::metadata(dir) {
                    return if m.is_dir() {
                        node("ENOENT", "no such file or directory")
                    } else {
                        node("ENOTDIR", "not a directory")
                    };
                }
            }
            Some(None)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotADirectory => {
            node("ENOTDIR", "not a directory")
        }
        Err(_) => Some(None),
    }
}

/// `config init` (`handleConfigInitCommand` and `executeConfigInit`). The outcome is worked
/// out from what is on disk before anything is written; the writes then happen in the
/// original's order, and only when that outcome is printed here.
pub(super) fn init(call: &ActionCall, ctx: &Ctx<'_>) -> Option<Printed> {
    let format = match output_format(call) {
        Ok(f) => f,
        Err(printed) => return Some(printed),
    };
    let opts = call.opts();
    let force = opts.get("force").is_some_and(emit_rs::js::truthy);
    let overrides: Vec<String> = match opts.get("profile") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    };
    let default_override = opt_str(call, "default").filter(|d| !d.is_empty());

    // shouldUseWizard.
    let missing = overrides.is_empty() || default_override.is_none();
    if missing && super::resource::wizard(ctx, opt_str(call, "format") == Some("json")) {
        return None;
    }

    let themed = matches!(format, Format::Human) && uncolored();
    let report = |result: Result<(String, String, Vec<String>), String>| match (result, &format) {
        (Ok((path, default, names)), Format::Json) => print_json(&json!({
            "config_path": path,
            "default_profile": default,
            "profiles": names,
        })),
        (Ok((path, default, names)), Format::Human) => {
            let mut out = Printed::styled();
            out.success(&format!("Created project config at {path}."));
            out.kv("Default profile", &default);
            out.kv("Profiles", &names.join(", "));
            out.hint("Run `ht config show` to inspect or `ht use` to switch profiles.");
            out
        }
        (Err(m), Format::Json) => json_error(json!({ "error": m })),
        (Err(m), Format::Human) if m == PROJECT_CONFIG_EXISTS_MESSAGE => {
            let mut out = Printed::styled();
            out.warn(&m);
            out.code = 1;
            out
        }
        (Err(m), Format::Human) => danger(&m),
    };

    // getDb on a missing database creates it, and the first query finds no table.
    let db_path = db_rs::paths::db_path(ctx);
    if !Path::new(&db_path).exists() {
        if !ctx.answers(themed) {
            return None;
        }
        let db = db_rs::connection::open(ctx).noted()?;
        let error = plugin_model_rs::list_plugins(&models_ctx(&db, ctx)).err()?;
        return Some(report(Err(error)));
    }
    let db = db_rs::connection::open(ctx).noted()?;
    let mctx = models_ctx(&db, ctx);
    rename_legacy_profile(&mctx, &db_rs::paths::harnesstap_dir(ctx)).noted()?;
    let plugins = match plugin_model_rs::list_plugins(&mctx) {
        Ok(p) => p,
        Err(e) => return ctx.answers(themed).then(|| report(Err(e))),
    };
    let is_profile = |p: &plugin_model_rs::Plugin| p.tags.iter().any(|t| t == PROFILE_PLUGIN_TAG);
    let mut available: Vec<String> = plugins
        .iter()
        .filter(|p| is_profile(p))
        .map(|p| p.name.clone())
        .collect();
    let create_profile = available.is_empty();
    if create_profile {
        available.push(GLOBAL_DEFAULT_PROFILE_NAME.to_owned());
    }
    let home = db_rs::paths::harnesstap_dir(ctx);
    let profile_file = db_rs::paths::posix_join(&[&home, "active-profile.json"]);
    // getActiveProfileName: `empty` is no profile.
    let active_before = read_name_file(&profile_file)?.filter(|n| emit_rs::js::trim(n) != "empty");
    let set_active = create_profile && active_before.is_none();
    let active = if set_active {
        Some(GLOBAL_DEFAULT_PROFILE_NAME.to_owned())
    } else {
        active_before
    };
    let environments = models_rs::environment::list_environments(&mctx).noted()?;
    let create_environment = environments.is_empty();
    let environment_file = db_rs::paths::posix_join(&[&home, "active-environment.json"]);
    let set_active_environment = create_environment && read_name_file(&environment_file)?.is_none();

    let project = opt_str(call, "project").unwrap_or(".");
    let root = ctx.resolve(project)?;
    let config_path = db_rs::paths::posix_join(&[&root, apm_rs::manifest::APM_MANIFEST_FILENAME]);
    let result = (|| -> Result<(String, String, Vec<String>), String> {
        // resolveProfilePluginNames
        let names: Vec<String> = if overrides.is_empty() {
            available.clone()
        } else {
            let mut unique: Vec<String> = Vec::new();
            for name in &overrides {
                if !available.contains(name) {
                    return Err(format!(
                        "Unknown profile plugin: {name}. Create it with `ht profile create {name}` first."
                    ));
                }
                if !unique.contains(name) {
                    unique.push(name.clone());
                }
            }
            unique
        };
        if names.is_empty() {
            return Err("Select at least one profile plugin for project config.".to_owned());
        }
        // resolveDefaultProfileName
        let default = match default_override {
            Some(d) if !names.iter().any(|n| n == d) => {
                return Err(format!(
                    "Default profile \"{d}\" must be one of: {}",
                    names.join(", ")
                ));
            }
            Some(d) => d.to_owned(),
            None => match active.as_ref().filter(|a| names.contains(a)) {
                Some(a) => a.clone(),
                None => names[0].clone(),
            },
        };
        // writeStarterProjectConfig
        if std::fs::metadata(&config_path).is_ok() && !force {
            return Err(PROJECT_CONFIG_EXISTS_MESSAGE.to_owned());
        }
        match write_error(&root, &config_path) {
            Some(Some(message)) => Err(message),
            Some(None) => Err(format!("{config_path} cannot be written.")),
            None => Ok((config_path.clone(), default, names)),
        }
    })();

    if !ctx.answers(themed) {
        return None;
    }
    // A write the checks above did not foresee fails: the original runs and meets it again.
    if create_profile {
        let input = plugin_model_rs::CreatePluginInput {
            name: GLOBAL_DEFAULT_PROFILE_NAME.to_owned(),
            description: Some("Global default profile".to_owned()),
            version: Some("1.0.0".to_owned()),
            tags: Some(vec![PROFILE_PLUGIN_TAG.to_owned()]),
            ..Default::default()
        };
        // A plugin that already has the name becomes the profile, as it is.
        match plugins
            .iter()
            .find(|p| p.name == GLOBAL_DEFAULT_PROFILE_NAME)
        {
            Some(existing) => {
                let mut tags = existing.tags.clone();
                tags.push(PROFILE_PLUGIN_TAG.to_owned());
                plugin_model_rs::set_plugin_tags(&mctx, &existing.id, &tags).noted()?;
            }
            None => {
                plugin_model_rs::create_plugin(&mctx, &input).noted()?;
            }
        }
        if set_active {
            write_name_file(&home, "active-profile.json", GLOBAL_DEFAULT_PROFILE_NAME).noted()?;
        }
    }
    if create_environment {
        models_rs::environment::create_environment(&mctx, "default", Some("Default environment"))
            .noted()?;
        if set_active_environment {
            write_name_file(&home, "active-environment.json", "default").noted()?;
        }
    }
    if let Ok((_, default, names)) = &result {
        let config = ProjectConfig {
            default_profile: Some(default.clone()),
            profiles: names
                .iter()
                .map(|name| ProjectProfileEntry {
                    name: name.clone(),
                    source: ProfileSource::Local,
                    selector: Some(name.clone()),
                    plugin: None,
                    environment: None,
                })
                .collect(),
            apm_version: Some("1.0.0".to_owned()),
            ..ProjectConfig::default()
        };
        let text = apm_rs::manifest::format_apm_manifest(&config, &root);
        std::fs::write(&config_path, text).noted()?;
    }
    Some(report(result))
}

fn models_ctx<'a>(db: &'a db_rs::connection::Db, ctx: &'a Ctx<'_>) -> models_rs::Ctx<'a> {
    models_rs::Ctx {
        db,
        env: ctx,
        clock: &models_rs::SystemClock,
        ids: &models_rs::UlidIds,
    }
}
