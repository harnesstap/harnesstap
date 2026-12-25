//! What differs between Unix and Windows.
//!
//! Inside HarnessTap a path is a string whose separator is `/`, on every system. Windows takes
//! `/` wherever it takes `\`, so a path is converted once, where it comes from the system or
//! from the user ([`slash`], [`current_dir`], [`canonicalize`], [`read_link`]). The one thing
//! left to know is what an absolute path starts with ([`root`]).

use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The separators of a Windows path, rewritten: `C:\a` is `C:/a`, and the `\\?\` prefix that
/// [`fs::canonicalize`] adds goes away.
pub fn windows_slash(path: &str) -> String {
    let path = path.replace('\\', "/");
    if let Some(rest) = path.strip_prefix("//?/UNC/") {
        format!("//{rest}")
    } else if let Some(rest) = path.strip_prefix("//?/") {
        rest.to_owned()
    } else {
        path
    }
}

/// [`windows_slash`] on Windows; elsewhere `\` is a character like any other.
pub fn slash(path: &str) -> Cow<'_, str> {
    if cfg!(windows) {
        Cow::Owned(windows_slash(path))
    } else {
        Cow::Borrowed(path)
    }
}

/// What a path starts from, in a Windows path written with `/`: `/`, `//` (a share), `C:/`,
/// or `C:` (the current folder of a drive). Empty for a relative path.
pub fn windows_root(path: &str) -> &str {
    let b = path.as_bytes();
    let len = match b {
        [b'/', b'/', ..] => 2,
        [b'/', ..] => 1,
        [drive, b':', b'/', ..] if drive.is_ascii_alphabetic() => 3,
        [drive, b':', ..] if drive.is_ascii_alphabetic() => 2,
        _ => 0,
    };
    &path[..len]
}

/// The root of `path`: [`windows_root`] on Windows, else `/` or nothing.
pub fn root(path: &str) -> &str {
    if cfg!(windows) {
        windows_root(path)
    } else if path.starts_with('/') {
        &path[..1]
    } else {
        ""
    }
}

/// The variables that name a folder HarnessTap reads or writes.
const FOLDER_VARIABLES: [&str; 5] = [
    "APPDATA",
    "DSH_HOME",
    "HARNESSTAP_HOME",
    "HOME",
    "USERPROFILE",
];

/// Writes the folder variables of a Windows environment with `/`, once, for every later reader.
///
/// # Safety
///
/// Nothing else may read or write the environment meanwhile: call it first in `main`, before
/// any thread starts.
pub unsafe fn slash_environment() {
    if !cfg!(windows) {
        return;
    }
    for name in FOLDER_VARIABLES {
        if let Ok(value) = std::env::var(name) {
            // SAFETY: the caller has one thread.
            unsafe { std::env::set_var(name, windows_slash(&value)) };
        }
    }
}

/// `dir`, a folder of `path` as a POSIX algorithm found it, never cut shorter than the root:
/// the folder of `C:/a` is `C:/`, not `C:`.
pub fn keep_root<'a>(path: &'a str, dir: &'a str) -> &'a str {
    let root = root(path);
    if dir.len() < root.len() { root } else { dir }
}

/// The drive of a Windows path, or the first slash of a share, and the rest.
fn split_windows_drive(path: &str) -> (&str, &str) {
    match windows_root(path) {
        "//" => path.split_at(1),
        "/" | "" => ("", path),
        _ => path.split_at(2),
    }
}

/// `normalize`, a POSIX path algorithm, run on what follows the drive of a Windows path, so
/// that `..` cannot remove the drive and a share keeps its two slashes.
pub fn keep_drive(path: &str, normalize: impl FnOnce(&str) -> String) -> String {
    let (drive, rest) = if cfg!(windows) {
        split_windows_drive(path)
    } else {
        ("", path)
    };
    format!("{drive}{}", normalize(rest))
}

/// Whether `path` does not depend on the current folder. A drive-relative `C:a` counts: it
/// must never be joined under another folder.
pub fn is_absolute(path: &str) -> bool {
    !root(&slash(path)).is_empty()
}

