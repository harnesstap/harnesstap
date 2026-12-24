//! `executeProjectUse` (`src/services/project-config-use.ts`): a profile of the project's `apm.yml`
//! becomes the active profile. The sidecar runs it with no prompts, no pull and conflicts
//! replaced ([`execute`]); the CLI says what it asks and pulls ([`ProjectUse`]).
//!
//! Every refusal that needs no write comes first; the original imports the project's environments
//! before some of them.

use std::path::Path;

use apm_import_rs::project_plugin::resolve_expected_plugin_name;
use apm_rs::executable_trust as trust;
use apm_rs::project_config::{
    ProfileSource, ProjectConfig, ProjectProfileEntry, ResolvedProjectConfig, find_project_config,
    get_profile_entry, resolve_profile_environment,
};
use db_rs::paths::{harnesstap_dir, posix_join};
use fs_layer_rs::profile_apply_lock::ProfileApplyLock;
use models_rs::environment as env_model;
use models_rs::resource::{ConflictPolicy, UpsertResourceInput, UpsertResult, upsert_resource};
use plugin_model_rs::profile::is_profile_plugin;
use plugin_model_rs::resolve::{ParsedPluginSelector, parse_plugin_selector};
use plugin_model_rs::{
    CreatePluginInput, Plugin, add_resource_to_plugin, create_plugin, list_plugin_versions,
    list_plugins, resolve_plugin_selector,
};
use serde_json::{Map, Value, json};
use serializers_rs::global_profile_drift::load_global_drift;
use serializers_rs::materialize::ConflictPolicy as ApplyPolicy;
use serializers_rs::profile_apply::{
    CLEARED_GLOBAL_PROFILE_NAME, ProfileApply, ProfileApplyOptions, clear_global_profile_apply,
    dry_run_profile,
};

use crate::switch::{apply_error, cwd, lock_error, replace_options, use_unlocked};
use crate::{Ctx, environments, host_pins, stash};

type Done<T> = Result<T, String>;

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Decides what becomes of the unsaved changes of the active profile before `target` replaces it.
/// `false`: stop.
pub type BeforeSwitch<'a> = &'a mut dyn FnMut(&models_rs::Ctx, &str) -> Result<bool, String>;
/// What to do with files changed outside HarnessTap.
pub type OnConflict<'a> = &'a mut dyn FnMut(&[String]) -> ApplyPolicy;
/// Says yes or no to plugins that would be installed.
pub type Agree<'a> = &'a mut dyn FnMut(&[host_pins::Missing]) -> bool;
/// Brings a published profile into the library: the id of its plugin.
pub type Pull<'a> = &'a mut dyn FnMut(&models_rs::Ctx, &str) -> Result<String, String>;

/// How a project's profile is applied.
pub struct ProjectUse<'a> {
    pub harness: Option<&'a str>,
    pub dry_run: bool,
    /// Apply even when the profile is already active and in sync.
    pub force: bool,
    pub policy: ApplyPolicy,
    /// `None`: unsaved changes stop the run.
    pub before_switch: Option<BeforeSwitch<'a>>,
    /// `None`: `policy` decides.
    pub on_conflict: Option<OnConflict<'a>>,
    /// Whether the plugins the profile takes from marketplaces and repositories, and that the
    /// library does not hold, are installed. `None`: they are.
    pub agree: Option<Agree<'a>>,
    /// `None`: a profile the library does not hold is refused.
    pub pull: Option<Pull<'a>>,
}

/// `ProjectUseResult`, for the sidecar.
pub(crate) fn execute(
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    profile: &str,
    project: &str,
    harness: Option<&str>,
) -> Done<Value> {
    let options = ProjectUse {
        harness,
        dry_run: false,
        force: false,
        policy: ApplyPolicy::Replace,
        before_switch: None,
        on_conflict: None,
        agree: None,
        pull: None,
    };
    execute_with(ctx, mctx, profile, project, options)
}

