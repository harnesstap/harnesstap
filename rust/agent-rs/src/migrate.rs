//! `POST /v1/migrate/export`, `/import` and `/detect-import-scope`
//! (`src/agent/migrate-handlers.ts` over `src/services/migrate-scope.ts`): the whole workspace,
//! a plugin or a resource as a file, and back.
//!
//! A relative path starts from the sidecar's working folder. An export replaces only a regular
//! file or a package folder. An import checks its file whole before the first write; a plugin
//! the library has at the same version stays as it is (`plugins_kept` for a workspace).

use std::path::Path;

use apm_bundle_rs::ap_import::{ImportApPackageOptions, import_ap_package_files};
use apm_bundle_rs::ap_package::parse_ap_package_files;
use apm_bundle_rs::package_export::{ExportError, Package, plugin_package, resource_package};
use apm_bundle_rs::{
    is_ap_envelope_path, is_legacy_toml_transport_path, is_zip_bundle_path,
    legacy_toml_transport_rejection,
};
use db_rs::paths::{harnesstap_dir, posix_resolve};
use emit_rs::js::trim;
use js_json_rs::JsonValue;
use models_rs::resource::{
    LISTABLE_RESOURCE_TYPES, ResolveMode, ResourceLookup, format_resource_selector,
    resolve_resource,
};
use plugin_model_rs::composition::is_composition_resource_type;
use serde_json::{Value, json};

use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::open_path::unechoable;
use crate::{Ctx, Request, Response, switch};

/// `clientErrorStatus`: the regex is tested on the whole message, the path included. Its `i`
/// flag without `u` folds ASCII letters only.
fn client_error_status(message: &str) -> u16 {
    const CLIENT: [&str; 11] = [
        "required",
        "unknown",
        "not found",
        "cannot detect",
        "cannot tell",
        "unsupported",
        "choose only one",
        "looks like",
        "provide at least",
        "no longer",
        "toml transport",
    ];
    let lower = message.to_ascii_lowercase();
    if CLIENT.iter().any(|word| lower.contains(word)) {
        400
    } else {
        500
    }
}

/// `detectImportScopeFromFile(resolved)` for a path that exists.
fn detect_import_scope(resolved: &str) -> Result<&'static str, String> {
    if Path::new(resolved).is_dir() {
        if !Path::new(resolved).join("plugin.json").exists() {
            return Err(format!(
                "{resolved} is a directory but has no plugin.json: expected an Agent Plugins package."
            ));
        }
        return Ok("plugin");
    }
    if resolved.to_lowercase().ends_with(".tar.gz") {
        return Ok("workspace");
    }
    if is_ap_envelope_path(resolved) || is_zip_bundle_path(resolved) {
        return Ok("plugin");
    }
    if is_legacy_toml_transport_path(resolved) {
        return Err(legacy_toml_transport_rejection(resolved));
    }
    Err(format!(
        "Cannot tell what {resolved} is. Pass an Agent Plugins package directory, \
         an .ap.json envelope, or a .tar.gz workspace archive."
    ))
}

fn bad(error: &str, message: &str) -> Response {
    Response::json(400, &json!({ "error": error, "message": message }))
}

fn object(request: &Request) -> Result<JsonValue, Response> {
    match request_json(request) {
        Some(body @ JsonValue::Object(_)) => Ok(body),
        Some(_) => Err(Response::json(400, &json!({ "error": "invalid_body" }))),
        None => Err(Response::json(400, &json!({ "error": "invalid_json" }))),
    }
}

/// The body's `path`, absolute.
fn resolved_path(body: &JsonValue) -> Result<String, Response> {
    let path = match body.get("path") {
        Some(JsonValue::String(path)) if !trim(path).is_empty() => trim(path),
        _ => return Err(bad("path_required", "path is required")),
    };
    if unechoable(path) {
        return Err(bad("path_required", "path is not a valid file path"));
    }
    Ok(posix_resolve(&crate::process::cwd(), path))
}

pub(crate) fn handle_migrate_detect_import_scope(request: &Request) -> Response {
    let resolved = match object(request).and_then(|body| resolved_path(&body)) {
        Ok(resolved) => resolved,
        Err(answer) => return answer,
    };
    if !Path::new(&resolved).exists() {
        return bad("path_not_found", &format!("Path not found: {resolved}"));
    }
    match detect_import_scope(&resolved) {
        Ok(scope) => Response::json(200, &json!({ "scope": scope })),
        Err(message) => Response::json(
            client_error_status(&message),
            &json!({ "error": "detect_failed", "message": message }),
        ),
    }
}

