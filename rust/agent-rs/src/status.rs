//! `GET /v1/status` (`handleStatus` in `src/agent/routes.ts`, `detectGlobalProfileStatus` in
//! `src/services/global-profile-drift.ts`, `withSwitchingStatus`): whether the home still holds
//! what the active profile wrote, and what differs. Read again each time; nothing is written.
//!
//! A profile whose files cannot be worked out answers with the reason as its `warning`.

use std::collections::HashMap;

use db_rs::paths::{posix_join, posix_resolve};
use emit_rs::js::ordered_entries;
use fs_layer_rs::js_bytes::utf8_lossy;
use models_rs::Clock;
use models_rs::global_apply_snapshot::list_global_apply_snapshot_installs;
use plugin_model_rs::apply_merge::merge_plugins_for_apply;
use serde_json::{Map, Value, json};
use serializers_rs::global_profile_drift::{GlobalDrift, load_global_drift};
use serializers_rs::harness_live_status::{
    HarnessLiveStatus, PanelInput, count_missing, declared_mcp_from_files, harness_live_status,
    harnesses_value, panel_status,
};
use serializers_rs::profile_apply::CLEARED_GLOBAL_PROFILE_NAME;

use crate::boot::{model, open_library};
use crate::health::resolve_home_root_in;
use crate::host_managed::host_managed;
use crate::preview_changes::affected_resources;
use crate::profile_add_resource::Thrown;
use crate::profile_apply_preview::{declared_by_name, not_staged_files};
use crate::profile_discard::{Input, bad_request, plain};
use crate::profile_expected::project_for_root;
use crate::{Ctx, Response, Target, switch};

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

/// `resolveProjectDriftSummary`: what changed in a project since its last snapshot. A project
/// still recorded by its path is not moved to its git origin here.
fn project_drift(mctx: &models_rs::Ctx, root: &str) -> Thrown<Value> {
    let Some(project) = project_for_root(mctx, root)? else {
        return Ok(json!({ "status": "na", "report": null }));
    };
    let snapshot = models_rs::snapshot::get_latest_snapshot(mctx, &project.id).map_err(plain)?;
    let mut changes = Vec::new();
    let platforms = snapshot
        .as_ref()
        .and_then(|s| s.state["platform_files"].as_object());
    for (platform, files) in platforms.into_iter().flat_map(ordered_entries) {
        for (path, expected) in files.as_object().into_iter().flat_map(ordered_entries) {
            let kind = match std::fs::read(posix_join(&[root, path])) {
                Err(_) => "deleted",
                Ok(bytes) if Some(utf8_lossy(&bytes).as_str()) != expected.as_str() => "modified",
                Ok(_) => continue,
            };
            changes.push(json!({ "path": path, "type": kind, "platform": platform }));
        }
    }
    let has_drift = !changes.is_empty();
    Ok(json!({
        "status": if has_drift { "drifted" } else { "clean" },
        "report": {
            "project_root": root,
            "snapshot_id": snapshot.as_ref().map(|s| &s.id),
            "snapshot_label": snapshot.as_ref().map(|s| &s.label),
            "has_drift": has_drift,
            "changes": changes,
        },
    }))
}

pub(crate) fn handle_status(target: &Target, ctx: &Ctx) -> Option<Response> {
    // `parseStatusDepth`.
    let full = match target.param("depth").as_deref() {
        None | Some("" | "full") => true,
        Some("fast") => false,
        Some(_) => {
            return Some(bad_request(
                "invalid_depth",
                Some("depth must be fast or full"),
            ));
        }
    };
    let given = |name: &str| target.param(name).filter(|p| !p.is_empty());
    let project = given("projectPath");
    if project.as_ref().is_some_and(|p| !os_rs::is_absolute(p)) {
        return Some(bad_request(
            "invalid_project_path",
            Some("projectPath must be an absolute path"),
        ));
    }
    let project = project.map(|p| posix_resolve("/", &p));
    Some(
        match status(ctx, full, given("harness").as_deref(), project.as_deref()) {
            Ok(body) => Response::json(200, &body),
            Err(message) => Response::json(
                500,
                &json!({ "error": "status_failed", "message": message }),
            ),
        },
    )
}

