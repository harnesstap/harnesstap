//! `POST /v1/profiles/:name/restore-file` (`handleProfileRestoreFile` in
//! `src/agent/profile-restore-file-handlers.ts`, `restoreManagedFile` in
//! `src/services/profile-restore-file.ts`): writes the expected content of one managed file.
//!
//! Answered: the scopes `profile_file_diff` answers (a `resource` field is ignored): every body
//! check, a profile that is missing or not tagged `profile`, a stacked dependency that is
//! missing, a project with no expected files (`Path is not a managed file`, nothing written) and
//! a project where a harness is detected, MCP servers included (looked up from `process.cwd()`
//! as `generateFiles` does): the matching expected file is written (its folders created) and
//! its paths answered.
//!
//! A write that fails answers `restore_file_failed` with Node's message.
//!
//! Held (`None`, the original answers): the same branches as `profile_file_diff`, before any
//! write.

use std::path::Path;

use serde_json::json;
use serializers_rs::profile_owned_paths::normalize_managed_path;

use crate::profile_file_diff::{expected_files, failed, not_managed, parse_request};
use crate::{Ctx, Request, Response};

/// `^/v1/profiles/([^/]+)/restore-file$`: the still-encoded name.
pub(crate) fn restore_file_segment(pathname: &str) -> Option<&str> {
    pathname
        .strip_prefix("/v1/profiles/")?
        .strip_suffix("/restore-file")
        .filter(|s| !s.is_empty() && !s.contains('/'))
}

