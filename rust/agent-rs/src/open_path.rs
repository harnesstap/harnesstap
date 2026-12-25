//! `POST /v1/open-path` (`handleOpenPath` in `src/agent/open-path-handlers.ts`, with
//! `src/services/open-path.ts` and `resolveResourceEditorPath` in
//! `src/services/resource-editor-path.ts`): opens a file or a folder, or shows it in the file
//! manager.
//!
//! Every path has to be under HOME, a project or a tracked folder. Only a folder and a file of a
//! known text type are opened; anything else is shown in the file manager.

use std::io::Write;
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
        // Explorer reads its own command line, so its arguments are quoted by the caller.
        #[cfg(windows)]
        for arg in args {
            std::os::windows::process::CommandExt::raw_arg(&mut command, arg);
        }
        #[cfg(not(windows))]
        command.args(args);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        os_rs::own_group(&mut command);
        let mut child = command.spawn()?;
        std::thread::spawn(move || child.wait());
        Ok(())
    }

    /// `openPathInSystemEditor`, or `revealPathInFileManager` with `reveal`. `path` is a real
    /// path.
    fn open(&self, path: &str, reveal: bool) -> Result<(), String> {
        let mac = cfg!(target_os = "macos");
        if cfg!(windows) {
            // A Windows file name has no `"`. `cmd /c start` would read `&` in a name.
            let quoted = format!("\"{}\"", path.replace('/', "\\"));
            let argument = match decide(path, reveal, mac)? {
                Action::Reveal => format!("/select,{quoted}"),
                Action::Edit | Action::Browse => quoted,
            };
            return self
                .start("explorer", &[&argument])
                .map_err(|e| format!("Couldn't open {path}: {e}"));
        }
        let parent = Path::new(path).parent().and_then(Path::to_str);
        let started = match (mac, decide(path, reveal, mac)?) {
            (true, Action::Reveal) => self.start("open", &["-R", path]),
            (true, Action::Edit) => self.start("open", &["-t", path]),
            (true, Action::Browse) => self.start("open", &[path]),
            (false, Action::Reveal) => self.start("xdg-open", &[parent.unwrap_or("/")]),
            (false, Action::Edit | Action::Browse) => self.start("xdg-open", &[path]),
        };
        started.map_err(|e| format!("Couldn't open {path}: {e}"))
    }
}

/// What is done with a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    /// A text file, in the text editor.
    Edit,
    /// A folder, in the file manager.
    Browse,
    /// Shown in its folder, not opened.
    Reveal,
}

/// The text files HarnessTap manages, by extension.
const TEXT_TYPES: [&str; 10] = [
    "json", "jsonc", "markdown", "md", "mdc", "mdx", "toml", "txt", "yaml", "yml",
];