pub(crate) fn handle_migrate_export(request: &Request, ctx: &Ctx) -> Response {
    match export(request, ctx) {
        Ok(answer) | Err(answer) => answer,
    }
}

fn export_failed(e: &ExportError) -> Response {
    let message = e.message();
    let status = match e {
        ExportError::Refused(_) => 400,
        ExportError::Failed(_) => client_error_status(message),
    };
    Response::json(
        status,
        &json!({ "error": "export_failed", "message": message }),
    )
}

fn export(request: &Request, ctx: &Ctx) -> Result<Response, Response> {
    let body = object(request)?;
    let text = |key: &str| match body.get(key) {
        Some(JsonValue::String(s)) => trim(s),
        _ => "",
    };
    let flag = |key: &str| body.get(key) == Some(&JsonValue::Bool(true));
    if !text("environment").is_empty() {
        return Err(bad(
            "invalid_scope",
            "Environments are no longer exported on their own: they are machine-local \
             secret references. Use workspace to back them up with everything else.",
        ));
    }
    let scope = match body.get("scope") {
        Some(JsonValue::String(s)) => s.as_str(),
        _ => "",
    };
    if !matches!(scope, "workspace" | "plugin" | "resource") {
        return Err(bad(
            "invalid_scope",
            "scope must be workspace, plugin, or resource",
        ));
    }
    let output = resolved_path(&body);
    // A missing path is said before a missing plugin or resource.
    if output.is_err() && text("path").is_empty() {
        return output.map(|_| unreachable!());
    }
    if scope != "workspace" && text(scope).is_empty() {
        return Err(bad(
            &format!("{scope}_required"),
            &format!("{scope} is required for {scope} export"),
        ));
    }
    let output = output?;
    let refused = |message: String| export_failed(&ExportError::Refused(message));
    let failed = |message: String| export_failed(&ExportError::Failed(message));
    let archive = flag("archive") || output.to_lowercase().ends_with(".zip");
    if flag("single_file") && archive {
        return Err(failed(
            "Choose a package directory, a .zip, or a .ap.json envelope.".into(),
        ));
    }
    if scope == "resource" && archive {
        return Err(failed(
            "Resource export writes a directory or a .ap.json envelope.".into(),
        ));
    }
    let db = open_library(ctx.env).map_err(failed)?;
    let model = model(&db, ctx.env);
    let write = |package: &Package| {
        if archive {
            package.write_zip(&output)
        } else if flag("single_file") || is_ap_envelope_path(&output) {
            package.write_envelope(&output)
        } else {
            package.write_folder(&output)
        }
        .map_err(|e| export_failed(&e))
    };
    let (mut answer, warnings) = match scope {
        "workspace" => {
            let dir = harnesstap_dir(ctx.env);
            let done =
                apm_bundle_rs::workspace::export(&model, &dir, &output, flag("include_plugins"))
                    .map_err(|e| export_failed(&e))?;
            (done.manifest, done.warnings)
        }
        "plugin" => {
            // `resolvePluginOrThrow`: the first comma-separated name.
            let first = trim(text("plugin").split(',').next().unwrap_or_default());
            let plugin = plugin_model_rs::get_plugin(&model, first)
                .map_err(failed)?
                .ok_or_else(|| refused(format!("Plugin not found: {first}")))?;
            let package = plugin_package(&model, &plugin, flag("vendor_extensions"))
                .map_err(|e| export_failed(&e))?;
            write(&package)?;
            let answer = json!({ "plugins": [plugin.name], "files": package.paths() });
            (answer, package.warnings)
        }
        _ => {
            let selector = text("resource");
            let composed = |kind: &str| {
                is_composition_resource_type(kind)
                    .then(|| refused(format!("Cannot export composition resource type: {kind}")))
            };
            if let Some((kind, _)) = selector.split_once(':')
                && let Some(answer) = composed(kind)
            {
                return Err(answer);
            }
            let found = resolve_resource(&model, selector, ResolveMode::default());
            let resource = match found.map_err(failed)? {
                ResourceLookup::Found { resource } => resource,
                ResourceLookup::NotFound => {
                    return Err(refused(format!("Resource not found: {selector}")));
                }
                ResourceLookup::Ambiguous { .. } => {
                    return Err(refused(format!("Ambiguous resource selector: {selector}")));
                }
            };
            if let Some(answer) = composed(&resource.resource_type) {
                return Err(answer);
            }
            let package = resource_package(&resource).map_err(|e| export_failed(&e))?;
            write(&package)?;
            let answer = json!({
                "resource": format_resource_selector(
                    &resource.resource_type,
                    &resource.name,
                    &resource.namespace,
                    true,
                ),
                "files": package.paths(),
            });
            (answer, package.warnings)
        }
    };
    answer["output"] = json!(output);
    answer["scope"] = json!(scope);
    if !warnings.is_empty() {
        answer["warnings"] = json!(warnings);
    }
    Ok(Response::json(200, &answer))
}