pub(crate) fn handle_profile_restore_file(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
) -> Option<Response> {
    let parsed = match parse_request(request, segment, ctx, false)? {
        Ok(parsed) => parsed,
        Err(response) => return Some(response),
    };
    // `process.cwd()` for the MCP server lookup in `generateFiles`, as `profile_file_diff` does.
    let cwd = crate::library_resource_files::process_cwd();
    let (root, expected) = match expected_files(&parsed, ctx, cwd.as_deref())? {
        Ok(found) => found,
        Err(message) => return failed("restore_file_failed", message),
    };
    let requested = normalize_managed_path(&parsed.path, None);
    let Some(file) = expected.iter().find(|file| {
        normalize_managed_path(&file.path, Some(&root)) == requested
            || normalize_managed_path(&file.path, None) == requested
    }) else {
        return failed("restore_file_failed", not_managed(&parsed.path));
    };
    let relative = normalize_managed_path(&file.path, Some(&root));
    let absolute = serializers_rs::js::join(&[&root, &relative]);
    if !crate::scope_path::stays_inside(&root, &absolute) {
        return failed(
            "restore_file_failed",
            crate::scope_path::outside(&parsed.path),
        );
    }
    if let Some(parent) = Path::new(&absolute).parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        let message = fs_layer_rs::node_error(&e, "mkdir", &parent.to_string_lossy());
        return failed("restore_file_failed", message);
    }
    if let Err(e) = std::fs::write(&absolute, file.bytes()) {
        let message = fs_layer_rs::node_error(&e, "open", &absolute);
        return failed("restore_file_failed", message);
    }
    Some(Response::json(
        200,
        &json!({"path": relative, "absolute_path": absolute}),
    ))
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

    fn post(name: &str, body: &str) -> Request {
        Request {
            method: "POST".into(),
            target: format!("/v1/profiles/{name}/restore-file"),
            headers: vec![("Authorization".into(), "Bearer t".into())],
            body: body.as_bytes().to_vec(),
        }
    }

    /// The held branches hold before touching anything, and nothing on disk changes.
    #[test]
    fn held_branches_hold_before_touching_anything() {
        let root = std::env::temp_dir().join(format!("agent-rs-restore-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        crate::boot::boot(&env).unwrap();
        let db = rusqlite::Connection::open(home.join(".harnesstap/harnesstap.db")).unwrap();
        let project = |name: &str| root.join(name).to_string_lossy().into_owned();
        let (claude, snap, origin, bare, blob) = (
            project("claude"),
            project("snap"),
            project("origin"),
            project("bare"),
            project("blob"),
        );
        db.execute_batch(&format!(
            "INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, \
             tags, dirty, created_at, updated_at) VALUES ('01JDT000000000000000000001', 'work', \
             '1.0.0', '', '', 'authored', '', '[\"profile\"]', 0, '', ''), \
             ('01JDT000000000000000000002', 'mcp', '1.0.0', '', '', 'authored', '', \
             '[\"profile\"]', 0, '', ''), \
             ('01JDT000000000000000000003', 'pkg', '1.0.0', '', '', 'authored', '', \
             '[\"profile\"]', 0, '', ''), \
             ('01JDT000000000000000000004', 'stk', '1.0.0', '', '', 'authored', '', \
             '[\"profile\"]', 0, '', ''), \
             ('01JDT000000000000000000005', 'tl', '1.0.0', '', '', 'authored', '', '[]', 0, \
             '', ''); \
             UPDATE plugins SET claude_config = '{{\"plugins\":[{{\"id\":\"__proto__\"}}]}}' \
             WHERE name = 'tl'; \
             INSERT INTO resources (id, type, name, metadata, content, created_at, updated_at) \
             VALUES ('m', 'mcp_server', 'db', '{{\"command\":\"npx\"}}', '', '', ''), \
             ('k', 'mcp_server', 'kit', '{{\"command\":\"${{CLAUDE_PLUGIN_DATA}}/run\"}}', '', '', ''), \
             ('r', 'plugin', 'tl', '{{\"source_kind\":\"local\"}}', '', '', ''); \
             INSERT INTO plugin_resources (plugin_id, resource_id, \"order\") \
             VALUES ('01JDT000000000000000000002', 'm', 0), \
             ('01JDT000000000000000000003', 'k', 0), ('01JDT000000000000000000004', 'r', 0), \
             ('01JDT000000000000000000005', 'm', 0); \
             INSERT INTO plugin_install_files (plugin_name, plugin_version, relative_path, \
             content_hash) VALUES ('pkg', '1.0.0', 'x', ''); \
             INSERT INTO projects (id, git_origin, local_id, name, local_path, tracked_at, \
             created_at) VALUES ('p', '', 'path:{snap}', 'snap', '{snap}', '', ''); \
             INSERT INTO snapshots (id, project_id, created_at) VALUES ('s', 'p', ''); \
             INSERT INTO resource_materializations (id, resource_id, scope, root_path, \
             platform_id, path, action, ownership_key, generated_hash, created_at, updated_at, \
             managed_entries) VALUES ('rm', 'm', 'project', '{blob}', 'claude-code', '.mcp.json', \
             'edit-file', 'k', 'h', '', '', X'7B7D');"
        ))
        .unwrap();
        drop(db);
        std::fs::create_dir_all(home.join(".harnesstap/cache/agent-plugins/pkg/1.0.0")).unwrap();
        std::fs::create_dir_all(root.join("claude/.claude")).unwrap();
        std::fs::write(root.join("claude/CLAUDE.md"), "mine\n").unwrap();
        std::fs::create_dir_all(root.join("snap")).unwrap();
        std::fs::create_dir_all(root.join("origin")).unwrap();
        for args in [
            &["init", "-q"][..],
            &["remote", "add", "origin", "https://example.com/r.git"],
        ] {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(root.join("origin"))
                .status()
                .unwrap();
            assert!(status.success());
        }
        std::fs::create_dir_all(root.join("bare")).unwrap();
        std::fs::create_dir_all(root.join("blob/.claude")).unwrap();
        std::fs::write(root.join("blob/CLAUDE.md"), "mine\n").unwrap();
        // A live server holding a lone surrogate, which the original would write back as is.
        let surrogate = r#"{"mcpServers":{"x":{"command":"\ud800"}}}"#;
        std::fs::create_dir_all(root.join("lone/.claude")).unwrap();
        std::fs::write(root.join("lone/.mcp.json"), surrogate).unwrap();
        std::fs::write(root.join("lone/CLAUDE.md"), "mine\n").unwrap();
        let lone = project("lone");

        let ctx = Ctx {
            token: "t",
            port: 0,
            version: "0",
            first_run: false,
            state: &Default::default(),
            env: &env,
        };
        let in_project = |dir: &str, path: &str| {
            format!(r#"{{"scope":"project","projectPath":"{dir}","path":"{path}"}}"#)
        };
        let held = [
            // An MCP server of an installed plugin whose data folder would have to be made.
            post("pkg", &in_project(&claude, ".mcp.json")),
            // A stacked plugin's Claude Code plugin config with a `__proto__` plugin id.
            post("stk", &in_project(&claude, ".mcp.json")),
            // Managed entry records rusqlite cannot read (a blob cell).
            post("mcp", &in_project(&blob, ".mcp.json")),
            post("mcp", &in_project(&lone, ".mcp.json")),
            post("work", &in_project("rel", "CLAUDE.md")),
            post("work", &in_project(&bare, "\u{FFFD}")),
            post(
                "work",
                &in_project(&format!("{bare}/\u{FFFD}"), "CLAUDE.md"),
            ),
            post("%E0", &in_project(&bare, "CLAUDE.md")),
        ];
        for (i, request) in held.iter().enumerate() {
            assert!(crate::handle(request, &ctx).is_none(), "held request {i}");
        }
        // A detected harness with nothing in the profile has no expected files either.
        for dir in [&bare, &claude, &snap, &origin] {
            let answered =
                crate::handle(&post("work", &in_project(dir, "CLAUDE.md")), &ctx).unwrap();
            assert_eq!(answered.status, 400);
        }
        for name in ["work", "empty"] {
            let body = r#"{"scope":"home","path":"../out.md"}"#;
            let answered = crate::handle(&post(name, body), &ctx).unwrap();
            assert_eq!(answered.status, 400, "{name}");
        }
        assert!(!root.join("out.md").exists());
        assert_eq!(
            std::fs::read_to_string(root.join("claude/CLAUDE.md")).unwrap(),
            "mine\n"
        );
        assert!(!root.join("claude/.mcp.json").exists());
        assert!(!home.join(".harnesstap/plugin-data").exists());
        assert!(!root.join("blob/.mcp.json").exists());
        assert_eq!(
            std::fs::read_to_string(root.join("lone/.mcp.json")).unwrap(),
            surrogate
        );
        // An MCP server no installed package can hold is written, through `process.cwd()`.
        let answered =
            crate::handle(&post("mcp", &in_project(&claude, ".mcp.json")), &ctx).unwrap();
        assert_eq!(answered.status, 200);
        assert!(
            std::fs::read_to_string(root.join("claude/.mcp.json"))
                .unwrap()
                .contains("\"db\"")
        );
        // A link that leads nowhere may lead out of the project: refused.
        let target = root.join("claude/.mcp.json");
        std::fs::remove_file(&target).unwrap();
        std::os::unix::fs::symlink("nowhere/x", &target).unwrap();
        let message = || {
            let answered =
                crate::handle(&post("mcp", &in_project(&claude, ".mcp.json")), &ctx).unwrap();
            assert_eq!(answered.status, 400);
            let body: serde_json::Value = serde_json::from_slice(&answered.body).unwrap();
            assert_eq!(body["error"], "restore_file_failed");
            body["message"].as_str().unwrap().to_owned()
        };
        assert_eq!(message(), "Path is outside the scope: .mcp.json");
        // A write that fails is answered with Node's message, not held.
        std::fs::remove_file(&target).unwrap();
        std::fs::create_dir(&target).unwrap();
        assert_eq!(
            message(),
            format!("EISDIR: illegal operation on a directory, open '{claude}/.mcp.json'")
        );
        for dir in ["bare", "snap", "origin"] {
            assert!(!root.join(dir).join("CLAUDE.md").exists());
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
