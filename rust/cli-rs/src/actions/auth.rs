//! `auth` (`src/cli/commands/auth.ts`): `login`, `status`, `orgs` and `logout`, over
//! `cloud-accounts.json`. An access token about to expire, or refused, is renewed once and saved.
//! No token is ever printed.
//! `logout` is local whatever tokens the account has; it refuses a store it could not write back
//! as it is.

use std::path::Path;

use cloud_rs::account::set_org;
use cloud_rs::device_login::{cloud_account, cloud_device, cloud_poll, save_cloud_account, whoami};
use cloud_rs::session::Session;
use emit_rs::js::truthy;
use serde_json::{Map, Value, json};

use super::mcp::{undriven_lines, visible};
use super::remote::{settings, with_run};
use super::{
    ActionCall, Ctx, Format, Noted, Printed, device_prompt, fail, opt_str, output_format,
    print_json, thrown, uncolored,
};

/// `CLI_ERRORS.notAuthenticated`.
const NOT_AUTHENTICATED: &str = "Not authenticated to HarnessTap Cloud.";
/// `CLI_HINTS.authLogin`.
const AUTH_LOGIN: &str = "Run ht auth login to sign in.";

/// The signed in account, or `None`, given to `go`.
fn with_session<T>(
    call: &ActionCall,
    ctx: &Ctx,
    go: impl FnOnce(Option<Session>, &Path) -> Result<T, String>,
) -> Result<T, String> {
    let name = opt_str(call, "account").filter(|name| !name.is_empty());
    with_run(ctx, &settings(ctx)?, None, |_, accounts, run| {
        go(Session::open(accounts, name, run)?, accounts)
    })
}

fn refused(message: &str) -> Printed {
    thrown(&undriven_lines(message))
}

/// `auth status` (`handleCloudWhoamiCommand`).
pub(super) fn status(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => return Some(printed),
    };
    let json = matches!(format, Format::Json);
    if !ctx.answers(!json && uncolored()) {
        return None;
    }
    let told = with_session(call, ctx, |session, accounts| {
        let Some(session) = session else {
            return Ok(None);
        };
        whoami(accounts, session.account(), session.run()).map(Some)
    });
    Some(match (told, json) {
        (Err(message), _) => refused(&message),
        (Ok(told), true) => print_json(&told.unwrap_or_else(|| json!({}))),
        (Ok(Some(told)), false) => {
            let mut out = Printed::styled();
            out.info(&visible(&told.to_string()));
            out
        }
        (Ok(None), false) => {
            let mut out = Printed::styled();
            out.warn("Not authenticated to cloud.");
            out
        }
    })
}

/// `String(org[key])`; empty when the server gives neither a text nor a number.
fn field(org: &Value, key: &str) -> String {
    match org.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    }
}

/// `auth orgs` (`handleCloudOrgsCommand`). With `--format json`, `--switch` prints only the org.
pub(super) fn orgs(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => return Some(printed),
    };
    let json = matches!(format, Format::Json);
    if !ctx.answers(!json && uncolored()) {
        return None;
    }
    let wanted = opt_str(call, "switch").filter(|org| !org.is_empty());
    let printed = with_session(call, ctx, |session, accounts| {
        let Some(mut session) = session else {
            let mut out = fail(NOT_AUTHENTICATED, &[AUTH_LOGIN]);
            if json {
                out.stdout.push_str("[]\n");
            }
            return Ok(out);
        };
        let orgs = session.orgs()?;
        let mut out = Printed::styled();
        let Some(wanted) = wanted else {
            if json {
                return Ok(print_json(&Value::Array(orgs)));
            }
            for org in &orgs {
                let shown = format!("{} {}", field(org, "slug"), field(org, "name"));
                out.info(&visible(&shown));
            }
            return Ok(out);
        };
        let named = |org: &&Value| field(org, "slug") == wanted || field(org, "id") == wanted;
        let Some(org) = orgs.iter().find(named) else {
            return Ok(refused(&format!("Organization not found: {wanted}")));
        };
        let (id, slug) = (field(org, "id"), field(org, "slug"));
        if id.is_empty() || slug.is_empty() {
            return Err("The organization cannot be read: it has no id or no slug".into());
        }
        set_org(accounts, &session.account().name, &id, &slug)?;
        if json {
            return Ok(print_json(org));
        }
        out.success(&format!("Switched to org: {}", visible(&slug)));
        Ok(out)
    });
    Some(printed.unwrap_or_else(|message| refused(&message)))
}

