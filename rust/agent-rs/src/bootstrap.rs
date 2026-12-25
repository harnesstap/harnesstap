//! `POST /v1/bootstrap` (`handleBootstrap` in `src/agent/routes.ts`, `bootstrapProjectWorkspace`
//! in `src/services/bootstrap-project-workspace.ts`): `ensureDefaultProfilePlugin`, the project
//! default profile (`allocateProjectDefaultPluginName`, `seedProjectDefaultProfile`, which scans
//! the project with `persistMergedProjectScan` and attaches what it imports), then `apm.yml`
//! written with `formatApmManifest`.
//!
//! The library writes run in one transaction; `active-profile.json` and `apm.yml` are written
//! once it is committed, in the original's order. Held (`None`, nothing written): a path that is
//! not absolute (`resolve` reads the sidecar's working folder) or holds NUL or U+FFFD, a project
//! folder that is not a directory (the original creates the profile, then fails the write or
//! scans a file), an `apm.yml` that `findProjectConfig` rejects, a legacy `default` profile that
//! `migrateLegacyDefaultProfile` renames, a `global default` plugin that is not a profile
//! (`createProfileCommand` tags it), a pointer or `apm.yml` that cannot be opened for writing
//! (both are opened before the commit; a file this run created is removed), and a scan or
//! library write that fails or holds. The files are opened before the scan. A write that fails
//! after the commit answers the original's 500 `bootstrap_failed`, its message built from the
//! error kind (it may differ from Node's for other errors).

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use apm_rs::manifest::format_apm_manifest;
use apm_rs::project_config::{
    ProfileSource, ProjectConfig, ProjectProfileEntry, find_project_config, project_manifest_path,
};
use js_json_rs::JsonValue;
use models_rs::resource::ConflictPolicy;
use plugin_model_rs::profile::{active_profile_name, is_profile_plugin};
use plugin_model_rs::{
    CreatePluginInput, Plugin, add_resource_to_plugin, create_plugin, get_plugin_by_name,
    get_plugin_resources, list_plugins,
};
use serde_json::json;
use serializers_rs::scan_persist::{PersistScanOptions, persist_merged_project_scan};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::{Ctx, Request, Response};

const GLOBAL_DEFAULT_PROFILE_NAME: &str = "global default";
const LEGACY_DEFAULT_PROFILE_NAME: &str = "default";
const PROJECT_DEFAULT_PROFILE_NAME: &str = "project default";
const PROFILE_PLUGIN_TAG: &str = "profile";
const PROJECT_PROFILE_TAG: &str = "project";

/// `isAutoSeededDefaultProfileName`.
fn is_auto_seeded(name: &str) -> bool {
    name == LEGACY_DEFAULT_PROFILE_NAME || name == GLOBAL_DEFAULT_PROFILE_NAME
}

/// `isProjectProfilePlugin`.
fn is_project_profile(plugin: &Plugin) -> bool {
    is_profile_plugin(plugin) && plugin.tags.iter().any(|t| t == PROJECT_PROFILE_TAG)
}

/// `ensureDefaultProfilePlugin`: whether the active profile pointer is to be written. `None`:
/// held.
fn ensure_default_profile_plugin(
    model: &models_rs::Ctx,
    env: &dyn db_rs::paths::Env,
) -> Option<bool> {
    let plugins = list_plugins(model).ok()?;
    let named = |n: &str| plugins.iter().any(|p| p.name == n && is_profile_plugin(p));
    if !named(GLOBAL_DEFAULT_PROFILE_NAME) && named(LEGACY_DEFAULT_PROFILE_NAME) {
        return None;
    }
    if plugins.iter().any(is_profile_plugin) {
        return Some(false);
    }
    if plugins
        .iter()
        .any(|p| p.name == GLOBAL_DEFAULT_PROFILE_NAME)
    {
        return None;
    }
    let input = CreatePluginInput {
        name: GLOBAL_DEFAULT_PROFILE_NAME.to_owned(),
        description: Some("Global default profile".to_owned()),
        version: Some("1.0.0".to_owned()),
        tags: Some(vec![PROFILE_PLUGIN_TAG.to_owned()]),
        ..Default::default()
    };
    create_plugin(model, &input).ok()?;
    // Inside the caller's transaction: a hold rolls the plugin back.
    Some(active_profile_name(env)?.is_none())
}