/// `ProjectUseResult`.
pub fn execute_with(
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    profile: &str,
    project: &str,
    use_options: ProjectUse,
) -> Done<Value> {
    let ProjectUse {
        harness,
        dry_run,
        force,
        policy,
        before_switch,
        on_conflict,
        agree,
        pull,
    } = use_options;
    if profile == CLEARED_GLOBAL_PROFILE_NAME {
        return leave_profile(ctx, mctx, harness, dry_run);
    }
    let resolved = find_project_config(Path::new(project))
        .map_err(|e| e.message)?
        .ok_or("No project config found. Run `ht config init` to create `apm.yml`.")?;
    let config = &resolved.config;
    let entry = get_profile_entry(config, profile).map_err(|e| e.message)?;
    let environment = resolve_profile_environment(config, entry);
    let expected = resolve_expected_plugin_name(mctx, &resolved, entry).map_err(|e| e.message)?;
    let mut held = match entry.source {
        ProfileSource::Inline => None,
        ProfileSource::Catalog | ProfileSource::Local => {
            library_plugin(mctx, entry.selector.as_deref().unwrap_or_default())?
        }
    };
    let cwd = cwd();

    let drift = load_global_drift(mctx, harness, &cwd, &mut Vec::new()).map_err(apply_error)?;
    let head = |skipped: bool, plugin: &str| {
        let mut out = Map::new();
        out.insert("skipped".to_owned(), json!(skipped));
        out.insert("profile_key".to_owned(), json!(profile));
        out.insert("plugin_name".to_owned(), json!(plugin));
        if let Some(name) = environment {
            out.insert("environment_name".to_owned(), json!(name));
        }
        out
    };
    // The active profile is recorded by name: another version of it is not the one asked for.
    let same_plugin = entry.source == ProfileSource::Inline
        || match (
            &held,
            resolve_plugin_selector(mctx, &expected).map_err(text)?,
        ) {
            (Some(held), Some(active)) => held.id == active.id,
            _ => false,
        };
    if !force
        && same_plugin
        && drift.active_profile.as_deref() == Some(&expected)
        && environments::global_active_name(ctx).as_deref() == environment
        && !drift.has_drift
        && (drift.stack_in_sync || drift.applied)
    {
        return Ok(Value::Object(head(true, &expected)));
    }

    let mut options = ProfileApplyOptions {
        conflict_policy: policy,
        plan_plugin_folders: dry_run,
        ..replace_options(harness, false, &cwd)
    };
    let answer = |run: ProfileApply| {
        let mut out = head(false, &expected);
        if let Value::Object(applied) = run.to_value(dry_run) {
            out.extend(applied);
        }
        Ok(Value::Object(out))
    };
    let table = match entry.source {
        ProfileSource::Inline => Some(inline_table(config, entry)?),
        ProfileSource::Catalog | ProfileSource::Local => {
            let selector = entry.selector.as_deref().unwrap_or_default();
            if held.is_none()
                && !dry_run
                && entry.source == ProfileSource::Catalog
                && let Some(pull) = pull
            {
                let id = pull(mctx, selector)?;
                held = resolve_plugin_selector(mctx, &id).map_err(text)?;
            }
            check_library_profile(held.as_ref(), entry)?;
            None
        }
    };
    // The very plugin that was checked, not the newest one of that name.
    let target = held.as_ref().map_or(expected.as_str(), |plugin| &plugin.id);
    if let Some(name) = environment
        && !config.environments.iter().any(|e| e.name == name)
        && env_model::get_environment_by_name(mctx, name)
            .map_err(text)?
            .is_none()
    {
        return Err(format!("Environment not found: {name}"));
    }
    let import = || -> Done<()> {
        import_environments(mctx, config)?;
        match table {
            Some(table) => import_inline_plugin(mctx, &expected, table),
            None => Ok(()),
        }
    };
    // What the apply would do, the project's own plugin and environments imported for that time
    // only: nothing stays in the library until the answer is yes.
    let plan = |options: &ProfileApplyOptions| -> Done<ProfileApply> {
        let _undone = mctx.db.conn.unchecked_transaction().map_err(text)?;
        import()?;
        let mode = if dry_run {
            host_pins::Mode::Plan
        } else {
            host_pins::Mode::Install
        };
        if let Some(plugin) = resolve_plugin_selector(mctx, target).map_err(text)? {
            host_pins::prepare(ctx, mctx, &plugin.id, mode).map_err(|e| e.message().to_owned())?;
        }
        let mut warnings = Vec::new();
        let run = dry_run_profile(mctx, target, options, &mut warnings);
        if dry_run {
            for warning in &warnings {
                eprintln!("{warning}");
            }
        }
        run.map_err(apply_error)
    };
    if dry_run {
        return answer(plan(&options)?);
    }
    {
        // The project's own plugin is there for that time only.
        let undone = match table {
            Some(_) => Some(mctx.db.conn.unchecked_transaction().map_err(text)?),
            None => None,
        };
        if undone.is_some() {
            import()?;
        }
        if let Some(plugin) = resolve_plugin_selector(mctx, target).map_err(text)? {
            let mut yes = |_: &[host_pins::Missing]| true;
            let agree = agree.unwrap_or(&mut yes);
            host_pins::prepare_agreed(ctx, mctx, &plugin.id, agree)
                .map_err(|e| e.message().to_owned())?;
        }
    }
    let go_on = match before_switch {
        Some(before_switch) => before_switch(mctx, &expected)?,
        None => {
            drift.active_profile.is_none()
                || drift.active_profile.as_deref() == Some(&expected)
                || drift.changes.iter().all(|c| is_host_plugin_view(&c.path))
        }
    };
    if !go_on {
        return Err("Profile switch cancelled.".to_owned());
    }

    let _lock = ProfileApplyLock::acquire(ctx.env).map_err(lock_error)?;
    if on_conflict.is_some() || policy == ApplyPolicy::Cancel {
        let planned = plan(&ProfileApplyOptions {
            conflict_policy: ApplyPolicy::Cancel,
            plan_plugin_folders: true,
            ..options
        })?;
        if !planned.conflicts.is_empty() {
            if let Some(on_conflict) = on_conflict {
                options.conflict_policy = on_conflict(&planned.conflicts);
            }
            if options.conflict_policy == ApplyPolicy::Cancel {
                return answer(ProfileApply {
                    cancelled: true,
                    written_files: Vec::new(),
                    ..planned
                });
            }
        }
    }
    let tx = mctx.db.conn.unchecked_transaction().map_err(text)?;
    import()?;
    tx.commit().map_err(text)?;
    // The environment is made active only once the apply can no longer be cancelled.
    if let Some(name) = environment {
        environments::write_active(ctx, name)
            .ok_or("active-environment.json could not be written")?;
    }
    answer(use_unlocked(ctx, mctx, target, &options)?)
}

