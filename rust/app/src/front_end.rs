//! The process around `cli-rs`: arguments, streams, terminal, telemetry, exit code.

use std::ffi::OsString;
use std::io::{IsTerminal, Write};
use std::process::ExitCode;

use cli_rs::{Host, Outcome, ProfileNames};

struct ProcessHost;

impl Host for ProcessHost {
    fn var(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }
    fn stdout_is_tty(&self) -> bool {
        std::io::stdout().is_terminal()
    }
    fn stderr_is_tty(&self) -> bool {
        std::io::stderr().is_terminal()
    }
    fn stdout_columns(&self) -> Option<u32> {
        stdout_columns()
    }
    fn stdin_is_tty(&self) -> bool {
        std::io::stdin().is_terminal()
    }
    fn prompts(&self) -> bool {
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
    }
    fn reads_keychain(&self) -> bool {
        cfg!(target_os = "macos")
    }
    fn cwd(&self) -> Option<String> {
        std::env::current_dir()
            .ok()
            .and_then(|p| p.to_str().map(str::to_string))
    }
    #[cfg(unix)]
    fn parent_id(&self) -> Option<u32> {
        Some(std::os::unix::process::parent_id())
    }
    /// `getDb` + `initializeSchema` + `listProfilePluginsCommand` (`src/cli/runtime.ts`).
    fn profile_names(&mut self) -> ProfileNames {
        profile_names().map_or(ProfileNames::Failed, ProfileNames::Names)
    }
    fn telemetry_prologue(&mut self, args: &[String]) {
        telemetry_prologue(args);
    }
    fn ask(&self, question: &str) -> Option<String> {
        self.show_now(question);
        let mut line = String::new();
        let read = std::io::stdin().read_line(&mut line).ok()?;
        (read > 0).then(|| line.trim().to_owned())
    }
    fn show_now(&self, text: &str) {
        let mut out = std::io::stdout();
        let _ = out.write_all(text.as_bytes()).and_then(|()| out.flush());
    }
}

/// The window size libuv reads for `process.stdout.columns`. A terminal that says 0 (some CI
/// runners) counts as unknown.
#[cfg(unix)]
fn stdout_columns() -> Option<u32> {
    let mut size = std::mem::MaybeUninit::<libc::winsize>::zeroed();
    // SAFETY: TIOCGWINSZ writes one `winsize` at the pointer, which is a zeroed local (all
    // zeros is a valid `winsize`), and leaves it alone when it fails.
    let size = unsafe {
        if libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, size.as_mut_ptr()) != 0 {
            return None;
        }
        size.assume_init()
    };
    (size.ws_col > 0).then(|| u32::from(size.ws_col))
}

#[cfg(not(unix))]
fn stdout_columns() -> Option<u32> {
    None
}

/// Writes both streams in the order the action wrote to them, which a terminal shows. One that
/// was closed early (`ht … | head`) does not keep the other from being written.
fn write_in_order(
    stdout: &str,
    stderr: &str,
    order: &[(bool, usize)],
    out: &mut dyn Write,
    err: &mut dyn Write,
) {
    let (mut stdout, mut stderr) = (stdout.as_bytes(), stderr.as_bytes());
    let rest = [(false, stdout.len()), (true, stderr.len())];
    for &(to_stderr, len) in order.iter().chain(&rest) {
        let (left, to): (_, &mut dyn Write) = if to_stderr {
            (&mut stderr, &mut *err)
        } else {
            (&mut stdout, &mut *out)
        };
        let (now, later) = left.split_at(len.min(left.len()));
        *left = later;
        let _ = to.write_all(now).and_then(|()| to.flush());
    }
}

const PROFILE_PLUGIN_TAG: &str = "profile";

