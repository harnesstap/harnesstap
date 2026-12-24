//! `ht-agent`, the Desktop sidecar (`src/agent/entry.ts`). Development only: the Desktop app still
//! ships and starts the original.

mod fatal;
mod files;
mod server;
mod telemetry;

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use db_rs::paths::{ProcessEnv, db_path, harnesstap_dir, posix_join};

use server::Sidecar;

/// How long a change under way may still run once the sidecar is asked to stop.
const SHUTDOWN_LIMIT: Duration = Duration::from_secs(5);
/// Emitting and scanning recurse with the depth of the files they read.
const STACK: usize = 8 * 1024 * 1024;

/// `PACKAGE_VERSION`, as `app` computes it.
fn package_version() -> Result<String, String> {
    let options = serde_json::json!({
        "isRelease": env!("HT_BUILD_RELEASE") == "1",
        "gitSha": env!("HT_BUILD_GIT_SHA"),
    });
    let manifest: serde_json::Value =
        serde_json::from_str(include_str!("../../../package.json")).map_err(|e| e.to_string())?;
    let version = manifest["version"].as_str().unwrap_or_default().to_string();
    version_rs::port::format_dev_build_version(version, Some(options))
}

fn main() -> ExitCode {
    let version = package_version().unwrap_or_default();
    if std::env::args()
        .skip(1)
        .any(|a| a == "--version" || a == "-V")
    {
        println!("{version}");
        return ExitCode::SUCCESS;
    }
    if std::env::var("HARNESSTAP_AGENT_SIMULATE_CRASH").is_ok_and(|v| v == "1") {
        eprintln!("HarnessTap agent simulated startup crash (HARNESSTAP_AGENT_SIMULATE_CRASH=1)");
        return ExitCode::FAILURE;
    }
    telemetry::track_startup(&harnesstap_dir(&ProcessEnv), &version);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_stack_size(STACK)
        .enable_all()
        .build();
    let run = runtime
        .map_err(|e| e.to_string())
        .and_then(|runtime| runtime.block_on(run(version)));
    match run {
        // Leaves what still runs behind: `settle` already waited for it.
        Ok(()) => std::process::exit(0),
        Err(message) => {
            eprint!("{}", fatal::report(&message));
            ExitCode::FAILURE
        }
    }
}

async fn run(version: String) -> Result<(), String> {
    let parent = Parent::current();
    let new_library = !Path::new(&db_path(&ProcessEnv)).exists();
    let booted = tokio::task::spawn_blocking(|| agent_rs::boot::boot(&ProcessEnv))
        .await
        .map_err(|_| "HarnessTap could not open its library".to_owned())??;

    let wanted = std::env::var("HARNESSTAP_AGENT_PORT").ok();
    let listener = server::bind(server::wanted_port(wanted.as_deref())).await?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let dir = harnesstap_dir(&ProcessEnv);
    let token = files::new_token()?;
    // The port goes last: once the shell reads it, the token is there.
    for (name, text) in [
        ("agent-token", token.as_str()),
        ("agent-port", &port.to_string()),
    ] {
        files::write_private(&dir, name, text).map_err(|e| e.to_string())?;
    }
    // Before the sidecar says it listens: a signal sent from then on is a clean stop.
    let signals = Signals::listen()?;
    let sidecar = Arc::new(Sidecar::new(token, port, version, new_library || booted));
    let serving = tokio::spawn(server::serve(listener, sidecar.clone()));
    eprintln!(
        "HarnessTap agent listening on http://127.0.0.1:{port} (token: {})",
        posix_join(&[&dir, "agent-token"])
    );
    signals.stop_requested(parent).await?;
    serving.abort();
    let _ = tokio::task::spawn_blocking(move || sidecar.settle(SHUTDOWN_LIMIT)).await;
    Ok(())
}

/// What asks the sidecar to stop, listened to from the moment this is made.
#[cfg(unix)]
struct Signals {
    interrupt: tokio::signal::unix::Signal,
    terminate: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl Signals {
    fn listen() -> Result<Signals, String> {
        use tokio::signal::unix::{SignalKind, signal};
        Ok(Signals {
            interrupt: signal(SignalKind::interrupt()).map_err(|e| e.to_string())?,
            terminate: signal(SignalKind::terminate()).map_err(|e| e.to_string())?,
        })
    }

    /// SIGINT, SIGTERM, or the end of the process that started this one.
    async fn stop_requested(mut self, parent: Option<Parent>) -> Result<(), String> {
        let orphaned = async {
            match parent {
                Some(parent) => parent.gone().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = self.interrupt.recv() => {}
            _ = self.terminate.recv() => {}
            () = orphaned => {}
        }
        Ok(())
    }
}

#[cfg(not(unix))]
struct Signals;

#[cfg(not(unix))]
impl Signals {
    fn listen() -> Result<Signals, String> {
        Ok(Signals)
    }

    async fn stop_requested(self, _: Option<Parent>) -> Result<(), String> {
        tokio::signal::ctrl_c().await.map_err(|e| e.to_string())
    }
}

/// `installAgentParentWatch`: only a parent that keeps a pipe to our stdin is watched.
struct Parent(#[cfg(unix)] libc::pid_t);

impl Parent {
    #[cfg(unix)]
    fn current() -> Option<Parent> {
        use std::os::fd::AsFd;
        use std::os::unix::fs::FileTypeExt;
        let stdin = std::io::stdin().as_fd().try_clone_to_owned().ok()?;
        let piped = std::fs::File::from(stdin)
            .metadata()
            .is_ok_and(|m| m.file_type().is_fifo() || m.file_type().is_socket());
        // SAFETY: getppid has no precondition.
        piped.then(|| Parent(unsafe { libc::getppid() }))
    }

    #[cfg(not(unix))]
    fn current() -> Option<Parent> {
        None
    }

    /// Ends when stdin does, or within a second of the parent's death.
    #[cfg(unix)]
    async fn gone(self) {
        let (closed, mut ended) = tokio::sync::mpsc::channel::<()>(1);
        // A plain thread: a blocking read of stdin cannot be cancelled.
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
            drop(closed);
        });
        loop {
            tokio::select! {
                _ = ended.recv() => return,
                () = tokio::time::sleep(Duration::from_secs(1)) => {
                    // SAFETY: signal 0 only asks whether the process exists.
                    let missing = self.0 > 1
                        && unsafe { libc::kill(self.0, 0) } != 0
                        && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
                    if missing {
                        return;
                    }
                }
            }
        }
    }
}
