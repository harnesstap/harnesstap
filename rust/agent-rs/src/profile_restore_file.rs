//! `POST /v1/profiles/:name/restore-file` (`handleProfileRestoreFile` in
//! `src/agent/profile-restore-file-handlers.ts`, `restoreManagedFile` in
//! `src/services/profile-restore-file.ts`): writes the expected content of one managed file.
//!
//! Answered: every body check, a profile that is missing or not tagged `profile`, and a project
//! where no harness is detected (or `harness` filters them all out), which has no expected files,
//! so the answer is always `Path is not a managed file` and nothing is written. Every branch that
//! could reach the write is held before any write.
//!
//! Held (`None`, the original answers): the same branches as `profile_file_diff`: the home scope
//! for a profile and for `empty`, a project where a harness is detected, a relative project path,
//! a project folder with a git `origin` or a stored snapshot, a name `decodeURIComponent` rejects,
//! a path or project path holding U+FFFD, and a library that cannot be read.

use crate::profile_file_diff::{
    failed, not_managed, parse_request, project_root_without_expected_files,
};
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
    // No expected files, so nothing matches and nothing is written.
    let message = match project_root_without_expected_files(&parsed, ctx)? {
        Ok(_) => not_managed(&parsed.path),
        Err(message) => message,
    };
    failed("restore_file_failed", message)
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

    /// Every branch that could reach the write holds, and nothing on disk changes.
    #[test]
    fn branches_that_could_write_hold_before_touching_anything() {
        let root = std::env::temp_dir().join(format!("agent-rs-restore-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        crate::boot::boot(&env).unwrap();
        let db = rusqlite::Connection::open(home.join(".harnesstap/harnesstap.db")).unwrap();
        let project = |name: &str| root.join(name).to_string_lossy().into_owned();
        let (claude, snap, origin, bare) = (
            project("claude"),
            project("snap"),
            project("origin"),
            project("bare"),
        );
        db.execute_batch(&format!(
            "INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, \
             tags, dirty, created_at, updated_at) VALUES ('01JDT000000000000000000001', 'work', \
             '1.0.0', '', '', 'authored', '', '[\"profile\"]', 0, '', ''); \
             INSERT INTO projects (id, git_origin, local_id, name, local_path, tracked_at, \
             created_at) VALUES ('p', '', 'path:{snap}', 'snap', '{snap}', '', ''); \
             INSERT INTO snapshots (id, project_id, created_at) VALUES ('s', 'p', '');"
        ))
        .unwrap();
        drop(db);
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

        let ctx = Ctx {
            token: "t",
            port: 0,
            version: "0",
            first_run: false,
            env: &env,
        };
        let in_project = |dir: &str, path: &str| {
            format!(r#"{{"scope":"project","projectPath":"{dir}","path":"{path}"}}"#)
        };
        let held = [
            post("work", r#"{"scope":"home","path":".claude/CLAUDE.md"}"#),
            post("empty", r#"{"scope":"home","path":".claude/CLAUDE.md"}"#),
            post("work", &in_project(&claude, "CLAUDE.md")),
            post("work", &in_project(&snap, "CLAUDE.md")),
            post("work", &in_project(&origin, "CLAUDE.md")),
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
        let answered = crate::handle(&post("work", &in_project(&bare, "CLAUDE.md")), &ctx).unwrap();
        assert_eq!(answered.status, 400);
        assert_eq!(
            std::fs::read_to_string(root.join("claude/CLAUDE.md")).unwrap(),
            "mine\n"
        );
        for dir in ["bare", "snap", "origin"] {
            assert!(!root.join(dir).join("CLAUDE.md").exists());
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
