//! `pack` (`handlePackCommand` in `src/cli/commands/pack.ts`), on `apm_bundle_rs::pack`.
//! `--verbose` (or the root `-v`/`--verbose` anywhere in argv, `isVerboseMode`) lists the packed
//! files; the action catches its own errors, so only an invalid `--format`, thrown past the
//! action (a stack under verbose), hands back for it.
//!
//! The pack runs dry first, so the outcome is known before anything is written; the bundle
//! is written only when that outcome is printed here. Handed back to the original: whatever
//! `pack_project` holds (an existing output among them), errors whose wording the port does
//! not reproduce, and a real `--archive` (its deflate bytes come from zlib-rs, not Node's
//! zlib, so the `.zip` would not be byte-identical).

use apm_bundle_rs::pack::{PackError, PackOptions, PackResult, pack_project};
use models_rs::{Clock, SystemClock};
use serde_json::{Map, Value, json};

use super::{Ctx, Format, Printed, fail, opt_str, output_format, print_json, uncolored};
use crate::commander::ActionCall;

const PACK_HINTS: [&str; 2] = ["ht config init", "ht apply"];

/// `shellQuote` (`src/cli/shared.ts`).
pub(super) fn shell_quote(value: &str) -> String {
    if value.is_empty() {
        return "\"\"".into();
    }
    let safe = |c: char| c.is_ascii_alphanumeric() || "_./:@+=,-".contains(c);
    if value.chars().all(safe) {
        return value.into();
    }
    // Stricter than the original (ADR-022): a shell still expands these inside double quotes.
    if value.contains(['$', '`', '!']) {
        return format!("'{}'", value.replace('\'', "'\\''"));
    }
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The `catch` of `handlePackCommand`, or `None` when the original words it differently.
fn failure(e: &PackError) -> Option<Printed> {
    match e {
        PackError::Held(_) | PackError::Yaml(_) => None,
        PackError::Config(c)
            if !matches!(
                c.name.as_str(),
                "Error" | "PolicyError" | "BundleSymlinkError"
            ) || c.message.starts_with("Invalid YAML in ")
                || c.message
                    .starts_with("Invalid project local overrides TOML: ")
                || c.message.contains("(os error ") =>
        {
            None
        }
        PackError::Pack(m) => Some(fail(m, &PACK_HINTS)),
        other => Some(fail(&other.message(), &[])),
    }
}

fn json_result(r: &PackResult) -> Printed {
    let files = r
        .files
        .iter()
        .map(|f| {
            let mut o = Map::new();
            o.insert("path".into(), json!(f.path));
            if let Some(from) = &f.remapped_from {
                o.insert("remappedFrom".into(), json!(from));
            }
            Value::Object(o)
        })
        .collect::<Vec<_>>();
    print_json(&json!({
        "name": r.name,
        "version": r.version,
        "output": r.output_path,
        "archive": r.archive,
        "dry_run": r.dry_run,
        "file_count": r.file_count,
        "files": files,
        "warnings": r.warnings,
    }))
}

fn human_result(r: &PackResult, verbose: bool) -> Printed {
    let mut p = Printed::styled();
    for warning in &r.warnings {
        p.warn(warning);
    }
    if verbose {
        for file in &r.files {
            let remap = file
                .remapped_from
                .as_ref()
                .map_or_else(String::new, |from| format!("  \u{2190} {from}"));
            p.log(&format!("  {}{remap}", file.path));
        }
    }
    let dest = if r.dry_run {
        format!("{} (dry run)", r.output_path)
    } else {
        r.output_path.clone()
    };
    let noun = if r.file_count == 1 { "file" } else { "files" };
    p.success(&format!("Packed {} {noun} -> {dest}", r.file_count));
    p.muted("Plugin bundle ready: contains plugin.json plus plugin-native directories (agents/, skills/, commands/, hooks/) and an embedded apm.lock.yaml for install-time integrity verification.");
    p.info(&format!(
        "Share with: ht apply {}",
        shell_quote(&r.output_path)
    ));
    p
}

fn printed(format: Format, r: &PackResult, verbose: bool) -> Printed {
    match format {
        Format::Json => json_result(r),
        Format::Human => human_result(r, verbose),
    }
}

/// `pack`.
pub(super) fn pack(call: &ActionCall, ctx: &Ctx<'_>) -> Option<Printed> {
    let flag = |k: &str| call.opts().get(k).is_some_and(emit_rs::js::truthy);
    let verbose = flag("verbose") || ctx.args.iter().any(|a| a == "-v" || a == "--verbose");
    let format = match output_format(call) {
        Ok(f) => f,
        // renderCliError prints the stack under verbose.
        Err(_) if verbose => return None,
        Err(p) => return Some(p),
    };
    let mut options = PackOptions {
        project_root: ctx.resolve(opt_str(call, "project").unwrap_or("."))?,
        output_dir: opt_str(call, "output").map(str::to_owned),
        archive: flag("archive"),
        dry_run: true,
    };
    let clock = || SystemClock.now_iso();
    let dry = match pack_project(&options, &clock) {
        Ok(r) => r,
        Err(e) => return failure(&e),
    };
    if flag("dryRun") {
        return Some(printed(format, &dry, verbose));
    }
    let themed = matches!(format, Format::Human) && uncolored();
    if options.archive || !ctx.answers(themed) {
        return None;
    }
    options.dry_run = false;
    match pack_project(&options, &clock) {
        Ok(r) => Some(printed(format, &r, verbose)),
        Err(e) => failure(&e),
    }
}

#[cfg(test)]
mod tests {
    use super::shell_quote;

    #[test]
    fn shell_quote_matches_shared_ts() {
        assert_eq!(shell_quote(""), "\"\"");
        assert_eq!(shell_quote("/a/b-c_1.zip"), "/a/b-c_1.zip");
        assert_eq!(shell_quote("a b"), "\"a b\"");
        assert_eq!(shell_quote("x\"y\\z"), "\"x\\\"y\\\\z\"");
        assert_eq!(shell_quote("é"), "\"é\"");
    }

    #[test]
    fn shell_quote_leaves_nothing_for_the_shell_to_expand() {
        for value in ["$(id)", "`id`", "a!b", "it's $HOME", "'; id; '$x"] {
            let quoted = shell_quote(value);
            let shown = std::process::Command::new("bash")
                .args(["-c", &format!("printf %s {quoted}")])
                .output()
                .unwrap();
            assert_eq!(String::from_utf8(shown.stdout).unwrap(), value, "{quoted}");
        }
    }
}
