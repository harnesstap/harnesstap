//! `lock export` (`handleLockExportCommand` in `src/cli/commands/lock.ts`), on
//! `lockfile_rs::export`.

use lockfile_rs::export::{
    TimestampError, export_sbom, parse_sbom_format, resolve_export_timestamp,
};
use lockfile_rs::{LockError, YamlError, lockfile_path, read_lockfile};
use serde_json::Value;

use super::mcp::{drives_terminal, shell_safe, visible};
use super::{Ctx, Printed, fail, opt_str};
use crate::commander::ActionCall;

const HINTS: [&str; 2] = ["ht apply", "ht install"];

/// What the original prints for a lockfile it cannot read. `None` for the messages of the YAML
/// parser and the file system, worded differently here, unless [`refusal`] keeps the file.
pub(super) fn unreadable(error: &LockError, root: &str) -> Option<Printed> {
    match error {
        LockError::Invalid(m) => Some(fail(&visible(m), &[])),
        _ => refusal(root, true),
    }
}

/// The error for a lockfile with special characters that is not answered here (ADR-023); `None`
/// for any other. A lockfile that parses is judged on its decoded values, and
/// not at all for JSON output; one that does not, on its text.
pub(super) fn refusal(root: &str, json_out: bool) -> Option<Printed> {
    let path = lockfile_path(root);
    let refused = match read_lockfile(root) {
        Ok(None) | Err(LockError::Io(_)) => false,
        Ok(Some(lock)) => {
            !json_out
                && (!in_hint(&lock.root)
                    || lock
                        .plugins
                        .iter()
                        .any(|p| drives_terminal(&p.name) || drives_terminal(&p.version)))
        }
        Err(LockError::Invalid(m)) => drives_terminal(&m),
        // Its values cannot be checked here.
        Err(LockError::Yaml(YamlError::Unsupported(_))) => true,
        Err(_) => !plain(&std::fs::read(&path).unwrap_or_default()),
    };
    refused.then(|| {
        let path = visible(&path);
        fail(&format!("Invalid lockfile in {path}: cannot be read."), &[])
    })
}

/// Whether `ht apply <root>` can be suggested for a root a lockfile names.
pub(super) fn in_hint(root: &str) -> bool {
    shell_safe(root) && !root.starts_with('-')
}

/// Whether neither the text of a YAML file nor a value decoded from it holds a special character:
/// no such character (a lone `\r` is one), no escape and no tag.
fn plain(yaml: &[u8]) -> bool {
    let text = String::from_utf8_lossy(yaml).replace("\r\n", "\n");
    !text.contains(['\\', '!']) && !text.split(['\n', '\t']).any(drives_terminal)
}

/// `lock export`.
pub(super) fn export(call: &ActionCall, ctx: &Ctx<'_>) -> Option<Printed> {
    let format = match parse_sbom_format(opt_str(call, "format")) {
        Ok(f) => f,
        Err(m) => return Some(fail(&m, &[])),
    };
    // resolveLockRoot
    let project = opt_str(call, "project");
    let global = call.opts().get("global").is_some_and(emit_rs::js::truthy);
    if global && project.is_some_and(|p| p != ".") {
        return Some(fail("Pass only one of --global or --project.", &HINTS));
    }
    let root = if global {
        db_rs::paths::harnesstap_dir(ctx)
    } else {
        ctx.resolve(project.unwrap_or("."))?
    };
    let lock = match read_lockfile(&root) {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            return Some(fail(
                &format!(
                    "No lockfile found at {}. Run ht apply or ht install to generate one first.",
                    lockfile_path(&root)
                ),
                &HINTS,
            ));
        }
        Err(e) => return unreadable(&e, &root),
    };
    let timestamp = match resolve_export_timestamp(
        opt_str(call, "timestamp"),
        &lock.resolved_at,
        ctx.host.var("SOURCE_DATE_EPOCH").as_deref(),
    ) {
        Ok(ts) => ts,
        Err(TimestampError::Invalid(m)) => return Some(fail(&m, &HINTS)),
        Err(TimestampError::Range) => return Some(fail("Invalid time value", &[])),
        Err(TimestampError::Unsupported) => return None,
    };
    let document = export_sbom(&lock, format, &timestamp);

    let output = match call.opts().get("output") {
        Some(Value::String(o)) if !o.is_empty() => o,
        _ => {
            return Some(Printed {
                stdout: document.into(),
                stderr: Default::default(),
                code: 0,
                themed: false,
            });
        }
    };
    if !ctx.answers(false) {
        return None;
    }
    let path = ctx.resolve(output)?;
    // A failed write goes to the original, which makes the same folders and words the error.
    if let Some(dir) = std::path::Path::new(&path).parent() {
        std::fs::create_dir_all(dir).ok()?;
    }
    std::fs::write(&path, document).ok()?;
    Some(Printed {
        stdout: Default::default(),
        stderr: Default::default(),
        code: 0,
        themed: false,
    })
}
