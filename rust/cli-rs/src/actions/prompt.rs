//! Questions on a terminal. A host that cannot ask ([`crate::Host::prompts`]) gets `None`.

use inquire::{Confirm, InquireError};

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

/// The run of someone who left a question: nothing done, exit code 0.
pub(super) fn left() -> Printed {
    let mut out = Printed::styled();
    out.info("Operation cancelled.");
    out
}
