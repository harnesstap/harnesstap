//! The Agent Plugins package of a library plugin or of one resource, and its writers: a folder,
//! a `.zip` or an `.ap.json` envelope (`writeApPackageFiles`, `writeApZipArchive`,
//! `writeApEnvelope` in `src/services/agent-plugins/`).
//!
//! Everything is checked before the first write: a link at or under the target is never written
//! through, and a folder that holds something else than a package is left alone.

use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use apm_rs::zip_archive::{ZipArchiveFile, write_zip_archive};
use models_rs::Ctx;
use models_rs::resource::Resource;
use plugin_model_rs::Plugin;

use crate::ap_build::{BuildError, build_package, build_resource_package, envelope, share_refusal};
use crate::{ApPackageFiles, bytes_from_package_files};

/// Why nothing was exported.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportError {
    /// The request cannot be done as asked.
    Refused(String),
    /// Something went wrong.
    Failed(String),
}

impl ExportError {
    pub fn message(&self) -> &str {
        match self {
            ExportError::Refused(m) | ExportError::Failed(m) => m,
        }
    }
}

impl From<BuildError> for ExportError {
    fn from(e: BuildError) -> Self {
        ExportError::Failed(e.message())
    }
}

type R<T> = Result<T, ExportError>;

/// A package that is built, its files in path order.
#[derive(Clone, Debug)]
pub struct Package {
    pub files: ApPackageFiles,
    pub warnings: Vec<String>,
}

/// The package of `plugin`, refused while it holds unpublished edits.
pub fn plugin_package(ctx: &Ctx, plugin: &Plugin, vendor: bool) -> R<Package> {
    if let Some(message) = share_refusal(plugin) {
        return Err(ExportError::Refused(message));
    }
    Ok(build_package(ctx, &plugin.id, vendor)?)
}

/// `buildApPackageFilesForResource`.
pub fn resource_package(resource: &Resource) -> R<Package> {
    Ok(build_resource_package(resource)?)
}

impl Package {
    pub fn paths(&self) -> Vec<String> {
        self.files.iter().map(|(path, _)| path.clone()).collect()
    }

    fn bytes(&self) -> R<Vec<(String, Vec<u8>)>> {
        bytes_from_package_files(&self.files).map_err(|e| ExportError::Failed(e.message()))
    }

    pub fn write_envelope(&self, output: &str) -> R<()> {
        write_file(output, envelope(&self.files).as_bytes())
    }

    pub fn write_zip(&self, output: &str) -> R<()> {
        let files: Vec<ZipArchiveFile> = self
            .bytes()?
            .into_iter()
            .map(|(path, data)| ZipArchiveFile { path, data })
            .collect();
        let zip = write_zip_archive(&files).map_err(|e| ExportError::Failed(e.message()))?;
        write_file(output, &zip)
    }

    /// Writes the files under `folder`, which is new, empty, or already a package.
    pub fn write_folder(&self, folder: &str) -> R<()> {
        let refused = |m: String| Err(ExportError::Refused(m));
        let root = Path::new(folder);
        match fs::symlink_metadata(root) {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(failed(&e, root)),
            Ok(meta) if !meta.is_dir() => {
                return refused(format!("{folder} is not a folder. Pick another one."));
            }
            Ok(_) => {
                let used = fs::read_dir(root)
                    .map_err(|e| failed(&e, root))?
                    .flatten()
                    .any(|entry| entry.file_name() != ".DS_Store");
                if used && !root.join("plugin.json").is_file() {
                    return refused(format!(
                        "{folder} already holds other files. Pick a new or an empty folder."
                    ));
                }
            }
        }
        let files = self.bytes()?;
        for (path, _) in &files {
            let mut at = PathBuf::from(folder);
            let mut parts = path.split('/').peekable();
            while let Some(part) = parts.next() {
                at.push(part);
                let Ok(meta) = fs::symlink_metadata(&at) else {
                    break;
                };
                let fits = if parts.peek().is_some() {
                    meta.is_dir()
                } else {
                    meta.is_file()
                };
                if !fits {
                    return refused(format!(
                        "{} is in the way. Pick a new or an empty folder.",
                        at.display()
                    ));
                }
            }
        }
        for (path, bytes) in &files {
            write_file(&format!("{folder}/{path}"), bytes)?;
        }
        Ok(())
    }
}

fn failed(e: &std::io::Error, path: &Path) -> ExportError {
    ExportError::Failed(format!("Could not write {}: {e}", path.display()))
}

/// Writes `output` in one step: a file is replaced whole, a link or a folder is refused.
pub fn write_file(output: &str, bytes: &[u8]) -> R<()> {
    write_with_mode(output, bytes, 0o666)
}

/// [`write_file`], readable by its owner only.
pub(crate) fn write_private_file(output: &str, bytes: &[u8]) -> R<()> {
    write_with_mode(output, bytes, 0o600)
}

fn write_with_mode(output: &str, bytes: &[u8], mode: u32) -> R<()> {
    let path = Path::new(output);
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(failed(&e, path)),
        Ok(meta) if !meta.is_file() => {
            return Err(ExportError::Refused(format!(
                "{output} is a folder or a link. Pick another file name."
            )));
        }
        Ok(_) => {}
    }
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(ExportError::Refused(format!(
            "{output} is not a file name."
        )));
    };
    fs::create_dir_all(parent).map_err(|e| failed(&e, parent))?;
    let temp = parent.join(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&temp)
        .map_err(|e| failed(&e, path))?;
    file.write_all(bytes)
        .and_then(|()| fs::rename(&temp, path))
        .map_err(|e| {
            let _ = fs::remove_file(&temp);
            failed(&e, path)
        })
}
