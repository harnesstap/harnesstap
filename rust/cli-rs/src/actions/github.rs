//! `github status` and `github logout` (`src/cli/commands/github.ts`), over
//! `github-session.json`, the token variables and `gh auth token`. No token is ever printed.
//! Hands back: `github login` (network), an expired session the original would refresh over the
//! network, a `login` or `name` that is neither a string nor null, U+FFFD in what is echoed (it
//! may be a lone surrogate the original writes back), and a session that cannot be removed.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use js_json_rs::JsonValue;
use serde_json::{Map, Value};

use super::{Ctx, Format, Printed, output_format, print_json, uncolored};
use crate::commander::ActionCall;

/// `DEFAULT_GITHUB_APP_CLIENT_ID` (`src/config/github-app.ts`).
const DEFAULT_CLIENT_ID: &str = "Iv23liiaeCAUoGKe2uUx";

fn env_trimmed(ctx: &Ctx, name: &str) -> Option<String> {
    let value = ctx.host.var(name)?;
    let value = emit_rs::js::trim(&value);
    (!value.is_empty()).then(|| value.to_owned())
}

fn session_path(ctx: &Ctx) -> String {
    let dir = db_rs::paths::harnesstap_dir(ctx);
    db_rs::paths::posix_join(&[&dir, "github-session.json"])
}

/// `loadGithubSession`: the session when it reads, parses and has a `clientId` string and a
/// non-empty `accessToken` string. `None` hands back.
fn load_session(path: &str) -> Option<Option<JsonValue>> {
    let Ok(bytes) = std::fs::read(path) else {
        return Some(None);
    };
    let Ok(session) = js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes))? else {
        return Some(None);
    };
    let valid = matches!(session.get("clientId"), Some(JsonValue::String(_)))
        && matches!(session.get("accessToken"), Some(JsonValue::String(t)) if !t.is_empty());
    Some(valid.then_some(session))
}

/// `sessionTokenUsable`.
fn usable(session: &JsonValue) -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as f64;
    !matches!(session.get("accessTokenExpiresAt"), Some(JsonValue::Number(at)) if *at <= now + 30.0)
}

/// `readGhCliToken`: whether `gh auth token` gives one within 3 seconds.
fn gh_cli_has_token(path: &str) -> bool {
    let child = Command::new("gh")
        .args(["auth", "token"])
        .env("PATH", path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    // A token fits the pipe's buffer, so `gh` never waits for a reader.
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    };
    let mut token = Vec::new();
    let read = child
        .stdout
        .take()
        .map(|mut out| out.read_to_end(&mut token));
    status.success()
        && matches!(read, Some(Ok(_)))
        && !emit_rs::js::trim(&String::from_utf8_lossy(&token)).is_empty()
}

/// `resolveGithubAccessToken({ lookupGhCli: true })`: the source, `none` without a token.
/// `None` hands back.
fn token_source(ctx: &Ctx, session: Option<&JsonValue>) -> Option<&'static str> {
    for (name, source) in [
        ("HARNESSTAP_GITHUB_TOKEN", "harnesstap_github_token"),
        ("GH_TOKEN", "gh_token"),
        ("GITHUB_TOKEN", "github_token"),
    ] {
        if env_trimmed(ctx, name).is_some() {
            return Some(source);
        }
    }
    if session.is_some_and(usable) {
        return Some("harnesstap_session");
    }
    Some(match gh_cli_has_token(&ctx.host.var("PATH")?) {
        true => "gh_cli",
        false => "none",
    })
}

/// `github status`.
pub(super) fn status(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => return Some(printed),
    };
    let stored = load_session(&session_path(ctx))?;
    let session = stored.as_ref().filter(|s| usable(s));
    // `ensureGithubSessionAccess` refreshes an expired session.
    if let (Some(stored), None) = (&stored, session) {
        let refresh = match stored.get("refreshToken") {
            None | Some(JsonValue::Null | JsonValue::Bool(false)) => false,
            Some(JsonValue::String(token)) => !token.is_empty(),
            Some(_) => return None,
        };
        if refresh && env_trimmed(ctx, "HARNESSTAP_GITHUB_APP_CLIENT_SECRET").is_some() {
            return None;
        }
    }
    let mut echoed = Map::new();
    for key in ["login", "name", "clientId"] {
        match session.and_then(|s| s.get(key)) {
            None => {}
            Some(JsonValue::String(s)) if !s.contains('\u{FFFD}') => {
                echoed.insert(key.into(), s.clone().into());
            }
            Some(JsonValue::Null) => {
                echoed.insert(key.into(), Value::Null);
            }
            Some(_) => return None,
        }
    }
    let source = token_source(ctx, stored.as_ref())?;
    if matches!(format, Format::Json) {
        let mut payload = Map::new();
        payload.insert("authenticated".into(), session.is_some().into());
        payload.insert("source".into(), source.into());
        echoed.entry("clientId").or_insert_with(|| {
            env_trimmed(ctx, "HARNESSTAP_GITHUB_APP_CLIENT_ID")
                .unwrap_or_else(|| DEFAULT_CLIENT_ID.to_owned())
                .into()
        });
        payload.extend(echoed);
        return Some(print_json(&Value::Object(payload)));
    }
    let mut out = Printed::styled();
    let login = echoed.get("login").and_then(Value::as_str);
    if let Some(login) = login.filter(|l| !l.is_empty()) {
        out.info(&format!("GitHub: signed in as {login}"));
    } else if source != "none" {
        out.info(&format!(
            "GitHub: using {source} (no stored HarnessTap session)"
        ));
    } else {
        out.warn("Not signed in to GitHub. Run `ht github login`.");
    }
    Some(out)
}

/// `github logout`.
pub(super) fn logout(ctx: &Ctx) -> Option<Printed> {
    let path = session_path(ctx);
    let mut out = Printed::styled();
    if load_session(&path)?.is_none() {
        out.warn("No GitHub session stored.");
        return Some(out);
    }
    if !ctx.answers(uncolored()) {
        return None;
    }
    // `clearGithubSession`: a link is removed, not its target.
    std::fs::remove_file(&path).ok()?;
    out.success("Signed out of GitHub");
    Some(out)
}
