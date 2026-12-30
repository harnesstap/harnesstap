//! git for the routes that read or clone a repository: `refreshGitSource`
//! (`src/plugins/refresh.ts`) and `git ls-remote`.
//!
//! git never prompts, stops at a time limit, and only gets a URL [`check_url`] accepts, after a
//! `--`. The GitHub token goes to github.com only, through the environment, never the arguments.

use std::env::VarError;
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use db_rs::paths::Env;
use emit_rs::js::trim;

/// `GIT_LS_REMOTE_TIMEOUT_MS`.
pub(crate) const LS_REMOTE_LIMIT: Duration = Duration::from_secs(20);
/// The limit of a git command that reads the disk only.
const LOCAL_LIMIT: Duration = Duration::from_secs(60);

/// What a child reads from the request's environment; the rest comes from the process.
const CHILD_ENV: &[&str] = &[
    "HOME",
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
    "GIT_SSH_COMMAND",
];

/// Variables that would point git at another repository, or open a dialog.
const DROPPED_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_ASKPASS",
    "SSH_ASKPASS",
];

/// What a git command printed and whether it exited 0.
pub(crate) struct Output {
    pub(crate) ok: bool,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

impl Output {
    pub(crate) fn failed(stderr: &str) -> Output {
        Output {
            ok: false,
            stdout: String::new(),
            stderr: stderr.to_owned(),
        }
    }
}

/// Whether `value` has no control character and does not start like an option.
fn plain(value: &str) -> bool {
    !value.is_empty() && !value.starts_with('-') && !value.chars().any(char::is_control)
}

/// Whether git may be given `url`: `https://`, `ssh://`, `file:///`, `user@host:path` or an
/// absolute folder. The message names the URL without its credentials.
pub(crate) fn check_url(url: &str) -> Result<(), String> {
    let host_ok = |rest: &str| {
        let authority = rest.split('/').next().unwrap_or("");
        let host = authority.rsplit('@').next().unwrap_or("");
        plain(authority) && plain(host)
    };
    let accepted = plain(url)
        && !url.contains("::")
        && if let Some(rest) = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("ssh://"))
        {
            host_ok(rest)
        } else if url.contains("://") {
            url.starts_with("file:///")
        } else if os_rs::is_absolute(url) {
            true
        } else {
            // `user@host:path`.
            url.split_once(':').is_some_and(|(host, path)| {
                let (user, host) = host.split_once('@').unwrap_or(("", host));
                !user.is_empty() && plain(user) && plain(host) && plain(path) && !host.contains('/')
            })
        };
    if accepted {
        return Ok(());
    }
    Err(format!(
        "Not a supported git URL: {}. Use an https, ssh or file URL, or an absolute path.",
        shown(url)
    ))
}

/// Whether git may be given `reference` as a branch, a tag or a commit.
pub(crate) fn check_ref(reference: &str) -> Result<(), String> {
    if plain(reference)
        && !reference.contains([' ', ':', '~', '^', '?', '*', '[', '\\'])
        && !reference.contains("..")
    {
        return Ok(());
    }
    Err(format!("Invalid git ref: {}", shown(reference)))
}

/// `url` as messages show it: without credentials or control characters.
pub fn shown(url: &str) -> String {
    let url: String = url.chars().filter(|c| !c.is_control()).collect();
    let Some((scheme, rest)) = url.split_once("://") else {
        return url;
    };
    let (authority, path) = match rest.find('/') {
        Some(at) => rest.split_at(at),
        None => (rest, ""),
    };
    match authority.rsplit_once('@') {
        Some((_, host)) => format!("{scheme}://{host}{path}"),
        None => url,
    }
}

/// `HARNESSTAP_GIT_TIMEOUT_SECONDS`, else 60 s.
fn network_limit(env: &dyn Env) -> Duration {
    env.var("HARNESSTAP_GIT_TIMEOUT_SECONDS")
        .and_then(|raw| trim(&raw).parse::<f64>().ok())
        .filter(|s| s.is_finite() && *s > 0.0 && *s < 86_400.0)
        .map_or(Duration::from_secs(60), Duration::from_secs_f64)
}

/// `git ls-remote --heads --symref <url>`.
pub(crate) fn ls_remote(env: &dyn Env, url: &str) -> Output {
    if let Err(message) = check_url(url) {
        return Output::failed(&message);
    }
    git(
        env,
        Some(url),
        &["ls-remote", "--heads", "--symref", "--", url],
        LS_REMOTE_LIMIT,
    )
}

