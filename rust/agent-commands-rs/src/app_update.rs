//! `GET /v1/app-update`: what the latest release has for this machine
//! (`src/agent/parity-handlers/self-update.ts`, the Desktop half of `src/services/self-update.ts`).
//! Installing it is the native shell's job, which checks the update's signature.

use std::path::PathBuf;
use std::time::SystemTime;

use agent_rs::{Ctx, Response};
use db_rs::paths::harnesstap_dir;
use self_update_rs::{
    Channel, GITHUB_REPO, HttpFetch, PublishedRelease, ReleaseAsset, is_newer_published_version,
    normalize_published_version, resolve_published_release,
};
use serde_json::{Value, json};

/// The endings of the names of this machine's installers, the preferred one first
/// (`selectDesktopReleaseAsset`).
fn endings(os: &str, arch: &str) -> &'static [&'static str] {
    match (os, arch) {
        ("macos", "aarch64") => &["_aarch64.dmg"],
        ("macos", "x86_64") => &["_x64.dmg"],
        ("windows", "aarch64") => &["_arm64-setup.exe", "_arm64_en-us.msi", "_arm64.msi"],
        ("windows", "x86_64" | "x86") => &["_x64-setup.exe", "_x64_en-us.msi", "_x64.msi"],
        ("linux", "aarch64") => &[
            "_aarch64.appimage",
            "_arm64.appimage",
            "_arm64.deb",
            "_aarch64.rpm",
        ],
        ("linux", "x86_64" | "x86") => &[
            "_amd64.appimage",
            "_x86_64.appimage",
            "_amd64.deb",
            "_x86_64.rpm",
        ],
        _ => &[],
    }
}

fn text<'a>(asset: &'a ReleaseAsset, key: &str) -> &'a str {
    asset.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn asset_for<'a>(assets: &'a [ReleaseAsset], endings: &[&str]) -> Option<&'a ReleaseAsset> {
    let named = |ending: &&str| {
        let ends = |a: &&ReleaseAsset| text(a, "name").to_ascii_lowercase().ends_with(*ending);
        assets.iter().find(ends)
    };
    endings.iter().find_map(named)
}

fn this_machine() -> &'static [&'static str] {
    endings(std::env::consts::OS, std::env::consts::ARCH)
}

/// `desktopUpdateStatus`.
fn status(release: Option<&PublishedRelease>, version: &str, endings: &[&str]) -> Value {
    let current = normalize_published_version(version);
    let Some(release) = release else {
        return json!({
            "currentVersion": current,
            "latestVersion": null,
            "updateAvailable": false,
            "notes": "",
            "htmlUrl": format!("https://github.com/{GITHUB_REPO}/releases/latest"),
            "asset": null,
        });
    };
    json!({
        "currentVersion": current,
        "latestVersion": release.version,
        "updateAvailable": is_newer_published_version(&release.version, &current),
        "notes": release.notes,
        "htmlUrl": release.html_url,
        "asset": asset_for(&release.assets, endings),
    })
}

/// `GET /v1/app-update`.
pub(crate) fn get(ctx: &Ctx) -> Response {
    let dir = PathBuf::from(harnesstap_dir(ctx.env));
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let now = now.map_or(0, |now| now.as_millis() as i64);
    let release = resolve_published_release(Channel::Github, &dir, now, &HttpFetch, ctx.version);
    Response::json(200, &status(release.as_ref(), ctx.version, this_machine()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Home;

    #[test]
    fn the_status_comes_from_a_fresh_lookup_on_disk() {
        let home = Home::new("app-update-status");
        let now = models_rs::Clock::now_iso(&models_rs::SystemClock);
        let stored = json!({ "lastLookupAt": now, "latestVersion": "2.0.0", "latestNotes": "n" });
        home.write(".harnesstap/update-check.json", &stored.to_string());
        let (status, body) = home.unchanged("GET", "/v1/app-update", "");
        assert_eq!(
            (status, &body["latestVersion"], &body["updateAvailable"]),
            (200, &json!("2.0.0"), &json!(true))
        );
        assert_eq!(body["asset"], Value::Null);
    }
}
