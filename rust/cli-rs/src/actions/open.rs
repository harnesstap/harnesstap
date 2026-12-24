//! `open [path]` (`src/cli/commands/open.ts`): the checks of `resolveOpenableFilesystemPath`,
//! then the OS opener. As in the original, the opener starts before `--format` is read, so an
//! invalid one is refused after the file opened.
//! Hands back: Windows, a path with U+FFFD or NUL, and an opener that cannot start for another
//! reason than not being installed (nothing was opened then).

use std::io::ErrorKind;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use serializers_rs::open_path::resolve_openable_filesystem_path;

use super::harness::{ctx as model_ctx, open as open_library};
use super::mcp::visible;
use super::{Ctx, Format, Printed, fail, output_format, print_json, uncolored};
use crate::commander::ActionCall;

/// `openPathInSystemEditor`. `Ok(Some(..))`: the line the original prints when the opener is not
/// installed; `None` hands back.
fn start_opener(ctx: &Ctx, path: &str) -> Option<Option<String>> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let mut command = Command::new(opener);
    command
        .arg(path)
        .env("PATH", ctx.host.var("PATH")?)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Out of this process group: Ctrl-C in the terminal does not reach it.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    match command.spawn() {
        Ok(_) => Some(None),
        Err(error) if error.kind() == ErrorKind::NotFound => Some(Some(format!(
            "[ht-agent] failed to open {path}: spawn {opener} ENOENT\n"
        ))),
        Err(_) => None,
    }
}

pub(super) fn open(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let path = call.args.first().and_then(Value::as_str).unwrap_or("");
    if emit_rs::js::trim(path).is_empty() {
        return Some(fail(
            "missing required argument 'path'",
            &["Run ht open --help to see the options."],
        ));
    }
    if path.contains(['\u{FFFD}', '\0']) {
        return Some(fail(
            &format!(
                "Cannot open {}: the path is not readable text.",
                visible(path)
            ),
            &[],
        ));
    }
    let db = open_library(ctx.host)?;
    let env = |name: &str| ctx.host.var(name);
    let home = plugin_model_rs::claude_pins::resolve_home_root(ctx);
    let real = match resolve_openable_filesystem_path(
        &model_ctx(&db, &env),
        path,
        &home,
        &ctx.host.cwd()?,
        &db_rs::paths::harnesstap_dir(ctx),
    )? {
        Ok(real) => real,
        Err(message) => return Some(fail(&message, &[])),
    };
    let mut out = match output_format(call) {
        Ok(Format::Json) => print_json(&json!({ "path": real })),
        Ok(Format::Human) => {
            let mut out = Printed::styled();
            out.success(&format!("Opened {real}"));
            out
        }
        Err(printed) => printed,
    };
    if !(ctx.shown)(out.code, out.themed && uncolored()) {
        return None;
    }
    if let Some(line) = start_opener(ctx, &real)? {
        out.stderr.push_str(&line);
    }
    Some(out)
}