/// The tags of a repository, `git ls-remote --tags`.
pub(crate) fn ls_remote_tags(env: &dyn Env, url: &str) -> Output {
    if let Err(message) = check_url(url) {
        return Output::failed(&message);
    }
    let args = ["ls-remote", "--tags", "--", url];
    git(env, Some(url), &args, LS_REMOTE_LIMIT)
}

/// The commits `refs` of a repository are at, `git ls-remote <url> <refs>`.
pub(crate) fn ls_remote_refs(env: &dyn Env, url: &str, refs: &[String]) -> Output {
    let checked = refs.iter().try_for_each(|reference| check_ref(reference));
    if let Err(message) = check_url(url).and(checked) {
        return Output::failed(&message);
    }
    let mut args = vec!["ls-remote", "--", url];
    args.extend(refs.iter().map(String::as_str));
    git(env, Some(url), &args, LS_REMOTE_LIMIT)
}

/// git in the folder `dir`, which reads the disk only.
pub(crate) fn in_dir(env: &dyn Env, dir: &str, args: &[&str]) -> Output {
    let mut all = vec!["-C", dir];
    all.extend(args);
    git(env, None, &all, LOCAL_LIMIT)
}

/// git that talks to `url`, optionally in `dir`.
pub(crate) fn remote(env: &dyn Env, url: &str, dir: Option<&str>, args: &[&str]) -> Output {
    if let Err(message) = check_url(url) {
        return Output::failed(&message);
    }
    let mut all = Vec::new();
    if let Some(dir) = dir {
        all.extend(["-C", dir]);
    }
    all.extend(args);
    git(env, Some(url), &all, network_limit(env))
}

/// `isCommitSha` of `src/plugins/refresh.ts`.
fn is_commit(reference: &str) -> bool {
    (7..=40).contains(&reference.len()) && reference.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A checkout next to `target`, which [`Staged::swap`] puts in its place.
pub(crate) struct Staged {
    staging: PathBuf,
    target: String,
    /// `rev-parse HEAD`.
    pub(crate) sha: String,
}

/// Whether `path` or a folder above it, below `base`, is a link.
pub(crate) fn link_below(base: &str, path: &str) -> bool {
    Path::new(path)
        .ancestors()
        .take_while(|p| p.starts_with(base) && *p != Path::new(base))
        .any(|p| p.is_symlink())
}

/// `refreshGitSource` up to the checkout: `url` at `reference` cloned next to `target`, which is
/// left as it is. `base` is the folder of HarnessTap's that holds `target`.
pub(crate) fn stage(
    env: &dyn Env,
    url: &str,
    reference: Option<&str>,
    base: &str,
    target: &str,
) -> Result<Staged, String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    check_url(url)?;
    if let Some(reference) = reference {
        check_ref(reference)?;
    }
    if !os_rs::is_absolute(target) || link_below(base, target) {
        return Err(format!("{target} is a link or not an absolute path"));
    }
    let staging = PathBuf::from(format!(
        "{target}.incoming-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| format!("Couldn't create a folder: {e}"))?;
    let mut staged = Staged {
        staging,
        target: target.to_owned(),
        sha: String::new(),
    };
    staged.sha = checkout(env, url, reference, &staged.root())?;
    Ok(staged)
}

/// Clones `url` at `reference` into the empty folder `dir`: the commit checked out.
fn checkout(
    env: &dyn Env,
    url: &str,
    reference: Option<&str>,
    dir: &str,
) -> Result<String, String> {
    let limit = network_limit(env);
    let unreachable = || format!("Couldn't reach {}.", shown(url));
    let missing = |reference: &str| format!("Git ref {reference} was not found in {}", shown(url));
    let network = |args: &[&str]| git(env, Some(url), args, limit);
    let commit = reference.filter(|r| is_commit(r));
    if let Some(commit) = commit {
        let fetched = commit.len() == 40
            && in_dir(env, dir, &["init", "--quiet"]).ok
            && network(&[
                "-C", dir, "fetch", "--quiet", "--depth", "1", "--", url, commit,
            ])
            .ok
            && in_dir(env, dir, &["checkout", "--quiet", "--detach", "FETCH_HEAD"]).ok;
        if !fetched {
            std::fs::remove_dir_all(dir)
                .and_then(|()| std::fs::create_dir_all(dir))
                .map_err(|e| format!("Couldn't create a folder: {e}"))?;
            if !network(&["clone", "--quiet", "--no-checkout", "--", url, dir]).ok {
                return Err(unreachable());
            }
            let full = in_dir(
                env,
                dir,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("{commit}^{{commit}}"),
                ],
            );
            let full_sha = trim(&full.stdout);
            if !full.ok || !in_dir(env, dir, &["checkout", "--quiet", "--detach", full_sha]).ok {
                return Err(missing(commit));
            }
        }
    } else {
        let branch = reference.map(|r| format!("--branch={r}"));
        let mut args = vec!["clone", "--quiet", "--depth", "1"];
        args.extend(branch.as_deref());
        args.extend(["--", url, dir]);
        let cloned = network(&args);
        if !cloned.ok {
            return Err(match reference {
                Some(r) if cloned.stderr.contains("not found in upstream") => missing(r),
                _ => unreachable(),
            });
        }
    }
    let head = in_dir(env, dir, &["rev-parse", "HEAD"]);
    let sha = trim(&head.stdout).to_owned();
    if !head.ok || sha.is_empty() {
        return Err(unreachable());
    }
    if commit.is_some_and(|c| !sha.starts_with(&c.to_ascii_lowercase())) {
        return Err(missing(commit.unwrap_or_default()));
    }
    Ok(sha)
}

/// `path` removed, whatever it is; a link is removed, not what it points at.
fn remove(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Err(_) => Ok(()),
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
    }
}

