//! `GET /v1/status` (`handleStatus` in `src/agent/routes.ts`: `parseStatusDepth`,
//! `detectGlobalProfileStatus` in `src/services/global-profile-drift.ts` up to the global apply
//! dry run, then `withSwitchingStatus`). No auth, as in the original.
//!
//! Answered: an invalid `depth`; an active profile whose plugin is missing or not tagged as a
//! profile, at either depth, with `projectPath` unset or naming a folder no
//! project record matches (`drift_summary.project` is then `na`). The payload is read fresh each
//! time: the original's status read cache (in its memory) answers the same once warm, but the
//! stale entry it serves while refreshing after a watched path changes (`refreshing: true`) is
//! not reproduced, a wave 4 cutover gate.
//!
//! The switch registry lives in the original sidecar's memory (#846): this answers as if no
//! switch were in progress (`switching: false`), a wave 4 cutover gate.
//!
//! Held (`None`, nothing written; the library and a project folder's git `origin` may have been
//! read first): no library, no active profile (the boot
//! always sets one, so the original could not be recorded there); a tagged profile (the global
//! apply dry run is not ported); a full depth with Claude Code or Cursor files in HOME (the live
//! harness rows and Cursor's host managed skills); a `projectPath` that is not absolute or holds
//! NUL or U+FFFD, a project to move from its path to its git origin (`migratePathProjectToOrigin`), a
//! folder a project record matches (`detectProjectDriftFromLatest`) or any project whose
//! `local_path` is not absolute; any library error; and a payload holding U+FFFD (it may come
//! from a lone surrogate the original echoes as an escape).

use models_rs::Clock;
use serde_json::{Map, Value, json};

use crate::boot::{model, open_library};
use crate::health::resolve_home_root_in;
use crate::{Ctx, Response, Target};

/// `readUpstreamCheckSummary(5)`: pending updates, then pending majors, dismissed versions left out.
pub(crate) fn upstream_check_summary(db: &db_rs::connection::Db) -> Option<Value> {
    let mut stmt = db
        .conn
        .prepare(
            "SELECT plugin_name, ref, local_version, latest_in_range, latest_major, status, dismissed_version
       FROM upstream_checks WHERE status IN ('update', 'major') ORDER BY plugin_name, ref",
        )
        .ok()?;
    let rows: Vec<[String; 7]> = stmt
        .query_map([], |r| {
            Ok([
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ])
        })
        .ok()?
        .collect::<Result<_, _>>()
        .ok()?;
    let pending = |status: &str| -> Vec<&[String; 7]> {
        rows.iter()
            .filter(|r| r[5] == status)
            .filter(|r| {
                let latest = if status == "update" { &r[3] } else { &r[4] };
                r[6] != *latest
            })
            .collect()
    };
    let (updates, majors) = (pending("update"), pending("major"));
    let items: Vec<Value> = updates
        .iter()
        .chain(&majors)
        .take(5)
        .map(|r| {
            json!({
                "plugin_name": r[0],
                "ref": r[1],
                "local_version": r[2],
                "latest_in_range": r[3],
                "latest_major": r[4],
                "status": r[5],
            })
        })
        .collect();
    Some(json!({ "count": updates.len(), "major_count": majors.len(), "items": items }))
}

/// `resolveProjectDriftSummary` where no project matches: `{ status: "na", report: null }`.
/// `None` where the original would read or move a project.
fn project_drift_na(model: &models_rs::Ctx, project_path: &str) -> Option<Value> {
    if !project_path.starts_with('/') || project_path.contains(['\0', '\u{FFFD}']) {
        return None;
    }
    let root = db_rs::paths::posix_resolve("/", project_path);
    let identity = harness_rs::project_identity::resolve_project_identity("/", &root);
    if harness_rs::project_identity::find_project_for_root(model, &identity)?
        .ok()?
        .is_some()
    {
        return None;
    }
    let projects = models_rs::project::list_projects(model).ok()?;
    if projects.iter().any(|p| {
        !p.local_path.starts_with('/') || db_rs::paths::posix_resolve("/", &p.local_path) == root
    }) {
        return None;
    }
    Some(json!({ "status": "na", "report": null }))
}

