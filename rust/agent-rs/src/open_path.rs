//! `POST /v1/open-path` (`handleOpenPath` in `src/agent/open-path-handlers.ts`, with
//! `resolveOpenableFilesystemPath` in `src/services/open-path.ts` and `resolveEditorPath`,
//! `resolveResourceEditorPath` in `src/services/resource-editor-path.ts`).
//!
//! Answered: the token check, `invalid_json`, `invalid_body`, `invalid_request`, and every
//! `open_path_failed` the resolve step throws before anything is opened. Held (`None`, the
//! original answers): every request that reaches `openPathInSystemEditor` or
//! `revealPathInFileManager` (it starts the OS opener; neither throws before it spawns), a
//! resource with no file on disk (the original writes a scratch file), a selector, path or
//! `pathHint` holding U+FFFD (it may come from a lone surrogate the original echoes) or NUL,
//! and a library that cannot be read. Nothing is written either way.

use std::fs;

use emit_rs::js::trim;
use host_plugins_rs::resource_path::{
    expand, looks_like_fs, resolve_existing_editor_path, resolve_existing_resource_filesystem_path,
};
use js_json_rs::JsonValue;
use models_rs::resource::{ResolveMode, ResourceLookup};
use serde_json::json;

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::health::resolve_home_root_in;
use crate::{Ctx, Request, Response};

fn failed(message: String) -> Option<Response> {
    Some(Response::json(
        400,
        &json!({ "error": "open_path_failed", "message": message }),
    ))
}

/// A string the original may echo but the port cannot: U+FFFD (maybe a lone surrogate) or NUL.
pub(crate) fn unechoable(value: &str) -> bool {
    value.contains(['\u{FFFD}', '\0'])
}

pub(crate) fn handle_open_path(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let Some(body) = request_json(request) else {
        return Some(Response::json(400, &json!({ "error": "invalid_json" })));
    };
    if !matches!(body, JsonValue::Object(_)) {
        return Some(Response::json(400, &json!({ "error": "invalid_body" })));
    }
    let string = |key: &str| match body.get(key) {
        Some(JsonValue::String(s)) => Some(s.as_str()),
        _ => None,
    };
    let reveal = matches!(body.get("reveal"), Some(JsonValue::Bool(true)));
    // The original resolves relative paths against its own working folder.
    let cwd = || {
        std::env::current_dir()
            .ok()?
            .into_os_string()
            .into_string()
            .ok()
    };
    let home = resolve_home_root_in(ctx.env);

    if let Some(selector) = string("selector").map(trim).filter(|s| !s.is_empty()) {
        let path_hint = string("pathHint");
        if unechoable(selector) || path_hint.is_some_and(unechoable) {
            return None;
        }
        return open_selector(selector, path_hint, &home, &cwd()?, ctx);
    }

    if let Some(path) = string("path").map(trim).filter(|p| !p.is_empty()) {
        if unechoable(path) {
            return None;
        }
        let cwd = cwd()?;
        if reveal {
            return reveal_refusal(path, &home, &cwd, ctx);
        }
        // `resolveOpenableDirectory`: a folder is opened as it is.
        if fs::metadata(expand(path, &home, &cwd)).is_ok_and(|m| m.is_dir()) {
            return None;
        }
        return match resolve_existing_editor_path(path, &home, &cwd)? {
            Some(_) => None,
            None => failed(format!("Path is not an openable file: {path}")),
        };
    }

    Some(Response::json(
        400,
        &json!({ "error": "invalid_request", "message": "selector or path is required" }),
    ))
}

