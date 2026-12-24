//! The work behind `POST /v1/updates/check` and the check schedule
//! (`src/services/upstream-check-runner.ts`).

use std::time::{Duration, SystemTime};

use agent_rs::Ctx;
use agent_rs::boot::{model, open_library};
use agent_rs::update_jobs::Jobs;
use cli_rs::actions::plugin_origin::ask_catalog;
use db_rs::paths::harnesstap_dir;
use fs_layer_rs::profile_apply_lock::LockRefused;
use models_rs::Clock;
use plugin_model_rs::upstream::is_catalog_upstream_ref;
use plugin_model_rs::upstream_check::{
    UpstreamCheckRow, catalog_queries, notify_safely, run_upstream_check,
};
use serde_json::{Value, json};

use crate::auto_install;
use crate::command::with_command;
use crate::origins::update_lock;

/// Failed checks in a row before the user hears about it.
const NOTIFY_AFTER: u32 = 3;

/// Runs the check `POST /v1/updates/check` opened. Without one, runs the scheduled check when it
/// is due by the user's settings. The server calls this after it answered that request, 30 seconds
/// after its start, and every 10 minutes from then on: each time on a thread that may block.
pub fn run(ctx: &Ctx) {
    let jobs = &ctx.state.update_jobs;
    if let Some(id) = jobs.take_requested() {
        work(ctx, Job { jobs, id }, false, false);
        return;
    }
    let off = |value: String| value.eq_ignore_ascii_case("off");
    let settings = settings_rs::load_update_settings(&harnesstap_dir(ctx.env));
    if settings.mode == "off" || ctx.env.var("HARNESSTAP_UPDATE_CHECK").is_some_and(off) {
        return;
    }
    let Some(every) = settings_rs::update_frequency_ms(&settings.frequency) else {
        return;
    };
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let now = now.map_or(0, |now| now.as_secs() as i64);
    if let Some(id) = jobs.open_if_due(last_check(ctx), now, (every / 1000.0) as i64) {
        work(ctx, Job { jobs, id }, true, settings.mode == "install");
    }
}

/// `lastUpstreamCheckAt`, in seconds.
fn last_check(ctx: &Ctx) -> Option<i64> {
    let db = open_library(ctx.env).ok()?;
    let sql = "SELECT CAST(strftime('%s', MAX(checked_at)) AS INTEGER) FROM upstream_checks";
    db.conn.query_row(sql, [], |row| row.get(0)).ok()?
}

/// A job under way. One that is dropped before it ended has failed.
struct Job<'a> {
    jobs: &'a Jobs,
    id: String,
}

impl Job<'_> {
    fn end(mut self, state: &str, more: Value) {
        self.jobs.finish(&std::mem::take(&mut self.id), state, more);
    }
}

impl Drop for Job<'_> {
    fn drop(&mut self) {
        if !self.id.is_empty() {
            let error = json!({ "error": "The check stopped before its end." });
            self.jobs.finish(&self.id, "failed", error);
        }
    }
}

fn work(ctx: &Ctx, job: Job, scheduled: bool, install: bool) {
    let _lock = if scheduled {
        match update_lock(ctx, Duration::ZERO) {
            Ok(lock) => Some(lock),
            Err(LockRefused::Busy(_)) => {
                let skipped = "another plugin update is running";
                return job.end("done", json!({ "checked": 0, "skipped": skipped }));
            }
            Err(LockRefused::Io(e)) => return failed(ctx, job, &e.to_string()),
        }
    } else {
        None
    };
    let rows = match check(ctx) {
        Ok(rows) => rows,
        Err(message) => return failed(ctx, job, &message),
    };
    let mut more = json!({ "checked": rows.len() });
    if install {
        match auto_install::run(ctx) {
            Ok(installed) => more["installed"] = json!(installed),
            Err(message) => return failed(ctx, job, &message),
        }
    }
    note_outcome(ctx, unreachable(&rows));
    job.end("done", more);
}

fn failed(ctx: &Ctx, job: Job, message: &str) {
    note_outcome(ctx, Some(message));
    job.end("failed", json!({ "error": message }));
}

/// `runUpstreamCheck()`.
fn check(ctx: &Ctx) -> Result<Vec<UpstreamCheckRow>, String> {
    let db = open_library(ctx.env)?;
    let mctx = model(&db, ctx.env);
    let answers = if catalog_queries(&mctx, None)?.is_empty() {
        Vec::new()
    } else {
        with_command(ctx, |command| ask_catalog(command, &db, &mctx, None, &[]))?.1
    };
    let tx = db.conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let rows = run_upstream_check(&mctx, None, &answers)?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(rows)
}