fn slashed(path: PathBuf) -> PathBuf {
    if cfg!(windows) {
        match path.to_str() {
            Some(text) => PathBuf::from(windows_slash(text)),
            None => path,
        }
    } else {
        path
    }
}

/// [`std::env::current_dir`], with `/`.
pub fn current_dir() -> io::Result<PathBuf> {
    std::env::current_dir().map(slashed)
}

/// [`fs::canonicalize`], with `/` and no `\\?\`.
pub fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    fs::canonicalize(path).map(slashed)
}

/// [`fs::read_link`], with `/`. What is not a link gives `InvalidInput` on every system.
pub fn read_link(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    fs::read_link(path).map(slashed).map_err(not_a_link)
}

#[cfg(unix)]
fn not_a_link(error: io::Error) -> io::Error {
    error
}

/// Windows says `ERROR_NOT_A_REPARSE_POINT`, which Rust gives no kind. `ERROR_INVALID_PARAMETER`
/// is its `EINVAL`.
#[cfg(windows)]
fn not_a_link(error: io::Error) -> io::Error {
    match error.raw_os_error() {
        Some(4390) => io::Error::from_raw_os_error(87),
        _ => error,
    }
}

/// The bytes of a name. On Windows they are UTF-8 for every name that is valid Unicode.
pub fn os_bytes(value: &OsStr) -> &[u8] {
    value.as_encoded_bytes()
}

/// A name made of `bytes`, which on Windows are read as UTF-8.
#[cfg(unix)]
pub fn os_string(bytes: Vec<u8>) -> OsString {
    std::os::unix::ffi::OsStringExt::from_vec(bytes)
}

/// A name made of `bytes`, which on Windows are read as UTF-8.
#[cfg(windows)]
pub fn os_string(bytes: Vec<u8>) -> OsString {
    String::from_utf8_lossy(&bytes).into_owned().into()
}

/// What tells the entry at `path` from every other one; a link is not followed.
#[cfg(unix)]
pub fn identity(path: impl AsRef<std::path::Path>) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path)
        .ok()
        .map(|m| (m.dev(), m.ino()))
}

/// What tells the entry at `path` from every other one; a link is not followed.
#[cfg(windows)]
pub fn identity(path: impl AsRef<std::path::Path>) -> Option<(u64, u64)> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        GetFileInformationByHandle,
    };
    let file = std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    // SAFETY: the handle stays open for the call, which only writes `info`.
    let mut info = unsafe { std::mem::zeroed::<BY_HANDLE_FILE_INFORMATION>() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) } == 0 {
        return None;
    }
    let index = u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow);
    Some((u64::from(info.dwVolumeSerialNumber), index))
}

/// `stats.mode`, as Node reports it on each system.
#[cfg(unix)]
pub fn mode(metadata: &fs::Metadata) -> u32 {
    std::os::unix::fs::MetadataExt::mode(metadata)
}

/// `stats.mode`, as Node reports it on each system: Windows only knows read-only.
#[cfg(windows)]
pub fn mode(metadata: &fs::Metadata) -> u32 {
    let kind = if metadata.is_dir() {
        0o040000
    } else if metadata.is_symlink() {
        0o120000
    } else {
        0o100000
    };
    let access = if metadata.permissions().readonly() {
        0o444
    } else {
        0o666
    };
    kind | access
}

/// `fs.chmod`.
#[cfg(unix)]
pub fn set_mode(path: impl AsRef<Path>, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

/// `fs.chmod`: on Windows, a mode without the owner's write bit makes the file read-only.
#[cfg(windows)]
pub fn set_mode(path: impl AsRef<Path>, mode: u32) -> io::Result<()> {
    let mut permissions = fs::metadata(path.as_ref())?.permissions();
    permissions.set_readonly(mode & 0o200 == 0);
    fs::set_permissions(path, permissions)
}

/// The mode a new file gets. Windows has none: the file takes the rights of its folder.
pub fn create_mode(options: &mut fs::OpenOptions, mode: u32) -> &mut fs::OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, mode);
    #[cfg(windows)]
    let _ = mode;
    options
}