/// The built-in `empty` profile: what the active profile does not hold goes to the stash, then the
/// files HarnessTap applied are taken away. Nothing to stash is no reason to stop.
fn leave_profile(
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    harness: Option<&str>,
    dry_run: bool,
) -> Done<Value> {
    let cwd = cwd();
    let options = replace_options(harness, false, &cwd);
    // What it refuses comes before the stash takes any file away.
    let planned =
        clear_global_profile_apply(mctx, &options, true, &mut Vec::new()).map_err(apply_error)?;
    let stashed = match stash::push(ctx, harness, dry_run) {
        Ok(stashed) => Some(stashed["entry"].clone()),
        Err(stash::Failure::Refused(_)) => None,
        Err(stash::Failure::Failed(message)) => return Err(message),
    };
    let cleared = if dry_run {
        planned
    } else {
        let _lock = ProfileApplyLock::acquire(ctx.env).map_err(lock_error)?;
        let mut warnings = Vec::new();
        let cleared = clear_global_profile_apply(mctx, &options, false, &mut warnings);
        for warning in &warnings {
            eprintln!("{warning}");
        }
        let cleared = cleared.map_err(apply_error)?;
        let path = posix_join(&[&harnesstap_dir(ctx.env), "active-profile.json"]);
        match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
            _ => {}
        }
        cleared
    };
    let mut out = Map::new();
    out.insert("skipped".to_owned(), json!(false));
    let key = stashed.as_ref().map(|entry| entry["profile_name"].clone());
    out.insert("profile_key".to_owned(), key.unwrap_or(json!("empty")));
    out.insert("plugin_name".to_owned(), json!(CLEARED_GLOBAL_PROFILE_NAME));
    out.insert("stashed".to_owned(), json!(stashed.is_some()));
    if let Some(entry) = &stashed {
        out.insert("stash_id".to_owned(), entry["id"].clone());
    }
    if let Value::Object(cleared) = cleared.to_value() {
        out.extend(cleared);
    }
    Ok(Value::Object(out))
}

