//! `github login`, `github status` and `github logout` (`src/cli/commands/github.ts`), over
//! `github-session.json`, the token variables and `gh auth token`. No token is ever printed.
//! A `login` or `name` of the session that is neither a string nor null is left out.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cloud_rs::account::Run;
use cloud_rs::device_login::{Github, github_client_id, github_client_secret, save_github_session};
use serde_json::{Map, Value};

use super::mcp::visible;
use super::{
    Ctx, Format, Noted, Printed, device_prompt, output_format, print_json, thrown, uncolored,
};
use crate::commander::ActionCall;

fn env_trimmed(ctx: &Ctx, name: &str) -> Option<String> {
    let value = ctx.host.var(name)?;
    let value = emit_rs::js::trim(&value);
    (!value.is_empty()).then(|| value.to_owned())
}

fn now() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.unwrap_or_default().as_secs() as i64
}

fn with_run<T>(ctx: &Ctx, go: impl FnOnce(&Run) -> T) -> T {
    go(&Run {
        cli_version: &crate::package_version(),
        env: &|name| ctx.host.var(name),
        now: now(),
    })
}

fn session_path(ctx: &Ctx) -> String {
    let dir = db_rs::paths::harnesstap_dir(ctx);
    db_rs::paths::posix_join(&[&dir, "github-session.json"])
}

/// `loadGithubSession`: the session when it reads, parses and has a `clientId` string and a
/// non-empty `accessToken` string.
fn load_session(path: &str) -> Option<Value> {
    let bytes = std::fs::read(path).noted()?;
    let session = js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes))?.noted()?;
    let session = session.to_value()?;
    let valid = session["clientId"].is_string()
        && session["accessToken"]
            .as_str()
            .is_some_and(|t| !t.is_empty());
    valid.then_some(session)
}

/// `sessionTokenUsable`.
fn usable(session: &Value) -> bool {
    let expires_at = session["accessTokenExpiresAt"].as_f64();
    expires_at.is_none_or(|at| at > (now() + 30) as f64)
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
fn token_source(ctx: &Ctx, session: Option<&Value>) -> Option<&'static str> {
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

/// `github login`.
pub(super) fn login(ctx: &Ctx) -> Option<Printed> {
    if !ctx.answers(uncolored()) {
        return None;
    }
    Some(sign_in(ctx, &Github::default()).unwrap_or_else(|e| thrown(&visible(&e))))
}

fn sign_in(ctx: &Ctx, github: &Github) -> Result<Printed, String> {
    let device = with_run(ctx, |run| github.device(run))?;
    let late = "Timed out waiting for GitHub device login";
    let token = device_prompt::wait(ctx.host, &device, late, |interval| {
        with_run(ctx, |run| github.poll(&device.device_code, interval, run))
    })?;
    let session = with_run(ctx, |run| github.session(&token, run));
    save_github_session(Path::new(&session_path(ctx)), &session)?;
    let mut out = Printed::styled();
    out.success(&match session["login"].as_str() {
        Some(login) => format!("Signed in to GitHub as {}", visible(login)),
        None => "Signed in to GitHub".to_owned(),
    });
    Ok(out)
}

/// `ensureGithubSessionAccess` with an expired session: a new one, saved.
fn renewed(ctx: &Ctx, session: &Value) -> Option<Value> {
    github_client_secret(&|name| ctx.host.var(name))?;
    let renewed = with_run(ctx, |run| Github::default().renew(session, run))?;
    // GitHub takes a refresh token once: without the file, this one still answers here.
    let _ = save_github_session(Path::new(&session_path(ctx)), &renewed);
    Some(renewed)
}

/// `github status`.
pub(super) fn status(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => return Some(printed),
    };
    let themed = matches!(format, Format::Human) && uncolored();
    if !ctx.answers(themed) {
        return None;
    }
    let stored = load_session(&session_path(ctx));
    let session = match &stored {
        Some(session) if !usable(session) => renewed(ctx, session),
        session => session.clone(),
    };
    let mut echoed = Map::new();
    for key in ["login", "name", "clientId"] {
        let value = session.as_ref().and_then(|s| s.get(key));
        if let Some(value @ (Value::String(_) | Value::Null)) = value {
            echoed.insert(key.into(), value.clone());
        }
    }
    let source = token_source(ctx, stored.as_ref())?;
    if matches!(format, Format::Json) {
        let mut payload = Map::new();
        payload.insert("authenticated".into(), session.is_some().into());
        payload.insert("source".into(), source.into());
        echoed
            .entry("clientId")
            .or_insert_with(|| github_client_id(&|name| ctx.host.var(name)).into());
        payload.extend(echoed);
        return Some(print_json(&Value::Object(payload)));
    }
    let mut out = Printed::styled();
    let login = echoed.get("login").and_then(Value::as_str);
    if let Some(login) = login.filter(|l| !l.is_empty()) {
        out.info(&format!("GitHub: signed in as {}", visible(login)));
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
    if load_session(&path).is_none() {
        out.warn("No GitHub session stored.");
        return Some(out);
    }
    if !ctx.answers(uncolored()) {
        return None;
    }
    // `clearGithubSession`: a link is removed, not its target.
    if let Err(e) = std::fs::remove_file(&path) {
        return Some(thrown(&format!(
            "The GitHub session could not be removed: {}",
            e.kind()
        )));
    }
    out.success("Signed out of GitHub");
    Some(out)
}