pub(crate) fn handle_status(target: &Target, ctx: &Ctx) -> Option<Response> {
    // `parseStatusDepth`.
    let full = match target.param("depth").as_deref() {
        None | Some("" | "full") => true,
        Some("fast") => false,
        Some(_) => {
            return Some(Response::json(
                400,
                &json!({ "error": "invalid_depth", "message": "depth must be fast or full" }),
            ));
        }
    };
    // `?? undefined`, then spread only when truthy. `harness` only reaches the dry run.
    let project_path = target.param("projectPath").filter(|p| !p.is_empty());
    let home = resolve_home_root_in(ctx.env);
    if full && plugin_model_rs::profile::live_harness_files_in_home(&home) {
        return None;
    }
    let active = plugin_model_rs::profile::active_profile_name(ctx.env)??;
    // A hand-back never creates the library.
    if !std::path::Path::new(&db_rs::paths::db_path(ctx.env)).exists() {
        return None;
    }
    let db = open_library(ctx.env).ok()?;
    let model = model(&db, ctx.env);
    let (profile_exists, warning) =
        plugin_model_rs::profile::status_warning_before_dry_run(&model, &active).ok()??;
    let project = match &project_path {
        None => None,
        Some(path) => Some(project_drift_na(&model, path)?),
    };
    let depth = if full { "full" } else { "fast" };

    // `computeGlobalProfilePanelStatus`: a warning on an active profile never applied is red.
    let panel = json!({ "status": "red", "reasons": ["status_warning", "profile_not_applied"] });
    let rows = || json!({ "plugins": [], "mcp": [] });
    let mut drift_summary = Map::new();
    drift_summary.insert(
        "global".into(),
        json!({ "status": "pending", "owned_changes": 0, "non_owned_changes": 0 }),
    );
    if let Some(project) = project {
        drift_summary.insert("project".into(), project);
    }

    let mut out = Map::new();
    out.insert("active_profile".into(), json!(active));
    out.insert("profile_exists".into(), json!(profile_exists));
    out.insert("applied".into(), json!(false));
    out.insert("snapshot_id".into(), Value::Null);
    out.insert("snapshot_at".into(), Value::Null);
    out.insert("stack_in_sync".into(), json!(false));
    out.insert("has_drift".into(), json!(true));
    out.insert("changes".into(), json!([]));
    out.insert("warning".into(), json!(warning));
    out.insert("depth".into(), json!(depth));
    out.insert("as_of".into(), json!(models_rs::SystemClock.now_iso()));
    out.insert("panel".into(), panel);
    out.insert(
        "harnesses".into(),
        json!({ "claude-code": rows(), "cursor": rows() }),
    );
    out.insert("drift_summary".into(), Value::Object(drift_summary));
    // `buildProfileContents` is null for a missing plugin and an untagged one.
    out.insert("contents".into(), Value::Null);
    if full {
        out.insert(
            "host_managed".into(),
            json!({ "cursor": { "skills": [], "collisions": [] } }),
        );
        // `detectNotStagedProfileResources` finds no profile to compare with.
        out.insert("untracked_resource_count".into(), json!(0));
        out.insert("not_staged_count".into(), json!(0));
    }
    out.insert("refreshing".into(), json!(false));
    out.insert("updates".into(), upstream_check_summary(&db)?);
    let unread: i64 = db
        .conn
        .query_row(
            "SELECT COUNT(*) AS n FROM notifications WHERE read_at IS NULL",
            [],
            |r| r.get(0),
        )
        .ok()?;
    out.insert("unread_count".into(), json!(unread));
    // `withSwitchingStatus`: the switch registry is the original's (#846).
    out.insert("switching".into(), json!(false));
    let body = Value::Object(out);
    if body.to_string().contains('\u{FFFD}') {
        return None;
    }
    Some(Response::json(200, &body))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh folder this test creates (and so may remove), booted as the sidecar boots.
    struct Home(std::path::PathBuf);

    impl Home {
        fn new(name: &str) -> Home {
            let root =
                std::env::temp_dir().join(format!("ht-agent-status-{name}-{}", std::process::id()));
            std::fs::create_dir(&root).unwrap();
            let home = Home(root);
            crate::boot::boot(&|n: &str| home.var(n)).unwrap();
            home
        }

        fn var(&self, name: &str) -> Option<String> {
            (name == "HOME").then(|| self.0.join("home").to_string_lossy().into_owned())
        }

        fn get(&self, target: &str) -> Option<Response> {
            let env = |n: &str| self.var(n);
            let ctx = Ctx {
                token: "t",
                port: 7474,
                version: "0.0.0",
                first_run: false,
                state: &Default::default(),
                env: &env,
            };
            handle_status(&Target::parse(target).unwrap(), &ctx)
        }

        fn sql(&self, sql: &str) {
            let env = |n: &str| self.var(n);
            open_library(&env).unwrap().conn.execute_batch(sql).unwrap();
        }

        /// Every file under the folder with its bytes.
        fn files(&self) -> Vec<(std::path::PathBuf, Vec<u8>)> {
            fn walk(dir: &std::path::Path, out: &mut Vec<(std::path::PathBuf, Vec<u8>)>) {
                for entry in std::fs::read_dir(dir).unwrap().flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        walk(&path, out);
                    } else {
                        out.push((path.clone(), std::fs::read(&path).unwrap()));
                    }
                }
            }
            let mut out = Vec::new();
            walk(&self.0, &mut out);
            out.sort();
            out
        }

        /// Asserts the request is handed back with nothing written.
        fn held(&self, target: &str) {
            let before = self.files();
            assert!(self.get(target).is_none(), "{target} was answered");
            assert!(before == self.files(), "{target} wrote files");
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn holds_what_is_not_ported_and_writes_nothing() {
        let home = Home::new("holds");
        // The boot's `global default` is a tagged profile: the dry run.
        home.held("/v1/status");
        home.held("/v1/status?depth=fast");
        home.sql("UPDATE plugins SET tags = '[]';");
        assert_eq!(home.get("/v1/status").unwrap().status, 200);
        // Relative, NUL and U+FFFD project paths, a matched project, any relative stored path.
        home.held("/v1/status?projectPath=rel/dir");
        home.held("/v1/status?projectPath=/tmp/a%00b");
        home.held("/v1/status?projectPath=/tmp/%EF%BF%BD");
        let project = home.0.join("project");
        std::fs::create_dir(&project).unwrap();
        let project = project.to_string_lossy().into_owned();
        let target = format!("/v1/status?depth=fast&projectPath={project}/");
        assert_eq!(home.get(&target).unwrap().status, 200);
        home.sql(&format!(
            "INSERT INTO projects (id, local_id, name, local_path, created_at) \
             VALUES ('p1', 'other', 'p', '{project}', 'now');"
        ));
        home.held(&target);
        home.sql("UPDATE projects SET local_path = 'relative';");
        home.held(&target);
        home.sql("DELETE FROM projects;");
        // A folder with a git origin: no project, one to move to it, then one it keys.
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&project)
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false)
        };
        assert!(git(&["init", "-q"]));
        assert!(git(&[
            "remote",
            "add",
            "origin",
            "https://example.com/x.git"
        ]));
        assert_eq!(home.get(&target).unwrap().status, 200);
        home.sql(&format!(
            "INSERT INTO projects (id, local_id, name, local_path, created_at) \
             VALUES ('p1', '{}', 'p', '/elsewhere', 'now');",
            harness_rs::project_identity::path_project_id("/", &project)
        ));
        home.held(&target);
        home.sql("UPDATE projects SET local_id = '', git_origin = 'https://example.com/x';");
        home.held(&target);
        home.sql("DELETE FROM projects;");
        // Live harness files at full depth; fast depth does not read them.
        std::fs::create_dir(home.0.join("home/.cursor")).unwrap();
        home.held("/v1/status");
        assert_eq!(home.get("/v1/status?depth=fast").unwrap().status, 200);
        std::fs::remove_dir(home.0.join("home/.cursor")).unwrap();
        // A lone surrogate in the pointer reads as U+FFFD, which the original echoes escaped.
        let pointer = home.0.join("home/.harnesstap/active-profile.json");
        std::fs::write(&pointer, "{\"name\":\"x\\udc00\"}").unwrap();
        home.held("/v1/status");
        // No active profile: the boot always sets one, so it is not recorded.
        std::fs::remove_file(&pointer).unwrap();
        home.held("/v1/status");
        // No library: handed back without creating it.
        std::fs::write(&pointer, "{\"name\":\"ghost\"}").unwrap();
        let db = home.0.join("home/.harnesstap/harnesstap.db");
        std::fs::remove_file(&db).unwrap();
        home.held("/v1/status?depth=fast");
        assert!(!db.exists());
        // The depth is checked first.
        assert_eq!(home.get("/v1/status?depth=no").unwrap().status, 400);
    }
}
