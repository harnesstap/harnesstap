//! `POST /v1/profiles/:name/restore-file` (`handleProfileRestoreFile` in
//! `src/agent/profile-restore-file-handlers.ts`, `restoreManagedFile` in
//! `src/services/profile-restore-file.ts`): writes the expected content of one managed file.
//!
//! The expected files are those of the file diff (a `resource` field is ignored). The file is
//! written in place only: a path that leads out of the root, or that is a link or a folder, is
//! refused before anything is written, and a different file it replaces is first copied to
//! `~/.harnesstap/trash`. A restore in the home takes the profile apply lock.

use std::path::Path;

use fs_layer_rs::safe_removal::apply_trash_root;
use serde_json::{Value, json};
use serializers_rs::materialize::{assert_materialized_path_is_safe, serialized_file_bytes};
use serializers_rs::profile_owned_paths::normalize_managed_path;

use crate::boot::{model, open_library};
use crate::profile_discard::{lock_home, plain};
use crate::profile_expected::collect;
use crate::profile_file_diff::{Parsed, failed, not_managed, parse_request};
use crate::scope_path::{outside, stays_inside};
use crate::{Ctx, Request, Response};

/// `^/v1/profiles/([^/]+)/restore-file$`: the still-encoded name.
pub(crate) fn restore_file_segment(pathname: &str) -> Option<&str> {
    pathname
        .strip_prefix("/v1/profiles/")?
        .strip_suffix("/restore-file")
        .filter(|s| !s.is_empty() && !s.contains('/'))
}

pub(crate) fn handle_profile_restore_file(request: &Request, segment: &str, ctx: &Ctx) -> Response {
    match parse_request(request, segment, ctx, false) {
        Ok(parsed) => restore(&parsed, ctx).map_or_else(
            |message| failed("restore_file_failed", &message),
            |body| Response::json(200, &body),
        ),
        Err(response) => response,
    }
}

/// `restoreManagedFile`.
fn restore(parsed: &Parsed, ctx: &Ctx) -> Result<Value, String> {
    let _lock = (!parsed.project).then(|| lock_home(ctx)).transpose()?;
    let db = open_library(ctx.env)?;
    let mctx = model(&db, ctx.env);
    let expected = collect(parsed, ctx, &mctx)?;
    if let Some(warning) = expected.warning {
        return Err(warning);
    }
    let root = expected.root;
    let requested = normalize_managed_path(&parsed.path, None);
    let path_of = |file: &Value| file["path"].as_str().unwrap_or_default().to_owned();
    let file = expected
        .files
        .iter()
        .find(|file| {
            let path = path_of(file);
            normalize_managed_path(&path, Some(&root)) == requested
                || normalize_managed_path(&path, None) == requested
        })
        .ok_or_else(|| not_managed(&parsed.path))?;
    let relative = normalize_managed_path(&path_of(file), Some(&root));
    if !stays_inside(&root, &db_rs::paths::posix_resolve(&root, &relative)) {
        return Err(outside(&parsed.path));
    }
    let absolute = assert_materialized_path_is_safe(&root, &relative).map_err(plain)?;
    if !plainly_writable(Path::new(&absolute)) {
        return Err(format!(
            "Cannot restore {relative}: it is a link, a folder or cannot be written"
        ));
    }
    let backup = format!("{}/{}", apply_trash_root(&mctx), mctx.ids.ulid());
    restore_file(
        &backup,
        &relative,
        Path::new(&absolute),
        &serialized_file_bytes(file),
    )
    .map_err(|e| fs_layer_rs::node_error(&e, "open", &absolute))?;
    Ok(json!({"path": relative, "absolute_path": absolute}))
}

/// Writes one file back, with a copy of a different one it replaces.
pub(crate) fn restore_file(
    backup: &str,
    path: &str,
    full: &Path,
    content: &[u8],
) -> std::io::Result<()> {
    if full.exists() {
        if std::fs::read(full)? == content {
            return Ok(());
        }
        let kept = Path::new(backup).join(path);
        std::fs::create_dir_all(kept.parent().unwrap_or(Path::new(backup)))?;
        std::fs::copy(full, kept)?;
    } else if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(full, content)
}

