//! `POST /v1/open-path` (`handleOpenPath` in `src/agent/open-path-handlers.ts`, with
//! `src/services/open-path.ts` and `resolveResourceEditorPath` in
//! `src/services/resource-editor-path.ts`): opens a file or a folder, or shows it in the file
//! manager.
//!
//! Every path has to be under HOME, a project or a tracked folder. What the opener would run
//! instead of opening (an executable file, an application folder) is shown in the file manager.

use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use db_rs::paths::{harnesstap_dir, posix_join};
use emit_rs::js::trim;
use host_plugins_rs::resource_path::{
    expand, looks_like_fs, resolve_existing_editor_path, resolve_existing_resource_filesystem_path,
};
use js_json_rs::JsonValue;
use models_rs::Ctx as Model;
use models_rs::resource::{ResolveMode, Resource, ResourceLookup, resolve_resource};
use serde_json::json;
use serializers_rs::open_path::resolve_openable_filesystem_path;

use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::health::resolve_home_root_in;
use crate::{Ctx, Request, Response};

/// Starts the system's opener. The unit tests only note what it would get.
#[derive(Default)]
pub(crate) struct Opener {
    #[cfg(test)]
    pub(crate) started: std::sync::Mutex<Vec<Vec<String>>>,
}

impl Opener {
    #[cfg(test)]
    fn start(&self, _: &str, args: &[&str]) -> std::io::Result<()> {
        let args = args.iter().map(|arg| (*arg).to_owned()).collect();
        crate::state::locked(&self.started).push(args);
        Ok(())
    }

