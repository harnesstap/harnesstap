//! The plugins an apply takes from marketplaces and git repositories: shown, and installed once
//! that is agreed to (`--yes`, or the answer to a question).

use std::cell::Cell;

use agent_rs::host_pins::{self, Missing, Mode, PinError, shown};

use super::mcp::undriven;
use super::profile::failed;
use super::prompt::{self, Asked, confirm};
use super::resource::wizard;
use super::sidecar::with_service;
use super::{Ctx, Printed};

/// How the run may ask.
#[derive(Clone, Copy)]
pub(super) struct Consent {
    pub yes: bool,
    pub json: bool,
}

/// What stopped at plugins that were not agreed to.
#[derive(Default)]
pub(super) struct Refused {
    pins: Cell<Vec<Missing>>,
    asked: Cell<bool>,
}

impl Consent {
    /// Whether `missing` may be installed. What it says no to is kept in `refused`.
    pub(super) fn agree(
        self,
        ctx: &Ctx,
        out: &mut Printed,
        missing: &[Missing],
        refused: &Refused,
    ) -> bool {
        if self.yes {
            return true;
        }
        if wizard(ctx, self.json) && ctx.host.prompts() {
            out.info("These plugins are not installed yet:");
            for pin in missing {
                out.log(&format!("  {}", undriven(&pin.to_string())));
            }
            prompt::show(out);
            if let Some(Asked::Answer(true)) = confirm(ctx, "Install them?", false) {
                return true;
            }
            refused.asked.set(true);
        }
        refused.pins.set(missing.to_vec());
        false
    }
}

impl Refused {
    /// What the run ends with, when it is here that it stopped. `command`: what to run again.
    pub(super) fn ending(self, out: Printed, command: &str) -> Result<Printed, Printed> {
        let pins = self.pins.into_inner();
        if pins.is_empty() {
            return Err(out);
        }
        if self.asked.get() {
            return Ok(failed(
                out,
                "Cancelled: the plugins were not installed.",
                &[],
            ));
        }
        let mut hints = vec!["Not installed yet:".to_owned()];
        hints.extend(pins.iter().map(|pin| format!("  {pin}")));
        hints.push(format!("Run {command} --yes to install them."));
        let message = "Pass --yes to install pinned plugins without a prompt.";
        Ok(failed(out, message, &hints))
    }
}

/// Installs the pins of the plugin `root` that are missing, or says what a dry run would install
/// (in a transaction the caller rolls back). `Err`: what the run ends with.
pub(super) fn ready(
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    out: &mut Printed,
    root: &str,
    consent: Consent,
    dry_run: bool,
    command: &str,
) -> Result<(), Printed> {
    let refused = Refused::default();
    let done = with_service(ctx, |service| {
        if dry_run {
            host_pins::prepare(service, mctx, root, Mode::Plan)
        } else {
            let mut agree = |missing: &[Missing]| consent.agree(ctx, out, missing, &refused);
            host_pins::prepare_agreed(service, mctx, root, &mut agree)
        }
    });
    let verb = if dry_run {
        "Would install"
    } else {
        "Installed"
    };
    match done {
        Ok(pins) => {
            for pin in pins.iter().filter(|_| !consent.json) {
                let pin = format!("{} {}", shown(&pin.reference), pin.version);
                out.info(&format!("{verb} plugin {}", undriven(&pin)));
            }
            Ok(())
        }
        Err(e) => {
            let out = std::mem::replace(out, Printed::styled());
            Err(match e {
                PinError::NeedsYes(_) => match refused.ending(out, command) {
                    Ok(ended) | Err(ended) => ended,
                },
                PinError::Failed(message) => failed(out, &message, &[]),
            })
        }
    }
}