fn profile_names() -> Result<Vec<String>, String> {
    let env = db_rs::paths::ProcessEnv;
    let db = db_rs::connection::open(&env)?;
    db_rs::schema::initialize_schema(&db.conn, Default::default())?;
    let ctx = models_rs::Ctx {
        db: &db,
        env: &env,
        clock: &models_rs::SystemClock,
        ids: &models_rs::UlidIds,
    };
    let is_profile = |p: &plugin_model_rs::Plugin| p.tags.iter().any(|t| t == PROFILE_PLUGIN_TAG);
    let mut names: Vec<String> = Vec::new();
    for plugin in plugin_model_rs::list_plugins(&ctx)? {
        if is_profile(&plugin) && !names.contains(&plugin.name) {
            names.push(plugin.name);
        }
    }
    let mut profiles = Vec::new();
    for name in names {
        if plugin_model_rs::get_plugin_by_name(&ctx, &name, None)?.is_some_and(|p| is_profile(&p)) {
            profiles.push(name);
        }
    }
    Ok(profiles)
}

/// The telemetry endpoint: one POST per event, fire and forget, as the original's unref'd
/// socket: it gives up after 800 ms and never keeps the process alive.
struct PostHog;

impl telemetry_rs::Transport for PostHog {
    fn send(&mut self, url: &str, body: &str) {
        let (url, body) = (url.to_string(), body.to_string());
        std::thread::spawn(move || {
            let agent: ureq::Agent = ureq::Agent::config_builder()
                .timeout_global(Some(std::time::Duration::from_millis(800)))
                .http_status_as_error(false)
                .build()
                .into();
            let _ = agent
                .post(&url)
                .header("content-type", "application/json")
                .send(body.as_str());
        });
    }
}