/// Whether writing `path` plainly succeeds: an existing target is a writable file, else the
/// nearest existing folder above it is a writable folder. A link is neither.
fn plainly_writable(path: &Path) -> bool {
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        return meta.is_file() && !meta.permissions().readonly();
    }
    path.ancestors()
        .skip(1)
        .find_map(|dir| std::fs::metadata(dir).ok())
        .is_some_and(|meta| meta.is_dir() && !meta.permissions().readonly())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_file_segments() {
        assert_eq!(
            restore_file_segment("/v1/profiles/work/restore-file"),
            Some("work")
        );
        assert_eq!(restore_file_segment("/v1/profiles//restore-file"), None);
        assert_eq!(restore_file_segment("/v1/profiles/a/b/restore-file"), None);
        assert_eq!(restore_file_segment("/v1/profiles/work/file-diff"), None);
    }

    use crate::test_support::Home;

    const PROFILES: &str = r#"
        INSERT INTO resources (id, type, name, metadata, content, created_at, updated_at)
        VALUES ('m', 'mcp_server', 'db', '{"command":"npx"}', '', '', ''),
               ('a', 'agent', 'helper', '{}', 'Help.', '', '');
        INSERT INTO plugin_resources (plugin_id, resource_id, "order")
        VALUES ('01JDT000000000000000000001', 'a', 0), ('01JDT000000000000000000002', 'm', 0);"#;

    fn home(name: &str) -> Home {
        let home = Home::new(name);
        home.profile("01JDT000000000000000000001", "work", true);
        home.profile("01JDT000000000000000000002", "mcp", false);
        home.sql(PROFILES);
        home
    }

    fn body(project: Option<&Home>, folder: &str, path: &str) -> String {
        match project {
            Some(home) => json!({"scope": "project", "path": path,
                "projectPath": home.at(folder).to_string_lossy()}),
            None => json!({"scope": "home", "path": path, "harness": "claude-code"}),
        }
        .to_string()
    }

    const ROUTE: &str = "/v1/profiles/work/restore-file";
    const DIFF: &str = "/v1/profiles/work/file-diff";

    #[test]
    fn a_file_of_the_home_is_shown_and_restored() {
        let home = home("restore-home");
        home.write(".claude/agents/helper.md", "mine\n");
        let request = body(None, "", ".claude/agents/helper.md");
        let (status, diff) = home.json("POST", DIFF, &request);
        assert_eq!(
            (status, &diff["current"]),
            (200, &json!("mine\n")),
            "{diff}"
        );
        let expected = diff["expected"].as_str().unwrap();
        assert!(expected.contains("Help."));

        let (status, answer) = home.json("POST", ROUTE, &request);
        assert_eq!(status, 200, "{answer}");
        assert_eq!(answer["path"], ".claude/agents/helper.md");
        assert_eq!(
            home.read(".claude/agents/helper.md").as_deref(),
            Some(expected)
        );
        // What it replaced is kept.
        let kept = std::fs::read_dir(home.at(".harnesstap/trash"))
            .unwrap()
            .map(|e| e.unwrap().path().join(".claude/agents/helper.md"))
            .find_map(|p| std::fs::read_to_string(p).ok());
        assert_eq!(kept.as_deref(), Some("mine\n"));

        // Nothing is expected for `empty`, nor for a path the profile does not write.
        for (name, path) in [
            ("empty", ".claude/agents/helper.md"),
            ("work", ".claude/agents/other.md"),
        ] {
            let route = format!("/v1/profiles/{name}/restore-file");
            assert_eq!(home.held("POST", &route, &body(None, "", path)), Some(400));
        }
    }

    #[test]
    fn a_restore_never_leaves_the_root_or_follows_a_link() {
        let home = home("restore-links");
        let agent = ".claude/agents/helper.md";
        // The folder above the file leads out of the project.
        home.write("p/CLAUDE.md", "mine\n");
        std::fs::create_dir_all(home.at("p/.claude")).unwrap();
        std::fs::create_dir_all(home.at("elsewhere")).unwrap();
        std::os::unix::fs::symlink(home.at("elsewhere"), home.at("p/.claude/agents")).unwrap();
        assert_eq!(
            home.held("POST", ROUTE, &body(Some(&home), "p", agent)),
            Some(400)
        );
        assert_eq!(std::fs::read_dir(home.at("elsewhere")).unwrap().count(), 0);

        // The file itself is a link, to a file or to nothing.
        std::fs::create_dir_all(home.at("q/.claude/agents")).unwrap();
        home.write("q/CLAUDE.md", "mine\n");
        home.write("elsewhere/target.md", "theirs\n");
        for target in ["elsewhere/target.md", "elsewhere/nothing.md"] {
            let _ = std::fs::remove_file(home.at("q").join(agent));
            std::os::unix::fs::symlink(home.at(target), home.at("q").join(agent)).unwrap();
            assert_eq!(
                home.held("POST", ROUTE, &body(Some(&home), "q", agent)),
                Some(400)
            );
        }
        assert_eq!(
            home.read("elsewhere/target.md").as_deref(),
            Some("theirs\n")
        );

        // A file outside the root is never read either.
        home.write("secret.md", "secret");
        let request = json!({"scope": "project", "path": home.at("secret.md").to_string_lossy(),
            "projectPath": home.at("q").to_string_lossy(),
            "resource": {"type": "agent", "name": "x"}});
        let (status, answer) = home.json("POST", DIFF, &request.to_string());
        assert_eq!(status, 400, "{answer}");
        assert!(!answer.to_string().contains("\"secret\""));
    }

    #[test]
    fn a_project_file_is_written_or_the_reason_is_answered() {
        let home = home("restore-project");
        let route = "/v1/profiles/mcp/restore-file";
        home.write("p/CLAUDE.md", "mine\n");
        let answer = home.json("POST", route, &body(Some(&home), "p", ".mcp.json"));
        assert_eq!(answer.0, 200, "{}", answer.1);
        assert!(home.read("p/.mcp.json").unwrap().contains("\"db\""));

        // A live config that cannot be read whole is not merged into, so not overwritten.
        let lone = r#"{"mcpServers":{"x":{"command":"\ud800"}}}"#;
        home.write("lone/.mcp.json", lone);
        home.write("lone/CLAUDE.md", "mine\n");
        // No harness, a relative folder, a name that does not decode.
        std::fs::create_dir_all(home.at("bare")).unwrap();
        let relative = r#"{"scope":"project","projectPath":"rel","path":".mcp.json"}"#;
        for (route, request) in [
            (route, body(Some(&home), "lone", ".mcp.json")),
            (route, body(Some(&home), "bare", ".mcp.json")),
            (route, relative.to_owned()),
            ("/v1/profiles/%E0/restore-file", relative.to_owned()),
        ] {
            assert_eq!(home.held("POST", route, &request), Some(400), "{request}");
        }
        assert_eq!(home.read("lone/.mcp.json").as_deref(), Some(lone));
    }
}
