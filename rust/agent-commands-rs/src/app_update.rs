//! `GET /v1/app-update` and `POST /v1/app-update/apply`
//! (`src/agent/parity-handlers/self-update.ts`, the Desktop half of `src/services/self-update.ts`).
//!
//! An installer is only opened when it comes from HarnessTap's own releases, over HTTPS, and is the
//! file the release says it is: the release is asked again, whatever the stored lookup has.

use std::cell::RefCell;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use agent_rs::{Ctx, Response};
use db_rs::paths::harnesstap_dir;
use self_update_rs::{
    Channel, FetchResponse, GITHUB_REPO, HttpFetch, PublishedRelease, ReleaseAsset, UpdateFetch,
    fetch_github_latest_release, is_newer_published_version, normalize_published_version,
    published_release_user_agent, resolve_published_release,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::error;

const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);
/// No installer is this large.
const MAX_BYTES: u64 = 1 << 30;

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

/// An [`UpdateFetch`] that keeps the last body.
struct Keeping<'a>(&'a dyn UpdateFetch, RefCell<Vec<u8>>);

impl UpdateFetch for Keeping<'_> {
    fn fetch(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        timeout_ms: u64,
    ) -> Result<FetchResponse, String> {
        let response = self.0.fetch(url, headers, timeout_ms)?;
        *self.1.borrow_mut() = response.body.clone();
        Ok(response)
    }
}

/// The SHA-256 a release's answer has for the asset `name`.
fn digest_of(answer: &[u8], name: &str) -> Option<String> {
    let answer: Value = serde_json::from_slice(answer).ok()?;
    let mut assets = answer["assets"].as_array()?.iter();
    let asset = assets.find(|asset| asset["name"] == name)?;
    let digest = asset["digest"].as_str()?.strip_prefix("sha256:")?;
    Some(digest.to_ascii_lowercase())
}

/// What an update does to the machine; the tests have their own.
struct Machine<'a> {
    fetch: &'a dyn UpdateFetch,
    download: &'a dyn Fn(&str, &mut File) -> Result<(), String>,
    open: &'a dyn Fn(&Path) -> std::io::Result<()>,
    endings: &'a [&'a str],
}

/// `applyDesktopUpdate`: downloads the installer, checks it and opens it.
fn apply(dir: &Path, version: &str, machine: &Machine) -> Result<Value, String> {
    let fetch = Keeping(machine.fetch, RefCell::default());
    let release = fetch_github_latest_release(&fetch, version)
        .ok_or("The latest release cannot be read. Check the network, then try again.")?;
    let asset = asset_for(&release.assets, machine.endings)
        .filter(|_| is_newer_published_version(&release.version, version))
        .ok_or("No matching Desktop installer is available for this machine")?;
    let (name, url) = (text(asset, "name"), text(asset, "browser_download_url"));
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"._+-".contains(&b);
    if name.starts_with('.') || !name.bytes().all(plain) {
        return Err("The installer of the latest release has a name HarnessTap refuses".to_owned());
    }
    let ours = format!("https://github.com/{GITHUB_REPO}/releases/download/");
    if !url.starts_with(&ours) {
        return Err(format!("{name} is not a file of HarnessTap's releases"));
    }
    let digest = digest_of(&fetch.1.borrow(), name).ok_or_else(|| {
        format!(
            "The release has no checksum for {name}. Download it yourself from {}",
            release.html_url
        )
    })?;

    let folder = dir.join("cache").join("updates");
    let (partial, path) = (folder.join(format!("{name}.part")), folder.join(name));
    let io = |e: std::io::Error| format!("{} cannot be written: {e}", path.display());
    std::fs::create_dir_all(&folder).map_err(io)?;
    let _ = std::fs::remove_file(&partial);
    let stored = store(&partial, url, &digest, machine).and_then(|()| {
        // The file checked above is the one that opens.
        std::fs::rename(&partial, &path).map_err(io)
    });
    if let Err(message) = stored {
        let _ = std::fs::remove_file(&partial);
        return Err(format!("Failed to download {name}: {message}"));
    }
    (machine.open)(&path).map_err(|e| format!("{} cannot be opened: {e}", path.display()))?;
    Ok(json!({ "version": release.version, "asset": name, "path": path.to_string_lossy() }))
}

/// Downloads `url` to the new file `partial`, which must have the SHA-256 `digest`.
fn store(partial: &Path, url: &str, digest: &str, machine: &Machine) -> Result<(), String> {
    let mut options = File::options();
    let options = options.read(true).write(true).create_new(true);
    let mut file = options.open(partial).map_err(|e| e.to_string())?;
    (machine.download)(url, &mut file)?;
    let sum = |file: &mut File| -> std::io::Result<String> {
        file.flush()?;
        file.seek(SeekFrom::Start(0))?;
        let mut hash = Sha256::new();
        std::io::copy(file, &mut hash)?;
        Ok(format!("{:x}", hash.finalize()))
    };
    if sum(&mut file).map_err(|e| e.to_string())? != digest {
        return Err("the file is not the one of the release".to_owned());
    }
    #[cfg(unix)]
    if partial
        .to_string_lossy()
        .to_ascii_lowercase()
        .ends_with(".appimage.part")
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;
    }
    file.sync_all().map_err(|e| e.to_string())
}