/// `dropAutoSeededHomeProfiles`.
fn drop_auto_seeded_home_profiles(mut config: ProjectConfig) -> ProjectConfig {
    config.profiles.retain(|p| {
        !is_auto_seeded(&p.name) && !is_auto_seeded(p.selector.as_deref().unwrap_or(""))
    });
    if config
        .default_profile
        .as_deref()
        .is_some_and(is_auto_seeded)
    {
        config.default_profile = None;
    }
    config
}

/// `allocateProjectDefaultPluginName(root, migrated)`.
fn allocate_project_default_plugin_name(
    model: &models_rs::Ctx,
    root: &str,
    existing: Option<&ProjectConfig>,
) -> Option<String> {
    let plugin = |name: &str| get_plugin_by_name(model, name, None).ok();
    for profile in existing.iter().flat_map(|c| &c.profiles) {
        let selector = profile.selector.as_deref().unwrap_or(&profile.name);
        if plugin(selector)?.is_some_and(|p| is_project_profile(&p)) {
            return Some(selector.to_owned());
        }
    }
    if plugin(PROJECT_DEFAULT_PROFILE_NAME)?.is_none() {
        return Some(PROJECT_DEFAULT_PROFILE_NAME.to_owned());
    }
    // `basename` of a resolved path: "" for `/`.
    let base = root.rsplit('/').next().unwrap_or("");
    let with_base = format!("{PROJECT_DEFAULT_PROFILE_NAME} ({base})");
    if plugin(&with_base)?.is_none() {
        return Some(with_base);
    }
    let mut suffix = 2;
    loop {
        let name = format!("{PROJECT_DEFAULT_PROFILE_NAME} ({base} {suffix})");
        if plugin(&name)?.is_none() {
            return Some(name);
        }
        suffix += 1;
    }
}

/// `seedProjectDefaultProfile({ name, projectPath: root })`. The name comes from the allocation,
/// so a plugin of that name is a project profile (the original's `Plugin already exists` is
/// held all the same).
fn seed_project_default_profile(model: &models_rs::Ctx, name: &str, root: &str) -> Option<()> {
    let plugin = match get_plugin_by_name(model, name, None).ok()? {
        Some(p) if !is_profile_plugin(&p) => return None,
        Some(p) => p,
        None => {
            let input = CreatePluginInput {
                name: name.to_owned(),
                version: Some("1.0.0".to_owned()),
                description: Some(format!("Project default inferred from {root}")),
                tags: Some(vec![
                    PROFILE_PLUGIN_TAG.to_owned(),
                    PROJECT_PROFILE_TAG.to_owned(),
                ]),
                ..Default::default()
            };
            create_plugin(model, &input).ok()?
        }
    };
    let attached = get_plugin_resources(model, &plugin.id).ok()?;
    if attached
        .iter()
        .all(|a| a.resource.resource_type == "plugin")
    {
        let persisted = persist_merged_project_scan(
            model,
            root,
            None,
            PersistScanOptions {
                conflict_policy: Some(ConflictPolicy::Skip),
                namespace: Some(name),
                origin_ref: Some(root),
            },
        )
        .ok()?;
        for resource in persisted
            .resources
            .iter()
            .filter(|r| r.resource_type != "plugin")
        {
            add_resource_to_plugin(model, &plugin.id, &resource.id, None).ok()?;
        }
    }
    Some(())
}

