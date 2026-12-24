//! HarnessTap's own copies of host plugins, `cache/packages/host-plugin/<marketplace>/<name>/
//! <version>` (`ingestHostPluginTreeIntoCache` in `src/services/package-cache/host-plugin.ts`).
//!
//! A copy is made next to its place and renamed into it. Nothing is written through a link, and
//! a link of the source that leads out of it stops the copy.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use db_rs::paths::posix_join;
use host_plugins_rs::install_root::is_plugin_install_root;
use host_plugins_rs::manifest::parse_plugin_ref;
use models_rs::package_cache_entry::{PackageCacheInput, upsert_package_cache_entry};

/// The folders of a source no copy holds.
pub(crate) const LEFT_OUT: [&str; 2] = [".git", "node_modules"];

/// `name.replace(/[/\\]/g, "_")`, refused when it is no folder name.
fn segment(name: &str) -> Result<String, String> {
    let safe = name.replace(['/', '\\'], "_");
    if matches!(safe.as_str(), "" | "." | "..") || safe.chars().any(char::is_control) {
        return Err(format!("Not a usable folder name: {name:?}"));
    }
    Ok(safe)
}

/// `hostPluginPackageDir` under the HarnessTap folder.
pub(crate) fn relative_dir(origin_ref: &str, version: &str) -> Result<String, String> {
    let (name, marketplace) = parse_plugin_ref(origin_ref);
    Ok(posix_join(&[
        "cache/packages/host-plugin",
        &segment(marketplace)?,
        &segment(name)?,
        &segment(version)?,
    ]))
}

/// Copies the tree `from` into the new folder `to`. `root` is `from` with its links followed.
fn copy_into(from: &Path, to: &Path, root: &Path, top: bool) -> Result<(), String> {
    let failed = |path: &Path, e: std::io::Error| format!("Couldn't copy {}: {e}", path.display());
    std::fs::create_dir_all(to).map_err(|e| failed(to, e))?;
    for entry in std::fs::read_dir(from).map_err(|e| failed(from, e))? {
        let entry = entry.map_err(|e| failed(from, e))?;
        let (path, name) = (entry.path(), entry.file_name());
        if top && LEFT_OUT.iter().any(|left| name == *left) {
            continue;
        }
        let kind = entry.file_type().map_err(|e| failed(&path, e))?;
        let target = to.join(&name);
        if kind.is_symlink() {
            // A link to nothing has nothing to copy.
            let Ok(real) = std::fs::canonicalize(&path) else {
                continue;
            };
            let link = std::fs::read_link(&path).map_err(|e| failed(&path, e))?;
            if link.is_absolute() || !real.starts_with(root) {
                return Err(format!(
                    "Refusing to copy a plugin with a link that leads outside its folder: {}",
                    path.display()
                ));
            }
            std::os::unix::fs::symlink(&link, &target).map_err(|e| failed(&path, e))?;
        } else if kind.is_dir() {
            copy_into(&path, &target, root, false)?;
        } else if kind.is_file() {
            std::fs::copy(&path, &target).map_err(|e| failed(&path, e))?;
        }
    }
    Ok(())
}

/// A folder removed when dropped.
struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The tree `source` copied to `target`, below `base`. What `target` held is replaced, and comes
/// back when the last rename fails.
pub(crate) fn copy_tree(source: &str, base: &str, target: &str) -> Result<(), String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if !target.starts_with('/') || crate::git::link_below(base, target) {
        return Err(format!("{target} is a link or not an absolute path"));
    }
    let failed = |e: std::io::Error| format!("Couldn't write {target}: {e}");
    let root = std::fs::canonicalize(source).map_err(failed)?;
    let parent = Path::new(target).parent().unwrap_or(Path::new("/"));
    std::fs::create_dir_all(parent).map_err(failed)?;
    let unique = format!(
        "{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let staging = Staging(PathBuf::from(format!("{target}.incoming-{unique}")));
    copy_into(&root, &staging.0, &root, true)?;
    let previous = PathBuf::from(format!("{target}.previous-{unique}"));
    let held = std::fs::symlink_metadata(target).is_ok();
    if held {
        std::fs::rename(target, &previous).map_err(failed)?;
    }
    if let Err(e) = std::fs::rename(&staging.0, target) {
        if held {
            let _ = std::fs::rename(&previous, target);
        }
        return Err(failed(e));
    }
    if held {
        let _ = std::fs::remove_dir_all(&previous);
    }
    Ok(())
}

