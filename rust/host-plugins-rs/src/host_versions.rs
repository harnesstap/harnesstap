//! The version name helpers of `services/host-plugin-versions.ts`:
//! `isCacheVersionDirectoryName`, `resolvedVersionFromInstallRoot` and
//! `sortHostPluginVersionNames`.

use node_semver_rs::Options;
use std::cmp::Ordering;

fn semver_valid(version: &str) -> bool {
    node_semver_rs::valid(version, Options::STRICT).is_some()
}

/// `/^[0-9a-f]{7,40}$/i`: a git commit folder name.
fn is_git_sha_dir(name: &str) -> bool {
    (7..=40).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `isCacheVersionDirectoryName`: a semver or a git commit folder name.
pub fn is_cache_version_directory_name(name: &str) -> bool {
    semver_valid(name) || is_git_sha_dir(name)
}

/// `basename(path)` for the folder names here (trailing separators dropped).
fn basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    trimmed.rsplit('/').next().unwrap_or(trimmed)
}

/// `resolvedVersionFromInstallRoot`: the folder name when it is a version,
/// else the manifest version when known, else the folder name.
pub fn resolved_version_from_install_root(
    install_root: &str,
    manifest_version: Option<&str>,
) -> String {
    let dir_name = basename(install_root);
    if is_cache_version_directory_name(dir_name) {
        return dir_name.to_string();
    }
    match manifest_version {
        Some(v) if !v.is_empty() && v != "unknown" => v.to_string(),
        _ => dir_name.to_string(),
    }
}

/// `sortHostPluginVersionNames`: unique non-empty names, semver ones newest
/// first, then the rest in reverse `localeCompare` order.
pub fn sort_host_plugin_version_names(versions: &[String]) -> Vec<String> {
    let mut unique: Vec<&str> = Vec::new();
    for version in versions {
        if !version.is_empty() && !unique.contains(&version.as_str()) {
            unique.push(version);
        }
    }
    let (mut semver_versions, mut rest): (Vec<&str>, Vec<&str>) =
        unique.into_iter().partition(|v| semver_valid(v));
    semver_versions.sort_by(|a, b| {
        node_semver_rs::rcompare(*a, *b, Options::STRICT).map_or(Ordering::Equal, |n| n.cmp(&0))
    });
    rest.sort_by(|a, b| collate_rs::locale_compare(b, a));
    semver_versions
        .into_iter()
        .chain(rest)
        .map(str::to_string)
        .collect()
}