/// `isHostPluginViewPath`: a file inside `.claude/plugins/cache/<market>/<name>/<version>/`.
pub fn is_host_plugin_view(path: &str) -> bool {
    path.strip_prefix(".claude/plugins/cache/")
        .is_some_and(|rest| {
            let mut parts = rest.splitn(4, '/');
            parts.by_ref().take(3).filter(|p| !p.is_empty()).count() == 3 && parts.next().is_some()
        })
}

fn not_a_profile(plugin: &str, entry: &ProjectProfileEntry) -> String {
    format!(
        "Plugin \"{plugin}\" is not tagged as a profile ({} profile {})",
        entry.source.as_str(),
        entry.name
    )
}

/// The plugin of the library `selector` names. A published one matches by its catalog and, when
/// the selector pins one, its version; else its newest version.
fn library_plugin(mctx: &models_rs::Ctx, selector: &str) -> Done<Option<Plugin>> {
    let Ok(ParsedPluginSelector::Published {
        org,
        catalog,
        name,
        version,
    }) = parse_plugin_selector(selector)
    else {
        return resolve_plugin_selector(mctx, selector).map_err(text);
    };
    let locator = format!("{org}/{catalog}/{name}");
    let mut found: Vec<Plugin> = list_plugins(mctx)
        .map_err(text)?
        .into_iter()
        .filter(|p| {
            p.origin_locator.as_deref() == Some(&locator)
                || (p.org_slug == org && p.catalog_slug == catalog && p.name == name)
        })
        .collect();
    if let Some(version) = version {
        return Ok(found.into_iter().find(|p| p.version == version));
    }
    let Some(first) = found.first() else {
        return Ok(None);
    };
    let versions = list_plugin_versions(mctx, &first.name).map_err(text)?;
    found.sort_by_key(|p| {
        versions
            .iter()
            .position(|v| *v == p.version)
            .unwrap_or(usize::MAX)
    });
    Ok(found.into_iter().next())
}

/// `resolveProjectProfilePluginName` for a profile that names a plugin of the library.
fn check_library_profile(held: Option<&Plugin>, entry: &ProjectProfileEntry) -> Done<()> {
    let selector = entry.selector.as_deref().unwrap_or_default();
    match held {
        Some(plugin) if is_profile_plugin(plugin) => Ok(()),
        Some(plugin) => Err(not_a_profile(&plugin.name, entry)),
        None if entry.source == ProfileSource::Catalog => Err(format!(
            "Profile plugin not found locally: {selector}. Re-run with pull enabled or install the plugin first."
        )),
        None => Err(format!("Profile plugin not found locally: {selector}")),
    }
}

/// Installs a profile of a catalog: the id of its plugin.
pub type PullProfile<'a> = dyn Fn(&str) -> Done<String> + 'a;