/// `ingestHostPluginTreeIntoCache`: HarnessTap's copy of `origin_ref` at `version`, made from
/// `source` unless there is one, and its row. A plugin of no marketplace has no copy.
pub(crate) fn ingest(
    mctx: &models_rs::Ctx,
    dot: &str,
    origin_ref: &str,
    source: &str,
    version: &str,
    pin: Option<&str>,
) -> Result<String, String> {
    if parse_plugin_ref(origin_ref).1.is_empty() {
        return Ok(source.to_owned());
    }
    let relative = relative_dir(origin_ref, version)?;
    let target = posix_join(&[dot, &relative]);
    if target != source && !is_plugin_install_root(&target)? {
        copy_tree(source, dot, &target)?;
    }
    upsert_package_cache_entry(
        mctx,
        &PackageCacheInput {
            kind: "host_plugin",
            origin_ref,
            resolved_key: version,
            relative_path: &relative,
            resource_id: pin,
            content_fingerprint: None,
        },
    )?;
    Ok(target)
}

/// `refreshCachedHostPluginVersion`: the copy of `origin_ref` at `version`, if there is one, made
/// again from `source`, which may hold new content under the same version.
pub(crate) fn renew(
    dot: &str,
    origin_ref: &str,
    version: &str,
    source: &str,
) -> Result<(), String> {
    let target = posix_join(&[dot, &relative_dir(origin_ref, version)?]);
    if target != source
        && Path::new(&target).is_dir()
        && is_plugin_install_root(&target)?
        && is_plugin_install_root(source)?
    {
        copy_tree(source, dot, &target)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Home;

    #[test]
    fn a_copy_leaves_out_git_and_refuses_links_out() {
        let home = Home::new("package-cache");
        home.write("src/.claude-plugin/plugin.json", r#"{"name":"a"}"#);
        home.write("src/.git/config", "x");
        home.write("src/skills/a/SKILL.md", "A");
        std::os::unix::fs::symlink("SKILL.md", home.at("src/skills/a/again.md")).unwrap();
        let text = |relative: &str| home.at(relative).to_string_lossy().into_owned();
        copy_tree(&text("src"), &text(""), &text("copy/one")).unwrap();
        assert_eq!(home.read("copy/one/skills/a/again.md").unwrap(), "A");
        assert!(!home.at("copy/one/.git").exists());

        home.write("secret", "S");
        std::os::unix::fs::symlink("../secret", home.at("src/out")).unwrap();
        assert!(copy_tree(&text("src"), &text(""), &text("copy/two")).is_err());
        let left: Vec<_> = std::fs::read_dir(home.at("copy")).unwrap().collect();
        assert_eq!(left.len(), 1);

        std::os::unix::fs::symlink(home.at("copy"), home.at("linked")).unwrap();
        assert!(copy_tree(&text("copy/one"), &text(""), &text("linked/three")).is_err());
        assert!(!home.at("copy/three").exists());
    }

    #[test]
    fn folder_names_stay_in_the_cache() {
        assert!(relative_dir("a@m", "..").is_err());
        assert!(relative_dir("..@m", "1.0.0").is_err());
        assert!(relative_dir("a@..", "1.0.0").is_err());
        assert_eq!(
            relative_dir("a@o/m", "1.0.0").unwrap(),
            "cache/packages/host-plugin/o_m/a/1.0.0"
        );
    }
}