/// `fs.symlink`.
#[cfg(unix)]
pub fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// `fs.symlink`: Windows has one kind of link for folders and one for files, chosen, as Node
/// does, by what the target is now.
#[cfg(windows)]
pub fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> io::Result<()> {
    let (target, link) = (target.as_ref(), link.as_ref());
    let from_link = link.parent().map(|p| p.join(target));
    // A link to a path written with `/` cannot be followed.
    let native = match target.to_str() {
        Some(text) => PathBuf::from(text.replace('/', "\\")),
        None => target.to_path_buf(),
    };
    if from_link.is_some_and(|p| p.is_dir()) {
        std::os::windows::fs::symlink_dir(native, link)
    } else {
        std::os::windows::fs::symlink_file(native, link)
    }
}

/// Whether two names are one file (hard links).
#[cfg(unix)]
pub fn same_file(a: impl AsRef<Path>, b: impl AsRef<Path>) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (fs::symlink_metadata(a), fs::symlink_metadata(b)) {
        (Ok(a), Ok(b)) => a.ino() == b.ino() && a.dev() == b.dev() && a.ino() != 0,
        _ => false,
    }
}

/// Whether two names are one file (hard links).
#[cfg(windows)]
pub fn same_file(a: impl AsRef<Path>, b: impl AsRef<Path>) -> bool {
    same_file::is_same_file(a, b).unwrap_or(false)
}

/// Whether a process with this id is running.
#[cfg(unix)]
pub fn process_exists(pid: i32) -> bool {
    // SAFETY: signal 0 only asks whether the process exists.
    let found = unsafe { libc::kill(pid, 0) } == 0;
    found || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

/// Whether a process with this id is running.
#[cfg(windows)]
pub fn process_exists(pid: i32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let Ok(pid) = u32::try_from(pid) else {
        return false;
    };
    // SAFETY: the handle is checked, used to read an exit code, and closed.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return io::Error::last_os_error().raw_os_error() == Some(ERROR_ACCESS_DENIED as i32);
        }
        let mut code = 0;
        let read = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        read != 0 && code == STILL_ACTIVE as u32
    }
}

/// Keeps a program that is started from the signals of this one.
pub fn own_group(command: &mut std::process::Command) {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(
        command,
        windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP,
    );
}

/// The id of the process that started this one.
#[cfg(unix)]
pub fn parent_id() -> Option<u32> {
    Some(std::os::unix::process::parent_id())
}

/// The id of the process that started this one.
#[cfg(windows)]
pub fn parent_id() -> Option<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    let own = std::process::id();
    // SAFETY: the snapshot is checked and closed, and the entry is a local of the size it says.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut found = None;
        let mut more = Process32FirstW(snapshot, &mut entry);
        while more != 0 {
            if entry.th32ProcessID == own {
                found = Some(entry.th32ParentProcessID);
                break;
            }
            more = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_windows_path_is_written_with_slashes() {
        assert_eq!(windows_slash(r"C:\a\b"), "C:/a/b");
        assert_eq!(windows_slash(r"\\?\C:\a"), "C:/a");
        assert_eq!(windows_slash(r"\\?\UNC\host\share"), "//host/share");
    }

    #[test]
    fn a_windows_drive_is_set_apart() {
        for (path, split) in [
            ("C:/a", ("C:", "/a")),
            ("C:a", ("C:", "a")),
            ("//srv/share", ("/", "/srv/share")),
            ("/a", ("", "/a")),
            ("a", ("", "a")),
        ] {
            assert_eq!(super::split_windows_drive(path), split, "{path}");
        }
    }

    #[test]
    fn a_windows_root() {
        for (path, root) in [
            ("C:/a", "C:/"),
            ("c:a", "c:"),
            ("//host/share", "//"),
            ("/a", "/"),
            ("a/b", ""),
            ("1:/a", ""),
            ("", ""),
        ] {
            assert_eq!(windows_root(path), root, "{path}");
        }
    }

    #[test]
    fn reading_what_is_not_a_link_is_invalid_input() {
        for path in [std::env::temp_dir(), std::env::current_exe().unwrap()] {
            let kind = read_link(&path).unwrap_err().kind();
            assert_eq!(kind, io::ErrorKind::InvalidInput, "{}", path.display());
        }
    }
}