impl Staged {
    /// Where the checkout is until [`Staged::swap`].
    pub(crate) fn root(&self) -> String {
        self.staging.to_string_lossy().into_owned()
    }

    /// The checkout replaces the target through `<target>.previous`, which comes back when the
    /// last rename fails.
    pub(crate) fn swap(self) -> Result<String, String> {
        static SWAP: Mutex<()> = Mutex::new(());
        let _one = crate::state::locked(&SWAP);
        let failed = |e: std::io::Error| format!("Couldn't replace {}: {e}", self.target);
        let target = Path::new(&self.target);
        let backup = PathBuf::from(format!("{}.previous", self.target));
        remove(&backup).map_err(failed)?;
        let moved = std::fs::symlink_metadata(target).is_ok();
        if moved {
            std::fs::rename(target, &backup).map_err(failed)?;
        }
        if let Err(e) = std::fs::rename(&self.staging, target) {
            if moved {
                let _ = std::fs::rename(&backup, target);
            }
            return Err(failed(e));
        }
        let _ = remove(&backup);
        Ok(self.sha.clone())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.staging);
    }
}

/// Whether `url` is on this disk.
pub(crate) fn is_local(url: &str) -> bool {
    os_rs::is_absolute(url) || url.starts_with("file:///")
}

/// git with `args`. `remote` is the URL it talks to, which decides whether it gets the token.
fn git(env: &dyn Env, remote: Option<&str>, args: &[&str], limit: Duration) -> Output {
    // The unit tests never use the network, `gh` or a login.
    if cfg!(test) && remote.is_some_and(|url| !is_local(url)) {
        return Output::failed("fatal: could not resolve host");
    }
    let mut command = child(env, "git");
    command
        .args(["-c", "protocol.file.allow=always", "-c", "core.askPass="])
        .args(args)
        .env("GIT_ALLOW_PROTOCOL", "https:ssh:file")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env("LC_ALL", "C");
    if remote.is_some_and(|url| url.starts_with("https://github.com/"))
        && let Some(token) = crate::process::github_token(env)
    {
        let inherited = host_var(env, "GIT_CONFIG_PARAMETERS");
        command.env(
            "GIT_CONFIG_PARAMETERS",
            crate::clone::config_parameters(inherited, &token.replace(['\r', '\n'], "")),
        );
    }
    for (name, default) in [
        ("GIT_HTTP_LOW_SPEED_LIMIT", "1000"),
        ("GIT_HTTP_LOW_SPEED_TIME", "30"),
        ("GIT_SSH_COMMAND", "ssh -o BatchMode=yes"),
    ] {
        if host_var(env, name).is_none() {
            command.env(name, default);
        }
    }
    match command.spawn() {
        Ok(child) => wait(child, limit),
        Err(_) => Output::failed("git: command not found"),
    }
}

/// A variable of the request's environment, or the process's own when it is not UTF-8.
fn host_var(env: &dyn Env, name: &str) -> Option<OsString> {
    match env.var(name) {
        Some(value) => Some(value.into()),
        None => match std::env::var(name) {
            Err(VarError::NotUnicode(raw)) => Some(raw),
            _ => None,
        },
    }
}

