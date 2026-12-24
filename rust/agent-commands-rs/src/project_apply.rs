//! `executeProjectApply` of `POST /v1/apply`: plugins of the library, or what the project's
//! `apm.yml` declares, written into a project.
//!
//! Every refusal comes before the first file is written, and then the library keeps no trace of
//! the run; neither does it after a dry run. Refused: packages of `dependencies.apm` and servers of
//! the MCP registry (nothing is fetched here), plugins of a marketplace or a git repository, and a
//! Claude plugin configuration for Claude Code.

use std::collections::HashMap;
use std::path::Path;

use agent_rs::boot::{model, open_library};
use agent_rs::switch::cwd;
use agent_rs::{Ctx, Response, project_use};
use apm_import_rs::git_import::{PluginSourceScanner, ScannedPluginSource};
use apm_import_rs::graph::{ApmGraphHost, FetchedApmGit};
use apm_import_rs::project_plugin::{
    ManifestApplyOptions, ProfilePullOptions, ProjectPluginHost, ResolvedMcpDependency,
    resolve_apply_selectors_from_project_manifest,
};
use apm_import_rs::{ApmError, Result as ApmResult};
use apm_rs::apply_gate::{
    ApplyPolicyInput, ExecutableTrustApplyResult, TrustGateInput, apply_executable_trust_gate,
    evaluate_apply_policy, overlapping_deployed_hashes,
};
use apm_rs::dependencies::{ParsedApmDependency, ParsedMcpDependency};
use apm_rs::deploy_gate::{DeployGateError, DeployGateOptions, gate_deploy_files};
use apm_rs::plugin_lookup::ModelLookup;
use apm_rs::policy::assert_policy_allows_apply;
use apm_rs::project_config::{ProjectProfileEntry, ResolvedProjectConfig, find_project_config};
use cli_rs::actions::apply_local::{
    declares_marketplaces, deployed, encoding, mcp_dependency_needs_registry, metadata_from_inline,
    owned_file,
};
use cli_rs::apply_resolve::{
    ApplyError, collect_plugin_pins_for_prepare, resolve_apply_harness_targets,
    resolve_apply_plugins, resolve_apply_root_selectors,
};
use db_rs::paths::{harnesstap_dir, posix_resolve};
use fs_layer_rs::capture::{
    CaptureInput, GeneratedFile, GeneratedPlatform, capture_managed_snapshot_state,
};
use fs_layer_rs::materialization_ownership::{
    OwnedFile, PlatformWriteResult, persist_written_materializations,
};
use fs_layer_rs::safe_removal::SafeFileRemovalOptions;
use harness_rs::project_identity::{
    Identity, ensure_project_for_root, find_project_for_root, move_pending,
    resolve_project_identity,
};
use lockfile_rs::{
    LockError, Lockfile, LockfileExtras, lock_is_usable, locked_versions_from,
    lockfile_from_resolution, read_lockfile, write_lockfile,
};
use models_rs::resource::Resource;
use plugin_model_rs::resolve_plugin_selector;
use serde_json::{Map, Value, json};
use serializers_rs::applier::{ApplyResult, GenerateFilesOptions, generate_files};
use serializers_rs::environment_cascade::resolve_environment_cascade_for_apply;
use serializers_rs::materialize::{
    ConflictPolicy, MaterializeOptions, claude_settings_only_json_parse_reads, materialize_files,
    plan_materialization_across_harnesses, remove_stale_project_deployed_files,
};
use serializers_rs::shared_emit_paths::skill_placements_from_paths;

use crate::apply::{Asked, refused};
use crate::catalogs::internal;
use crate::error;

const NO_PLUGINS: &str =
    "plugins must be a non-empty array of strings, or declare plugins in apm.yml.";
const NO_TARGETS: &str =
    "No harness targets configured. Declare targets: in apm.yml or pass --target / --harness.";

/// What `apm.yml` may ask for while its plugin is built: nothing here goes to the network.
struct Local;

fn not_yet(what: &str) -> ApmError {
    ApmError::new("Error", &format!("HarnessTap cannot do this yet: {what}"))
}

impl PluginSourceScanner for Local {
    fn is_plugin_install_root(&self, _: &str) -> bool {
        false
    }
    fn scan_plugin_source(&self, _: &models_rs::Ctx, _: &str) -> ApmResult<ScannedPluginSource> {
        Err(not_yet("reading a package of dependencies.apm"))
    }
}

impl ApmGraphHost for Local {
    fn fetch_git(
        &self,
        _: &ParsedApmDependency,
        _: &str,
        _: bool,
        _: Option<&Lockfile>,
    ) -> ApmResult<FetchedApmGit> {
        Err(not_yet("fetching the packages of dependencies.apm"))
    }
}