/// What to do with `path`; an error when it cannot be read or is not a real path.
fn decide(path: &str, reveal: bool, mac: bool) -> Result<Action, String> {
    let at = Path::new(path);
    let unreadable = |e: std::io::Error| format!("Couldn't read {path}: {e}");
    if os_rs::canonicalize(at).map_err(unreadable)? != at {
        return Err(format!("{path} is a link."));
    }
    let meta = std::fs::symlink_metadata(at).map_err(unreadable)?;
    let extension = at.extension().map(|e| e.to_string_lossy().to_lowercase());
    if meta.is_dir() {
        // macOS may take a folder with an extension for an application or a document.
        let package = mac && (extension.is_some() || at.join("Contents").exists());
        return Ok(if package {
            Action::Reveal
        } else {
            Action::Browse
        });
    }
    let text = extension.is_some_and(|e| TEXT_TYPES.contains(&e.as_str()));
    let plain = meta.is_file() && os_rs::mode(&meta) & 0o111 == 0;
    Ok(if text && plain && !reveal {
        Action::Edit
    } else {
        Action::Reveal
    })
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
    let (selector, path) = (string("selector"), string("path"));
    // Kept as sent: the error for an untracked file names it whole.
    let hint = string("pathHint").and(match body.get("pathHint") {
        Some(JsonValue::String(s)) => Some(s.as_str()),
        _ => None,
    });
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
        return Err(format!("Path is not an openable file: {}", trim(hint)));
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
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    os_rs::create_mode(&mut options, 0o600);
    options.open(path)?.write_all(content.as_bytes())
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
        let path = os_rs::canonicalize(home.at(relative)).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn files_and_folders_are_opened() {
        let home = Home::new("open-path");
        home.write("notes/a.md", "x");
        home.write("notes/run", "x");
        os_rs::set_mode(home.at("notes/run"), 0o755).unwrap();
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
                let flag = match path.rsplit('/').next() {
                    Some("notes") => None,
                    Some("a.md") if body["reveal"] != true => Some("-t"),
                    _ => Some("-R"),
                };
                let args: Vec<&str> = flag.into_iter().chain([path.as_str()]).collect();
                assert_eq!(started[0], args, "{body}");
            }
        }
    }

    fn decided(home: &Home, relative: &str, reveal: bool, mac: bool) -> Action {
        decide(&real(home, relative), reveal, mac).unwrap()
    }

    #[test]
    fn known_text_types_are_edited() {
        let home = Home::new("open-text");
        for name in [
            "a.md", "a.MDC", "a.json", "a.jsonc", "a.toml", "a.yaml", "a.yml", "a.txt",
        ] {
            home.write(name, "x");
            for mac in [true, false] {
                assert_eq!(decided(&home, name, false, mac), Action::Edit, "{name}");
                assert_eq!(decided(&home, name, true, mac), Action::Reveal, "{name}");
            }
        }
    }

    #[test]
    fn other_files_are_shown() {
        let home = Home::new("open-other");
        for name in [
            "a",
            ".md",
            "a.sh",
            "a.command",
            "a.html",
            "a.desktop",
            "a.md.webloc",
        ] {
            home.write(name, "x");
            for mac in [true, false] {
                assert_eq!(decided(&home, name, false, mac), Action::Reveal, "{name}");
            }
        }
        home.write("run.md", "x");
        os_rs::set_mode(home.at("run.md"), 0o755).unwrap();
        assert_eq!(decided(&home, "run.md", false, true), Action::Reveal);
    }

    #[test]
    fn folders_with_an_extension_are_shown_on_macos() {
        let home = Home::new("open-folders");
        for name in [
            "a.app",
            "a.workflow",
            "a.pkg",
            "a.prefPane",
            "a.bundle",
            "a.other",
        ] {
            home.write(&format!("{name}/x"), "x");
            assert_eq!(decided(&home, name, false, true), Action::Reveal, "{name}");
            assert_eq!(decided(&home, name, false, false), Action::Browse, "{name}");
        }
        home.write("plain/Contents/x", "x");
        assert_eq!(decided(&home, "plain", false, true), Action::Reveal);
        for name in ["skills/x", ".claude/x"] {
            home.write(name, "x");
            let folder = name.trim_end_matches("/x");
            assert_eq!(
                decided(&home, folder, false, true),
                Action::Browse,
                "{name}"
            );
        }
    }

    #[test]
    fn a_path_that_is_not_real_or_not_there_is_refused() {
        let home = Home::new("open-links");
        home.write("a.md", "x");
        os_rs::symlink(home.at("a.md"), home.at("b.md")).unwrap();
        let folder = std::path::PathBuf::from(real(&home, "a.md"));
        for name in ["b.md", "none.md"] {
            let path = folder.with_file_name(name);
            assert!(
                decide(path.to_str().unwrap(), true, true).is_err(),
                "{name}"
            );
        }
    }

    /// The file a link leads to is what counts, not the link's name.
    #[test]
    fn a_link_is_resolved_first() {
        let home = Home::new("open-resolved");
        home.write("tool.sh", "x");
        os_rs::symlink(home.at("tool.sh"), home.at("notes.md")).unwrap();
        let (status, answer, started) = send(&home, json!({"path": "~/notes.md"}));
        let tool = real(&home, "tool.sh");
        assert_eq!((status, &answer["path"]), (200, &json!(tool)));
        if cfg!(target_os = "macos") {
            assert_eq!(started, [["-R".to_owned(), tool]]);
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
        os_rs::symlink(home.at("kept"), home.at(scratch)).unwrap();
        let (status, _, started) = send(&home, json!({"selector": "rule:pl/ain"}));
        assert_eq!((status, started.len()), (400, 0));
        assert_eq!(home.read("kept").as_deref(), Some("mine"));
    }

    #[test]
    fn what_is_not_opened() {
        let home = Home::new("open-refused");
        home.write("project/a.md", "x");
        os_rs::symlink("/usr/bin", home.at("out")).unwrap();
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