/// `resolveResourceEditorPath({ selector, pathHint })`: its refusals, else `None`.
fn open_selector(
    selector: &str,
    path_hint: Option<&str>,
    home: &str,
    cwd: &str,
    ctx: &Ctx,
) -> Option<Response> {
    if selector.starts_with("untracked:") {
        // `resolveEditorPath(pathHint)` echoes the hint as sent, untrimmed.
        let Some(hint) = path_hint.filter(|h| !trim(h).is_empty()) else {
            return failed(format!("Resource not found: {selector}"));
        };
        return match resolve_existing_editor_path(hint, home, cwd)? {
            Some(_) => None,
            None => failed(format!("Path is not an openable file: {hint}")),
        };
    }
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let resource =
        match models_rs::resource::resolve_resource(&mctx, selector, ResolveMode::Display).ok()? {
            ResourceLookup::Found { resource } => resource,
            ResourceLookup::NotFound => return failed(format!("Resource not found: {selector}")),
            ResourceLookup::Ambiguous { .. } => {
                return failed(format!("Ambiguous resource selector: {selector}"));
            }
        };
    if resolve_existing_resource_filesystem_path(&mctx, &resource, path_hint, home, cwd)?.is_some()
    {
        return None;
    }
    // `candidatePaths`, then the first that looks like a path on disk.
    let mut candidates = Vec::new();
    candidates.extend(path_hint.map(trim));
    if resource.source != "manual" {
        candidates.push(trim(&resource.source));
    }
    candidates.push(trim(&resource.origin_ref));
    match candidates.into_iter().find(|c| looks_like_fs(c)) {
        Some(hint) => failed(format!("Path is not an openable file: {hint}")),
        // The original writes the content to a scratch file and opens it.
        None => None,
    }
}

/// `realExistingPath`. `Some(None)`: it does not exist; `None`: a real path that is not UTF-8.
fn real_existing_path(path: &str) -> Option<Option<String>> {
    match fs::canonicalize(path) {
        Ok(real) => real.into_os_string().into_string().ok().map(Some),
        Err(_) => Some(None),
    }
}