fn child(env: &dyn Env, program: &str) -> Command {
    let mut command = Command::new(program);
    for name in CHILD_ENV {
        match host_var(env, name) {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    for name in DROPPED_ENV {
        command.env_remove(name);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

/// Reads `pipe` to its end on its own thread.
fn reader(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<String> {
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        let _ = send.send(String::from_utf8_lossy(&bytes).into_owned());
    });
    receive
}

/// Waits for `child` up to `limit`; kills it at the limit.
fn wait(mut child: Child, limit: Duration) -> Output {
    let stdout = reader(child.stdout.take());
    let stderr = reader(child.stderr.take());
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                // A helper left running may keep the pipes open: what it holds is not waited for.
                let text = |r: mpsc::Receiver<String>| {
                    r.recv_timeout(Duration::from_secs(2)).unwrap_or_default()
                };
                return Output {
                    ok: status.success(),
                    stdout: text(stdout),
                    stderr: text(stderr),
                };
            }
            Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Output::failed("git timed out");
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A repository at `dir` with `files`, committed on `main`: its commit.
    pub(crate) fn repository(dir: &Path, files: &[(&str, &str)]) -> String {
        std::fs::create_dir_all(dir).unwrap();
        run(dir, &["init", "--quiet", "--initial-branch=main"]);
        commit(dir, files)
    }

    /// `files` written and committed: the commit.
    pub(crate) fn commit(dir: &Path, files: &[(&str, &str)]) -> String {
        for (path, text) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        run(dir, &["add", "-A"]);
        run(dir, &["commit", "--quiet", "--allow-empty", "-m", "c"]);
        run(dir, &["rev-parse", "HEAD"])
    }

    pub(crate) fn run(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    #[test]
    fn urls_and_refs_git_may_be_given() {
        for url in [
            "https://github.com/o/r",
            "https://u@host/o/r.git",
            "ssh://git@host/o/r",
            "git@github.com:o/r.git",
            "file:///srv/r",
            "/srv/r",
        ] {
            assert_eq!(check_url(url), Ok(()), "{url}");
        }
        for url in [
            "",
            "-u/x",
            "--upload-pack=x",
            "http://host/r",
            "git://host/r",
            "ext::sh -c x",
            "file://host/r",
            "ssh://-oProxyCommand=x/r",
            "ssh://a@-oProxyCommand=x/r",
            "git@-oProxyCommand=x:r",
            "git@host:-r",
            "x",
            "host:r",
            "./r",
            "https://h/\nr",
        ] {
            assert!(check_url(url).is_err(), "{url}");
        }
        for (reference, ok) in [
            ("v1.0.0", true),
            ("a/b", true),
            ("-b", false),
            ("a..b", false),
            ("a b", false),
            ("", false),
        ] {
            assert_eq!(check_ref(reference).is_ok(), ok, "{reference}");
        }
        assert_eq!(shown("https://u:p@h/r"), "https://h/r");
        assert!(
            !check_url("http://u:secret@h/r")
                .unwrap_err()
                .contains("secret")
        );
    }

    #[test]
    fn checkouts_replace_the_target_or_leave_it() {
        let home = crate::test_support::Home::new("git-stage");
        let base = home.dot().to_string_lossy().into_owned();
        let source = home.dot().join("source");
        let first = repository(&source, &[("f", "1")]);
        run(&source, &["tag", "v1"]);
        let second = commit(&source, &[("f", "2")]);
        let env = |name: &str| (name == "HOME").then(|| base.clone());
        let url = source.to_string_lossy().into_owned();
        let target = home.dot().join("cache/t");
        std::fs::create_dir_all(&target).unwrap();
        let target_str = target.to_string_lossy().into_owned();
        for (reference, text, sha) in [
            (None, "2", &second),
            (Some("v1"), "1", &first),
            (Some(&second[..8]), "2", &second),
            (Some(first.as_str()), "1", &first),
        ] {
            let staged = stage(&env, &url, reference, &base, &target_str).unwrap();
            assert_eq!(&staged.swap().unwrap(), sha, "{reference:?}");
            assert_eq!(std::fs::read_to_string(target.join("f")).unwrap(), text);
        }
        for reference in ["nope", "0123456789"] {
            let message = stage(&env, &url, Some(reference), &base, &target_str)
                .err()
                .unwrap();
            assert_eq!(
                message,
                format!("Git ref {reference} was not found in {url}")
            );
        }
        let gone = format!("{url}-gone");
        assert_eq!(
            stage(&env, &gone, None, &base, &target_str).err().unwrap(),
            format!("Couldn't reach {gone}.")
        );
        // Nothing staged is left, and a link in the target's place is not followed.
        assert_eq!(
            std::fs::read_dir(home.dot().join("cache")).unwrap().count(),
            1
        );
        os_rs::symlink(&source, home.dot().join("cache/l")).unwrap();
        assert!(stage(&env, &url, None, &base, &format!("{base}/cache/l")).is_err());
        assert!(stage(&env, &url, None, &base, &format!("{base}/cache/l/x")).is_err());
    }
}
