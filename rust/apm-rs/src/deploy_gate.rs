//! The port of `src/services/deploy-gate.ts`: the hidden-Unicode gate and the lock hash check
//! an apply runs on the files it is about to write. It reads the deployed tree for the hash
//! check and writes nothing.
//!
//! `unchangedFileIdentity` only keys `scanUnicodeText`'s result cache, which is not ported,
//! so `rootPath` matters here only for the hash check.

use crate::unicode_scan::{
    CriticalUnicodeError, Severity, UnicodeScanFinding, assert_unicode_allowed,
    format_unicode_finding, has_critical_unicode, scan_unicode_text,
};
pub use lockfile_rs::DeployedFile;
use lockfile_rs::{LockError, verify_deployed_file_hashes};

/// `DeployGateOptions`.
#[derive(Clone, Debug, Default)]
pub struct DeployGateOptions<'a> {
    pub force_unicode: bool,
    pub verify_hashes: bool,
    /// `expectedHashes`, in the object's key order.
    pub expected_hashes: Option<&'a [(String, String)]>,
    /// `expectedManagedHashes`: the lock's `deployed_managed_hashes`.
    pub expected_managed_hashes: Option<&'a [(String, String)]>,
    pub root_path: Option<&'a str>,
}

/// What `gateDeployFiles` throws.
#[derive(Debug)]
pub enum DeployGateError {
    /// `CriticalUnicodeError`.
    Unicode(CriticalUnicodeError),
    /// What `verifyDeployedFileHashes` throws (`LockIntegrityError` among them).
    Lock(LockError),
}

/// Where Claude Code keeps the plugin trees HarnessTap installs, relative to the apply root.
const CLAUDE_PLUGIN_CACHE_PREFIX: &str = ".claude/plugins/cache/";

/// Source and script files: run by the host, not read as instructions or config.
const PROGRAM_FILE_EXTENSIONS: &[&str] = &[
    "js", "cjs", "mjs", "jsx", "ts", "cts", "mts", "tsx", "py", "rb", "pl", "php", "lua", "sh",
    "bash", "zsh", "fish", "ps1", "bat", "cmd",
];

/// `isPluginProgramFile(path)`: a third-party plugin's program file in the Claude plugin
/// cache, whose critical findings are reported as warnings. The original's `/i` regex has no
/// `u` flag, so only ASCII letters fold.
pub fn is_plugin_program_file(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    normalized.starts_with(CLAUDE_PLUGIN_CACHE_PREFIX)
        && normalized.rsplit_once('.').is_some_and(|(_, ext)| {
            PROGRAM_FILE_EXTENSIONS
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
        })
}

/// `printUnicodeGateWarnings(findings, force)`: the `ui.warn` messages, in order.
pub fn unicode_gate_warnings(findings: &[UnicodeScanFinding], force: bool) -> Vec<String> {
    let mut warnings: Vec<String> = findings
        .iter()
        .filter(|f| f.severity == Severity::Warning)
        .map(format_unicode_finding)
        .collect();
    if force && has_critical_unicode(findings) {
        warnings.push(
            "Overriding critical hidden-Unicode findings because --force was passed.".to_owned(),
        );
    }
    warnings
}

/// `gateDeployFiles(files, options)`: every finding, or the error the original throws.
pub fn gate_deploy_files(
    files: &[DeployedFile],
    options: &DeployGateOptions,
) -> Result<Vec<UnicodeScanFinding>, DeployGateError> {
    let mut findings = Vec::new();
    for file in files {
        let program = is_plugin_program_file(&file.path);
        findings.extend(
            scan_unicode_text(&file.content, &file.path)
                .into_iter()
                .map(|mut finding| {
                    if program && finding.severity == Severity::Critical {
                        finding.severity = Severity::Warning;
                    }
                    finding
                }),
        );
    }
    assert_unicode_allowed(&findings, options.force_unicode).map_err(DeployGateError::Unicode)?;
    if let Some(expected) = options.expected_hashes
        && options.verify_hashes
        && !expected.is_empty()
    {
        verify_deployed_file_hashes(
            expected,
            files,
            // `...(options.rootPath ? { rootPath } : {})`: an empty root is no root.
            options.root_path.filter(|root| !root.is_empty()),
            options.expected_managed_hashes,
        )
        .map_err(DeployGateError::Lock)?;
    }
    Ok(findings)
}
