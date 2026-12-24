//! `lock export` (`handleLockExportCommand` in `src/cli/commands/lock.ts`), on
//! `lockfile_rs::export`.

use lockfile_rs::export::{
    TimestampError, export_sbom, parse_sbom_format, resolve_export_timestamp,
};
use lockfile_rs::{LockError, YamlError, lockfile_path, read_lockfile};
use serde_json::Value;

use super::mcp::{drives_terminal, shell_safe, undriven_lines, visible};
use super::scan::library;
use super::{Ctx, Noted, Printed, fail, opt_str};
use crate::commander::ActionCall;

const HINTS: [&str; 2] = ["ht apply", "ht install"];

/// The error for a lockfile that cannot be read: always an answer. The YAML parser and the file
/// system word theirs differently from the original (ADR-033).
pub(super) fn unreadable(error: &LockError, root: &str) -> Option<Printed> {
    match error {
        LockError::Invalid(m) => Some(fail(&visible(m), &[])),
        _ => refusal(root, true).or_else(|| Some(fail(&described(error, root), &[]))),
    }
}

/// What is wrong with a lockfile that is not usable YAML, or that cannot be opened.
pub(super) fn described(error: &LockError, root: &str) -> String {
    let reason = match error {
        LockError::Yaml(reason) => reason.to_string(),
        other => other.to_string(),
    };
    let path = lockfile_path(root);
    undriven_lines(&format!("Invalid lockfile in {path}: {reason}"))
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

/// The error of a run not answered here when the library holds a name, version, pin or label with
/// special characters (ADR-023). `None` when it holds none, or
/// there is no library yet.
pub(super) fn hostile_names(ctx: &Ctx) -> Option<Printed> {
    fn hostile(value: &Value) -> bool {
        match value {
            Value::String(s) => drives_terminal(s),
            Value::Array(a) => a.iter().any(hostile),
            Value::Object(m) => m.iter().any(|(k, v)| drives_terminal(k) || hostile(v)),
            _ => false,
        }
    }
    if !std::path::Path::new(&db_rs::paths::db_path(ctx)).exists() {
        return None;
    }
    library(ctx, |db| {
        let mut stmt = db
            .conn
            .prepare(
                "SELECT name, version FROM plugins UNION ALL SELECT label, '' FROM snapshots
                 UNION ALL SELECT profile_name, '' FROM global_apply_snapshots
                 UNION ALL SELECT name, metadata FROM resources WHERE type = 'plugin'",
            )
            .noted()?;
        let mut rows = stmt.query([]).noted()?;
        while let Some(row) = rows.next().noted()? {
            let (name, other): (String, String) = (row.get(0).noted()?, row.get(1).noted()?);
            if drives_terminal(&name)
                || drives_terminal(&other)
                || serde_json::from_str(&other).is_ok_and(|v| hostile(&v))
            {
                return Some(fail(
                    "A plugin or snapshot name in the library holds control characters: cannot show it here.",
                    &[],
                ));
            }
        }
        None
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
        // A zoned date that is not ISO 8601, which the option asks for.
        Err(TimestampError::Unsupported) => {
            let given = undriven_lines(opt_str(call, "timestamp").unwrap_or_default());
            return Some(fail(
                &format!(
                    "Invalid timestamp \"{given}\". Expected timezone-aware ISO 8601, e.g. 2024-06-01T00:00:00+00:00."
                ),
                &HINTS,
            ));
        }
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
    if let Some(dir) = std::path::Path::new(&path).parent() {
        given!(std::fs::create_dir_all(dir));
    }
    given!(std::fs::write(&path, document));
    Some(Printed {
        stdout: Default::default(),
        stderr: Default::default(),
        code: 0,
        themed: false,
    })
}
