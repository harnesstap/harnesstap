//! Questions on a terminal. A host that cannot ask ([`crate::Host::prompts`]) gets `None`.

use inquire::{Confirm, InquireError, Select};

use super::{Ctx, Printed};

/// What the person answered, or that they left the question (Ctrl-C, Escape).
pub(super) enum Asked<T> {
    Answer(T),
    Left,
}

fn asked<T>(result: Result<T, InquireError>) -> Option<Asked<T>> {
    match result {
        Ok(answer) => Some(Asked::Answer(answer)),
        Err(InquireError::OperationCanceled | InquireError::OperationInterrupted) => {
            Some(Asked::Left)
        }
        Err(_) => None,
    }
}

pub(super) fn confirm(ctx: &Ctx, message: &str, default: bool) -> Option<Asked<bool>> {
    if !ctx.host.prompts() {
        return None;
    }
    asked(Confirm::new(message).with_default(default).prompt())
}

/// One of `choices`: its place in the list.
pub(super) fn select(ctx: &Ctx, message: &str, choices: &[String]) -> Option<Asked<usize>> {
    if !ctx.host.prompts() {
        return None;
    }
    let answer = Select::new(message, choices.to_vec()).raw_prompt();
    asked(answer.map(|picked| picked.index))
}

/// Shows what the run printed so far, so that it is on screen before a question.
pub(super) fn show(out: &mut Printed) {
    use std::io::Write;
    let shown = std::mem::replace(out, Printed::styled());
    let (order, stdout, stderr) = shown.into_parts();
    let (mut from_out, mut from_err) = (stdout.as_str(), stderr.as_str());
    for (to_stderr, len) in order {
        // A terminal that went away also fails the question that follows.
        if to_stderr {
            let (text, rest) = from_err.split_at(len);
            from_err = rest;
            let _ = std::io::stderr().write_all(text.as_bytes());
        } else {
            let (text, rest) = from_out.split_at(len);
            from_out = rest;
            let _ = std::io::stdout().write_all(text.as_bytes());
        }
    }
    let _ = std::io::stdout().flush();
}

/// The run of someone who left a question: nothing done, exit code 0.
pub(super) fn left() -> Printed {
    let mut out = Printed::styled();
    out.info("Operation cancelled.");
    out
}