/// `resolveOpenableFilesystemPath(path)`: its refusals, else `None`.
fn reveal_refusal(path: &str, home: &str, cwd: &str, ctx: &Ctx) -> Option<Response> {
    let not_openable = || failed(format!("Path is not an openable file or directory: {path}"));
    let Some(real) = real_existing_path(&expand(path, home, cwd))? else {
        return not_openable();
    };
    if !fs::metadata(&real).is_ok_and(|m| m.is_file() || m.is_dir()) {
        return not_openable();
    }
    // `collectAllowedOpenRoots`: the harnesstap folder, HOME, the projects and the tracked
    // directories (HOME, then the custom ones).
    let harnesstap_dir = db_rs::paths::harnesstap_dir(ctx.env);
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let projects = models_rs::project::list_projects(&mctx).ok()?;
    // `None` where the original's listing throws (home detection, resource count).
    let tracked = serializers_rs::resource_tracked_directories::list_resource_tracked_directories(
        &mctx,
        cwd,
        home,
        &harnesstap_dir,
    )?;
    let mut candidates = vec![harnesstap_dir.clone(), home.to_owned()];
    candidates.extend(projects.into_iter().map(|p| p.local_path));
    candidates.extend(tracked.into_iter().map(|t| t.path));
    // `existsSync("")` is false: an empty path is no root.
    for candidate in candidates.into_iter().filter(|c| !c.is_empty()) {
        // `isNestedOrEqual` on two real paths. `posix_resolve` before `canonicalize` is
        // deliberate: like Bun, it folds `..` lexically before any symlink is followed.
        if let Some(root) = real_existing_path(&db_rs::paths::posix_resolve(cwd, &candidate))?
            && (root == "/"
                || real == root
                || real.strip_prefix(&root).is_some_and(|r| r.starts_with('/')))
        {
            return None;
        }
    }
    failed(format!("Path is outside allowed roots: {real}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(ctx: &Ctx, body: &str) -> Option<Response> {
        crate::handle(
            &Request {
                method: "POST".into(),
                target: "/v1/open-path".into(),
                headers: vec![("Authorization".into(), "Bearer t".into())],
                body: body.as_bytes().to_vec(),
            },
            ctx,
        )
    }

    /// Whatever the original would open, and the strings it may echo as `\udXXX`, hold; no
    /// scratch file is written.
    #[test]
    fn openers_and_unechoable_strings_hold() {
        let base = std::env::temp_dir().join(format!("agent-rs-open-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let home = base.join("home");
        std::fs::create_dir_all(home.join("notes")).unwrap();
        std::fs::write(home.join("notes/a.md"), "x").unwrap();
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        crate::boot::boot(&env).unwrap();
        rusqlite::Connection::open(home.join(".harnesstap/harnesstap.db"))
            .unwrap()
            .execute_batch(
                "INSERT INTO resources (id, type, name, description, content, metadata, source, \
                 namespace, origin_kind, origin_ref, created_at, updated_at) VALUES \
                 ('seed-manual', 'rule', 'plain', '', 'text', '{}', 'manual', '', 'manual', '', \
                 '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'), \
                 ('seed-file', 'rule', 'file', '', '', '{}', '~/notes/a.md', '', 'manual', '', \
                 '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z')",
            )
            .unwrap();
        let ctx = Ctx {
            token: "t",
            port: 7474,
            version: "0.0.0",
            first_run: false,
            env: &env,
        };
        let file = home.join("notes/a.md").to_string_lossy().into_owned();
        for body in [
            json!({ "path": "~" }),
            json!({ "path": "~", "reveal": true }),
            json!({ "path": "~/notes" }),
            json!({ "path": "~/notes/a.md" }),
            json!({ "path": file, "reveal": true }),
            json!({ "path": format!(" {file} ") }),
            // `path.resolve` drops the trailing slash: the file opens.
            json!({ "path": format!("{file}/") }),
            json!({ "path": "/tmp/a\u{FFFD}" }),
            json!({ "path": "/tmp/a\u{0}" }),
            json!({ "selector": "rule:plain" }),
            json!({ "selector": "rule:file" }),
            json!({ "selector": "rule:plain", "pathHint": "~/notes/a.md" }),
            json!({ "selector": "untracked:rule:x", "pathHint": "~/notes/a.md" }),
            json!({ "selector": "nope\u{FFFD}" }),
            json!({ "selector": "untracked:rule:x", "pathHint": "/tmp/\u{FFFD}" }),
        ] {
            assert_eq!(send(&ctx, &body.to_string()), None, "{body}");
        }
        assert_eq!(send(&ctx, r#"{"path":"/tmp/\ud800"}"#), None);
        assert!(!home.join(".harnesstap/editor-scratch").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Reveal roots: a project, a tracked folder, HOME; not a sibling sharing a prefix, a link
    /// out of HOME, or the working folder through a project with an empty path.
    #[test]
    fn reveal_roots() {
        let base = std::env::temp_dir().join(format!("agent-rs-open-roots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let home = base.join("home");
        for dir in ["home/.harnesstap", "proj", "proj2", "tracked", "outside"] {
            std::fs::create_dir_all(base.join(dir)).unwrap();
        }
        for file in ["proj/x.md", "proj2/z.md", "tracked/y.md"] {
            std::fs::write(base.join(file), "x").unwrap();
        }
        std::os::unix::fs::symlink(base.join("outside"), home.join("out")).unwrap();
        let path = |p: &str| base.join(p).to_string_lossy().into_owned();
        std::fs::write(
            home.join(".harnesstap/resource-tracked-directories.json"),
            json!({ "directories": [path("tracked")] }).to_string(),
        )
        .unwrap();
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        crate::boot::boot(&env).unwrap();
        rusqlite::Connection::open(home.join(".harnesstap/harnesstap.db"))
            .unwrap()
            .execute(
                "INSERT INTO projects (id, local_id, local_path, created_at) VALUES \
                 ('p1', 'l1', ?1, ''), ('p2', 'l2', '', '')",
                [path("proj")],
            )
            .unwrap();
        let ctx = Ctx {
            token: "t",
            port: 7474,
            version: "0.0.0",
            first_run: false,
            env: &env,
        };
        let reveal = |p: &str| send(&ctx, &json!({ "path": p, "reveal": true }).to_string());
        for held in [
            path("proj"),
            path("proj/x.md"),
            path("tracked/y.md"),
            "~/out/..".to_owned(),
        ] {
            assert_eq!(reveal(&held), None, "{held}");
        }
        let real = |p: &str| {
            std::fs::canonicalize(p)
                .unwrap()
                .to_string_lossy()
                .into_owned()
        };
        for (sent, refused) in [
            (path("proj2/z.md"), real(&path("proj2/z.md"))),
            ("~/out".to_owned(), real(&path("outside"))),
            ("Cargo.toml".to_owned(), real("Cargo.toml")),
        ] {
            let response = reveal(&sent).expect(&sent);
            let message = format!("Path is outside allowed roots: {refused}");
            assert_eq!(
                response,
                Response::json(
                    400,
                    &json!({ "error": "open_path_failed", "message": message })
                )
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