impl ProjectPluginHost for Local {
    fn resolve_mcp_dependencies(
        &self,
        deps: &[ParsedMcpDependency],
    ) -> ApmResult<Vec<ResolvedMcpDependency>> {
        if deps.iter().any(mcp_dependency_needs_registry) {
            return Err(not_yet("asking the MCP registry for a server of apm.yml"));
        }
        let resolved = |dep: &ParsedMcpDependency| ResolvedMcpDependency {
            name: dep.name.clone(),
            registry_id: dep.registry_id.clone(),
            metadata: metadata_from_inline(dep),
        };
        Ok(deps.iter().map(resolved).collect())
    }
    fn import_project_config_environments(
        &self,
        mctx: &models_rs::Ctx,
        config: &ResolvedProjectConfig,
    ) -> ApmResult<()> {
        project_use::import_environments(mctx, &config.config)
            .map_err(|message| ApmError::new("Error", &message))
    }
    fn resolve_project_profile_plugin_name(
        &self,
        mctx: &models_rs::Ctx,
        config: &ResolvedProjectConfig,
        entry: &ProjectProfileEntry,
        _: ProfilePullOptions,
    ) -> ApmResult<String> {
        project_use::profile_plugin(mctx, config, entry)
            .map_err(|message| ApmError::new("Error", &message))
    }
}

fn thrown(e: ApplyError) -> Response {
    match e {
        ApplyError::Thrown { message, .. } => refused(message),
        ApplyError::Held(message) => held(&message),
    }
}

/// An error of the ported services, whose holds say `Held: what`.
fn held(message: &str) -> Response {
    match message.strip_prefix("Held: ") {
        Some(what) => refused(format!("HarnessTap cannot do this yet: {what}")),
        None => refused(message),
    }
}

fn failed(e: impl std::fmt::Display) -> Response {
    held(&e.to_string())
}

fn unreadable() -> Response {
    internal("A generated file could not be read back")
}

/// `executableTrustResponseFields`, into `answer`.
fn add_trust(answer: &mut Value, trust: &ExecutableTrustApplyResult) {
    let parked = trust.parked.iter();
    let parked = parked.map(|(name, types)| json!({ "ref": name, "types": types }));
    let statuses = trust.exec_statuses.iter().filter(|_| trust.opted_in);
    answer["optedIn"] = json!(trust.opted_in);
    answer["warnings"] = json!(trust.warnings);
    answer["parked"] = parked.filter(|_| trust.opted_in).collect();
    answer["execStatuses"] = Value::Object(
        statuses
            .map(|(name, status)| (name.clone(), json!(status.as_str())))
            .collect(),
    );
}

/// Applies `asked` to the project, in one transaction of the library.
pub(crate) fn run(ctx: &Ctx, asked: &Asked, project: &str) -> Result<Response, Response> {
    let cwd = cwd();
    let root = posix_resolve(&cwd, project);
    if !Path::new(&root).is_dir() {
        return Err(refused(format!("Directory not found: {project}.")));
    }
    let db = open_library(ctx.env).map_err(internal)?;
    let mctx = model(&db, ctx.env);
    let sql = |sql: &str| {
        db.conn
            .execute_batch(sql)
            .map_err(|e| internal(e.to_string()))
    };
    // Taken first for a real run: once files are written, their rows must follow.
    sql(if asked.dry_run {
        "BEGIN"
    } else {
        "BEGIN IMMEDIATE"
    })?;
    let mut writing = false;
    let answer = apply((ctx, &mctx), asked, (&root, &cwd), &mut writing);
    // What a run wrote before it failed stays recorded.
    sql(if writing { "COMMIT" } else { "ROLLBACK" })?;
    answer
}

/// The project's identity. One keyed by its path stays so until its move to the git origin.
fn identity(mctx: &models_rs::Ctx, cwd: &str, root: &str) -> Result<Identity, Response> {
    let identity = resolve_project_identity(cwd, root);
    if !move_pending(mctx, &identity).map_err(failed)? {
        return Ok(identity);
    }
    Ok(match identity {
        Identity::Origin {
            root,
            local_id,
            name,
            ..
        } => Identity::Path {
            root,
            local_id,
            name,
        },
        path => path,
    })
}