/// Node-shaped argv (`[execPath, script, ...args]`): the binary stands for both.
fn node_argv(args: &[String]) -> Vec<String> {
    let exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut argv = vec![exe.clone(), exe];
    argv.extend(args.iter().cloned());
    argv
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// `setTelemetryProduct("cli")`, `maybeWarnCliTelemetry` and `trackCliStartup`.
fn telemetry_prologue(args: &[String]) {
    let dir = db_rs::paths::harnesstap_dir(&db_rs::paths::ProcessEnv);
    let argv = node_argv(args);
    let env = |name: &str| std::env::var(name).ok();
    let now = || models_rs::iso_from_millis(now_ms());
    let mut new_uuid = || uuid::Uuid::new_v4().to_string();
    let mut stderr = std::io::stderr();
    let mut startup = telemetry_rs::Startup {
        harnesstap_dir: &dir,
        env: &env,
        exec_path: &argv[0],
        argv: &argv,
        stdout_is_tty: std::io::stdout().is_terminal(),
        version: &package_version(),
        platform: telemetry_rs::node_platform(),
        now: &now,
        new_uuid: &mut new_uuid,
        transport: &mut PostHog,
        stderr: &mut stderr,
    };
    telemetry_rs::run_cli_prologue(&mut startup);
}

/// `maybeNotifyCliUpdate({ argv })` after an action, as `runHarnesstapCli` does. The install
/// channel is read from this binary's path, where the original reads the script's.
fn notify_cli_update(args: &[String], version: &str, code: u8) {
    let env: self_update_rs::Env = std::env::vars().collect();
    let dir = db_rs::paths::harnesstap_dir(&db_rs::paths::ProcessEnv);
    let argv = node_argv(args);
    let options = self_update_rs::NotifyOptions {
        argv: &argv,
        env: &env,
        harnesstap_dir: std::path::Path::new(&dir),
        current_version: version,
        package_version: version,
        now_ms: now_ms(),
        exit_code: Some(i32::from(code)),
    };
    self_update_rs::maybe_notify_cli_update(&options, &self_update_rs::HttpFetch, &mut |m| {
        eprintln!("{m}");
    });
}

/// Runs the command line `argv` (program first) and returns its exit code.
pub fn run(argv: &[OsString]) -> ExitCode {
    let args: Vec<String> = argv
        .iter()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let version = package_version();
    if argv.iter().skip(1).any(|a| a.to_str().is_none()) {
        // A shell completes nothing for a line it cannot read back (ADR-025).
        if args.iter().any(|a| a == "__complete") {
            return ExitCode::SUCCESS;
        }
        let refusal = cli_rs::fail(
            "An argument is not valid UTF-8.",
            "Check the command and try again.",
        );
        return print(refusal, &args, &version);
    }
    let program = argv.first().and_then(|p| p.to_str()).unwrap_or_default();
    let outcome = match cli_rs::run(&mut ProcessHost, program, &args, &version) {
        Outcome::Original => cli_rs::unanswered(),
        outcome => outcome,
    };
    print(outcome, &args, &version)
}

/// Writes what a run answered. After an action, an update notice may follow.
fn print(outcome: Outcome, args: &[String], version: &str) -> ExitCode {
    match outcome {
        Outcome::Original => ExitCode::FAILURE,
        Outcome::Answer {
            stdout,
            stderr,
            code,
        } => {
            let _ = std::io::stdout().write_all(stdout.as_bytes());
            let _ = std::io::stderr().write_all(stderr.as_bytes());
            ExitCode::from(code)
        }
        Outcome::Acted {
            stdout,
            stderr,
            code,
            order,
        } => {
            let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
            write_in_order(&stdout, &stderr, &order, &mut out, &mut err);
            notify_cli_update(args, version, code);
            ExitCode::from(code)
        }
    }
}

/// The version of this build: `package.json`'s, with `-dev+<sha>` unless it is a release.
pub fn package_version() -> String {
    let options = serde_json::json!({
        "isRelease": env!("HT_BUILD_RELEASE") == "1",
        "gitSha": env!("HT_BUILD_GIT_SHA"),
    });
    let manifest: serde_json::Value =
        serde_json::from_str(include_str!("../../../package.json")).unwrap_or_default();
    let version = manifest["version"].as_str().unwrap_or_default().to_string();
    version_rs::port::format_dev_build_version(version.clone(), Some(options)).unwrap_or(version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// One stream of a terminal: what it is given lands on the screen both share.
    struct Tty<'a>(&'a RefCell<String>);

    impl Write for Tty<'_> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0
                .borrow_mut()
                .push_str(&String::from_utf8_lossy(bytes));
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    struct Closed;

    impl Write for Closed {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_terminal_shows_both_streams_in_the_order_written() {
        let screen = RefCell::new(String::new());
        let order = [(true, 2), (false, 3), (true, 1)];
        write_in_order("one\n", "", &[], &mut Tty(&screen), &mut Tty(&screen));
        write_in_order("abcd", "123", &order, &mut Tty(&screen), &mut Tty(&screen));
        assert_eq!(*screen.borrow(), "one\n12abc3d");
    }

    #[cfg(unix)]
    #[test]
    fn a_line_that_is_not_utf8_completes_nothing_and_is_refused_elsewhere() {
        use std::os::unix::ffi::OsStringExt;
        let run_with = |args: &[&str]| {
            let mut argv: Vec<OsString> = args.iter().map(OsString::from).collect();
            argv.push(OsString::from_vec(b"show \xff".to_vec()));
            run(&argv)
        };
        for shell in ["bash", "zsh"] {
            let code = run_with(&["ht", "__complete", shell, "--"]);
            assert_eq!(code, ExitCode::SUCCESS);
        }
        assert_eq!(run_with(&["ht", "profile"]), ExitCode::FAILURE);
    }

    #[test]
    fn a_closed_stream_does_not_stop_the_other() {
        let screen = RefCell::new(String::new());
        let order = [(false, 1), (true, 1), (false, 1), (true, 1)];
        write_in_order("ab", "12", &order, &mut Closed, &mut Tty(&screen));
        assert_eq!(*screen.borrow(), "12");
    }
}