/// The resource type an [`apm_bundle_rs::ap_package::ApLoadSkipped`] component stands for.
fn skipped_type(component: &'static str) -> &'static str {
    if component == "mcp" {
        "mcp_server"
    } else {
        component
    }
}

pub(crate) fn handle_migrate_import(request: &Request, ctx: &Ctx) -> Response {
    match import(request, ctx) {
        Ok(answer) | Err(answer) => answer,
    }
}

fn import(request: &Request, ctx: &Ctx) -> Result<Response, Response> {
    let body = object(request)?;
    let resolved = resolved_path(&body)?;
    let forced = match body.get("scope") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::String(s)) if s == "environment" => {
            return Err(bad(
                "invalid_scope",
                "Environments are no longer imported on their own: they are machine-local \
                 secret references. Use workspace to restore them with everything else.",
            ));
        }
        Some(JsonValue::String(s)) if matches!(s.as_str(), "workspace" | "plugin" | "resource") => {
            Some(s.as_str())
        }
        Some(_) => {
            return Err(bad(
                "invalid_scope",
                "scope must be workspace, plugin, or resource",
            ));
        }
    };
    let answer = |status: u16, message: &str| {
        Response::json(
            status,
            &json!({ "error": "import_failed", "message": message }),
        )
    };
    let failed = |message: String| answer(client_error_status(&message), &message);
    if let Err(e) = std::fs::metadata(&resolved) {
        return Err(failed(fs_layer_rs::node_error(&e, "stat", &resolved)));
    }
    let scope = detect_import_scope(&resolved).map_err(failed)?;
    if let Some(forced) = forced.filter(|forced| *forced != scope) {
        return Err(failed(format!(
            "Import file looks like {scope} data but --{forced} was specified."
        )));
    }
    if switch::in_progress(ctx) {
        return Err(switch::busy());
    }
    if scope == "workspace" {
        let db = open_library(ctx.env).map_err(failed)?;
        let model = model(&db, ctx.env);
        let workspace =
            apm_bundle_rs::workspace::read(&model, &resolved).map_err(|m| answer(400, &m))?;
        let done = apm_bundle_rs::workspace::import(&model, &harnesstap_dir(ctx.env), &workspace)
            .map_err(failed)?;
        let mut out = json!({
            "scope": "workspace",
            "manifest": workspace.manifest,
            "plugins_imported": done.plugins,
            "environments_imported": done.environments,
        });
        if !done.kept.is_empty() {
            out["plugins_kept"] = json!(done.kept);
        }
        return Ok(Response::json(200, &out));
    }
    let files =
        apm_bundle_rs::load_verified_package_files(&resolved).map_err(|e| failed(e.message()))?;
    let parsed = parse_ap_package_files(&files).map_err(|e| failed(e.message()))?;
    let db = open_library(ctx.env).map_err(failed)?;
    let model = model(&db, ctx.env);
    let has =
        |p: &plugin_model_rs::Plugin| p.name == parsed.source_name && p.version == parsed.version;
    if plugin_model_rs::list_plugins(&model)
        .map_err(failed)?
        .iter()
        .any(has)
    {
        return Err(answer(
            400,
            &format!(
                "{} {} is already in the library.",
                parsed.source_name, parsed.version
            ),
        ));
    }
    let options = ImportApPackageOptions {
        keep_existing: true,
        ..Default::default()
    };
    let done =
        import_ap_package_files(&model, &files, &options).map_err(|e| failed(e.message()))?;
    let stored = plugin_model_rs::get_plugin_resources(&model, &done.plugin.id).map_err(failed)?;
    let skipped = &parsed.load_report.skipped;
    let mut counts: Vec<Value> = LISTABLE_RESOURCE_TYPES
        .iter()
        .filter(|kind| **kind != "plugin")
        .filter_map(|kind| {
            let imported = parsed.resources.iter().filter(|r| r.resource_type == *kind);
            let left = skipped
                .iter()
                .filter(|s| skipped_type(s.component) == *kind);
            let (imported, left) = (imported.count(), left.count());
            (imported + left > 0).then(
                || json!({ "type": kind, "discovered": imported + left, "imported": imported }),
            )
        })
        .collect();
    let dependencies = parsed.dependencies.len();
    if dependencies > 0 {
        counts.push(json!({
            "type": "plugin", "discovered": dependencies, "imported": dependencies,
        }));
    }
    let skipped: Vec<Value> = skipped
        .iter()
        .map(|s| {
            json!({ "component": s.component, "name": s.name, "path": s.path, "reason": s.reason })
        })
        .collect();
    Ok(Response::json(
        200,
        &json!({
            "scope": "plugin",
            "plugin": done.plugin.name,
            "plugins": [done.plugin.name],
            "resources_imported": stored.len(),
            "skipped": skipped,
            "resource_counts": counts,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Home;

    const EXPORT: &str = "/v1/migrate/export";
    const IMPORT: &str = "/v1/migrate/import";

    #[test]
    fn status_folds_ascii_only() {
        assert_eq!(client_error_status("/a/NOT FOUND/x is a directory"), 400);
        assert_eq!(client_error_status("/a/b is a directory"), 500);
        // U+212A KELVIN SIGN: `/unknown/i` does not match it without the `u` flag.
        assert_eq!(client_error_status("/a/un\u{212A}nown is a directory"), 500);
    }

    fn at(home: &Home, path: &str) -> String {
        home.at(path).to_string_lossy().into_owned()
    }

    fn post(home: &Home, target: &str, body: Value) -> (u16, Value) {
        home.send(&Default::default(), "POST", target, &body)
    }

    /// A library with a profile, two of its resources, a plugin it embeds and an environment.
    fn filled(name: &str) -> Home {
        let home = Home::new(name);
        home.profile("01J00000000000000000000001", "work", true);
        home.profile("01J00000000000000000000002", "tools", false);
        home.with(&Default::default(), |ctx| {
            let db = open_library(ctx.env).unwrap();
            let model = model(&db, ctx.env);
            for (plugin, kind, name) in [
                ("01J00000000000000000000001", "command", "deploy"),
                ("01J00000000000000000000001", "agent", "reviewer"),
                ("01J00000000000000000000002", "command", "lint"),
            ] {
                let input = models_rs::resource::UpsertResourceInput {
                    resource_type: kind.into(),
                    name: name.into(),
                    content: format!("{name} body"),
                    namespace: String::new(),
                    description: String::new(),
                    metadata: json!({}),
                    source: String::new(),
                    origin_kind: "manual".into(),
                    origin_ref: String::new(),
                };
                let made = models_rs::resource::create_resource(&model, &input).unwrap();
                plugin_model_rs::add_resource_to_plugin(&model, plugin, &made.id, None).unwrap();
            }
            let options = plugin_model_rs::dependency::AddDependencyOptions {
                embed_on_export: true,
                mark_dirty: Some(false),
                ..Default::default()
            };
            let (plugin, name) = ("01J00000000000000000000001", "tools");
            plugin_model_rs::dependency::add_dependency(&model, plugin, name, &options).unwrap();
            let made = models_rs::environment::create_environment(&model, "a/b", None).unwrap();
            models_rs::environment::upsert_environment_env_var(&model, &made.id, "REGION", "eu")
                .unwrap();
            models_rs::environment::add_secret_ref_to_environment(
                &model, &made.id, "TOKEN", "env", "MY_TOKEN",
            )
            .unwrap();
            models_rs::harness::set_harness_preference(&model, &["claude-code"]).unwrap();
        });
        home
    }

    #[test]
    fn a_workspace_moves_to_a_new_library() {
        let home = filled("migrate-from");
        let output = at(&home, "out/all.tar.gz");
        let body = json!({ "scope": "workspace", "path": output });
        let (status, done) = post(&home, EXPORT, body.clone());
        assert_eq!(status, 200, "{done}");
        assert_eq!(done["plugins"], json!(["tools", "work"]));
        assert_eq!(done["environment_count"], json!(1));
        assert_eq!(done["includes_active_profile"], json!(true));
        // Again: the file is replaced.
        assert_eq!(post(&home, EXPORT, body).0, 200);

        let to = Home::new("migrate-to");
        // The profile a new library starts with, empty.
        to.profile("01J00000000000000000000009", "work", false);
        to.write(".harnesstap/config.jsonc", "{ \"mine\": 1 }");
        let (status, done) = post(&to, IMPORT, json!({ "path": output }));
        assert_eq!(status, 200, "{done}");
        assert_eq!(done["plugins_imported"], json!(2));
        assert_eq!(done["environments_imported"], json!(1));
        assert_eq!(done["plugins_kept"], Value::Null);
        let resources = "SELECT COUNT(*) FROM resources WHERE type IN ('command', 'agent')";
        assert_eq!(to.count(resources), 3);
        assert_eq!(to.count("SELECT COUNT(*) FROM plugins"), 2);
        let secrets = "SELECT COUNT(*) FROM environment_secret_refs WHERE ref = 'MY_TOKEN'";
        assert_eq!(to.count(secrets), 1);
        assert!(
            to.read(".harnesstap/active-profile.json")
                .unwrap()
                .contains("work")
        );
        assert!(
            to.read(".harnesstap/config.jsonc")
                .unwrap()
                .contains("mine")
        );
        // The library and the settings from before are kept.
        assert_eq!(
            std::fs::read_dir(to.at(".harnesstap/backups"))
                .unwrap()
                .count(),
            2
        );

        // A second import keeps the plugins that are there.
        let (status, done) = post(&to, IMPORT, json!({ "path": output, "scope": "workspace" }));
        assert_eq!(
            (status, &done["plugins_kept"]),
            (200, &json!(["tools", "work"]))
        );
        assert_eq!(to.count(resources), 3);
    }

    #[test]
    fn a_workspace_that_cannot_be_read_or_stored_changes_nothing() {
        let home = Home::new("migrate-refused");
        home.profile("01J00000000000000000000001", "work", true);
        let archive = |name: &str, files: &[(&str, &str)]| {
            let files: Vec<_> = files
                .iter()
                .map(|(path, text)| ((*path).to_owned(), text.as_bytes().to_vec()))
                .collect();
            let bytes = apm_rs::tar_archive::write_tar_gz(&files, 0).unwrap();
            std::fs::write(home.at(name), bytes).unwrap();
            json!({ "path": at(&home, name) }).to_string()
        };
        let v2 = ("manifest.json", r#"{"version":2}"#);
        home.write("text.tar.gz", "x");
        for body in [
            json!({ "path": at(&home, "text.tar.gz") }).to_string(),
            archive("none.tar.gz", &[]),
            archive("v1.tar.gz", &[("manifest.json", r#"{"version":1}"#)]),
            archive("v3.tar.gz", &[("manifest.json", r#"{"version":3}"#)]),
            archive("out.tar.gz", &[v2, ("../x", "")]),
            archive("toml.tar.gz", &[v2, ("plugins/a.toml", "")]),
            archive("bare.tar.gz", &[v2, ("plugins/a/readme.md", "")]),
            archive("bad.tar.gz", &[v2, ("plugins/a/plugin.json", "{")]),
            archive("env.tar.gz", &[v2, ("environments/a.toml", "name = 1")]),
            archive(
                "ref.tar.gz",
                &[
                    v2,
                    (
                        "environments/a.toml",
                        "name = \"a\"\n[values]\n[secret_refs.K]\nprovider = \"x\"\nref = \"y\"\n",
                    ),
                ],
            ),
        ] {
            assert_eq!(home.held("POST", IMPORT, &body), Some(400), "{body}");
        }
        // The active profile cannot be written: the settings and the library are put back.
        let before = home.rows();
        std::fs::remove_file(home.at(".harnesstap/active-profile.json")).unwrap();
        home.write("elsewhere.json", "{}");
        let link = home.at(".harnesstap/active-profile.json");
        std::os::unix::fs::symlink(home.at("elsewhere.json"), link).unwrap();
        let body = archive(
            "late.tar.gz",
            &[
                v2,
                ("config.json", r#"{"pluginVersionHistoryLimit":7}"#),
                ("active-profile.json", r#"{"name":"work"}"#),
                ("environments/a.toml", "name = \"a\"\n[values]\nK = \"v\"\n"),
            ],
        );
        assert_eq!(home.call("POST", IMPORT, &body), Some(500));
        assert_eq!(home.rows(), before);
        assert_eq!(home.read(".harnesstap/config.json"), None);
        assert_eq!(home.read("elsewhere.json").as_deref(), Some("{}"));
    }

    #[test]
    fn a_plugin_moves_as_a_folder_a_zip_or_one_file() {
        let home = filled("migrate-plugin");
        for (i, path) in ["pkg", "pkg.zip", "pkg.ap.json"].iter().enumerate() {
            let output = at(&home, path);
            let body = json!({ "scope": "plugin", "plugin": "work, x", "path": output });
            let (status, done) = post(&home, EXPORT, body);
            assert_eq!(
                (status, &done["plugins"]),
                (200, &json!(["work"])),
                "{done}"
            );
            assert!(
                done["files"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("plugin.json"))
            );
            let to = Home::new(&format!("migrate-plugin-{i}"));
            let (status, done) = post(&to, IMPORT, json!({ "path": output, "scope": "plugin" }));
            assert_eq!(status, 200, "{path}: {done}");
            assert_eq!(done["plugin"], json!("work"));
            assert_eq!(done["resources_imported"], json!(3));
            assert_eq!(
                done["resource_counts"],
                json!([
                    { "type": "agent", "discovered": 1, "imported": 1 },
                    { "type": "command", "discovered": 1, "imported": 1 },
                    { "type": "plugin", "discovered": 1, "imported": 1 },
                ])
            );
            // The embedded plugin came with it.
            assert_eq!(to.count("SELECT COUNT(*) FROM plugins"), 2);
            let again = json!({ "path": output }).to_string();
            assert_eq!(to.held("POST", IMPORT, &again), Some(400));
        }
        let body =
            json!({ "scope": "resource", "resource": "command:deploy", "path": at(&home, "one") });
        let (status, done) = post(&home, EXPORT, body);
        assert_eq!(status, 200, "{done}");
        assert!(
            done["resource"]
                .as_str()
                .unwrap()
                .starts_with("command:deploy")
        );
        assert!(home.at("one/plugin.json").is_file());
    }

    #[test]
    fn what_cannot_be_exported_is_refused_and_nothing_is_written() {
        let home = filled("migrate-no-export");
        home.write("full/notes.txt", "mine");
        home.write("target.txt", "mine");
        std::os::unix::fs::symlink(home.at("target.txt"), home.at("link.tar.gz")).unwrap();
        for body in [
            json!({ "scope": "plugin", "plugin": "nope", "path": at(&home, "a") }),
            json!({ "scope": "plugin", "plugin": " , work", "path": at(&home, "a") }),
            json!({ "scope": "plugin", "plugin": "work", "path": at(&home, "full") }),
            json!({ "scope": "plugin", "plugin": "work", "path": at(&home, "target.txt") }),
            json!({ "scope": "plugin", "plugin": "work", "path": at(&home, "a.zip"), "single_file": true }),
            json!({ "scope": "plugin", "path": at(&home, "a") }),
            json!({ "scope": "resource", "resource": "command:nope", "path": at(&home, "a") }),
            json!({ "scope": "resource", "resource": "plugin:tools", "path": at(&home, "a") }),
            json!({ "scope": "resource", "resource": "command:lint", "path": at(&home, "a.zip") }),
            json!({ "scope": "workspace", "path": at(&home, "link.tar.gz") }),
            json!({ "scope": "workspace", "path": "a\0b" }),
            json!({ "scope": "workspace" }),
        ] {
            let status = home.held("POST", EXPORT, &body.to_string());
            assert!(matches!(status, Some(400 | 500)), "{status:?} {body}");
        }
        home.sql("UPDATE plugins SET dirty = 1 WHERE name = 'work'");
        let body = json!({ "scope": "plugin", "plugin": "work", "path": at(&home, "a") });
        assert_eq!(home.held("POST", EXPORT, &body.to_string()), Some(400));
    }

    #[test]
    fn a_relative_path_starts_from_the_working_folder() {
        let home = Home::new("migrate-relative");
        let target = "/v1/migrate/detect-import-scope";
        let (status, done) = post(&home, target, json!({ "path": " ./no-such.zip " }));
        assert_eq!((status, &done["error"]), (400, &json!("path_not_found")));
        assert!(
            done["message"]
                .as_str()
                .unwrap()
                .starts_with("Path not found: /")
        );
        assert_eq!(
            home.call("POST", target, r#"{"path":"/tmp/\ud800.zip"}"#),
            Some(400)
        );
        assert_eq!(
            home.call("POST", IMPORT, r#"{"path":"src/lib.rs"}"#),
            Some(400)
        );
    }
}