/// The selectors `apm.yml` yields.
fn from_manifest(
    mctx: &models_rs::Ctx,
    asked: &Asked,
    root: &str,
) -> Result<Vec<String>, Response> {
    let options = ManifestApplyOptions {
        dry_run: asked.dry_run,
        update: asked.update,
        ..Default::default()
    };
    let found = resolve_apply_selectors_from_project_manifest(mctx, &Local, root, options)
        .map_err(|e| held(&e.message))?;
    match found {
        Some(found) if !found.selectors.is_empty() => Ok(found.selectors),
        _ => Err(error(400, "invalid_plugins", NO_PLUGINS)),
    }
}

/// `{ path, content, encoding? }` of the generated files, for the snapshot.
fn captured(generated: &[ApplyResult]) -> Option<Vec<GeneratedPlatform>> {
    let file = |f: &Value| {
        Some(GeneratedFile {
            path: f.get("path")?.as_str()?.to_owned(),
            content: f.get("content").and_then(Value::as_str).map(str::to_owned),
            encoding: encoding(f)?,
        })
    };
    let platform = |r: &ApplyResult| {
        Some(GeneratedPlatform {
            platform_id: r.platform_id.clone(),
            files: r.files.iter().map(file).collect::<Option<_>>()?,
        })
    };
    generated.iter().map(platform).collect()
}

