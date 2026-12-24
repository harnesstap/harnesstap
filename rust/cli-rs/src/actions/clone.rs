//! `refreshGitSource` (`src/plugins/refresh.ts`) without a ref, as `resolveSkillPackageCheckout`
//! runs it: git through `spawnCommand` (`gitCommandEnv`, `resolveCommandTimeoutMs`) with the
//! GitHub token `resolveGithubAccessToken` finds (`src/services/github-credentials.ts`). Every
//! failure (an exit code, a spawn error, the timeout, a stall, `rev-parse`) ends in
//! `mapGitStderr(stderr, url)`, which is `Couldn't reach <url>.` for anything git prints.

use std::env::VarError;
use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::channel;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use emit_rs::js::trim;
use js_json_rs::JsonValue;
use plugin_model_rs::git_constraint::GitDependencyPin;

use super::Ctx;

/// What a child sees from the host: the front door's own environment in a real run, so this
/// only changes anything for the tests' hosts.
const CHILD_ENV: &[&str] = &[
    "HOME",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_MESSAGES",
    "XDG_CONFIG_HOME",
    "XDG_STATE_HOME",
    "GH_CONFIG_DIR",
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_PARAMETERS",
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

/// `resolveGithubAccessToken().token`: the environment, a usable `github-session.json`, then
/// `gh auth token`. `None` hands back (a session file `JSON.parse` reads differently).
pub(super) fn github_token(ctx: &Ctx) -> Option<Option<String>> {
    for name in ["HARNESSTAP_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"] {
        if let Some(value) = ctx.host.var(name) {
            let value = trim(&value);
            if !value.is_empty() {
                return Some(Some(value.to_owned()));
            }
        }
    }
    let dir = db_rs::paths::harnesstap_dir(ctx);
    let path = db_rs::paths::posix_join(&[&dir, "github-session.json"]);
    if let Ok(bytes) = fs::read(&path) {
        let text = String::from_utf8_lossy(&bytes);
        if let Ok(session) = js_json_rs::parse_bounded(&text)? {
            // `isSession`, then `sessionTokenUsable`.
            let token = match (session.get("clientId"), session.get("accessToken")) {
                (Some(JsonValue::String(_)), Some(JsonValue::String(t))) if !t.is_empty() => {
                    Some(t)
                }
                _ => None,
            };
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as f64;
            let expired = matches!(session.get("accessTokenExpiresAt"), Some(JsonValue::Number(at)) if *at <= now + 30.0);
            if let Some(token) = token.filter(|_| !expired) {
                return Some(Some(token.clone()));
            }
        }
    }
    Some(gh_token(ctx))
}

/// `readGhCliToken`: `gh auth token` within 3 s.
fn gh_token(ctx: &Ctx) -> Option<String> {
    let child = child(ctx, "gh")
        .args(["auth", "token"])
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let (ok, stdout) = wait(child, Duration::from_secs(3))?;
    let token = trim(&stdout);
    (ok && !token.is_empty()).then(|| token.to_owned())
}

/// What a clone gave: the inspection of the checkout, or the error message.
pub(super) enum Refreshed<T> {
    Done(T),
    Failed(String),
}

/// `refreshGitSource({ url, targetDir })`. `inspect` reads the staged checkout before it
/// replaces `target` (what the original reads at `target` once it has); its `None` removes
/// what this run made and hands back, leaving `target` as it was. `None` also when the staging
/// folder cannot be made.
pub(super) fn refresh<T>(
    ctx: &Ctx,
    url: &str,
    target: &str,
    token: Option<&str>,
    inspect: impl FnOnce(&str) -> Option<T>,
) -> Option<Refreshed<T>> {
    let staged = match stage(ctx, url, target, token)? {
        Ok(staged) => staged,
        Err(message) => return Some(Refreshed::Failed(message)),
    };
    let Some(found) = inspect(staged.root()) else {
        staged.discard();
        return None;
    };
    staged.swap()?;
    Some(Refreshed::Done(found))
}

/// A checkout cloned to `<target>.incoming`, not in place yet.
pub(super) struct Staged {
    staging: String,
    target: String,
    /// The first folder `mkdirSync` made: what [`Staged::discard`] removes.
    made: Option<PathBuf>,
    /// `rev-parse HEAD`.
    pub(super) sha: String,
}

/// `url` as a message shows it: without the credentials a URL may hold (`https://user:pw@`).
fn without_password(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let Some(at) = rest[..end].rfind('@') else {
        return url.to_owned();
    };
    // The user of an `ssh:` URL is part of the address (`git@`).
    let user = match rest[..at].split_once(':') {
        _ if scheme.to_ascii_lowercase().starts_with("http") => "",
        Some((user, _)) => &rest[..user.len() + 1],
        None => return url.to_owned(),
    };
    let user = user.trim_end_matches(':');
    let mark = if user.is_empty() { "" } else { "@" };
    format!("{scheme}://{user}{mark}{}", &rest[at + 1..])
}

/// The clone and `rev-parse` of `refreshGitSource`: the staged checkout, or the error message.
/// `None` when the staging folder cannot be made.
pub(super) fn stage(
    ctx: &Ctx,
    url: &str,
    target: &str,
    token: Option<&str>,
) -> Option<Result<Staged, String>> {
    stage_at(ctx, url, target, token, None)
}

/// The empty folder a checkout of `target` is made in, and the first folder made for it.
fn staging(target: &str) -> Option<(String, Option<PathBuf>)> {
    let staging = format!("{target}.incoming");
    let staged = Path::new(&staging);
    if !staged.is_absolute() {
        return None;
    }
    let made: Option<PathBuf> = staged
        .ancestors()
        .take_while(|p| fs::symlink_metadata(p).is_err())
        .last()
        .map(Path::to_path_buf);
    if staged.exists() {
        fs::remove_dir_all(staged)
            .or_else(|_| fs::remove_file(staged))
            .ok()?;
    }
    fs::create_dir_all(staged).ok()?;
    Some((staging, made))
}

/// [`stage`] at what a git origin pins: a tag, a branch, a commit, or the highest tag of a range.
pub(super) fn stage_pinned(
    ctx: &Ctx,
    url: &str,
    target: &str,
    token: Option<&str>,
    pin: &GitDependencyPin,
) -> Result<Staged, String> {
    let tag;
    let reference = match pin {
        GitDependencyPin::None => None,
        GitDependencyPin::Ref { reference } => Some(reference.as_str()),
        GitDependencyPin::Semver { range } => {
            tag = matching_tag(ctx, url, token, range)?;
            Some(tag.as_str())
        }
        GitDependencyPin::Commit { sha } => return stage_commit(ctx, url, target, token, sha),
    };
    stage_at(ctx, url, target, token, reference).unwrap_or_else(|| Err(NO_FOLDER.to_owned()))
}

const NO_FOLDER: &str = "The folder of the checkout cannot be made.";

/// The highest tag of `url` in `range`.
fn matching_tag(ctx: &Ctx, url: &str, token: Option<&str>, range: &str) -> Result<String, String> {
    let remote = apm_rs::git_resolve::github_https_remote_for_auth(url, token);
    let args = ["ls-remote", "--tags", "--", &remote];
    let shown = without_password(url);
    let Some((true, listed)) = git(ctx, token, &args, timeout(ctx), None) else {
        return Err(format!("Couldn't reach {shown}."));
    };
    let refs = apm_rs::git_resolve::parse_ls_remote(&listed);
    let tags: Vec<&str> = refs.iter().map(|r| r.name.as_str()).collect();
    apm_rs::git_resolve::select_semver_tag(range, &tags)
        .map(|found| found.tag)
        .ok_or_else(|| format!("No git tag satisfies {range} for {shown}"))
}

/// [`stage`] at a commit: fetched alone, else found in a full clone (a server may refuse the
/// first, and it needs the whole sha).
fn stage_commit(
    ctx: &Ctx,
    url: &str,
    target: &str,
    token: Option<&str>,
    commit: &str,
) -> Result<Staged, String> {
    let shown = without_password(url);
    let remote = apm_rs::git_resolve::github_https_remote_for_auth(url, token);
    let (folder, made) = staging(target).ok_or(NO_FOLDER)?;
    let mut staged = Staged {
        target: target.to_owned(),
        staging: folder,
        made,
        sha: String::new(),
    };
    let limit = timeout(ctx);
    let run = |args: &[&str]| -> Option<String> {
        let mut all = vec!["-C", staged.root()];
        all.extend(args);
        let done = git(ctx, token, &all, limit, None);
        done.filter(|(ok, _)| *ok)
            .map(|(_, out)| trim(&out).to_owned())
    };
    let alone = run(&["init", "--quiet"])
        .and_then(|_| run(&["remote", "add", "--", "origin", &remote]))
        .and_then(|_| run(&["fetch", "--depth", "1", "origin", commit]))
        .and_then(|_| run(&["checkout", "--quiet", "--detach", "FETCH_HEAD"]));
    let found = if alone.is_some() {
        Ok(())
    } else if staging(target).is_none() {
        Err(NO_FOLDER.to_owned())
    } else if run(&["clone", "--quiet", "--no-checkout", "--", &remote, "."]).is_none() {
        Err(format!("Couldn't reach {shown}."))
    } else {
        run(&["rev-parse", "--verify", &format!("{commit}^{{commit}}")])
            .and_then(|sha| run(&["checkout", "--quiet", "--detach", &sha]))
            .map(|_| ())
            .ok_or_else(|| format!("Commit {commit} was not found in {shown}"))
    };
    let sha = found.and_then(|()| {
        let sha = run(&["rev-parse", "HEAD"]).unwrap_or_default();
        if sha.starts_with(commit) {
            return Ok(sha);
        }
        Err(format!(
            "Checked out {sha} instead of pinned commit {commit} from {shown}"
        ))
    });
    match sha {
        Ok(sha) => {
            staged.sha = sha;
            Ok(staged)
        }
        Err(message) => {
            staged.discard();
            Err(message)
        }
    }
}

/// [`stage`] at a branch or tag (`ref`). A `reference` that reads as a commit
/// ([`commit_like`]) hands back: the original fetches it another way.
pub(super) fn stage_at(
    ctx: &Ctx,
    url: &str,
    target: &str,
    token: Option<&str>,
    reference: Option<&str>,
) -> Option<Result<Staged, String>> {
    if reference.is_some_and(commit_like) {
        return None;
    }
    let (staging, made) = staging(target)?;
    let staged = Path::new(&staging);
    let limit = timeout(ctx);
    let remote = apm_rs::git_resolve::github_https_remote_for_auth(url, token);
    let mut args = vec!["clone", "--depth", "1"];
    if let Some(reference) = reference {
        args.extend(["--branch", reference]);
    }
    // `--`: a URL is never read as an option.
    args.extend(["--", &remote, &staging]);
    let mut error = String::new();
    let cloned = git(ctx, token, &args, limit, Some(&mut error)).is_some_and(|(ok, _)| ok);
    // `rev-parse` is no network call: its limit is the caller's 60 s, which
    // `HARNESSTAP_GIT_TIMEOUT_SECONDS` does not change. Its sha goes to `importSkillPackage`.
    let sha = cloned
        .then(|| {
            git(
                ctx,
                token,
                &["-C", &staging, "rev-parse", "HEAD"],
                Duration::from_secs(60),
                None,
            )
        })
        .flatten();
    let sha = match sha {
        Some((true, stdout)) => trim(&stdout).to_owned(),
        _ => {
            let _ = fs::remove_dir_all(staged);
            let error = error.to_lowercase();
            let url = without_password(url);
            return Some(Err(match reference {
                // `/not found|did not match|Remote branch .* not found/i`
                Some(reference)
                    if !cloned
                        && (error.contains("not found") || error.contains("did not match")) =>
                {
                    format!("Git ref {reference} was not found in {url}")
                }
                _ => format!("Couldn't reach {url}."),
            }));
        }
    };
    Some(Ok(Staged {
        target: target.to_owned(),
        staging,
        made,
        sha,
    }))
}

impl Staged {
    /// Where the checkout is until [`Staged::swap`].
    pub(super) fn root(&self) -> &str {
        &self.staging
    }

    /// Copies the `catalog.json` of `target` into the checkout, which gets its own only when its
    /// marketplace could be read. Only a file is copied, and only where the checkout has nothing.
    pub(super) fn keep_catalog(&self) -> Option<()> {
        let previous = Path::new(&self.target).join("catalog.json");
        let next = Path::new(&self.staging).join("catalog.json");
        let is_file = fs::symlink_metadata(&previous).is_ok_and(|m| m.is_file());
        if !is_file || fs::symlink_metadata(&next).is_ok() {
            return Some(());
        }
        let text = fs::read(&previous).ok()?;
        let mut file = fs::File::create_new(&next).ok()?;
        file.write_all(&text).ok()
    }

    /// A hand-back: the staging folder, then each folder `mkdirSync` made, while it is empty.
    pub(super) fn discard(&self) {
        let staged = Path::new(&self.staging);
        let _ = fs::remove_dir_all(staged);
        if let Some(made) = self.made.as_deref() {
            for dir in staged.ancestors().skip(1) {
                if !dir.starts_with(made) || fs::remove_dir(dir).is_err() {
                    break;
                }
            }
        }
    }

    /// The checkout replaces `target` through `.previous`: nothing can fail once `target` has
    /// moved but its rename back.
    pub(super) fn swap(&self) -> Option<()> {
        let (staged, target) = (Path::new(&self.staging), Path::new(&self.target));
        let backup = format!("{}.previous", self.target);
        let backup = Path::new(&backup);
        if backup.exists() {
            let _ = fs::remove_dir_all(backup).or_else(|_| fs::remove_file(backup));
        }
        let moved = target.exists();
        if moved {
            fs::rename(target, backup).ok()?;
        }
        if fs::rename(staged, target).is_err() {
            if moved {
                let _ = fs::rename(backup, target);
            }
            return None;
        }
        if backup.exists() {
            let _ = fs::remove_dir_all(backup).or_else(|_| fs::remove_file(backup));
        }
        Some(())
    }
}

/// The branch the checkout is on (`git rev-parse --abbrev-ref HEAD`), or `HEAD`.
pub(super) fn branch(ctx: &Ctx, checkout: &str) -> String {
    let args = ["-C", checkout, "rev-parse", "--abbrev-ref", "HEAD"];
    git(ctx, None, &args, Duration::from_secs(60), None)
        .filter(|(ok, name)| *ok && !trim(name).is_empty())
        .map_or("HEAD".to_owned(), |(_, name)| trim(&name).to_owned())
}

/// `COMMIT_LIKE`.
pub(super) fn commit_like(reference: &str) -> bool {
    (7..=40).contains(&reference.len()) && reference.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `resolveCommandTimeoutMs` of a git network call: `HARNESSTAP_GIT_TIMEOUT_SECONDS`, else 60 s.
fn timeout(ctx: &Ctx) -> Duration {
    ctx.host
        .var("HARNESSTAP_GIT_TIMEOUT_SECONDS")
        .and_then(|raw| trim(&raw).parse::<f64>().ok())
        .filter(|s| s.is_finite() && *s > 0.0)
        .map_or(Duration::from_secs(60), |s| {
            Duration::from_millis((s * 1000.0).round() as u64)
        })
}

/// `githubGitHttpAuthorizationHeader`'s base64.
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[(n >> (18 - 6 * i) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// git with `githubGitConfigArgs(token)` and `gitCommandEnv()`: whether it exited 0, `None`
/// when it could not start or was stopped at `limit`.
/// `error` receives what it wrote to stderr.
fn git(
    ctx: &Ctx,
    token: Option<&str>,
    args: &[&str],
    limit: Duration,
    error: Option<&mut String>,
) -> Option<(bool, String)> {
    let mut command = child(ctx, "git");
    command.args(["-c", "protocol.file.allow=always"]);
    let token: String = token.unwrap_or("").replace(['\r', '\n'], "");
    if !token.is_empty() {
        let inherited = host_var(ctx, "GIT_CONFIG_PARAMETERS");
        command.env(
            "GIT_CONFIG_PARAMETERS",
            config_parameters(inherited, &token),
        );
    }
    command
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never");
    // Only the output of these two is read: a helper a clone leaves running with its stdout would
    // keep the reader waiting past `limit`.
    if args.contains(&"rev-parse") || args.contains(&"ls-remote") {
        command.stdout(Stdio::piped());
    } else {
        command.stdout(Stdio::null());
    }
    for (name, default) in [
        ("GIT_HTTP_LOW_SPEED_LIMIT", "1000"),
        ("GIT_HTTP_LOW_SPEED_TIME", "30"),
    ] {
        if host_var(ctx, name).is_none() {
            command.env(name, default);
        }
    }
    let Some(error) = error else {
        return wait(command.spawn().ok()?, limit);
    };
    let mut running = command.stderr(Stdio::piped()).spawn().ok()?;
    let (send, received) = channel();
    if let Some(mut stream) = running.stderr.take() {
        std::thread::spawn(move || {
            let mut chunk = [0; 4096];
            while let Ok(n @ 1..) = stream.read(&mut chunk) {
                if send.send(chunk[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
    }
    let done = wait(running, limit);
    // A helper git leaves running keeps the stream open: what came by then is enough.
    let mut bytes = Vec::new();
    while let Ok(chunk) = received.recv_timeout(Duration::from_millis(500)) {
        bytes.extend(chunk);
    }
    *error = String::from_utf8_lossy(&bytes).into_owned();
    done
}

/// The original's `-c` pairs for the token, appended to `GIT_CONFIG_PARAMETERS` as git itself
/// appends each `-c` (`git_config_push_parameter`): the same order and meaning, with the
/// token out of the process list. The empty value first clears an inherited header.
fn config_parameters(inherited: Option<OsString>, token: &str) -> OsString {
    let header = base64(format!("x-access-token:{token}").as_bytes());
    let key = "http.https://github.com/.extraheader";
    let mut out = inherited.filter(|v| !v.is_empty()).unwrap_or_default();
    for value in [String::new(), format!("AUTHORIZATION: basic {header}")] {
        if !out.is_empty() {
            out.push(" ");
        }
        out.push(sq_quote(&format!("{key}={value}")));
    }
    out
}

/// git's `sq_quote_buf`: single quotes, with `'` and `!` written as `'\''` and `'\!'`.
fn sq_quote(text: &str) -> String {
    let mut out = String::from("'");
    for c in text.chars() {
        match c {
            '\'' | '!' => {
                out.push_str("'\\");
                out.push(c);
                out.push('\'');
            }
            _ => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// A host variable, or the process's own when it is not UTF-8 (a real run's host cannot
/// hand those over; the child keeps them as they are).
fn host_var(ctx: &Ctx, name: &str) -> Option<OsString> {
    match ctx.host.var(name) {
        Some(value) => Some(value.into()),
        None => match std::env::var(name) {
            Err(VarError::NotUnicode(raw)) => Some(raw),
            _ => None,
        },
    }
}

fn child(ctx: &Ctx, program: &str) -> Command {
    let mut command = Command::new(program);
    for name in CHILD_ENV {
        match host_var(ctx, name) {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    command.stdin(Stdio::null()).stderr(Stdio::null());
    command
}

/// Waits for `child` up to `limit`, reading its stdout as it goes; kills it at the limit.
fn wait(mut child: Child, limit: Duration) -> Option<(bool, String)> {
    let reader = child.stdout.take().map(|mut out| {
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = out.read_to_string(&mut text);
            text
        })
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stdout = reader.and_then(|r| r.join().ok()).unwrap_or_default();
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

#[cfg(test)]
mod tests {
    use super::{base64, config_parameters, sq_quote, without_password};

    #[test]
    fn messages_show_a_url_without_its_password() {
        for (url, shown) in [
            ("https://u:pw@a.test/x.git", "https://a.test/x.git"),
            ("https://pw@a.test/x", "https://a.test/x"),
            ("HTTPS://u:p@w@a.test?r=a@b", "HTTPS://a.test?r=a@b"),
            ("ssh://git:pw@a.test/x", "ssh://git@a.test/x"),
            ("ssh://git@a.test/x", "ssh://git@a.test/x"),
            ("git@a.test:x/y.git", "git@a.test:x/y.git"),
            ("https://a.test/x@y", "https://a.test/x@y"),
            ("/srv/x.git", "/srv/x.git"),
        ] {
            assert_eq!(without_password(url), shown);
        }
    }

    #[test]
    fn the_token_follows_inherited_parameters_like_dash_c() {
        let key = "http.https://github.com/.extraheader";
        let ours = format!("'{key}=' '{key}=AUTHORIZATION: basic eC1hY2Nlc3MtdG9rZW46dA=='");
        assert_eq!(config_parameters(None, "t"), ours.as_str());
        assert_eq!(config_parameters(Some("".into()), "t"), ours.as_str());
        assert_eq!(
            config_parameters(Some("'a.b=c'".into()), "t"),
            format!("'a.b=c' {ours}").as_str()
        );
        assert_eq!(sq_quote("it's!"), "'it'\\''s'\\!''");
    }

    #[test]
    fn base64_pads_like_buffer() {
        assert_eq!(base64(b"x-access-token:t"), "eC1hY2Nlc3MtdG9rZW46dA==");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"abc"), "YWJj");
    }
}
