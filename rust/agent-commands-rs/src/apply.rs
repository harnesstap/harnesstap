//! `POST /v1/apply` (`src/agent/parity-handlers/apply.ts`): a plugin applied to the home, or
//! plugins to a project, for real or as a dry run. A dry run changes nothing.

use agent_rs::body::request_json;
use agent_rs::boot::{model, open_library};
use agent_rs::switch::{self, apply_error, cwd, lock_error, owned_overwrite, replace_options};
use agent_rs::{Ctx, Request, Response, host_pins};
use emit_rs::js::trim;
use fs_layer_rs::profile_apply_lock::ProfileApplyLock;
use js_json_rs::JsonValue;
use plugin_model_rs::profile::is_profile_plugin;
use plugin_model_rs::resolve_plugin_selector;
use serde_json::{Value, json};
use serializers_rs::materialize::ConflictPolicy;
use serializers_rs::profile_apply::{ProfileApplyOptions, apply_profile, dry_run_profile};

use crate::catalogs::{answered, internal};
use crate::error;
use crate::project_apply;

/// `ParsedApplyBody`.
pub(crate) struct Asked {
    pub plugins: Vec<String>,
    /// The project folder; `None` for the home.
    pub project: Option<String>,
    pub skip: bool,
    pub dry_run: bool,
    confirmed: bool,
    pub harness: Option<String>,
    pub force: bool,
    pub update: bool,
    pub force_remove: bool,
}

/// `parseBody`.
fn parse(body: &JsonValue) -> Result<Asked, Response> {
    let invalid = |message: &str| error(400, "invalid_body", message);
    if !matches!(body, JsonValue::Object(_)) {
        return Err(invalid("Body must be a JSON object"));
    }
    let home = match body.get("scope") {
        Some(JsonValue::String(scope)) if scope == "home" => true,
        Some(JsonValue::String(scope)) if scope == "project" => false,
        _ => {
            return Err(error(400, "invalid_scope", "scope must be home or project"));
        }
    };
    let names = || {
        error(
            400,
            "invalid_plugins",
            "plugins must be an array of strings",
        )
    };
    let Some(JsonValue::Array(given)) = body.get("plugins") else {
        return Err(names());
    };
    let mut plugins = Vec::new();
    for entry in given {
        match entry {
            JsonValue::String(name) if !trim(name).is_empty() => {
                plugins.push(trim(name).to_owned());
            }
            _ => return Err(names()),
        }
    }
    if home && plugins.len() != 1 {
        let message = "Global apply accepts exactly one plugin.";
        return Err(error(400, "invalid_plugins", message));
    }
    let skip = match body.get("onConflict") {
        None => false,
        Some(JsonValue::String(policy)) if policy == "replace" => false,
        Some(JsonValue::String(policy)) if policy == "skip" => true,
        Some(_) => return Err(invalid("onConflict must be replace or skip")),
    };
    let flag = |key: &str| match body.get(key) {
        None => Ok(false),
        Some(JsonValue::Bool(set)) => Ok(*set),
        Some(_) => Err(invalid(&format!("{key} must be a boolean"))),
    };
    let text = |key: &str| match body.get(key) {
        None => Ok(None),
        Some(JsonValue::String(text)) => {
            Ok(Some(trim(text).to_owned()).filter(|text| !text.is_empty()))
        }
        Some(_) => Err(invalid(&format!("{key} must be a string"))),
    };
    let mut asked = Asked {
        plugins,
        skip,
        dry_run: flag("dryRun")?,
        confirmed: flag("confirmOwnedOverwrite")?,
        harness: text("harness")?,
        force: flag("force")?,
        update: flag("update")?,
        force_remove: flag("forceRemove")?,
        project: text("projectPath")?,
    };
    if home {
        asked.project = None;
    } else if asked.project.is_none() {
        let message = "projectPath is required when scope is project";
        return Err(error(400, "missing_project_path", message));
    }
    Ok(asked)
}

/// `mapApplyError`.
pub(crate) fn refused(message: impl AsRef<str>) -> Response {
    let message = message.as_ref();
    if message.to_lowercase().contains("plugin not found") {
        return error(404, "plugin_not_found", message);
    }
    error(400, "apply_failed", message)
}

/// `POST /v1/apply`.
pub(crate) fn post(request: &Request, ctx: &Ctx) -> Response {
    let Some(body) = request_json(request) else {
        return Response::json(400, &json!({ "error": "invalid_json" }));
    };
    let asked = match parse(&body) {
        Ok(asked) => asked,
        Err(refused) => return refused,
    };
    if switch::in_progress(ctx) {
        return switch::busy();
    }
    answered(match &asked.project {
        Some(project) => project_apply::run(ctx, &asked, project),
        None => home(ctx, &asked),
    })
}