/// `path` opened for writing, unchanged: an existing file as is, else a new one, recorded in
/// `created`.
fn open_target(path: &Path, created: &mut Vec<PathBuf>) -> Option<File> {
    match OpenOptions::new().write(true).open(path) {
        Ok(file) => Some(file),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .ok()?;
            created.push(path.to_owned());
            Some(file)
        }
        Err(_) => None,
    }
}

/// `ensureProfileListed(profiles, name, "start")`.
fn ensure_profile_listed(profiles: &mut Vec<ProjectProfileEntry>, name: &str) {
    if profiles
        .iter()
        .any(|p| p.name == name || p.selector.as_deref() == Some(name))
    {
        return;
    }
    profiles.insert(
        0,
        ProjectProfileEntry {
            name: name.to_owned(),
            source: ProfileSource::Local,
            selector: Some(name.to_owned()),
            plugin: None,
            environment: None,
        },
    );
}

pub(crate) fn handle_bootstrap(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let Some(body) = request_json(request) else {
        return Some(Response::json(400, &json!({ "error": "invalid_json" })));
    };
    let project_path = match body.get("projectPath") {
        Some(JsonValue::String(path)) if !path.is_empty() => path.clone(),
        _ => {
            return Some(Response::json(
                400,
                &json!({ "error": "projectPath_required" }),
            ));
        }
    };
    if !os_rs::is_absolute(&project_path) || project_path.contains(['\0', '\u{fffd}']) {
        return None;
    }
    let root = db_rs::paths::posix_resolve("/", &project_path);
    if !Path::new(&root).is_dir() {
        return None;
    }
    let existing = find_project_config(Path::new(&root)).ok()?;

    let db = open_library(ctx.env).ok()?;
    let model = model(&db, ctx.env);
    // Rolled back when dropped: on a hold or an error.
    let tx = db.conn.unchecked_transaction().ok()?;
    let write_pointer = ensure_default_profile_plugin(&model, ctx.env)?;
    let config_path = existing.as_ref().map_or_else(
        || project_manifest_path(Path::new(&root)),
        |e| e.config_path.clone(),
    );
    // Both files are opened before the scan writes any blob and before the commit, so a target
    // that cannot be written hands back with the library rolled back and any file this run
    // created removed. `setActiveProfileName` runs first in the original.
    let mut created = Vec::new();
    let mut targets: Vec<(File, PathBuf)> = Vec::new();
    let pointer_dir = db_rs::paths::harnesstap_dir(ctx.env);
    let opened = (|| {
        if write_pointer {
            std::fs::create_dir_all(&pointer_dir).ok()?;
            let pointer = PathBuf::from(db_rs::paths::posix_join(&[
                &pointer_dir,
                "active-profile.json",
            ]));
            targets.push((open_target(&pointer, &mut created)?, pointer));
        }
        targets.push((
            open_target(&config_path, &mut created)?,
            config_path.clone(),
        ));
        Some(())
    })();
    let prepared = opened.and_then(|()| {
        let migrated = existing
            .as_ref()
            .map(|e| drop_auto_seeded_home_profiles(e.config.clone()));
        let name = allocate_project_default_plugin_name(&model, &root, migrated.as_ref())?;
        seed_project_default_profile(&model, &name, &root)?;

        let migrated = migrated.unwrap_or_default();
        let mut profiles = migrated.profiles;
        ensure_profile_listed(&mut profiles, &name);
        // The migrated default is never an auto-seeded name.
        let default_profile = migrated.default_profile.unwrap_or_else(|| name.clone());
        if !profiles.iter().any(|p| p.name == default_profile) {
            ensure_profile_listed(&mut profiles, &default_profile);
        }
        let truthy = |v: Option<String>| v.filter(|s| !s.is_empty());
        let names: Vec<String> = profiles.iter().map(|p| p.name.clone()).collect();
        let config = ProjectConfig {
            default_profile: Some(default_profile.clone()),
            default_environment: truthy(migrated.default_environment),
            profiles,
            environments: migrated.environments,
            plugins: migrated.plugins,
            apm_name: truthy(migrated.apm_name),
            apm_version: truthy(migrated.apm_version),
            apm_description: truthy(migrated.apm_description),
            apm_document: migrated.apm_document,
        };
        // `writeProjectConfigFile`: the package name falls back to the config file's folder.
        let config_dir = config_path.parent().unwrap_or(Path::new("/"));
        let manifest = format_apm_manifest(&config, &config_dir.to_string_lossy());
        let mut answer = json!({
            "config_path": config_path.to_string_lossy(),
            "default_profile": default_profile,
            "profiles": names,
        });
        if existing.is_some() {
            answer["already_existed"] = json!(true);
        }
        tx.commit().ok()?;
        Some((manifest, answer))
    });
    let Some((manifest, answer)) = prepared else {
        for path in &created {
            let _ = std::fs::remove_file(path);
        }
        return None;
    };

    // Committed: from here the original's `catch` answers, never a hand-back.
    let mut contents = Vec::new();
    if write_pointer {
        contents.push(
            emit_rs::json::to_file_string(&json!({ "name": GLOBAL_DEFAULT_PROFILE_NAME }))
                .into_bytes(),
        );
    }
    contents.push(manifest.into_bytes());
    let paths: Vec<PathBuf> = targets.iter().map(|(_, p)| p.clone()).collect();
    for (i, ((mut file, _), bytes)) in targets.into_iter().zip(contents).enumerate() {
        if let Err(e) = file.set_len(0).and_then(|()| file.write_all(&bytes)) {
            // The original stops at the failed write; a file this run created and did not
            // finish is removed.
            for path in paths[i..].iter().filter(|p| created.contains(p)) {
                let _ = std::fs::remove_file(path);
            }
            return Some(Response::json(
                500,
                &json!({ "error": "bootstrap_failed", "message": node_write_error(&e) }),
            ));
        }
    }
    Some(Response::json(200, &answer))
}