/// `auth login [account]` (`handleCloudLoginCommand`).
pub(super) fn login(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    if !ctx.answers(uncolored()) {
        return None;
    }
    let name = call.args.first().and_then(Value::as_str);
    let name = name.filter(|name| !name.is_empty()).unwrap_or("default");
    Some(sign_in(call, ctx, name).unwrap_or_else(|message| refused(&message)))
}

fn sign_in(call: &ActionCall, ctx: &Ctx, name: &str) -> Result<Printed, String> {
    let config = settings(ctx)?;
    with_run(ctx, &config, opt_str(call, "baseUrl"), |root, path, run| {
        // Before the user approves anything in the browser.
        if load_accounts(&path.to_string_lossy()).is_none() {
            return Err(unusable(&path.to_string_lossy()));
        }
        let root = root.trim_end_matches('/');
        let device = cloud_device(root, &run)?;
        let late = "Timed out polling device token";
        let token = device_prompt::wait(ctx.host, &device, late, |interval| {
            cloud_poll(root, &device.device_code, interval, &run)
        })?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let now = now.unwrap_or_default().as_secs() as i64;
        save_cloud_account(path, name, cloud_account(root, &token, now))?;
        let mut out = Printed::styled();
        out.success(&format!("Saved cloud account: {}", visible(name)));
        Ok(out)
    })
}

fn unusable(path: &str) -> String {
    format!(
        "The cloud accounts file cannot be used: {path}. Fix it or remove it, then sign in again."
    )
}

/// `loadCloudAccounts`: the store, with `accounts` as an object. `None`: it cannot be used.
pub(super) fn load_accounts(path: &str) -> Option<Map<String, Value>> {
    let mut store = Map::new();
    if Path::new(path).exists() {
        let text = std::fs::read(path).noted()?;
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

/// `auth logout` (`handleCloudLogoutCommand`). As in the original, a name the store does not
/// have is "logged out" too, and a store that does not parse is replaced.
pub(super) fn logout(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    if !ctx.answers(uncolored()) {
        return None;
    }
    let dir = db_rs::paths::harnesstap_dir(ctx);
    let path = db_rs::paths::posix_join(&[&dir, "cloud-accounts.json"]);
    let Some(mut store) = load_accounts(&path) else {
        return Some(thrown(&unusable(&path)));
    };
    let default = store.get("default_account").and_then(Value::as_str);
    let name = opt_str(call, "account")
        .or(default)
        .unwrap_or_default()
        .to_owned();
    let mut out = Printed::styled();
    if name.is_empty() {
        out.warn("No cloud account configured.");
        return Some(out);
    }
    // `client.revokeRefreshToken()` sends no request, whatever tokens the account has.
    if let Some(Value::Object(accounts)) = store.get_mut("accounts") {
        accounts.shift_remove(&name);
    }
    if store.get("default_account").and_then(Value::as_str) == Some(name.as_str()) {
        store.shift_remove("default_account");
    }
    let text = emit_rs::json::stringify(&Value::Object(store), "  ");
    if text.contains('\u{FFFD}') {
        return Some(thrown(&unusable(&path)));
    }
    if let Err(e) = cloud_rs::device_login::write_private(Path::new(&path), &text) {
        return Some(thrown(&format!("Could not write {path}: {}", e.kind())));
    }
    out.success(&format!("Logged out: {}", visible(&name)));
    Some(out)
}