/// Why no catalog answered, when some were asked.
fn unreachable(rows: &[UpstreamCheckRow]) -> Option<&str> {
    let mut asked = rows
        .iter()
        .filter(|row| is_catalog_upstream_ref(&row.reference))
        .peekable();
    let first = *asked.peek()?;
    asked
        .all(|row| row.status == "unreachable")
        .then_some(first.message.as_str())
        .map(|message| match message {
            "" => "The catalog did not answer.",
            message => message,
        })
}

/// `recordCheckOutcome`: a notification a day at most, once some checks in a row failed.
fn note_outcome(ctx: &Ctx, failure: Option<&str>) {
    let failures = ctx.state.update_jobs.note_outcome(failure.is_some());
    let Some(message) = failure.filter(|_| failures >= NOTIFY_AFTER) else {
        return;
    };
    let Ok(db) = open_library(ctx.env) else {
        return;
    };
    let mctx = model(&db, ctx.env);
    let today = models_rs::SystemClock.now_iso();
    notify_safely(
        &mctx,
        ("check_failed", ""),
        "Checking for plugin updates keeps failing",
        &format!("{failures} checks in a row failed. Last error: {message}"),
        &json!({ "version": &today[..10], "failures": failures }),
    );
}

#[cfg(test)]
mod tests {
    use agent_rs::Request;
    use agent_rs::state::AgentState;
    use serde_json::{Value, json};

    use super::run;
    use crate::test_support::{Home, cloud, package};

    const SINCE: &str =
        r#"{"items":[{"ref":"acme/tools/tool","latest_in_range":"1.1.0","latest_major":"1.1.0"}]}"#;