/// The message Node's `writeFileSync` throws for a failed write, as near as the error kind
/// tells it. The text may differ from Node's for errors outside these kinds.
fn node_write_error(error: &std::io::Error) -> String {
    let (code, text) = match error.kind() {
        ErrorKind::StorageFull => ("ENOSPC", "no space left on device"),
        ErrorKind::QuotaExceeded => ("EDQUOT", "disk quota exceeded"),
        ErrorKind::FileTooLarge => ("EFBIG", "file too large"),
        ErrorKind::ReadOnlyFilesystem => ("EROFS", "read-only file system"),
        _ => ("EIO", "i/o error"),
    };
    format!("{code}: {text}, write")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(ctx: &Ctx, project_path: &str) -> Option<String> {
        let request = Request {
            method: "POST".into(),
            target: "/v1/bootstrap".into(),
            headers: vec![("Authorization".into(), "Bearer t".into())],
            body: serde_json::to_vec(&json!({ "projectPath": project_path })).unwrap(),
        };
        let response = handle_bootstrap(&request, ctx)?;
        Some(String::from_utf8(response.body).unwrap())
    }

    fn plugin_count(home: &Path) -> i64 {
        rusqlite::Connection::open(home.join(".harnesstap/harnesstap.db"))
            .unwrap()
            .query_row("SELECT count(*) FROM plugins", [], |r| r.get(0))
            .unwrap()
    }

    /// Every path under `root`, sorted, without the library's own files.
    fn files(root: &Path) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path.clone());
                }
                let text = path.to_string_lossy().into_owned();
                if !text.contains("harnesstap.db") {
                    out.push(text);
                }
            }
        }
        out.sort();
        out
    }

    #[test]
    fn write_errors_read_as_node_words_them() {
        let message = |kind| node_write_error(&std::io::Error::from(kind));
        assert_eq!(
            message(ErrorKind::StorageFull),
            "ENOSPC: no space left on device, write"
        );
        assert_eq!(
            message(ErrorKind::QuotaExceeded),
            "EDQUOT: disk quota exceeded, write"
        );
    }

    /// The holds write nothing; with no profile and no pointer, both are written.
    #[test]
    fn holds_and_the_active_profile_pointer() {
        let base = std::env::temp_dir().join(format!("agent-rs-bootstrap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let home = base.join("home");
        let project = base.join("proj");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(base.join("file.txt"), "x").unwrap();
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        crate::boot::boot(&env).unwrap();
        let ctx = Ctx {
            token: "t",
            port: 7474,
            version: "0.0.0",
            first_run: false,
            state: &Default::default(),
            env: &env,
        };
        let project_str = project.to_string_lossy().into_owned();
        let before = plugin_count(&home);
        for path in [
            "relative/dir",
            "~/proj",
            &format!("{project_str}\u{fffd}"),
            &format!("{project_str}\0"),
            &base.join("missing").to_string_lossy(),
            &base.join("file.txt").to_string_lossy(),
        ] {
            assert!(send(&ctx, path).is_none(), "{path:?} is held");
        }
        // An `apm.yml` that `findProjectConfig` rejects.
        std::fs::write(project.join("apm.yml"), "profiles: 5\n").unwrap();
        assert!(send(&ctx, &project_str).is_none());
        std::fs::remove_file(project.join("apm.yml")).unwrap();
        // A legacy `default` profile that the original renames.
        let db = rusqlite::Connection::open(home.join(".harnesstap/harnesstap.db")).unwrap();
        db.execute("UPDATE plugins SET name = 'default'", [])
            .unwrap();
        assert!(send(&ctx, &project_str).is_none());
        // A `global default` plugin that is not a profile.
        db.execute(
            "UPDATE plugins SET name = 'global default', tags = '[]'",
            [],
        )
        .unwrap();
        assert!(send(&ctx, &project_str).is_none());
        assert_eq!(plugin_count(&home), before);
        assert!(!project.join("apm.yml").exists());

        // No profile at all and no active profile: `global default` is created and pointed at.
        db.execute("DELETE FROM plugins", []).unwrap();
        let pointer = home.join(".harnesstap/active-profile.json");
        std::fs::remove_file(&pointer).unwrap();
        // A pointer that cannot be opened (a folder): held, the library rolled back and the
        // `apm.yml` this run created removed.
        // The project has material, so a scan would write blobs under HOME.
        std::fs::write(project.join("AGENTS.md"), "# Agents\n").unwrap();
        std::fs::create_dir(&pointer).unwrap();
        let files_before = files(&home);
        assert!(send(&ctx, &project_str).is_none());
        assert_eq!(plugin_count(&home), 0);
        assert!(!project.join("apm.yml").exists());
        assert_eq!(files(&home), files_before, "nothing written under HOME");
        std::fs::remove_dir(&pointer).unwrap();
        // An existing `apm.yml` that cannot be opened (a folder) is refused by
        // `findProjectConfig` first; nothing is written either way.
        std::fs::create_dir(project.join("apm.yml")).unwrap();
        assert!(send(&ctx, &project_str).is_none());
        assert_eq!(plugin_count(&home), 0);
        std::fs::remove_dir(project.join("apm.yml")).unwrap();
        assert_eq!(
            send(&ctx, &project_str).unwrap(),
            format!(
                r#"{{"config_path":"{project_str}/apm.yml","default_profile":"project default","profiles":["project default"]}}"#
            )
        );
        assert_eq!(
            std::fs::read_to_string(&pointer).unwrap(),
            "{\n  \"name\": \"global default\"\n}\n"
        );
        assert_eq!(plugin_count(&home), 2);
        // The scan that answers writes blobs under HOME: the hold above is what kept it clean.
        assert_ne!(files(&home), files_before);
        assert!(project.join("apm.yml").is_file());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