/// `detectGlobalProfileStatus`, then `withSwitchingStatus`.
fn status(ctx: &Ctx, full: bool, harness: Option<&str>, project: Option<&str>) -> Thrown<Value> {
    let db = open_library(ctx.env).map_err(plain)?;
    let mctx = &model(&db, ctx.env);
    let home = resolve_home_root_in(ctx.env);
    let drift = load_global_drift(mctx, harness, &switch::cwd(), &mut Vec::new())
        .or_else(|e| unreadable_drift(ctx, switch::apply_error(e)))?;
    let active = drift.active_profile.as_deref();

    let installs = match &drift.snapshot_id {
        Some(id) => list_global_apply_snapshot_installs(mctx, id).map_err(plain)?,
        None => Vec::new(),
    };
    let in_snapshot = |path: &str| {
        installs.iter().any(|i| {
            i.files
                .as_array()
                .is_some_and(|files| files.iter().any(|f| f == path))
        })
    };
    let blocking = || drift.changes.iter().filter(|c| !c.is_kept());
    let owned = blocking().filter(|c| in_snapshot(&c.path)).count();
    let non_owned = blocking().count() - owned;

    let (harnesses, (missing_plugins, missing_mcp)) = if full {
        let rows = live_rows(mctx, &home, &drift)?;
        (harnesses_value(&rows), count_missing(&rows))
    } else {
        let none = || json!({ "plugins": [], "mcp": [] });
        (json!({ "claude-code": none(), "cursor": none() }), (0, 0))
    };
    let contents = match active {
        Some(name) => crate::profile_contents::build(mctx, ctx, name)?.unwrap_or_default(),
        None => Value::Null,
    };
    let host_managed = full.then(|| host_managed(&home, &contents)).transpose()?;
    let project = project.map(|root| project_drift(mctx, root)).transpose()?;

    let (mut light, mut reasons) = panel_status(&PanelInput {
        fast: !full,
        applied: drift.applied,
        has_active_profile: active.is_some(),
        stack_in_sync: drift.stack_in_sync,
        owned_drift: owned,
        non_owned_drift: non_owned,
        missing_plugins,
        missing_mcp,
        project_drifted: project.as_ref().is_some_and(|p| p["status"] == "drifted"),
        warning: drift.warning.is_some(),
        host_collisions: host_managed
            .as_ref()
            .and_then(|h| h["cursor"]["collisions"].as_array())
            .map_or(0, Vec::len),
    });
    // `withSwitchingStatus`.
    let switching = switch::in_progress(ctx);
    if switching {
        light = "yellow";
        reasons.insert(0, "switching");
    }
    let global = if !drift.applied {
        "pending"
    } else if drift.has_drift {
        "drifted"
    } else {
        "clean"
    };
    let mut summary = Map::new();
    summary.insert(
        "global".into(),
        json!({ "status": global, "owned_changes": owned, "non_owned_changes": non_owned }),
    );
    if let Some(project) = project {
        summary.insert("project".into(), project);
    }

    let mut out = Map::new();
    out.insert("active_profile".into(), json!(active));
    out.insert("profile_exists".into(), json!(drift.profile_exists));
    out.insert("applied".into(), json!(drift.applied));
    out.insert("snapshot_id".into(), json!(drift.snapshot_id));
    out.insert("snapshot_at".into(), json!(drift.snapshot_at));
    out.insert("stack_in_sync".into(), json!(drift.stack_in_sync));
    out.insert("has_drift".into(), json!(drift.has_drift));
    out.insert("changes".into(), changes(&home, &drift));
    if let Some(warning) = &drift.warning {
        out.insert("warning".into(), json!(warning));
    }
    out.insert("depth".into(), json!(if full { "full" } else { "fast" }));
    out.insert("as_of".into(), json!(models_rs::SystemClock.now_iso()));
    out.insert(
        "panel".into(),
        json!({ "status": light, "reasons": reasons }),
    );
    out.insert("harnesses".into(), harnesses);
    out.insert("drift_summary".into(), Value::Object(summary));
    out.insert("contents".into(), contents);
    if let Some(host_managed) = host_managed {
        out.insert("host_managed".into(), host_managed);
    }
    // Left out where the files cannot be scanned: the rest of the status still holds.
    if let Some(name) = active.filter(|name| full && *name != CLEARED_GLOBAL_PROFILE_NAME) {
        let input = Input {
            selector: name.to_owned(),
            project: false,
            project_path: None,
            harness: harness.map(str::to_owned),
        };
        if let Ok((_, rows)) = not_staged_files(mctx, ctx, &input) {
            out.insert("untracked_resource_count".into(), json!(rows.len()));
            out.insert("not_staged_count".into(), json!(rows.len()));
        }
    }
    // Each status is read again, so none is an older one.
    out.insert("refreshing".into(), json!(false));
    let unread = || "The library cannot be read".to_owned();
    out.insert(
        "updates".into(),
        upstream_check_summary(&db).ok_or_else(unread)?,
    );
    let count: i64 = db
        .conn
        .query_row(
            "SELECT COUNT(*) AS n FROM notifications WHERE read_at IS NULL",
            [],
            |r| r.get(0),
        )
        .map_err(plain)?;
    out.insert("unread_count".into(), json!(count));
    out.insert("switching".into(), json!(switching));
    Ok(Value::Object(out))
}

/// A profile whose files cannot be worked out: the status says why.
fn unreadable_drift(ctx: &Ctx, message: String) -> Thrown<GlobalDrift> {
    let Some(active) = plugin_model_rs::profile::active_profile_name(ctx.env) else {
        return Err(message);
    };
    Ok(GlobalDrift {
        active_profile: active,
        profile_exists: true,
        has_drift: true,
        warning: Some(message),
        ..GlobalDrift::default()
    })
}

