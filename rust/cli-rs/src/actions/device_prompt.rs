//! Signing in with a code typed in a browser (`src/services/device-login-prompt.ts`): the
//! address and the code are shown at once, then the server is asked until it answers.
//!
//! Unlike the original, no spinner turns on a terminal: the same line is printed there.

use std::time::Duration;

use cloud_rs::device_login::{Device, Poll};
use serde_json::Value;

use super::mcp::visible;
use crate::Host;

/// `DEVICE_LOGIN_WAITING` (`src/copy/cli.ts`).
const WAITING: &str = "Waiting for you to approve in the browser. The code expires in 15 minutes. Press Ctrl+C to cancel.";

/// Shows `device`, then calls `poll` with the wait in milliseconds until it gives the token.
pub(super) fn wait(
    host: &dyn Host,
    device: &Device,
    timed_out: &str,
    mut poll: impl FnMut(u64) -> Result<Poll, String>,
) -> Result<Value, String> {
    host.show_now(&format!(
        "Visit: {}\nCode:  {}\n{WAITING}\n",
        visible(&device.verification_uri),
        visible(&device.user_code)
    ));
    // A server that says 0 is not asked without a pause.
    let interval = device.interval.max(1);
    let mut pause = interval * 1000;
    for _ in 0..device.expires_in.div_ceil(interval) {
        match poll(pause)? {
            Poll::Authorized(token) => return Ok(token),
            Poll::Failed(message) => return Err(message),
            Poll::Pending(next) => pause = next,
        }
        host.pause(Duration::from_millis(pause));
    }
    Err(timed_out.to_owned())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use serde_json::json;

    use super::*;

    #[derive(Default)]
    struct Terminal {
        shown: RefCell<String>,
        paused: RefCell<Vec<u64>>,
    }

    impl Host for Terminal {
        fn var(&self, _: &str) -> Option<String> {
            None
        }
        fn stdout_is_tty(&self) -> bool {
            true
        }
        fn stderr_is_tty(&self) -> bool {
            true
        }
        fn profile_names(&mut self) -> crate::ProfileNames {
            crate::ProfileNames::Failed
        }
        fn telemetry_prologue(&mut self, _: &[String]) {}
        fn show_now(&self, text: &str) {
            self.shown.borrow_mut().push_str(text);
        }
        fn pause(&self, time: Duration) {
            self.paused.borrow_mut().push(time.as_millis() as u64);
        }
    }

    fn device() -> Device {
        Device {
            device_code: "secret".into(),
            user_code: "AB\u{1b}[2J".into(),
            verification_uri: "https://a.test/".into(),
            verification_uri_complete: String::new(),
            expires_in: 12,
            interval: 5,
        }
    }

    #[test]
    fn the_code_shows_before_the_first_question_and_slow_down_is_obeyed() {
        let terminal = Terminal::default();
        let mut answers = vec![Poll::Authorized(json!(1)), Poll::Pending(10_000)];
        let token = wait(&terminal, &device(), "late", |_| {
            assert!(terminal.shown.borrow().contains("Code:  AB\\u{1b}[2J\n"));
            Ok(answers.pop().unwrap())
        });
        assert_eq!(token, Ok(json!(1)));
        assert_eq!(*terminal.paused.borrow(), [10_000]);
        assert!(!terminal.shown.borrow().contains("secret"));
    }

    #[test]
    fn it_ends_when_the_code_does_or_the_server_refuses() {
        let terminal = Terminal::default();
        let late = wait(&terminal, &device(), "late", |ms| Ok(Poll::Pending(ms)));
        assert_eq!(late, Err("late".to_owned()));
        assert_eq!(*terminal.paused.borrow(), [5000; 3]);
        let refused = wait(&terminal, &device(), "late", |_| {
            Ok(Poll::Failed("no".into()))
        });
        assert_eq!(refused, Err("no".to_owned()));
    }
}
