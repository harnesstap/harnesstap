//! `POST /v1/migrate/detect-import-scope`, `/v1/migrate/export` and `/v1/migrate/import`
//! (`src/agent/migrate-handlers.ts`) on [`apm_bundle_rs::migrate`], which `ht migrate` runs too.

use std::path::Path;

use apm_bundle_rs::migrate::{
    ExportRequest, ImportError, Scope, detect_import_scope, import_plugin, import_scope,
    import_workspace, node_tmpdir, resolve_export,
};
use emit_rs::js::trim;
use js_json_rs::JsonValue;
use serde_json::{Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::{Ctx, Request, Response};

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

/// The absolute path a request names, or why it cannot be used: a relative one would depend on the
/// folder the sidecar was started in, which the caller does not see.
fn absolute(path: &str) -> Result<String, Response> {
    if !path.starts_with('/') || path.contains('\0') {
        let message = "path must be absolute";
        return Err(Response::json(
            400,
            &json!({ "error": "invalid_path", "message": message }),
        ));
    }
    Ok(db_rs::paths::posix_resolve("/", path))
}

fn answer(result: Result<Value, String>, error: &str) -> Option<Response> {
    Some(match result {
        Ok(value) => Response::json(200, &value),
        Err(message) => Response::json(
            client_error_status(&message),
            &json!({ "error": error, "message": message }),
        ),
    })
}

pub(crate) fn handle_migrate_detect_import_scope(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let Some(body) = request_json(request) else {
        return Some(Response::json(400, &json!({ "error": "invalid_json" })));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return Some(Response::json(400, &json!({ "error": "invalid_body" })));
    }
    let path = match body.get("path") {
        Some(JsonValue::String(path)) if !trim(path).is_empty() => trim(path),
        _ => {
            return Some(Response::json(
                400,
                &json!({ "error": "path_required", "message": "path is required" }),
            ));
        }
    };
    let resolved = match absolute(path) {
        Ok(resolved) => resolved,
        Err(refused) => return Some(refused),
    };
    if !Path::new(&resolved).exists() {
        return Some(Response::json(
            400,
            &json!({ "error": "path_not_found", "message": format!("Path not found: {resolved}") }),
        ));
    }
    let scope = detect_import_scope(&resolved);
    answer(
        scope.map(|scope| json!({ "scope": scope.name() })),
        "detect_failed",
    )
}

/// `POST /v1/migrate/export` (`handleMigrateExport`): the body checks, then
/// [`resolve_export`] and what it plans.
pub(crate) fn handle_migrate_export(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let Some(body) = request_json(request) else {
        return Some(Response::json(400, &json!({ "error": "invalid_json" })));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return Some(Response::json(400, &json!({ "error": "invalid_body" })));
    }
    let text = |key: &str| match body.get(key) {
        Some(JsonValue::String(s)) => Some(s.as_str()),
        _ => None,
    };
    let flag = |key: &str| body.get(key) == Some(&JsonValue::Bool(true));
    let bad = |error: &str, message: &str| {
        Some(Response::json(
            400,
            &json!({ "error": error, "message": message }),
        ))
    };
    if text("environment").is_some_and(|e| !trim(e).is_empty()) {
        return bad(
            "invalid_scope",
            "Environments are no longer exported on their own: they are machine-local \
             secret references. Use workspace to back them up with everything else.",
        );
    }
    let scope = match text("scope") {
        Some(s @ ("workspace" | "plugin" | "resource")) => s,
        _ => {
            return bad(
                "invalid_scope",
                "scope must be workspace, plugin, or resource",
            );
        }
    };
    let path = match text("path").map(trim) {
        Some(path) if !path.is_empty() => path,
        _ => return bad("path_required", "path is required"),
    };
    let plugin = text("plugin");
    match scope {
        "plugin" if plugin.is_none_or(|p| trim(p).is_empty()) => {
            return bad("plugin_required", "plugin is required for plugin export");
        }
        "resource" if text("resource").is_none_or(|r| trim(r).is_empty()) => {
            return bad(
                "resource_required",
                "resource is required for resource export",
            );
        }
        _ => {}
    }
    let output = match absolute(path) {
        Ok(output) => output,
        Err(refused) => return Some(refused),
    };
    let env = ctx.env;
    let home = || plugin_model_rs::claude_pins::resolve_home_root(env);
    let request = ExportRequest {
        workspace: scope == "workspace",
        plugin: plugin.filter(|_| scope == "plugin"),
        resource: text("resource").filter(|_| scope == "resource"),
        output: Some(output),
        single_file: flag("single_file"),
        archive: flag("archive"),
        include_plugins: flag("include_plugins"),
        vendor_home: flag("vendor_extensions").then(home),
    };
    let exported = resolve_export(request, "/").and_then(|plan| {
        let db = open_library(env).map_err(|e| e.to_string())?;
        let tmp = node_tmpdir(&|k| env.var(k));
        plan.run(&model(&db, env), &db_rs::paths::harnesstap_dir(env), &tmp)
    });
    answer(exported.map(|done| done.to_value()), "export_failed")
}

/// `POST /v1/migrate/import` (`handleMigrateImport`): the body checks, then the import, which
/// takes a package with files the library does not know and says which.
pub(crate) fn handle_migrate_import(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let Some(body) = request_json(request) else {
        return Some(Response::json(400, &json!({ "error": "invalid_json" })));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return Some(Response::json(400, &json!({ "error": "invalid_body" })));
    }
    let bad = |error: &str, message: &str| {
        Some(Response::json(
            400,
            &json!({ "error": error, "message": message }),
        ))
    };
    let path = match body.get("path") {
        Some(JsonValue::String(path)) if !trim(path).is_empty() => trim(path),
        _ => return bad("path_required", "path is required"),
    };
    let forced = match body.get("scope") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::String(s)) if s == "environment" => {
            return bad(
                "invalid_scope",
                "Environments are no longer imported on their own: they are machine-local \
                 secret references. Use workspace to restore them with everything else.",
            );
        }
        Some(JsonValue::String(s)) if matches!(s.as_str(), "workspace" | "plugin" | "resource") => {
            Some(s.as_str())
        }
        Some(_) => {
            return bad(
                "invalid_scope",
                "scope must be workspace, plugin, or resource",
            );
        }
    };
    let resolved = match absolute(path) {
        Ok(resolved) => resolved,
        Err(refused) => return Some(refused),
    };
    let env = ctx.env;
    let import = || -> Result<Value, String> {
        std::fs::metadata(&resolved).map_err(|e| fs_layer_rs::node_error(&e, "stat", &resolved))?;
        let scope = import_scope(&resolved, forced)?;
        let db = open_library(env).map_err(|e| e.to_string())?;
        let model = model(&db, env);
        match scope {
            Scope::Workspace => {
                let dir = db_rs::paths::harnesstap_dir(env);
                let tmp = node_tmpdir(&|k| env.var(k));
                Ok(import_workspace(&model, &dir, &tmp, &resolved)?.to_value())
            }
            Scope::Plugin => match import_plugin(&model, &resolved, false) {
                Ok(done) => Ok(done.to_value()),
                Err(ImportError::Failed(message)) => Err(message),
                Err(ImportError::Skipped(left)) => Err(left.skipped_lines().join("\n")),
            },
        }
    };
    answer(import(), "import_failed")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_folds_ascii_only() {
        assert_eq!(client_error_status("/a/NOT FOUND/x is a directory"), 400);
        assert_eq!(client_error_status("/a/b is a directory"), 500);
        // U+212A KELVIN SIGN: `/unknown/i` does not match it without the `u` flag.
        assert_eq!(client_error_status("/a/un\u{212A}nown is a directory"), 500);
    }

    /// A library in its own folder, with `inputs/` beside it.
    struct Place {
        base: std::path::PathBuf,
    }

    impl Place {
        fn new(name: &str) -> Place {
            let name = format!("agent-rs-{name}-{}", std::process::id());
            let base = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&base);
            std::fs::create_dir_all(base.join("tmp")).unwrap();
            std::fs::create_dir_all(base.join("inputs")).unwrap();
            Place { base }
        }

        fn at(&self, path: &str) -> String {
            self.base.join(path).to_string_lossy().into_owned()
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.base.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        /// The answer of `route` with the library in `home`.
        fn send(&self, home: &str, route: &str, body: Value) -> (u16, Value) {
            let env = |name: &str| match name {
                "HOME" => Some(self.at(home)),
                "TMPDIR" => Some(self.at("tmp")),
                _ => None,
            };
            crate::boot::boot(&env).unwrap();
            let ctx = Ctx {
                token: "t",
                port: 0,
                version: "0",
                first_run: false,
                state: &Default::default(),
                env: &env,
            };
            let request = Request {
                method: "POST".into(),
                target: format!("/v1/migrate/{route}"),
                headers: vec![("Authorization".into(), "Bearer t".into())],
                body: serde_json::to_vec(&body).unwrap(),
            };
            let answer = crate::handle(&request, &ctx).expect("answered");
            let tmp = std::fs::read_dir(self.base.join("tmp")).unwrap();
            assert_eq!(tmp.count(), 0, "a temporary folder is left");
            (answer.status, serde_json::from_slice(&answer.body).unwrap())
        }

        fn library(&self, home: &str) -> rusqlite::Connection {
            rusqlite::Connection::open(self.base.join(home).join(".harnesstap/harnesstap.db"))
                .unwrap()
        }

        /// How many plugins, resources and environments the library holds.
        fn held(&self, home: &str) -> [i64; 3] {
            ["plugins", "resources", "environments"].map(|table| {
                let count = format!("SELECT COUNT(*) FROM {table}");
                self.library(home)
                    .query_row(&count, [], |r| r.get(0))
                    .unwrap()
            })
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    const SKILL: &str = "---\nname: one\ndescription: One.\n---\n\nSay one.\n";

    #[test]
    fn a_path_that_is_not_absolute_is_refused() {
        let place = Place::new("paths");
        for path in ["rel/x.tar.gz", " ./x.zip ", "/tmp/a\0.zip"] {
            for route in ["detect-import-scope", "import", "export"] {
                let body = json!({ "path": path, "scope": "workspace" });
                let (status, answer) = place.send("home", route, body);
                assert_eq!(status, 400, "{route} {path:?} {answer}");
            }
        }
    }

    #[test]
    fn an_import_that_is_refused_writes_nothing() {
        let place = Place::new("import-refused");
        place.write("inputs/yaml/plugin.json", "{}");
        place.write("inputs/yaml/apm.lock.yaml", "a: [");
        place.write("inputs/w.tar.gz", "x");
        place.write("inputs/file.txt", "x");
        place.write("inputs/state.json", "{");
        place.write("inputs/bad.ap.json", "{");
        place.write("inputs/deep.ap.json", &"[".repeat(100_000));
        let up = r#"{"schema":"\ud800","files":{"../../out.txt":"x"}}"#;
        place.write("inputs/up.ap.json", up);
        place.send("home", "detect-import-scope", json!({ "path": "/x.zip" }));
        let before = place.held("home");
        for (file, scope) in [
            ("file.txt/x.zip", None),
            ("missing.tar.gz", None),
            ("w.tar.gz", None),
            ("w.tar.gz", Some("workspace")),
            ("w.tar.gz", Some("plugin")),
            ("state.json", None),
            ("yaml", None),
            ("bad.ap.json", None),
            ("deep.ap.json", None),
            ("up.ap.json", None),
        ] {
            let path = place.at(&format!("inputs/{file}"));
            let (status, answer) =
                place.send("home", "import", json!({ "path": path, "scope": scope }));
            assert!((400..=500).contains(&status), "{file} {status} {answer}");
            assert_eq!(place.held("home"), before, "{file}");
        }
        assert!(!place.base.join("out.txt").exists());
    }

    #[test]
    fn an_archive_with_a_link_or_a_path_that_leaves_it_is_refused() {
        let place = Place::new("import-members");
        place.write("secret.txt", "secret");
        place.write("inputs/a/manifest.json", r#"{"version":2}"#);
        std::fs::create_dir_all(place.base.join("inputs/a/plugins")).unwrap();
        let link = place.base.join("inputs/a/plugins/x.ap.json");
        std::os::unix::fs::symlink(place.at("secret.txt"), link).unwrap();
        let tar = |args: &[&str]| {
            let run = std::process::Command::new("tar").args(args).output();
            assert!(run.unwrap().status.success());
        };
        let (linked, up) = (
            place.at("inputs/linked.tar.gz"),
            place.at("inputs/up.tar.gz"),
        );
        tar(&["-czf", &linked, "-C", &place.at("inputs/a"), "."]);
        let from = place.at("inputs/a");
        tar(&[
            "-czPf",
            &up,
            "-C",
            &from,
            "manifest.json",
            "../../secret.txt",
        ]);
        for path in [linked, up] {
            let (status, answer) = place.send("home", "import", json!({ "path": path }));
            assert!((400..=500).contains(&status), "{path} {status} {answer}");
            assert!(!answer.to_string().contains("\"secret\""), "{answer}");
        }
    }

    #[test]
    fn an_export_never_writes_through_a_link() {
        let place = Place::new("export-links");
        place.write("file.txt", "x");
        place.write(
            "inputs/pkg/plugin.json",
            r#"{"name":"pkg","version":"1.0.0"}"#,
        );
        place.write("inputs/pkg/skills/one/SKILL.md", SKILL);
        let package = json!({ "path": place.at("inputs/pkg") });
        assert_eq!(place.send("home", "import", package).0, 200);
        std::fs::create_dir_all(place.base.join("linked/skills")).unwrap();
        std::fs::create_dir_all(place.base.join("elsewhere")).unwrap();
        let link = |to: &str, at: &str| {
            std::os::unix::fs::symlink(place.at(to), place.base.join(at)).unwrap();
        };
        link("elsewhere", "linked/skills/one");
        let export = |path: &str| {
            let body = json!({ "scope": "plugin", "plugin": "pkg", "path": place.at(path) });
            place.send("home", "export", body)
        };
        let (status, answer) = export("linked");
        assert_eq!(status, 500, "{answer}");
        assert!(answer.to_string().contains("is a link"), "{answer}");
        assert!(!place.base.join("linked/plugin.json").exists());
        let elsewhere = std::fs::read_dir(place.base.join("elsewhere")).unwrap();
        assert_eq!(elsewhere.count(), 0);
        for path in ["file.txt", "file.txt/sub"] {
            let (status, answer) = export(path);
            assert!((400..=500).contains(&status), "{path} {status} {answer}");
        }
        assert_eq!(
            std::fs::read_to_string(place.base.join("file.txt")).unwrap(),
            "x"
        );
        for (scope, key, name) in [
            ("plugin", "plugin", " , "),
            ("plugin", "plugin", "nope"),
            ("resource", "resource", "skill:nope"),
        ] {
            let body = json!({ "scope": scope, "path": place.at("out"), key: name });
            let (status, answer) = place.send("home", "export", body);
            assert!((400..=500).contains(&status), "{name} {status} {answer}");
            assert!(!place.base.join("out").exists(), "{name}");
        }
    }

    #[test]
    fn a_library_goes_to_another_one() {
        use std::os::unix::fs::PermissionsExt;
        let place = Place::new("round-trip");
        let manifest = r#"{"name":"pkg","version":"1.0.0","description":"A package"}"#;
        place.write("inputs/pkg/plugin.json", manifest);
        place.write("inputs/pkg/skills/one/SKILL.md", SKILL);
        let (status, answer) =
            place.send("home", "import", json!({ "path": place.at("inputs/pkg") }));
        assert_eq!(status, 200, "{answer}");
        for (scope, file) in [
            ("plugin", "out/pkg.ap.json"),
            ("plugin", "out/pkg.zip"),
            ("workspace", "out/w.tar.gz"),
        ] {
            let path = place.at(file);
            let mut body = json!({ "scope": scope, "path": path });
            if scope == "plugin" {
                body["plugin"] = "pkg".into();
            }
            let (status, answer) = place.send("home", "export", body);
            assert_eq!(status, 200, "{file} {answer}");
            if scope == "workspace" {
                let mode = std::fs::metadata(&path).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o600, "{file}");
            }
            let other = format!("other-{}", file.rsplit('.').next().unwrap());
            let (status, answer) = place.send(&other, "import", json!({ "path": path }));
            assert_eq!(status, 200, "{file} {answer}");
            let held: i64 = place
                .library(&other)
                .query_row("SELECT COUNT(*) FROM plugins WHERE name = 'pkg'", [], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(held, 1, "{file}");
        }
    }
}