/// The changes, each with the resources it touches.
fn changes(home: &str, drift: &GlobalDrift) -> Value {
    let expected = drift.expected_apply.iter().flat_map(|a| &a.expected_files);
    let texts: HashMap<&str, &str> = expected
        .filter_map(|f| Some((f["path"].as_str()?, f["content"].as_str()?)))
        .collect();
    drift
        .changes
        .iter()
        .map(|change| {
            let mut value = change.to_value();
            if change.changed_by.is_none()
                && let Some(expected) = texts.get(change.path.as_str())
            {
                let current = std::fs::read(posix_join(&[home, &change.path]))
                    .ok()
                    .map(|bytes| utf8_lossy(&bytes));
                value["affected_resources"] =
                    affected_resources(&change.path, expected, current.as_deref());
            }
            value
        })
        .collect()
}

/// `buildHarnessLiveStatusMap` of a full status.
fn live_rows(
    mctx: &models_rs::Ctx,
    home: &str,
    drift: &GlobalDrift,
) -> Thrown<Vec<HarnessLiveStatus>> {
    let merged = merge_plugins_for_apply(mctx, &drift.plugin_ids).map_err(plain)?;
    let run = drift.expected_apply.as_ref();
    let declared = match run {
        Some(run) => declared_mcp_from_files(&run.harnesses, &run.expected_files),
        None => declared_by_name(&merged.resources),
    };
    let resolution = run.map(|r| &r.resolution);
    harness_live_status(mctx, home, &merged.plugin_pins, resolution, &declared)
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
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn body(response: Option<Response>) -> Value {
        let response = response.expect("answered");
        let body: Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(response.status, 200, "{body}");
        body
    }

    #[test]
    fn answers_for_the_profile_the_boot_makes() {
        let home = Home::new("boot");
        let status = body(home.get("/v1/status"));
        assert_eq!(status["active_profile"], "global default");
        assert_eq!(status["applied"], false);
        assert_eq!(status["depth"], "full");
        assert_eq!(status["refreshing"], false);
        assert_eq!(status["switching"], false);
        assert_eq!(status["drift_summary"]["global"]["status"], "pending");
        assert_eq!(status["not_staged_count"], 0);
        let fast = body(home.get("/v1/status?depth=fast"));
        assert_eq!(
            fast["harnesses"]["cursor"],
            json!({"plugins": [], "mcp": []})
        );
        assert!(fast.get("host_managed").is_none());
        assert!(fast.get("not_staged_count").is_none());
    }

    #[test]
    fn refuses_what_it_cannot_read() {
        let home = Home::new("refuses");
        let status = |target: &str| home.get(target).unwrap().status;
        assert_eq!(status("/v1/status?depth=no"), 400);
        assert_eq!(status("/v1/status?projectPath=rel/dir"), 400);
    }

    #[test]
    fn a_missing_profile_and_a_skill_of_the_home_are_told() {
        let home = Home::new("told");
        let skill = home.0.join("home/.claude/skills/mine");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: mine\ndescription: d\n---\ntext\n",
        )
        .unwrap();
        let rows = |home: &Home| -> i64 {
            let env = |n: &str| home.var(n);
            let db = open_library(&env).unwrap();
            let sql = "SELECT COUNT(*) FROM resources";
            db.conn.query_row(sql, [], |r| r.get(0)).unwrap()
        };
        let before = rows(&home);
        assert_eq!(body(home.get("/v1/status"))["not_staged_count"], 1);
        assert_eq!(rows(&home), before, "a status records nothing");
        let pointer = home.0.join("home/.harnesstap/active-profile.json");
        std::fs::write(&pointer, "{\"name\":\"ghost\"}").unwrap();
        let status = body(home.get("/v1/status"));
        assert_eq!(status["profile_exists"], false);
        assert_eq!(status["contents"], Value::Null);
    }

    #[test]
    fn a_project_is_compared_with_its_last_snapshot() {
        let home = Home::new("project");
        let project = home.0.join("project");
        std::fs::create_dir(&project).unwrap();
        let project = project.to_string_lossy().into_owned();
        let target = format!("/v1/status?depth=fast&projectPath={project}/");
        let drift = || body(home.get(&target))["drift_summary"]["project"].clone();
        assert_eq!(drift(), json!({"status": "na", "report": null}));
        home.sql(&format!(
            "INSERT INTO projects (id, local_id, name, local_path, created_at) \
             VALUES ('p1', '{}', 'p', '{project}', 'now');",
            harness_rs::project_identity::path_project_id("/", &project)
        ));
        assert_eq!(drift()["status"], "clean");
        assert_eq!(drift()["report"]["snapshot_id"], Value::Null);
        home.sql(
            "INSERT INTO snapshots (id, project_id, label, state, created_at) VALUES \
             ('s1', 'p1', 'first', '{\"platform_files\":{\"cursor\":{\"a.md\":\"a\",\"b.md\":\"b\",\"c.md\":\"c\"}}}', 'now');",
        );
        std::fs::write(format!("{project}/a.md"), "a").unwrap();
        std::fs::write(format!("{project}/b.md"), "other").unwrap();
        let found = drift();
        assert_eq!(found["status"], "drifted");
        assert_eq!(
            found["report"]["changes"],
            json!([
                {"path": "b.md", "type": "modified", "platform": "cursor"},
                {"path": "c.md", "type": "deleted", "platform": "cursor"},
            ])
        );
    }
}
