//! In-app updates: `tauri-plugin-updater` reads `latest.json` from the latest
//! GitHub release, verifies the signature of this platform's artifact against
//! the public key in `tauri.conf.json`, installs it and restarts. Builds that
//! cannot replace themselves, and any failed check, leave the user with the
//! release page instead.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::{start_sidecar, stop_managed_process, AppState};

const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
/// Bounds the whole download, so a stalled one cannot hold the dialog forever.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// The update found by the last check, so "Update and restart" installs exactly
/// what the dialog announced.
#[derive(Default)]
pub struct PendingUpdate {
    update: Mutex<Option<Update>>,
    busy: AtomicBool,
}

/// Progress of an install, sent over the command's channel.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum UpdateProgress {
    Downloading { downloaded: u64, total: Option<u64> },
    Installing,
}

/// Why this build cannot replace itself, or `None` when it can.
fn blocker(debug: bool, os: &str, appimage: bool, has_pubkey: bool) -> Option<&'static str> {
    if debug {
        Some("development build")
    } else if !has_pubkey {
        Some("built without an update key")
    } else if os == "linux" && !appimage {
        Some("installed from a system package")
    } else {
        None
    }
}

fn current_blocker(app: &AppHandle) -> Option<&'static str> {
    let has_pubkey = app
        .config()
        .plugins
        .0
        .get("updater")
        .and_then(|config| config.get("pubkey"))
        .and_then(|key| key.as_str())
        .is_some_and(|key| !key.is_empty());
    blocker(
        cfg!(debug_assertions),
        std::env::consts::OS,
        std::env::var_os("APPIMAGE").is_some(),
        has_pubkey,
    )
}

/// The newer version that can be installed from here. `None` sends the user to
/// the release page: this build cannot update itself, the release carries no
/// signed update for this platform, or the check failed.
#[tauri::command]
pub async fn in_app_update_check(
    app: AppHandle,
    pending: State<'_, PendingUpdate>,
) -> Result<Option<String>, String> {
    let found = match current_blocker(&app) {
        Some(reason) => {
            eprintln!("in-app update unavailable: {reason}");
            None
        }
        None => match app.updater_builder().timeout(CHECK_TIMEOUT).build() {
            Ok(updater) => updater.check().await.unwrap_or_else(|error| {
                eprintln!("in-app update check failed: {error}");
                None
            }),
            Err(error) => {
                eprintln!("in-app updater unavailable: {error}");
                None
            }
        },
    };
    let version = found.as_ref().map(|update| update.version.clone());
    *pending.update.lock().map_err(|_| "lock poisoned")? = found;
    Ok(version)
}

/// Download the update found by the last check, verify and install it, then
/// restart. On Windows the installer closes the app itself.
#[tauri::command]
pub async fn install_app_update(
    app: AppHandle,
    pending: State<'_, PendingUpdate>,
    on_progress: Channel<UpdateProgress>,
) -> Result<(), String> {
    let mut found = pending
        .update
        .lock()
        .map_err(|_| "lock poisoned")?
        .clone()
        .ok_or("No update to install. Check for updates again.")?;
    found.timeout = Some(DOWNLOAD_TIMEOUT);
    if pending.busy.swap(true, Ordering::SeqCst) {
        return Err("The update is already being installed.".to_string());
    }
    let result = install(&app, &found, &on_progress).await;
    pending.busy.store(false, Ordering::SeqCst);
    result?;
    app.restart()
}

async fn install(
    app: &AppHandle,
    found: &Update,
    on_progress: &Channel<UpdateProgress>,
) -> Result<(), String> {
    let mut downloaded: u64 = 0;
    let mut last_sent: u64 = 0;
    // `download` returns bytes only once their signature has been verified.
    let bytes = found
        .download(
            |chunk, total| {
                downloaded += chunk as u64;
                // About every 256 KiB, so the channel is not flooded.
                if downloaded - last_sent >= 256 * 1024 || total == Some(downloaded) {
                    last_sent = downloaded;
                    let _ = on_progress.send(UpdateProgress::Downloading { downloaded, total });
                }
            },
            || {
                let _ = on_progress.send(UpdateProgress::Installing);
            },
        )
        .await
        .map_err(|error| format!("Download or verification failed: {error}"))?;

    // The sidecar runs from inside the app being replaced (and Windows locks
    // its executable), so it must be gone before the installer touches it.
    set_sidecar_suspended(app, true);
    if let Err(error) = found.install(bytes) {
        // Windows hides every window before it launches the installer.
        for window in app.webview_windows().values() {
            let _ = window.show();
            let _ = window.set_focus();
        }
        set_sidecar_suspended(app, false);
        restore_sidecar(app).await;
        return Err(format!("Install failed: {error}"));
    }
    Ok(())
}

fn set_sidecar_suspended(app: &AppHandle, suspended: bool) {
    let state = app.state::<AppState>();
    state.sidecar.suspended.store(suspended, Ordering::SeqCst);
    if suspended {
        stop_managed_process(&state);
    }
}

async fn restore_sidecar(app: &AppHandle) {
    let state = app.state::<AppState>();
    match start_sidecar(app.clone(), state).await {
        Ok(port) => {
            let _ = app.emit("sidecar-reloaded", port);
        }
        Err(error) => eprintln!("ht-agent restart after a failed update: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::blocker;

    #[test]
    fn only_release_builds_with_a_key_and_a_replaceable_install_update() {
        assert_eq!(blocker(false, "macos", false, true), None);
        assert_eq!(blocker(false, "windows", false, true), None);
        assert_eq!(blocker(false, "linux", true, true), None);
        assert!(blocker(false, "linux", false, true).is_some());
        assert!(blocker(true, "macos", false, true).is_some());
        assert!(blocker(false, "macos", false, false).is_some());
    }
}
