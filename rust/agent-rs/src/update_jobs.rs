//! The checks for plugin updates one sidecar runs (the jobs of
//! `src/services/upstream-check-runner.ts`): one at a time, the last ones stay readable.
//! `POST /v1/updates/check` opens a job; `agent_commands_rs::update_check::run` does its work.

use std::sync::Mutex;

use models_rs::{Clock, SystemClock};
use serde_json::{Value, json};

use crate::state::locked;

const JOBS_KEPT: usize = 20;

#[derive(Default)]
struct Inner {
    jobs: Vec<Value>,
    /// The job that is not over.
    active: Option<String>,
    /// Whether nothing works on the active job yet.
    requested: bool,
    failures: u32,
    last_scheduled: Option<i64>,
}

impl Inner {
    fn open(&mut self) -> Value {
        let id = uuid::Uuid::new_v4().to_string();
        let job = json!({
            "job_id": id, "state": "running", "started_at": SystemClock.now_iso(),
        });
        if self.jobs.len() == JOBS_KEPT {
            self.jobs.remove(0);
        }
        self.jobs.push(job.clone());
        self.active = Some(id);
        job
    }
}

#[derive(Default)]
pub struct Jobs(Mutex<Inner>);

impl Jobs {
    /// The job that runs, or a new one for [`Jobs::take_requested`].
    pub(crate) fn request(&self) -> Value {
        let mut inner = locked(&self.0);
        match inner.active.clone().and_then(|id| find(&inner.jobs, &id)) {
            Some(job) => job,
            None => {
                inner.requested = true;
                inner.open()
            }
        }
    }

    pub(crate) fn get(&self, id: &str) -> Option<Value> {
        find(&locked(&self.0).jobs, id)
    }

    /// The id of the requested job nothing works on yet, which is then the caller's to
    /// [`Jobs::finish`].
    pub fn take_requested(&self) -> Option<String> {
        let mut inner = locked(&self.0);
        std::mem::take(&mut inner.requested)
            .then(|| inner.active.clone())
            .flatten()
    }

    /// A new job when no check runs and the last one, `stored` in the library or tried since the
    /// start, is `every` seconds old at `now`.
    pub fn open_if_due(&self, stored: Option<i64>, now: i64, every: i64) -> Option<String> {
        let mut inner = locked(&self.0);
        let last = stored.max(inner.last_scheduled);
        if inner.active.is_some() || last.is_some_and(|last| now - last < every) {
            return None;
        }
        inner.last_scheduled = Some(now);
        inner.open();
        inner.active.clone()
    }

    /// Ends the job `id` as `state`, with the fields of `more`.
    pub fn finish(&self, id: &str, state: &str, more: Value) {
        let mut inner = locked(&self.0);
        if let Some(job) = inner.jobs.iter_mut().find(|job| job["job_id"] == id) {
            for (key, value) in more.as_object().into_iter().flatten() {
                job[key] = value.clone();
            }
            job["state"] = json!(state);
            job["finished_at"] = json!(SystemClock.now_iso());
        }
        if inner.active.as_deref() == Some(id) {
            inner.active = None;
        }
    }

    /// Notes whether a check got its answers: how many in a row did not.
    pub fn note_outcome(&self, failed: bool) -> u32 {
        let mut inner = locked(&self.0);
        inner.failures = if failed { inner.failures + 1 } else { 0 };
        inner.failures
    }
}

fn find(jobs: &[Value], id: &str) -> Option<Value> {
    jobs.iter().find(|job| job["job_id"] == id).cloned()
}
