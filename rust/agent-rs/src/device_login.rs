//! A device login under way (`pendingLogin` in `src/agent/cloud-auth-handlers.ts` and
//! `github-auth-handlers.ts`): the code shown, kept between requests, and its polls.
//!
//! Polls run one at a time. A token that arrives once the login was cancelled, or replaced by a
//! new one, is dropped.

use std::sync::Mutex;

use cloud_rs::account::Run;
use cloud_rs::device_login::{Device, Poll};
use serde_json::{Map, Value, json};

use crate::state::locked;
use crate::{Ctx, Response};

#[derive(Default)]
pub(crate) struct Login {
    polling: Mutex<()>,
    pending: Mutex<Option<Pending>>,
}

#[derive(Clone)]
pub(crate) struct Pending {
    pub device: Device,
    /// The server that gave the code.
    pub base_url: String,
    pub interval_ms: u64,
    expires_at_ms: i64,
}

impl Pending {
    fn shown(&self) -> Value {
        json!({
            "user_code": self.device.user_code,
            "verification_uri": self.device.verification_uri,
            "verification_uri_complete": self.device.verification_uri_complete,
            "expires_at": self.expires_at_ms,
        })
    }
}

/// The texts of one login.
pub(crate) struct Words {
    pub none: &'static str,
    pub expired: &'static str,
}

pub(crate) fn now_ms() -> i64 {
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    since.as_millis() as i64
}

/// Calls `f` with what a request to the cloud or to GitHub needs of this sidecar.
pub(crate) fn with_run<T>(ctx: &Ctx, f: impl FnOnce(&Run) -> T) -> T {
    f(&Run {
        cli_version: ctx.version,
        env: &|name| ctx.env.var(name),
        now: now_ms() / 1000,
    })
}

fn failed(status: u16, message: &str) -> Response {
    Response::json(status, &json!({ "status": "error", "message": message }))
}

impl Login {
    pub fn start(&self, base_url: &str, device: Device) {
        *locked(&self.pending) = Some(Pending {
            base_url: base_url.to_owned(),
            interval_ms: device.interval * 1000,
            expires_at_ms: now_ms() + device.expires_in as i64 * 1000,
            device,
        });
    }

    pub fn clear(&self) {
        *locked(&self.pending) = None;
    }

    /// Runs `f` while no poll and no other `alone` runs: two renewals would send one refresh
    /// token twice.
    pub fn alone<T>(&self, f: impl FnOnce() -> T) -> T {
        let _one = locked(&self.polling);
        f()
    }

    /// Adds `pendingLogin` to a status while the code is valid.
    pub fn add_to(&self, status: &mut Map<String, Value>) {
        let mut pending = locked(&self.pending);
        if pending
            .as_ref()
            .is_some_and(|p| p.expires_at_ms <= now_ms())
        {
            *pending = None;
        }
        if let Some(pending) = &*pending {
            status.insert("pendingLogin".into(), pending.shown());
        }
    }

    /// One poll. `ask` asks the server, `save` stores what it authorized. `None`: signed in.
    pub fn poll(
        &self,
        words: &Words,
        ask: impl FnOnce(&Pending) -> Result<Poll, String>,
        save: impl FnOnce(&Pending, Value) -> Result<(), String>,
    ) -> Option<Response> {
        let _one = locked(&self.polling);
        let Some(asked) = locked(&self.pending).clone() else {
            return Some(failed(409, words.none));
        };
        if asked.expires_at_ms <= now_ms() {
            self.clear();
            return Some(failed(410, words.expired));
        }
        let answer = ask(&asked);
        // Held until the token is stored, so a cancel comes before or after, never in between.
        let mut pending = locked(&self.pending);
        let Some(current) = pending
            .as_mut()
            .filter(|p| p.device.device_code == asked.device.device_code)
        else {
            return Some(failed(409, words.none));
        };
        let message = match answer {
            Ok(Poll::Pending(interval)) => {
                current.interval_ms = interval;
                return Some(Response::json(
                    200,
                    &json!({ "status": "pending", "intervalMs": interval }),
                ));
            }
            Ok(Poll::Authorized(token)) => save(&asked, token).err(),
            Ok(Poll::Failed(message)) | Err(message) => Some(message),
        };
        *pending = None;
        message.map(|message| failed(502, &message))
    }
}
