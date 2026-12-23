//! `auth` (`src/cli/commands/auth.ts`) with no `cloud-accounts.json`: `status` and `orgs`
//! (`createPersistingCloudClient` finds no account), and `login` when its device code request
//! is refused before any connection (`cloud_rs::fetch_refused`). An accounts file (a token may
//! be refreshed and rewritten), telemetry on (`login` sends its connect events), catalog
//! settings, an invalid `--format` (thrown past the action) and every request that would go out
//! hand back.
//! `logout` answers whatever does not revoke a refresh token over the network; it hands back a
//! store that is not an object of accounts and U+FFFD in what it writes (it may be a lone
//! surrogate the original writes back).

use std::path::Path;

use emit_rs::js::truthy;
use serde_json::{Map, Value, json};

use super::plugin::strict_format;
use super::{ActionCall, Ctx, Format, Printed, fail, opt_str, print_json, thrown, uncolored};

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

/// `loadCloudAccounts`: the store, with `accounts` as an object. `None` hands back.
pub(super) fn load_accounts(path: &str) -> Option<Map<String, Value>> {
    let mut store = Map::new();
    if Path::new(path).exists() {
        let text = std::fs::read(path).ok()?;
        if let Ok(value) = js_json_rs::parse_bounded(&String::from_utf8_lossy(&text))? {
            match value.to_value()? {
                Value::Object(object) => store = object,
                Value::Array(_) => return None,
                // `parsed.accounts` throws on null and the assignment on a primitive, inside
                // the `try`: the empty store.
                _ => {}
            }
        }
    }
    let accounts = store
        .entry("accounts")
        .or_insert_with(|| Value::Object(Map::new()));
    if !truthy(accounts) {
        *accounts = Value::Object(Map::new());
    }
    accounts.is_object().then_some(store)
}

/// Opens the store for `writeStore`, but never readable by others, not even while it is written.
fn create_store(dir: &str, path: &str) -> std::io::Result<std::fs::File> {
    std::fs::create_dir_all(dir)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    Ok(file)
}

/// `auth logout` (`handleCloudLogoutCommand`). As in the original, a name the store does not
/// have is "logged out" too, and a store that does not parse is replaced.
pub(super) fn logout(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let dir = db_rs::paths::harnesstap_dir(ctx);
    let path = db_rs::paths::posix_join(&[&dir, "cloud-accounts.json"]);
    let mut store = load_accounts(&path)?;
    let name = match (opt_str(call, "account"), store.get("default_account")) {
        (Some(name), _) => name.to_owned(),
        (None, Some(Value::String(name))) => name.clone(),
        (None, Some(other)) if truthy(other) => return None,
        (None, _) => String::new(),
    };
    let mut out = Printed::styled();
    if name.is_empty() {
        out.warn("No cloud account configured.");
        return Some(out);
    }
    let accounts = store.get_mut("accounts")?.as_object_mut()?;
    if let Some(account) = accounts.shift_remove(&name)
        && account.get("refreshToken").is_some_and(truthy)
    {
        // The original revokes the token over the network first.
        return None;
    }
    if store.get("default_account").and_then(Value::as_str) == Some(name.as_str()) {
        store.shift_remove("default_account");
    }
    let text = emit_rs::json::stringify(&Value::Object(store), "  ");
    if text.contains('\u{FFFD}') || name.contains('\u{FFFD}') || !ctx.answers(uncolored()) {
        return None;
    }
    let mut file = create_store(&dir, &path).ok()?;
    // The store is truncated by now: handing back would make the original replace it.
    if let Err(error) = std::io::Write::write_all(&mut file, text.as_bytes()) {
        return Some(thrown(&format!("Could not write {path}: {error}")));
    }
    out.success(&format!("Logged out: {name}"));
    Some(out)
}