/// `resolveProjectProfilePluginName`: the plugin of a profile of `apm.yml`, an
/// inline one stored in the library. The id of the plugin where its name finds another one, such as
/// a newer version than the one the profile pins.
///
/// `pull` installs a profile of a catalog the library does not hold: the id of its plugin.
pub fn profile_plugin(
    mctx: &models_rs::Ctx,
    resolved: &ResolvedProjectConfig,
    entry: &ProjectProfileEntry,
    pull: Option<&PullProfile>,
) -> Done<String> {
    let name = resolve_expected_plugin_name(mctx, resolved, entry).map_err(|e| e.message)?;
    match entry.source {
        ProfileSource::Inline => {
            import_inline_plugin(mctx, &name, inline_table(&resolved.config, entry)?)?;
        }
        ProfileSource::Catalog | ProfileSource::Local => {
            let selector = entry.selector.as_deref().unwrap_or_default();
            let mut held = library_plugin(mctx, selector)?;
            if held.is_none()
                && entry.source == ProfileSource::Catalog
                && let Some(pull) = pull
            {
                held = resolve_plugin_selector(mctx, &pull(selector)?).map_err(text)?;
            }
            check_library_profile(held.as_ref(), entry)?;
            let named = resolve_plugin_selector(mctx, &name).map_err(text)?;
            if let Some(held) = held
                && named.is_none_or(|named| named.id != held.id)
            {
                return Ok(held.id);
            }
        }
    }
    Ok(name)
}

/// `findInlinePluginTable`, tagged as a profile.
fn inline_table<'a>(
    config: &'a ProjectConfig,
    entry: &ProjectProfileEntry,
) -> Done<&'a Map<String, Value>> {
    let key = entry.plugin.as_deref().unwrap_or_default();
    let table = config
        .plugins
        .iter()
        .find(|p| p.get("name").and_then(Value::as_str) == Some(key))
        .ok_or_else(|| format!("Inline profile references unknown plugin: {key}"))?;
    let tagged = table
        .get("tags")
        .and_then(Value::as_array)
        .is_some_and(|tags| tags.iter().any(|t| t == "profile"));
    if !tagged {
        return Err(not_a_profile(key, entry));
    }
    Ok(table)
}

/// `importProjectConfigEnvironments`: a key that is a secret reference is never stored as text.
pub fn import_environments(mctx: &models_rs::Ctx, config: &ProjectConfig) -> Done<()> {
    for environment in &config.environments {
        let name = &environment.name;
        let id = match env_model::get_environment_by_name(mctx, name).map_err(text)? {
            Some(existing) => existing.id,
            None => {
                let description = format!("imported environment {name}");
                env_model::create_environment(mctx, name, Some(&description))
                    .map_err(text)?
                    .id
            }
        };
        let refs = environment.secret_refs.as_deref().unwrap_or_default();
        for (key, value) in &environment.values {
            if !refs.iter().any(|(k, _)| k == key) {
                env_model::upsert_environment_env_var(mctx, &id, key, value).map_err(text)?;
            }
        }
        for (key, secret) in refs {
            env_model::add_secret_ref_to_environment(
                mctx,
                &id,
                key,
                &secret.provider,
                &secret.reference,
            )
            .map_err(text)?;
        }
    }
    Ok(())
}

/// `importInlinePluginTable`.
fn import_inline_plugin(mctx: &models_rs::Ctx, name: &str, table: &Map<String, Value>) -> Done<()> {
    let plugin = create_plugin(
        mctx,
        &CreatePluginInput {
            name: name.to_owned(),
            version: table
                .get("version")
                .and_then(Value::as_str)
                .map(str::to_owned),
            description: Some(field(table, "description", "")),
            tags: table
                .get("tags")
                .and_then(Value::as_array)
                .map(|tags| tags.iter().map(emit_rs::js::to_string).collect()),
            claude: table.get("claude").filter(|c| c.is_object()).cloned(),
            ..Default::default()
        },
    )
    .map_err(text)?;
    let resources = table.get("resources").and_then(Value::as_array);
    for raw in resources.into_iter().flatten().filter_map(Value::as_object) {
        let metadata = match (raw.get("metadata"), raw.get("metadata_json")) {
            (Some(metadata @ Value::Object(_)), _) => metadata.clone(),
            (_, Some(Value::String(json))) => serde_json::from_str(json).map_err(text)?,
            _ => json!({}),
        };
        let input = UpsertResourceInput {
            resource_type: field(raw, "type", ""),
            name: field(raw, "name", ""),
            namespace: field(raw, "namespace", ""),
            description: field(raw, "description", ""),
            content: field(raw, "content", ""),
            metadata,
            source: format!("project-inline:{name}"),
            origin_kind: field(raw, "origin_kind", "manual"),
            origin_ref: field(raw, "origin_ref", ""),
        };
        let id = match upsert_resource(mctx, &input, Some(ConflictPolicy::Overwrite), None)
            .map_err(text)?
        {
            UpsertResult::Created { resource }
            | UpsertResult::Unchanged { resource }
            | UpsertResult::Updated { resource } => resource.id,
            UpsertResult::Skipped { .. } => {
                return Err(format!(
                    "Failed to import inline resource: {}:{}",
                    input.resource_type, input.name
                ));
            }
        };
        add_resource_to_plugin(mctx, &plugin.id, &id, None).map_err(text)?;
    }
    Ok(())
}