/// `executeHomeApply`. A profile becomes the active one, another plugin does not.
fn home(ctx: &Ctx, asked: &Asked) -> Result<Response, Response> {
    let selector = asked.plugins[0].as_str();
    let db = open_library(ctx.env).map_err(internal)?;
    let mctx = model(&db, ctx.env);
    let plugin = resolve_plugin_selector(&mctx, selector)
        .map_err(refused)?
        .ok_or_else(|| refused(format!("Plugin not found: {selector}")))?;
    let profile = is_profile_plugin(&plugin);
    let cwd = cwd();
    let options = ProfileApplyOptions {
        conflict_policy: if asked.skip {
            ConflictPolicy::Skip
        } else {
            ConflictPolicy::Replace
        },
        any_plugin: !profile,
        force_unicode: asked.force,
        ..replace_options(asked.harness.as_deref(), asked.force_remove, &cwd)
    };
    let mut warnings = Vec::new();
    let run = if asked.dry_run {
        dry_run_profile(&mctx, selector, &options, &mut warnings).map_err(apply_error)
    } else {
        // Held before the files are looked at: no other apply changes them in between.
        let _lock = ProfileApplyLock::acquire(ctx.env).map_err(|e| refused(lock_error(e)))?;
        host_pins::install_for(ctx, &mctx, selector, !profile).map_err(refused)?;
        if !asked.skip
            && !asked.confirmed
            && let Some(owned) = owned_overwrite(
                ctx,
                &mctx,
                selector,
                ProfileApplyOptions {
                    any_plugin: !profile,
                    force_unicode: asked.force,
                    ..replace_options(asked.harness.as_deref(), false, &cwd)
                },
            )
            .map_err(refused)?
        {
            return Err(switch::confirmation_required(&owned));
        }
        if profile {
            switch::use_unlocked(ctx, &mctx, selector, &options)
        } else {
            apply_profile(&mctx, selector, &options, &mut warnings).map_err(apply_error)
        }
    };
    for warning in &warnings {
        eprintln!("{warning}");
    }
    let run = run.map_err(refused)?;
    let mut answer = json!({ "scope": "home" });
    if run.cancelled {
        answer = json!({ "error": "apply_failed", "message": "Apply cancelled.", "scope": "home" });
    }
    if let (Value::Object(answer), Value::Object(fields)) =
        (&mut answer, run.to_value(asked.dry_run))
    {
        answer.extend(fields);
    }
    Ok(Response::json(
        if run.cancelled { 400 } else { 200 },
        &answer,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Home;

    const SKILL: &str = "---\\nname: a\\ndescription: b\\n---\\nc\\n";

    /// A library with the profile `work` and the plugin `tool`, one instruction in each, and the
    /// project `app` for Claude Code.
    fn home(name: &str) -> Home {
        let home = Home::new(name);
        home.write(".claude/.keep", "");
        home.write(
            "app/apm.yml",
            "name: app\nversion: 1.0.0\ntargets: [claude]\n",
        );
        for (id, plugin) in [("p1", "work"), ("p2", "tool")] {
            home.profile(id, plugin, false);
            home.sql(&format!(
                "INSERT INTO resources (id, type, name, description, content, metadata, source,
                 namespace, origin_kind, origin_ref, created_at, updated_at)
                 VALUES ('r-{id}', 'skill', 's-{plugin}', '', '{}', '{{}}', 'manual', '',
                 'manual', '', '', '');
                 INSERT INTO plugin_resources (plugin_id, resource_id, \"order\")
                 VALUES ('{id}', 'r-{id}', 0)",
                SKILL
                    .replace("\\n", "\n")
                    .replace("name: a", &format!("name: s-{plugin}"))
            ));
        }
        home.sql("UPDATE plugins SET tags = '[]' WHERE name = 'tool'");
        let harnesses = json!({ "global": { "registered_harnesses": ["claude-code"] } });
        let (status, answer) = home.json("PUT", "/v1/harness", &harnesses.to_string());
        assert_eq!(status, 200, "{answer}");
        home
    }

    fn send(home: &Home, body: Value) -> (u16, Value) {
        home.json("POST", "/v1/apply", &body.to_string())
    }

    /// Applies to the project `app`, with `more` in the body.
    fn to_project(home: &Home, plugins: &[&str], more: Value) -> (u16, Value) {
        let path = home.at("app");
        let mut body = json!({ "scope": "project", "projectPath": path, "plugins": plugins });
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        send(home, body)
    }

    const TOOL: &str = "app/.claude/skills/s-tool/SKILL.md";

    #[test]
    fn a_body_that_is_not_an_apply_is_refused() {
        let home = home("apply-body");
        for (body, code) in [
            (json!([]), "invalid_body"),
            (
                json!({ "scope": "both", "plugins": ["work"] }),
                "invalid_scope",
            ),
            (
                json!({ "scope": "home", "plugins": "work" }),
                "invalid_plugins",
            ),
            (
                json!({ "scope": "home", "plugins": [" "] }),
                "invalid_plugins",
            ),
            (
                json!({ "scope": "home", "plugins": ["work", "tool"] }),
                "invalid_plugins",
            ),
            (
                json!({ "scope": "home", "plugins": ["work"], "onConflict": "ask" }),
                "invalid_body",
            ),
            (
                json!({ "scope": "home", "plugins": ["work"], "dryRun": 1 }),
                "invalid_body",
            ),
            (
                json!({ "scope": "project", "plugins": ["work"] }),
                "missing_project_path",
            ),
        ] {
            let (status, answer) = send(&home, body);
            assert_eq!((status, &answer["error"]), (400, &json!(code)), "{answer}");
        }
        assert_eq!(
            home.json("POST", "/v1/apply", "{").1,
            json!({ "error": "invalid_json" })
        );
        let (status, answer) = send(&home, json!({ "scope": "home", "plugins": ["none"] }));
        assert_eq!(
            (status, &answer["error"]),
            (404, &json!("plugin_not_found"))
        );
    }

    #[test]
    fn a_profile_applied_to_the_home_becomes_the_active_one() {
        let home = home("apply-home");
        let body = |dry: bool| json!({ "scope": "home", "plugins": ["work"], "dryRun": dry });
        let (status, answer) = send(&home, body(true));
        assert_eq!(
            (status, &answer["dry_run"]),
            (200, &json!(true)),
            "{answer}"
        );
        assert!(!answer["expected_files"].as_array().unwrap().is_empty());
        assert_eq!(home.read(".claude/skills/s-work/SKILL.md"), None);
        assert_eq!(home.read(".harnesstap/active-profile.json"), None);

        let (status, answer) = send(&home, body(false));
        assert_eq!(
            (status, &answer["scope"]),
            (200, &json!("home")),
            "{answer}"
        );
        assert!(home.read(".claude/skills/s-work/SKILL.md").is_some());
        let active = home.read(".harnesstap/active-profile.json").unwrap();
        assert!(active.contains("work"), "{active}");
    }

    #[test]
    fn a_plugin_that_is_no_profile_leaves_the_active_one() {
        let home = home("apply-home-plugin");
        let (status, answer) = send(&home, json!({ "scope": "home", "plugins": ["tool"] }));
        assert_eq!(status, 200, "{answer}");
        assert!(home.read(".claude/skills/s-tool/SKILL.md").is_some());
        assert_eq!(home.read(".harnesstap/active-profile.json"), None);
    }

    #[test]
    fn files_another_plugin_installed_need_a_confirmation() {
        let home = home("apply-owned");
        home.write(".claude/skills/s-work/SKILL.md", "theirs");
        home.sql(
            "INSERT INTO imported_snapshots (id, source_kind, source_label, plugin_name, created_at)
             VALUES ('i1', 'claude-plugin', '', 'theirs', '');
             INSERT INTO imported_snapshot_installs (snapshot_id, platform_id, files, installed_at)
             VALUES ('i1', 'claude-code', '[\".claude/skills/s-work/SKILL.md\"]', '')",
        );
        let mut body = json!({ "scope": "home", "plugins": ["work"] });
        home.still(|| {
            let (status, answer) = send(&home, body.clone());
            assert_eq!(status, 409, "{answer}");
            assert_eq!(answer["error"], "owned_overwrite_confirmation_required");
            let owner = &answer["conflicts"]["conflicts"][0]["owners"][0];
            assert_eq!(owner["plugin_name"], "theirs", "{answer}");
        });
        body["confirmOwnedOverwrite"] = json!(true);
        let (status, answer) = send(&home, body);
        assert_eq!(status, 200, "{answer}");
    }

    #[test]
    fn a_dry_run_on_a_project_leaves_no_trace() {
        let home = home("apply-project-dry");
        home.still(|| {
            let (status, answer) = to_project(&home, &["tool"], json!({ "dryRun": true }));
            assert_eq!(status, 200, "{answer}");
            let files = answer["platforms"][0]["files"].to_string();
            assert!(files.contains("s-tool"), "{answer}");
            assert_eq!(answer["optedIn"], false);
        });
    }

    #[test]
    fn a_project_apply_writes_the_files_the_lock_and_a_snapshot() {
        let home = home("apply-project");
        let (status, answer) = to_project(&home, &["tool"], json!({}));
        assert_eq!(status, 200, "{answer}");
        assert!(home.read(TOOL).is_some(), "{answer}");
        assert!(answer["snapshot_id"].is_string(), "{answer}");
        let lock = std::fs::read_dir(home.at("app")).unwrap();
        assert_eq!(lock.count(), 3, "apm.yml, the lock and .claude");
        let snapshots = |home: &Home| {
            let rows = home.rows().unwrap();
            rows.iter()
                .filter(|row| row.starts_with("snapshots:"))
                .count()
        };
        let taken = snapshots(&home);

        // Nothing left to do: no snapshot.
        let (status, answer) = to_project(&home, &["tool"], json!({}));
        assert_eq!(
            (status, &answer["snapshot_id"]),
            (200, &Value::Null),
            "{answer}"
        );
        assert_eq!(snapshots(&home), taken);

        // The next plugin takes the place of the first; a file changed by hand stays.
        home.write(TOOL, "mine");
        let (status, answer) = to_project(&home, &["work"], json!({}));
        assert_eq!(status, 200, "{answer}");
        assert_eq!(home.read(TOOL).unwrap(), "mine");
        assert!(home.read("app/.claude/skills/s-work/SKILL.md").is_some());
    }

    #[test]
    fn a_file_of_the_user_stays_and_is_reported() {
        let home = home("apply-project-users");
        home.write(TOOL, "mine");
        for policy in ["skip", "replace"] {
            let (status, answer) = to_project(&home, &["tool"], json!({ "onConflict": policy }));
            assert_eq!(status, 200, "{answer}");
            let skipped = answer["platforms"][0]["skipped_files"].to_string();
            assert!(skipped.contains("s-tool"), "{answer}");
            assert_eq!(home.read(TOOL).unwrap(), "mine");
        }
    }

    #[test]
    fn several_plugins_apply_together_without_a_lock() {
        let home = home("apply-project-both");
        let (status, answer) = to_project(&home, &["tool", "work"], json!({}));
        assert_eq!(status, 200, "{answer}");
        assert!(home.read(TOOL).is_some());
        assert!(home.read("app/.claude/skills/s-work/SKILL.md").is_some());
        assert_eq!(std::fs::read_dir(home.at("app")).unwrap().count(), 2);
    }

    #[test]
    fn the_plugins_of_a_manifest_apply_without_a_selector() {
        let home = home("apply-manifest");
        let (status, answer) = to_project(&home, &[], json!({}));
        assert_eq!(
            (status, &answer["error"]),
            (400, &json!("invalid_plugins")),
            "{answer}"
        );
        home.write("app/.apm/instructions/style.instructions.md", "Be brief.\n");
        home.write(
            "app/apm.yml",
            "name: app\nversion: 1.0.0\ntargets: [claude]\nenvironments:\n  dev:\n    A: b\n",
        );
        let (status, answer) = to_project(&home, &[], json!({}));
        assert_eq!(status, 200, "{answer}");
        assert!(
            !answer["platforms"][0]["written_files"]
                .as_array()
                .unwrap()
                .is_empty(),
            "{answer}"
        );
    }

    #[test]
    fn a_refused_project_apply_writes_nothing() {
        let home = home("apply-project-refused");
        let refused = |plugins: &[&str], more: Value, code: &str| {
            home.still(|| {
                let (_, answer) = to_project(&home, plugins, more);
                assert_eq!(answer["error"], code, "{answer}");
            });
        };
        refused(&["none"], json!({}), "plugin_not_found");
        refused(&["tool"], json!({ "harness": "none" }), "apply_failed");
        let gone = home.at("gone.git");
        home.write(
            "app/apm.yml",
            &format!(
                "name: app\nversion: 1.0.0\ntargets: [claude]\ndependencies:\n  apm:\n    - git: file://{}\n",
                gone.display()
            ),
        );
        refused(&[], json!({}), "apply_failed");
        let body =
            json!({ "scope": "project", "projectPath": home.at("gone"), "plugins": ["tool"] });
        assert_eq!(send(&home, body).0, 400);
        assert!(!home.at("gone").exists());
    }
}
