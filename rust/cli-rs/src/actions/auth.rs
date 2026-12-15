//! `auth` (`src/cli/commands/auth.ts`) with no `cloud-accounts.json`: `status` and `orgs`
//! (`createPersistingCloudClient` finds no account), and `login` when its device code request
//! is refused before any connection (`cloud_rs::fetch_refused`). An accounts file (a token may
//! be refreshed and rewritten), telemetry on (`login` sends its connect events), catalog
//! settings, an invalid `--format` (thrown past the action) and every request that would go out
//! hand back. `logout` is not ported.

use std::path::Path;

use serde_json::json;

use super::plugin::strict_format;
use super::{ActionCall, Ctx, Format, Printed, fail, opt_str, print_json};

/// `CLI_ERRORS.notAuthenticated`.
const NOT_AUTHENTICATED: &str = "Not authenticated to HarnessTap Cloud.";
/// `CLI_HINTS.authLogin`.
const AUTH_LOGIN: &str = "Run ht auth login to sign in.";

fn no_accounts(ctx: &Ctx) -> bool {
    !Path::new(&db_rs::paths::harnesstap_dir(ctx))
        .join("cloud-accounts.json")
        .exists()
}

/// `auth status` (`handleCloudWhoamiCommand`) with no account.
pub(super) fn status(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let format = strict_format(call)?;
    if !no_accounts(ctx) {
        return None;
    }
    Some(match format {
        Format::Json => print_json(&json!({})),
        Format::Human => {
            let mut out = Printed::styled();
            out.warn("Not authenticated to cloud.");
            out
        }
    })
}

/// `auth orgs` (`handleCloudOrgsCommand`) with no account: `fail`, then `[]` for json.
pub(super) fn orgs(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let format = strict_format(call)?;
    if !no_accounts(ctx) {
        return None;
    }
    let mut out = fail(NOT_AUTHENTICATED, &[AUTH_LOGIN]);
    if matches!(format, Format::Json) {
        out.stdout.push_str("[]\n");
    }
    Some(out)
}

/// `auth login [account]` (`handleCloudLoginCommand`) when `requestDeviceCode` is refused
/// before any connection.
pub(super) fn login(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let env = |name: &str| ctx.host.var(name);
    let dir = db_rs::paths::harnesstap_dir(ctx);
    // trackCloudConnectStarted and trackCloudConnectFailed send events when telemetry is on.
    if telemetry_rs::is_telemetry_enabled(&env, &dir) {
        return None;
    }
    let catalog = crate::catalog::catalog(ctx.host, &dir, opt_str(call, "baseUrl"))?;
    // fetch_refused waits out the retry delays: only for an output that is printed.
    if !ctx.answers(false) {
        return None;
    }
    let url = format!("{}/api/cli/device/code", catalog.base_url);
    Some(fail(&cloud_rs::fetch_refused(&url)?, &[]))
}