fn apply(
    (ctx, mctx): (&Ctx, &models_rs::Ctx),
    asked: &Asked,
    (root, cwd): (&str, &str),
    writing: &mut bool,
) -> Result<Response, Response> {
    let selectors = if asked.plugins.is_empty() {
        from_manifest(mctx, asked, root)?
    } else {
        asked.plugins.clone()
    };
    for selector in &selectors {
        if resolve_plugin_selector(mctx, selector)
            .map_err(failed)?
            .is_none()
        {
            return Err(refused(format!("Plugin not found: {selector}")));
        }
    }
    let recorded = read_lockfile(root).map_err(failed)?;
    let existing = recorded.as_ref().filter(|_| !asked.update);
    let previous_paths: Vec<String> = recorded
        .as_ref()
        .and_then(|lock| lock.deployed_file_hashes.as_ref())
        .map(|hashes| hashes.iter().map(|(path, _)| path.clone()).collect())
        .unwrap_or_default();
    let usable = existing.filter(|lock| lock_is_usable(lock, &selectors[0]));
    let locked: Option<HashMap<String, String>> =
        usable.map(|lock| locked_versions_from(lock).into_iter().collect());

    let roots = resolve_apply_root_selectors(mctx, &selectors, false, None, Some(cwd));
    let bundle =
        resolve_apply_plugins(mctx, roots.map_err(thrown)?, locked.as_ref()).map_err(thrown)?;
    let pins =
        collect_plugin_pins_for_prepare(mctx, &bundle.configured_plugin_ids).map_err(thrown)?;
    if !pins.is_empty() {
        let pins: Vec<&str> = pins.iter().map(|pin| pin.reference.as_str()).collect();
        return Err(refused(format!(
            "HarnessTap cannot install the plugins of a marketplace or a git repository into a project here yet: {}",
            pins.join(", ")
        )));
    }
    let Some(primary) = bundle.plugins.first() else {
        return Err(refused("No plugin resolved for apply"));
    };
    let harness = asked.harness.as_deref();
    let (platforms, _) =
        resolve_apply_harness_targets(mctx, cwd, root, None, false, harness).map_err(thrown)?;
    if platforms.is_empty() {
        return Err(refused(NO_TARGETS));
    }
    let claude = bundle.claude.as_ref();
    if claude.is_some_and(declares_marketplaces)
        || (claude.is_some_and(emit_rs::js::truthy) && platforms.iter().any(|p| p == "claude-code"))
    {
        return Err(refused(
            "HarnessTap cannot apply a Claude plugin configuration to a project here yet",
        ));
    }

    let environment = resolve_environment_cascade_for_apply(mctx, &bundle.configured_plugin_ids)
        .map_err(failed)?;
    let resources: Vec<Map<String, Value>> = bundle
        .resources
        .iter()
        .filter_map(|r| match serde_json::to_value(r) {
            Ok(Value::Object(map)) => Some(map),
            _ => None,
        })
        .collect();
    let (resources, _) = serializer_services_rs::mcp_config_bridge::substitute_resources_for_apply(
        &resources,
        &environment.vars,
    )
    .map_err(failed)?;
    let typed = resources
        .iter()
        .map(|r| serde_json::from_value(Value::Object(r.clone())))
        .collect::<Result<Vec<Resource>, _>>()
        .map_err(failed)?;

    let manifest = find_project_config(Path::new(root)).map_err(|e| refused(&e.message))?;
    let policy = ApplyPolicyInput {
        project_root: root,
        resolution: &bundle.resolution,
        resources: &typed,
        apm_dependencies: manifest.as_ref().map_or(&[], |m| &m.apm_dependencies),
        mcp_dependencies: manifest.as_ref().map_or(&[], |m| &m.mcp_dependencies),
        git_locks: &[],
        pin: manifest.as_ref().and_then(|m| m.policy_pin.clone()),
    };
    let evaluation = evaluate_apply_policy(mctx, policy)
        .map_err(|e| refused(format!("The project's policy could not be read: {e:?}")))?;
    assert_policy_allows_apply(&evaluation)
        .map_err(|e| error(400, "policy_blocked", &e.message))?;
    let trust = TrustGateInput {
        project_root: root,
        resolution: &bundle.resolution,
        resources: &typed,
        git_locks: &[],
        loaded: None,
        harnesstap_dir: &harnesstap_dir(ctx.env),
        cwd,
    };
    let trust = apply_executable_trust_gate(mctx, trust).map_err(|e| {
        refused(format!(
            "The project's executable trust could not be read: {e:?}"
        ))
    })?;
    let resources: Vec<Value> = trust
        .resources
        .iter()
        .map(|&i| Value::Object(resources[i].clone()))
        .collect();

    let identity = identity(mctx, cwd, root)?;
    let project = match find_project_for_root(mctx, &identity) {
        Some(found) => found.map_err(failed)?,
        None => None,
    };
    let config = match &project {
        Some(p) => models_rs::harness::get_project_harness_config(mctx, &p.id).map_err(failed)?,
        None => None,
    };
    let placements = existing
        .and_then(|lock| lock.deployed_file_hashes.as_ref())
        .map(|hashes| skill_placements_from_paths(hashes.iter().map(|(p, _)| p.as_str())));
    let generated = generate_files(
        mctx,
        &resources,
        &platforms,
        root,
        &GenerateFilesOptions {
            claude_config: claude,
            resolved_environment: Some(&environment.to_value()),
            skill_source_root: Some(root),
            skill_cursor_mode: config.as_ref().and_then(|c| c.cursor_skill_mode.as_deref()),
            previous_managed_placements: placements.as_ref(),
            cwd: Some(cwd),
            ..Default::default()
        },
    )
    .map_err(failed)?;
    let files = deployed(&generated).ok_or_else(unreadable)?;
    let desired: Vec<String> = files.iter().map(|file| file.path.clone()).collect();

    let hashes = existing.and_then(|lock| lock.deployed_file_hashes.clone());
    let verify = usable.is_some() && hashes.as_ref().is_some_and(|h| !h.is_empty());
    let expected = match &hashes {
        Some(hashes) if trust.opted_in => Some(overlapping_deployed_hashes(hashes, &desired)),
        _ => hashes,
    };
    let managed = existing.and_then(|lock| lock.deployed_managed_hashes.clone());
    let gate = DeployGateOptions {
        force_unicode: asked.force,
        verify_hashes: verify,
        expected_hashes: expected.as_deref(),
        expected_managed_hashes: managed.as_deref(),
        root_path: Some(root),
    };
    gate_deploy_files(&files, &gate).map_err(|e| match e {
        DeployGateError::Unicode(e) => error(400, "apply_blocked", &e.message()),
        DeployGateError::Lock(LockError::Integrity(message)) => {
            error(400, "apply_blocked", &message)
        }
        DeployGateError::Lock(e) => failed(e),
    })?;

    let removal = |dry_run: bool| {
        let options = SafeFileRemovalOptions {
            dry_run,
            force_remove: asked.force_remove,
            ..Default::default()
        };
        remove_stale_project_deployed_files(mctx, root, &previous_paths, &desired, &options)
            .map_err(failed)
    };
    let answer = |platforms: Vec<Value>| {
        json!({
            "scope": "project",
            "plugin": primary.name,
            "plugins": selectors,
            "project_root": root,
            "platforms": platforms,
        })
    };
    let stale = removal(true)?;
    if asked.dry_run {
        let platform = |r: &ApplyResult| {
            let files: Vec<_> = r
                .files
                .iter()
                .map(|f| json!({ "path": f["path"] }))
                .collect();
            json!({ "platform": r.platform_id, "files": files })
        };
        let mut answer = answer(generated.iter().map(platform).collect());
        answer["would_remove"] = json!(stale.removed);
        answer["would_install_plugins"] = json!([]);
        answer["would_keep"] = stale
            .skipped
            .iter()
            .map(|s| json!({ "path": s.path, "reason": s.reason.as_str() }))
            .collect();
        add_trust(&mut answer, &trust);
        return Ok(Response::json(200, &answer));
    }

    // Several plugins have no root of their own that a lock or the project could name.
    let lock = if !bundle.resolution.root.ephemeral {
        let default_environment = manifest
            .as_ref()
            .and_then(|m| m.config.default_environment.clone());
        let extras = LockfileExtras {
            environment: default_environment.filter(|name| !name.is_empty()),
            deployed_files: Some(files),
            exec_statuses: trust
                .opted_in
                .then(|| trust.exec_statuses.iter().cloned().collect()),
            ..Default::default()
        };
        let (lookup, now) = (ModelLookup { ctx: mctx }, mctx.clock.now_iso());
        let lock = lockfile_from_resolution(&bundle.resolution, &extras, &lookup, &now);
        Some(lock.map_err(failed)?)
    } else {
        None
    };
    let mut options = MaterializeOptions {
        conflict_policy: Some(if asked.skip {
            ConflictPolicy::Skip
        } else {
            ConflictPolicy::Replace
        }),
        ..Default::default()
    };
    let plan = plan_materialization_across_harnesses(mctx, &generated, root, &mut options)
        .map_err(failed)?;
    if plan.cancelled {
        let platform = |r: &ApplyResult| json!({ "platform": r.platform_id, "written_files": [], "skipped_files": [] });
        let mut answer = answer(generated.iter().map(platform).collect());
        answer["removed_files"] = json!([]);
        answer["cancelled"] = json!(true);
        answer["conflicts"] = plan.conflicts.iter().map(|c| json!(c.path)).collect();
        add_trust(&mut answer, &trust);
        return Ok(Response::json(200, &answer));
    }
    if generated
        .iter()
        .any(|r| claude_settings_only_json_parse_reads(root, &r.files))
    {
        return Err(refused(
            "The project's Claude Code settings cannot be read, so nothing was applied",
        ));
    }
    let owned = generated
        .iter()
        .map(|r| r.files.iter().map(owned_file).collect::<Option<_>>())
        .collect::<Option<Vec<Vec<OwnedFile>>>>()
        .ok_or_else(unreadable)?;
    let before = capture_managed_snapshot_state(&CaptureInput {
        root_path: root,
        plugins: Some(
            bundle
                .plugins
                .iter()
                .map(serde_json::to_value)
                .collect::<Result<_, _>>()
                .map_err(failed)?,
        ),
        resources: Some(resources),
        generated: &captured(&generated).ok_or_else(unreadable)?,
        extra_paths: Some(&previous_paths),
        ..Default::default()
    });

    *writing = true;
    let project = ensure_project_for_root(mctx, &identity)
        .ok_or_else(|| internal("No project for this folder"))?
        .map_err(failed)?;
    // Before the files: a run that stops halfway can still be undone.
    let label = if asked.plugins.len() > 1 {
        asked.plugins.join(" + ")
    } else {
        primary.name.clone()
    };
    let label = format!("Before applying: {label}");
    let snapshot =
        models_rs::snapshot::create_snapshot(mctx, &project.id, &label, &before).map_err(failed)?;
    let mut changed = false;
    let mut rows = Vec::new();
    for (result, files) in generated.iter().zip(owned) {
        let mut options = MaterializeOptions::default();
        let done = materialize_files(mctx, &result.files, root, &mut options, Some(plan.clone()))
            .map_err(failed)?;
        changed |= !done.written_files.is_empty();
        rows.push(json!({
            "platform": result.platform_id,
            "written_files": done.written_files,
            "skipped_files": done.skipped_files,
        }));
        let written = PlatformWriteResult {
            platform_id: result.platform_id.clone(),
            files,
            written_paths: done.written_files,
            unchanged_paths: Vec::new(),
        };
        persist_written_materializations(mctx, "project", Some(&project.id), root, &[written])
            .map_err(failed)?;
    }
    let stale = removal(false)?;
    if let Some(lock) = &lock {
        write_lockfile(root, lock, ctx.version).map_err(failed)?;
        let id = &bundle.primary_configured_plugin_id;
        models_rs::project::apply_plugin_to_project(mctx, &project.id, id, &platforms)
            .map_err(failed)?;
    }
    let mut answer = answer(rows);
    answer["removed_files"] = json!(stale.removed);
    if changed || !stale.removed.is_empty() {
        answer["snapshot_id"] = json!(snapshot.id);
    } else {
        mctx.db
            .run("DELETE FROM snapshots WHERE id = ?", [&snapshot.id])
            .map_err(failed)?;
    }
    answer["cancelled"] = json!(false);
    add_trust(&mut answer, &trust);
    Ok(Response::json(200, &answer))
}
