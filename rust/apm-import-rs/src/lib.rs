//! The apm services that write the plugin model, `src/services/apm-*.ts`, one
//! module per file as they are ported. They sit above `apm-rs` and
//! `plugin-model-rs`, which do not depend on each other.

#![forbid(unsafe_code)]

pub mod git_import;
pub mod graph;
pub mod project_plugin;

/// An error the original throws: its class name and message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApmError {
    pub name: String,
    pub message: String,
}

impl ApmError {
    pub fn new(name: &str, message: impl Into<String>) -> Self {
        Self {
            name: name.to_owned(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ApmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ApmError {}

/// A plain `Error` from the plugin model.
impl From<String> for ApmError {
    fn from(message: String) -> Self {
        Self::new("Error", message)
    }
}

impl From<apm_rs::manifest::ManifestError> for ApmError {
    fn from(e: apm_rs::manifest::ManifestError) -> Self {
        Self {
            name: e.name,
            message: e.message,
        }
    }
}

impl From<apm_rs::path_containment::PathEscapeError> for ApmError {
    fn from(e: apm_rs::path_containment::PathEscapeError) -> Self {
        Self::new("PathEscapeError", e.message)
    }
}

impl From<lockfile_rs::LockError> for ApmError {
    fn from(e: lockfile_rs::LockError) -> Self {
        use lockfile_rs::LockError;
        let name = match &e {
            LockError::Invalid(_) | LockError::Io(_) | LockError::Model(_) | LockError::Held(_) => {
                "Error"
            }
            LockError::Yaml(_) => "YAMLParseError",
            LockError::Integrity(_) => "LockIntegrityError",
            LockError::Type(_) => "TypeError",
        };
        Self::new(name, e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, ApmError>;