/// `String(raw[key] ?? fallback)`.
fn field(raw: &Map<String, Value>, key: &str, fallback: &str) -> String {
    match raw.get(key) {
        None | Some(Value::Null) => fallback.to_owned(),
        Some(value) => emit_rs::js::to_string(value),
    }
}

/// `executableTrustFieldsFromProject`.
pub(crate) fn trust_fields(ctx: &Ctx, mctx: &models_rs::Ctx, project: &str) -> Done<Value> {
    let error = |e: trust::TrustError| match e {
        trust::TrustError::Thrown(m) | trust::TrustError::Model(m) => m,
        trust::TrustError::Policy(p) => p.message,
        trust::TrustError::Io(e) => e.to_string(),
        other => format!("The project's executable trust could not be read: {other:?}"),
    };
    let context =
        trust::build_executable_trust_context(project, &harnesstap_dir(ctx.env)).map_err(error)?;
    let mut reports = Vec::new();
    if context.opted_in {
        let lock = trust::read_lockfile(project).map_err(error)?;
        reports = trust::installed_trust_reports(&context, lock.as_ref(), Some(mctx), &cwd())
            .map_err(error)?;
    }
    let parked = reports
        .iter()
        .filter(|r| r.exec_status.as_str() == "gated_pending_approval")
        .map(|r| json!({ "ref": r.package_ref, "types": r.gated_types }))
        .collect::<Vec<_>>();
    let statuses = reports
        .iter()
        .map(|r| (r.name.clone(), json!(r.exec_status.as_str())))
        .collect::<Map<_, _>>();
    Ok(json!({
        "optedIn": context.opted_in,
        "warnings": context.warnings,
        "parked": parked,
        "execStatuses": statuses,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Home;

    #[test]
    fn the_empty_profile_stashes_what_is_loose_and_clears_the_active_one() {
        let home = Home::new("project-use-empty");
        home.profile("01HZZZZZZZZZZZZZZZZZZZZZZA", "work", true);
        let skill = ".claude/skills/mine/SKILL.md";
        let text = "---\nname: mine\ndescription: d\n---\ntext\n";
        home.write(skill, text);
        let leave = || {
            home.with(&Default::default(), |ctx| {
                let db = crate::boot::open_library(ctx.env).unwrap();
                let mctx = crate::boot::model(&db, ctx.env);
                execute(ctx, &mctx, "empty", "/no-such-project", None)
            })
        };
        assert!(leave().is_err(), "set up for no harness");
        assert_eq!(
            home.read(skill).as_deref(),
            Some(text),
            "nothing was stashed"
        );
        home.sql(
            r#"INSERT INTO harness_preferences (scope, registered_harnesses, updated_at)
               VALUES ('default', '["claude-code"]', 'now');"#,
        );
        let first = leave().unwrap();
        assert_eq!(first["stashed"], true, "{first}");
        assert_eq!(first["profile_key"], "work");
        assert_eq!(first["plugin_name"], "empty");
        assert_eq!(home.read(skill), None);
        assert_eq!(home.read(".harnesstap/active-profile.json"), None);
        let stash = home.read(".harnesstap/profile-stash.json").unwrap();
        assert!(stash.contains(skill), "{stash}");
        // No active profile any more: nothing to stash, and still an answer.
        let again = leave().unwrap();
        assert_eq!(again["stashed"], false);
        assert_eq!(again["profile_key"], "empty");
        assert!(again.get("stash_id").is_none());
    }
}
