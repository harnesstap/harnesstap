//! `resolveSkillPackageCheckout` (`src/services/skill-package-resolve.ts`) of a GitHub
//! shorthand whose clone fails: `resolveRemoteSource`, then `refreshGitSource`
//! (`src/plugins/refresh.ts`) with git run as `spawnCommand` runs it. Every failed clone (an
//! exit code, a spawn error, the timeout) prints the same two lines (`mapGitStderr`,
//! `gitFailureHint`), so git's own stderr is never shown.

use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use emit_rs::js::trim;

use super::{Ctx, Printed, fail};

/// What a child sees from the host's environment (the front door's own environment, so this
/// only matters to the tests' hosts).
const CHILD_ENV: &[&str] = &[
    "HOME",
    "XDG_CONFIG_HOME",
    "XDG_STATE_HOME",
    "GH_CONFIG_DIR",
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "GIT_HTTP_LOW_SPEED_LIMIT",
    "GIT_HTTP_LOW_SPEED_TIME",
];

/// `resolveGithubAccessToken`'s environment variables.
const TOKEN_ENV: &[&str] = &["HARNESSTAP_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"];

/// The clone's `Error` through `failCaught` or `renderCliError` when git fails. `None` hands
/// back, after removing the folders this run made: a source that is a path, a Git URL or not
/// a GitHub shorthand, a GitHub token the original would send, a staging folder already there,
/// a run outside the sandbox's refused proxy, and a clone that succeeds.
pub(super) fn clone_failure(ctx: &Ctx, source: &str) -> Option<Printed> {
    let trimmed = trim(source);
    // `existsSync` walks `..` through links; a lexical resolve would not.
    if trimmed.split('/').any(|part| part == "..") || Path::new(&ctx.resolve(trimmed)?).exists() {
        return None;
    }
    let (owner, repo) = trimmed.split_once('/')?;
    let part = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    };
    if !part(owner) || !part(repo) || !refused_proxy(ctx) {
        return None;
    }
    if TOKEN_ENV
        .iter()
        .any(|name| ctx.host.var(name).is_some_and(|v| !trim(&v).is_empty()))
    {
        return None;
    }
    let dir = db_rs::paths::harnesstap_dir(ctx);
    // `loadGithubSession`: a usable session token goes out with the clone.
    if Path::new(&db_rs::paths::posix_join(&[&dir, "github-session.json"])).exists() {
        return None;
    }
    // `sourceCacheDir`, then `refreshGitSource` clones into `<dir>.incoming`.
    let staging = format!("{dir}/cache/sources/{owner}/{repo}.incoming");
    let staged = Path::new(&staging);
    if !staged.is_absolute() || fs::symlink_metadata(staged).is_ok() {
        return None;
    }
    let made = staged
        .ancestors()
        .take_while(|p| fs::symlink_metadata(p).is_err())
        .last()?
        .to_path_buf();
    fs::create_dir_all(staged).ok()?;
    let url = format!("https://github.com/{owner}/{repo}.git");
    let failed = !gh_token(ctx) && !cloned(ctx, &url, &staging);
    if !failed {
        let _ = fs::remove_dir_all(&made);
        return None;
    }
    let _ = fs::remove_dir_all(staged);
    Some(fail(
        &format!("Couldn't reach {url}."),
        &["Check the URL, or sign in with ht github login if it's private."],
    ))
}

/// The sandbox's proxy (`run-sandboxed.sh`): https goes to 127.0.0.1:9, where nothing
/// listens. Elsewhere the clone may well succeed, and this run would then clone twice.
// ponytail: only the recorded sandbox's proxy; widen when a cheaper offline failure check exists.
fn refused_proxy(ctx: &Ctx) -> bool {
    let var = |name: &str| ctx.host.var(name).filter(|v| !v.is_empty());
    let proxy = var("https_proxy").or_else(|| var("HTTPS_PROXY"));
    proxy
        .as_deref()
        .map(|p| p.trim_start_matches("http://").trim_end_matches('/'))
        == Some("127.0.0.1:9")
        && var("no_proxy").is_none()
        && var("NO_PROXY").is_none()
}

fn child(ctx: &Ctx, program: &str) -> Command {
    let mut command = Command::new(program);
    for name in CHILD_ENV {
        match ctx.host.var(name) {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    command.stdin(Stdio::null()).stderr(Stdio::null());
    command
}

/// Waits for `child` up to `limit`, then kills it: `None` when it was stopped.
fn wait(mut child: Child, limit: Duration) -> Option<(bool, String)> {
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut stdout = String::new();
                if let Some(mut out) = child.stdout.take() {
                    let _ = out.read_to_string(&mut stdout);
                }
                return Some((status.success(), stdout));
            }
            Ok(None) if start.elapsed() < limit => sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// `readGhCliToken`: `gh auth token` within 3 s.
fn gh_token(ctx: &Ctx) -> bool {
    child(ctx, "gh")
        .args(["auth", "token"])
        .stdout(Stdio::piped())
        .spawn()
        .ok()
        .and_then(|c| wait(c, Duration::from_secs(3)))
        .is_some_and(|(ok, stdout)| ok && !trim(&stdout).is_empty())
}

/// `git clone --depth 1` as `refreshGitSource` runs it without a token: `gitCommandEnv`, and
/// `resolveCommandTimeoutMs` (`HARNESSTAP_GIT_TIMEOUT_SECONDS`, else 60 s).
fn cloned(ctx: &Ctx, url: &str, staging: &str) -> bool {
    let limit = ctx
        .host
        .var("HARNESSTAP_GIT_TIMEOUT_SECONDS")
        .and_then(|raw| trim(&raw).parse::<f64>().ok())
        .filter(|s| s.is_finite() && *s > 0.0)
        .map_or(Duration::from_secs(60), |s| {
            Duration::from_millis((s * 1000.0).round() as u64)
        });
    let mut git = child(ctx, "git");
    git.args([
        "-c",
        "protocol.file.allow=always",
        "clone",
        "--depth",
        "1",
        url,
        staging,
    ])
    .env("GIT_TERMINAL_PROMPT", "0")
    .env("GCM_INTERACTIVE", "never")
    .stdout(Stdio::null());
    for (name, default) in [
        ("GIT_HTTP_LOW_SPEED_LIMIT", "1000"),
        ("GIT_HTTP_LOW_SPEED_TIME", "30"),
    ] {
        if ctx.host.var(name).is_none() {
            git.env(name, default);
        }
    }
    git.spawn()
        .ok()
        .and_then(|c| wait(c, limit))
        .is_some_and(|(ok, _)| ok)
}
