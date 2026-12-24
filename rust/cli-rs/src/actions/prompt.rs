//! Questions on a terminal. A host that cannot ask ([`crate::Host::prompts`]) gets `None`.

use inquire::validator::Validation;
use inquire::{Confirm, InquireError, MultiSelect, Select, Text};

use super::mcp::undriven;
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

/// The most choices on screen at once; typing filters them.
const PAGE: usize = 12;

/// The text the host gives instead of a person ([`crate::Host::answer`]), as `Some(None)` when
/// it leaves the question.
fn given(ctx: &Ctx, message: &str) -> Option<Option<String>> {
    let answer = ctx.host.answer(message)?;
    Some((answer != "<left>").then_some(answer))
}

pub(super) fn confirm(ctx: &Ctx, message: &str, default: bool) -> Option<Asked<bool>> {
    let message = undriven(message);
    if let Some(given) = given(ctx, &message) {
        return Some(given.map_or(Asked::Left, |answer| Asked::Answer(answer == "yes")));
    }
    if !ctx.host.prompts() {
        return None;
    }
    asked(Confirm::new(&message).with_default(default).prompt())
}

/// One of `choices`: its place in the list.
pub(super) fn select(ctx: &Ctx, message: &str, choices: &[String]) -> Option<Asked<usize>> {
    let message = undriven(message);
    let choices: Vec<String> = choices.iter().map(|choice| undriven(choice)).collect();
    if let Some(given) = given(ctx, &message) {
        let Some(answer) = given else {
            return Some(Asked::Left);
        };
        return choices.iter().position(|c| *c == answer).map(Asked::Answer);
    }
    if !ctx.host.prompts() {
        return None;
    }
    let answer = Select::new(&message, choices)
        .with_page_size(PAGE)
        .raw_prompt();
    asked(answer.map(|picked| picked.index))
}

/// Any of `choices`, starting from the ones at `checked`: their places in the list.
pub(super) fn multi_select(
    ctx: &Ctx,
    message: &str,
    choices: &[String],
    checked: &[usize],
) -> Option<Asked<Vec<usize>>> {
    let message = undriven(message);
    let choices: Vec<String> = choices.iter().map(|choice| undriven(choice)).collect();
    if let Some(given) = given(ctx, &message) {
        let Some(answer) = given else {
            return Some(Asked::Left);
        };
        let named = answer.split('|').filter(|name| !name.is_empty());
        let places: Option<Vec<usize>> = named
            .map(|name| choices.iter().position(|c| c == name))
            .collect();
        return places.map(Asked::Answer);
    }
    if !ctx.host.prompts() {
        return None;
    }
    let answer = MultiSelect::new(&message, choices)
        .with_default(checked)
        .with_page_size(PAGE)
        .raw_prompt();
    asked(answer.map(|picked| picked.iter().map(|one| one.index).collect()))
}

/// A line of text that is not blank, without the spaces around it.
pub(super) fn text(ctx: &Ctx, message: &str) -> Option<Asked<String>> {
    text_or(ctx, message, "")
}

/// [`text`], where Enter alone answers `default`, unless that is empty.
pub(super) fn text_or(ctx: &Ctx, message: &str, default: &str) -> Option<Asked<String>> {
    let message = undriven(message);
    if let Some(given) = given(ctx, &message) {
        return Some(given.map_or(Asked::Left, Asked::Answer));
    }
    if !ctx.host.prompts() {
        return None;
    }
    let mut question = Text::new(&message);
    if !default.is_empty() {
        question = question.with_default(default);
    }
    let answer = question
        .with_validator(|typed: &str| {
            Ok(if typed.trim().is_empty() {
                Validation::Invalid("A value is required.".into())
            } else {
                Validation::Valid
            })
        })
        .prompt();
    asked(answer.map(|typed| typed.trim().to_owned()))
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