    /// `runOpener`, which does not wait for the program.
    #[cfg(not(test))]
    fn start(&self, program: &str, args: &[&str]) -> std::io::Result<()> {
        use std::process::Stdio;
        let mut command = std::process::Command::new(program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command.spawn()?;
        std::thread::spawn(move || child.wait());
        Ok(())
    }

    /// `openPathInSystemEditor`, or `revealPathInFileManager` with `reveal`.
    fn open(&self, path: &str, reveal: bool) -> Result<(), String> {
        let mac = cfg!(target_os = "macos");
        let reveal = if Path::new(path).is_dir() {
            mac && Path::new(path).join("Contents").is_dir()
        } else {
            let mode = std::fs::metadata(path).map_or(0, |meta| meta.permissions().mode());
            reveal || mode & 0o111 != 0
        };
        let parent = Path::new(path).parent().and_then(Path::to_str);
        let started = match (mac, reveal) {
            (true, true) => self.start("open", &["-R", path]),
            (true, false) => self.start("open", &[path]),
            (false, true) => self.start("xdg-open", &[parent.unwrap_or(path)]),
            (false, false) => self.start("xdg-open", &[path]),
        };
        started.map_err(|e| format!("Couldn't open {path}: {e}"))
    }
}

/// Characters no path of the library has: U+FFFD stands for text that was not Unicode.
pub(crate) fn unechoable(value: &str) -> bool {
    value.contains(['\u{FFFD}', '\0'])
}

fn refused(error: &str) -> Response {
    Response::json(400, &json!({ "error": error }))
}

pub(crate) fn handle_open_path(request: &Request, ctx: &Ctx) -> Response {
    let Some(body) = request_json(request) else {
        return refused("invalid_json");
    };
    if !matches!(body, JsonValue::Object(_)) {
        return refused("invalid_body");
    }
    let string = |key: &str| match body.get(key) {
        Some(JsonValue::String(s)) => Some(trim(s)).filter(|s| !s.is_empty()),
        _ => None,
    };
    let reveal = matches!(body.get("reveal"), Some(JsonValue::Bool(true)));
    let (selector, hint, path) = (string("selector"), string("pathHint"), string("path"));
    if selector.is_none() && path.is_none() {
        return Response::json(
            400,
            &json!({ "error": "invalid_request", "message": "selector or path is required" }),
        );
    }
    let opened = resolve(ctx, selector, hint, path, reveal)
        .and_then(|path| ctx.state.opener.open(&path, reveal).map(|()| path));
    match opened {
        Ok(path) => Response::json(200, &json!({ "path": path })),
        Err(message) => Response::json(
            400,
            &json!({ "error": "open_path_failed", "message": message }),
        ),
    }
}

/// The real path to open, or why there is none.
fn resolve(
    ctx: &Ctx,
    selector: Option<&str>,
    hint: Option<&str>,
    path: Option<&str>,
    reveal: bool,
) -> Result<String, String> {
    if [selector, hint, path].into_iter().flatten().any(unechoable) {
        return Err("The path or the selector has characters no file name has.".into());
    }
    let home = resolve_home_root_in(ctx.env);
    let cwd = crate::process::cwd();
    let dir = harnesstap_dir(ctx.env);
    let unreadable = || "HarnessTap cannot read its library.".to_owned();
    let db = open_library(ctx.env).map_err(|_| unreadable())?;
    let mctx = model(&db, ctx.env);
    let file = |path: &str| {
        resolve_existing_editor_path(path, &home, &cwd)
            .flatten()
            .ok_or_else(|| format!("Path is not an openable file: {path}"))
    };
    let found = match (selector, path) {
        (Some(selector), _) if selector.starts_with("untracked:") => {
            file(hint.ok_or_else(|| format!("Resource not found: {selector}"))?)?
        }
        (Some(selector), _) => {
            let resource = match resolve_resource(&mctx, selector, ResolveMode::Display)? {
                ResourceLookup::Found { resource } => resource,
                ResourceLookup::NotFound => {
                    return Err(format!("Resource not found: {selector}"));
                }
                ResourceLookup::Ambiguous { .. } => {
                    return Err(format!("Ambiguous resource selector: {selector}"));
                }
            };
            resource_file(&mctx, &resource, hint, (&home, &cwd, &dir))?
        }
        (None, Some(path)) if reveal || Path::new(&expand(path, &home, &cwd)).is_dir() => {
            path.to_owned()
        }
        (None, path) => file(path.unwrap_or(""))?,
    };
    resolve_openable_filesystem_path(&mctx, &found, &home, &cwd, &dir).ok_or_else(unreadable)?
}

/// `resolveResourceEditorPath`: the resource's file, or a scratch file with its content when it
/// comes from none.
fn resource_file(
    mctx: &Model,
    resource: &Resource,
    hint: Option<&str>,
    (home, cwd, dir): (&str, &str, &str),
) -> Result<String, String> {
    let found = resolve_existing_resource_filesystem_path(mctx, resource, hint, home, cwd)
        .ok_or_else(|| format!("The file of {} cannot be read.", resource.name))?;
    if let Some(path) = found {
        return Ok(path);
    }
    let source = Some(trim(&resource.source)).filter(|_| resource.source != "manual");
    let candidates = [hint, source, Some(trim(&resource.origin_ref))];
    if let Some(hint) = candidates.into_iter().flatten().find(|c| looks_like_fs(c)) {
        return Err(format!("Path is not an openable file: {hint}"));
    }
    let safe = |text: &str| -> String {
        let keep = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
        text.chars()
            .map(|c| if keep(c) { c } else { '-' })
            .collect()
    };
    let extension = match resource.resource_type.as_str() {
        "skill" | "instruction" | "rule" | "agent" | "command" => "md",
        "hook" => "json",
        _ => "txt",
    };
    let name = format!("{}.{extension}", safe(&resource.name));
    let kind = safe(&resource.resource_type).replace('.', "-");
    let path = posix_join(&[dir, "editor-scratch", &kind, &name]);
    if crate::git::link_below(dir, &path) {
        return Err(format!("{path} is a link. Nothing was written."));
    }
    write_scratch(&path, &resource.content).map_err(|e| format!("Couldn't write {path}: {e}"))?;
    Ok(path)
}

/// A new file only the user reads.
fn write_scratch(path: &str, content: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(Path::new(path).parent().unwrap_or(Path::new("/")))?;
    if Path::new(path).exists() {
        std::fs::remove_file(path)?;
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?
        .write_all(content.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Home;
    use serde_json::Value;

    fn send(home: &Home, body: Value) -> (u16, Value, Vec<Vec<String>>) {
        let state = crate::state::AgentState::default();
        let (status, answer) = home.send(&state, "POST", "/v1/open-path", &body);
        let started = crate::state::locked(&state.opener.started).clone();
        (status, answer, started)
    }

    fn real(home: &Home, relative: &str) -> String {
        let path = std::fs::canonicalize(home.at(relative)).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn files_and_folders_are_opened() {
        let home = Home::new("open-path");
        home.write("notes/a.md", "x");
        home.write("notes/run", "x");
        let run = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(home.at("notes/run"), run).unwrap();
        for (body, path) in [
            (json!({"path": "~/notes"}), "notes"),
            (json!({"path": " ~/notes/a.md "}), "notes/a.md"),
            (
                json!({"path": "~/notes/a.md", "reveal": true}),
                "notes/a.md",
            ),
            (json!({"path": "~/notes/run"}), "notes/run"),
            (
                json!({"selector": "untracked:rule:x", "pathHint": "~/notes/a.md"}),
                "notes/a.md",
            ),
        ] {
            let (status, answer, started) = send(&home, body.clone());
            let path = real(&home, path);
            assert_eq!(
                (status, &answer["path"]),
                (200, &json!(path)),
                "{body} {answer}"
            );
            assert_eq!(started.len(), 1);
            if cfg!(target_os = "macos") {
                let shown = body["reveal"] == true || path.ends_with("run");
                assert_eq!(started[0].len(), if shown { 2 } else { 1 }, "{body}");
            }
        }
    }

    #[test]
    fn a_resource_without_a_file_opens_a_scratch_file() {
        let home = Home::new("open-scratch");
        home.sql(
            "INSERT INTO resources (id, type, name, description, content, metadata, source, \
             namespace, origin_kind, origin_ref, created_at, updated_at) VALUES \
             ('a', 'rule', 'pl/ain', '', 'text', '{}', 'manual', '', 'manual', '', '', ''), \
             ('b', 'rule', 'gone', '', 'text', '{}', '~/none.md', '', 'manual', '', '', '')",
        );
        let (status, answer, started) = send(&home, json!({"selector": "rule:pl/ain"}));
        assert_eq!((status, started.len()), (200, 1), "{answer}");
        let scratch = ".harnesstap/editor-scratch/rule/pl-ain.md";
        assert_eq!(home.read(scratch).as_deref(), Some("text"));
        assert_eq!(send(&home, json!({"selector": "rule:gone"})).0, 400);

        home.write("kept", "mine");
        std::fs::remove_file(home.at(scratch)).unwrap();
        std::os::unix::fs::symlink(home.at("kept"), home.at(scratch)).unwrap();
        let (status, _, started) = send(&home, json!({"selector": "rule:pl/ain"}));
        assert_eq!((status, started.len()), (400, 0));
        assert_eq!(home.read("kept").as_deref(), Some("mine"));
    }

    #[test]
    fn what_is_not_opened() {
        let home = Home::new("open-refused");
        home.write("project/a.md", "x");
        std::os::unix::fs::symlink("/usr/bin", home.at("out")).unwrap();
        for (body, error) in [
            (json!([]), "invalid_body"),
            (json!({"path": " "}), "invalid_request"),
            (json!({"path": "~/none"}), "open_path_failed"),
            (json!({"path": "~/out"}), "open_path_failed"),
            (json!({"path": "/usr/bin/env"}), "open_path_failed"),
            (json!({"path": "/etc", "reveal": true}), "open_path_failed"),
            (
                json!({"path": "~/project/a\u{FFFD}.md"}),
                "open_path_failed",
            ),
            (json!({"selector": "rule:none"}), "open_path_failed"),
            (json!({"selector": "untracked:rule:x"}), "open_path_failed"),
        ] {
            let (status, answer, started) = send(&home, body.clone());
            assert_eq!(
                (status, &answer["error"]),
                (400, &json!(error)),
                "{body} {answer}"
            );
            assert!(started.is_empty(), "{body}");
        }
    }
}