    /// A home that uses `tool` 1.0.0 of `acme/tools`, as it was published if `edited` is not set.
    fn home(name: &str, mode: &str, edited: bool) -> Home {
        let home = Home::new(name);
        home.write(
            ".harnesstap/config.jsonc",
            &format!(r#"{{"updates":{{"mode":"{mode}","frequency":"daily"}}}}"#),
        );
        home.sql("SELECT 1");
        let (root, _requests) = cloud(vec![package("tool", json!({}))]);
        home.signed_in(&root);
        let pull = r#"{"selector":"acme/tools/tool@1.0.0"}"#;
        let (status, body) = home.json("POST", "/v1/catalogs/plugins/pull", pull);
        assert_eq!(status, 200, "{body}");
        if edited {
            home.sql("UPDATE resources SET content = 'mine'");
        }
        home
    }

    fn answer(home: &Home, state: &AgentState, method: &str, target: &str) -> Value {
        let request = Request {
            method: method.into(),
            target: target.into(),
            headers: vec![("Authorization".into(), "Bearer t".into())],
            body: Vec::new(),
        };
        let answer = home.with(state, |ctx| crate::handle(&request, ctx));
        serde_json::from_slice(&answer.unwrap().body).unwrap()
    }

    /// Asks for a check, has it run, and gives the job.
    fn requested(home: &Home, state: &AgentState) -> Value {
        let opened = answer(home, state, "POST", "/v1/updates/check");
        home.with(state, run);
        let id = opened["job_id"].as_str().unwrap();
        answer(home, state, "GET", &format!("/v1/updates/check/{id}"))
    }

    #[test]
    fn a_requested_check_stores_what_the_catalog_has() {
        let home = home("check-asked", "off", false);
        let (root, _requests) = cloud(vec![(200, SINCE.to_owned())]);
        home.signed_in(&root);
        let state = AgentState::default();
        let job = requested(&home, &state);
        assert_eq!(
            (&job["state"], &job["checked"]),
            (&json!("done"), &json!(1)),
            "{job}"
        );
        let updates = answer(&home, &state, "GET", "/v1/updates");
        assert_eq!(updates["rows"][0]["status"], "update", "{updates}");
    }

    #[test]
    fn catalogs_that_stay_silent_are_notified_once() {
        let home = home("check-silent", "off", false);
        home.signed_in("http://127.0.0.1:1");
        let state = AgentState::default();
        let count = |home: &Home| {
            let notes = answer(home, &state, "GET", "/v1/notifications").to_string();
            notes.matches("keeps failing").count()
        };
        for (_, notified) in [(1, 0), (2, 0), (3, 1), (4, 1)] {
            assert_eq!(requested(&home, &state)["state"], "done");
            assert_eq!(count(&home), notified);
        }
    }

    #[test]
    fn a_scheduled_check_runs_when_due_and_not_at_all_when_off() {
        let home = home("check-schedule", "off", false);
        home.signed_in("http://127.0.0.1:1");
        let state = AgentState::default();
        home.with(&state, run);
        assert_eq!(
            answer(&home, &state, "GET", "/v1/updates")["rows"],
            json!([])
        );
        home.write(
            ".harnesstap/config.jsonc",
            r#"{"updates":{"mode":"check"}}"#,
        );
        home.with(&state, run);
        let first = answer(&home, &state, "GET", "/v1/updates")["rows"].clone();
        assert_eq!(first[0]["status"], "unreachable");
        home.with(&state, run);
        assert_eq!(answer(&home, &state, "GET", "/v1/updates")["rows"], first);
    }

    /// A due check in install mode, for a catalog that then has 1.1.0.
    fn install(home: &Home) -> Vec<String> {
        let old = package("tool", json!({}));
        let new = (
            200,
            old.1
                .replace("1.0.0", "1.1.0")
                .replace("\\nc\\n", "\\nnew\\n"),
        );
        let (root, _requests) = cloud(vec![(200, SINCE.to_owned()), old, new]);
        home.signed_in(&root);
        home.with(&AgentState::default(), run);
        let db = rusqlite::Connection::open(home.library()).unwrap();
        let mut heads = db
            .prepare("SELECT version || IIF(frozen_at IS NULL, '', ' kept') FROM plugins WHERE name = 'tool' ORDER BY 1")
            .unwrap();
        let heads = heads.query_map([], |row| row.get(0)).unwrap();
        heads.collect::<Result<_, _>>().unwrap()
    }

    #[test]
    fn install_mode_keeps_the_version_it_replaces() {
        let home = home("install", "install", false);
        assert_eq!(install(&home), ["1.0.0 kept", "1.1.0"]);
    }

    /// The pulled resource is also in the plugin `other`.
    fn shared(name: &str) -> Home {
        let home = home(name, "install", false);
        home.profile("other-id", "other", false);
        home.sql(
            "INSERT INTO plugin_resources (plugin_id, resource_id, \"order\")
             SELECT 'other-id', id, 0 FROM resources",
        );
        home
    }

    /// The resources `other` uses.
    fn used_by_other(home: &Home) -> Vec<String> {
        let db = rusqlite::Connection::open(home.library()).unwrap();
        let mut rows = db
            .prepare(
                "SELECT r.id || r.content || r.updated_at FROM resources r
                 JOIN plugin_resources pr ON pr.resource_id = r.id
                 WHERE pr.plugin_id = 'other-id'",
            )
            .unwrap();
        let rows = rows.query_map([], |row| row.get(0)).unwrap();
        rows.collect::<Result<_, _>>().unwrap()
    }

    #[test]
    fn install_mode_skips_a_plugin_whose_resource_another_one_uses() {
        let home = shared("install-shared");
        home.sql(
            "UPDATE resources SET origin_kind = 'marketplace_link', origin_ref = 'acme/tools/tool'",
        );
        let before = used_by_other(&home);
        assert_eq!(before.len(), 1);
        assert_eq!(install(&home), ["1.0.0"]);
        assert_eq!(used_by_other(&home), before);
        // The row says why; the stored check still offers the update.
        let old = package("tool", json!({}));
        let new = (
            200,
            old.1
                .replace("1.0.0", "1.1.0")
                .replace("\\nc\\n", "\\nnew\\n"),
        );
        let (root, _requests) = cloud(vec![old, new]);
        home.signed_in(&root);
        let rows = home
            .with(&AgentState::default(), crate::auto_install::run)
            .unwrap();
        assert_eq!(
            (&rows[0]["status"], &rows[0]["message"]),
            (
                &json!("skipped"),
                &json!("would change skill:a, which other also uses; install skipped")
            )
        );
    }

    #[test]
    fn install_mode_writes_beside_a_resource_that_is_not_linked_to_the_origin() {
        let home = shared("install-beside");
        let before = used_by_other(&home);
        assert_eq!(install(&home), ["1.0.0 kept", "1.1.0"]);
        assert_eq!(used_by_other(&home), before);
    }

    #[test]
    fn install_mode_leaves_a_plugin_with_local_edits_alone() {
        let home = home("install-edited", "install", true);
        assert_eq!(install(&home), ["1.0.0"]);
    }
}