fn download(version: &str) -> impl Fn(&str, &mut File) -> Result<(), String> {
    let agent = published_release_user_agent(version);
    move |url, file| {
        let client: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(DOWNLOAD_TIMEOUT))
            .https_only(true)
            .build()
            .into();
        let response = client.get(url).header("User-Agent", &agent).call();
        let body = response.map_err(|e| e.to_string())?.into_body();
        let copied = std::io::copy(&mut body.into_reader().take(MAX_BYTES), file);
        copied.map(|_| ()).map_err(|e| e.to_string())
    }
}

/// `launchDownloadedInstaller`.
fn open(path: &Path) -> std::io::Result<()> {
    let msi = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("msi"));
    let mut command = match std::env::consts::OS {
        "macos" => Command::new("/usr/bin/open"),
        "windows" if msi => {
            let mut command = Command::new("msiexec");
            command.arg("/i");
            command
        }
        "windows" => Command::new(path),
        _ => Command::new("xdg-open"),
    };
    if std::env::consts::OS != "windows" || msi {
        command.arg(path);
    }
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let command = command.stdin(Stdio::null()).stdout(Stdio::null());
    let mut child = command.stderr(Stdio::null()).spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// `POST /v1/app-update/apply`.
pub(crate) fn post(ctx: &Ctx) -> Response {
    let machine = Machine {
        fetch: &HttpFetch,
        download: &download(ctx.version),
        open: &open,
        endings: this_machine(),
    };
    match apply(Path::new(&harnesstap_dir(ctx.env)), ctx.version, &machine) {
        Ok(applied) => Response::json(200, &applied),
        Err(message) => error(500, "update_apply_failed", &message),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::test_support::Home;

    struct Release(Value);

    impl UpdateFetch for Release {
        fn fetch(&self, _: &str, _: &[(&str, &str)], _: u64) -> Result<FetchResponse, String> {
            let body = self.0.to_string().into_bytes();
            Ok(FetchResponse { status: 200, body })
        }
    }

    fn release(name: &str, url: &str, digest: Option<&str>) -> Release {
        Release(json!({
            "tag_name": "v2.0.0",
            "assets": [{ "name": name, "browser_download_url": url, "digest": digest }],
        }))
    }

    const NAME: &str = "HarnessTap_2.0.0_amd64.AppImage";
    const URL: &str = "https://github.com/harnesstap/harnesstap/releases/download/v2.0.0/x";

    /// The update of 1.0.0 to `release`, whose file is `installer`, and what it opened.
    fn applied(home: &Home, release: &Release) -> (Result<Value, String>, Vec<PathBuf>) {
        let opened = RefCell::new(Vec::new());
        let machine = Machine {
            fetch: release,
            download: &|_, file| file.write_all(b"installer").map_err(|e| e.to_string()),
            open: &|path| {
                opened.borrow_mut().push(path.to_owned());
                Ok(())
            },
            endings: endings("linux", "x86_64"),
        };
        let answer = apply(&home.dot(), "1.0.0", &machine);
        (answer, opened.into_inner())
    }

    #[test]
    fn an_installer_opens_once_it_is_checked() {
        let home = Home::new("app-update");
        let digest = format!("sha256:{:x}", Sha256::digest(b"installer"));
        let (answer, opened) = applied(&home, &release(NAME, URL, Some(&digest)));
        let path = home.dot().join("cache/updates").join(NAME);
        assert_eq!(answer.unwrap()["version"], "2.0.0");
        assert_eq!(opened, std::slice::from_ref(&path));
        assert_eq!(std::fs::read(path).unwrap(), b"installer");
    }

    #[test]
    fn anything_else_is_not_opened_nor_kept() {
        let home = Home::new("app-update-refused");
        let digest = format!("sha256:{:x}", Sha256::digest(b"installer"));
        let wrong = format!("sha256:{:x}", Sha256::digest(b"other"));
        for refused in [
            release(NAME, URL, Some(&wrong)),
            release(NAME, URL, None),
            release(NAME, "https://example.com/x", Some(&digest)),
            release("../x_amd64.AppImage", URL, Some(&digest)),
            release("HarnessTap_2.0.0_x64.dmg", URL, Some(&digest)),
        ] {
            let (answer, opened) = applied(&home, &refused);
            assert!(answer.is_err() && opened.is_empty(), "{}", refused.0);
            let kept = std::fs::read_dir(home.dot().join("cache/updates"));
            assert_eq!(kept.map_or(0, Iterator::count), 0);
        }
    }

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
