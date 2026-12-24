//! `plugin editor [name]` (`handlePluginEditorCommand` in `src/cli/commands/plugin.ts`,
//! `src/services/plugin-editor.ts`): writes the plugin's `.ap.json` definition in the
//! HarnessTap folder and opens it. The version is part of the file name: the
//! manifest check refuses one that is not a semantic version before the file is written.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::process::{Command, Stdio};

use apm_bundle_rs::ap_build::plugin_envelope;
use db_rs::paths::{harnesstap_dir, posix_join};
use fs_layer_rs::node_error;
use plugin_model_rs::name::slugify_ap_name;
use plugin_model_rs::origin::{AuthoredCapability, assert_authored};
use plugin_model_rs::{get_plugin, list_plugins};
use serde_json::json;
use ui_rs::Token;

use super::harness::ctx as model_ctx;
use super::mcp::{undriven, undriven_lines};
use super::pack::shell_quote;
use super::plugin::{first_arg, strict_format};
use super::plugin_write::fork_hint;
use super::resource::wizard;
use super::scan::library;
use super::{Ctx, Format, Printed, fail, print_json, theme};
use crate::commander::ActionCall;

/// `openPathInSystemEditor`: the line the original prints when the opener is not installed.
/// `None` when there is no `PATH` to look it up in, or when it does not start.
fn start_opener(ctx: &Ctx, path: &str) -> Option<String> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        // Opens the file with its associated program; the path meets no command interpreter.
        "explorer"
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
        Err(error) if error.kind() == ErrorKind::NotFound => Some(format!(
            "[ht-agent] failed to open {path}: spawn {opener} ENOENT\n"
        )),
        _ => None,
    }
}

pub(super) fn editor(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let json = matches!(strict_format(call)?, Format::Json);
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    library(ctx, |db| {
        let mctx = model_ctx(db, &env);
        // An empty name is not prompted for.
        let selector = first_arg(call);
        let Some(selector) = selector.filter(|n| !n.is_empty()) else {
            let empty = given!(list_plugins(&mctx)).is_empty();
            // With nothing to pick from, the original does not ask.
            if selector.is_none() && !empty && wizard(ctx, json) {
                return None;
            }
            return Some(if empty {
                fail(
                    "No plugins found. Create one with `ht plugin create <name>` first.",
                    &[],
                )
            } else {
                fail("error: missing required argument 'name'", &[])
            });
        };
        let Some(plugin) = given!(get_plugin(&mctx, selector)) else {
            return Some(fail(
                &format!("Plugin not found: {}", undriven(selector)),
                &[],
            ));
        };
        if let Err(message) = assert_authored(&mctx, &plugin.id, AuthoredCapability::Edit) {
            let fork = fork_hint(&plugin.name);
            let hints: &[&str] = match message.contains(" plugin and cannot be ") {
                true => &[&fork],
                false => &[],
            };
            return Some(fail(&undriven(&message), hints));
        }
        let envelope = given!(plugin_envelope(&mctx, &plugin, false));
        let mut out = Printed::styled();
        // Nothing is written before this.
        if !ctx.answers(out.themed) {
            return None;
        }

        let folder = posix_join(&[&harnesstap_dir(ctx), "plugins"]);
        given!(fs::create_dir_all(&folder));
        for warning in &envelope.warnings {
            out.stderr
                .push_str(&format!("warning: {}\n", undriven(warning)));
        }
        let path = format!(
            "{folder}/{}@{}.ap.json",
            slugify_ap_name(&plugin.name),
            plugin.version
        );
        let written = envelope.text.and_then(|text| {
            fs::write(Path::new(&path), text).map_err(|e| node_error(&e, "open", &path))
        });
        if let Err(message) = written {
            let refusal = fail(&undriven_lines(&message), &[]);
            out.stderr.push_str(&refusal.stderr);
            out.code = refusal.code;
            return Some(out);
        }
        let label = format!("{}@{}", plugin.name, plugin.version);
        if json {
            let mut printed = print_json(&json!({ "plugin": label, "path": path }));
            printed.stderr = out.stderr;
            return Some(printed);
        }
        let missing = start_opener(ctx, &path);
        let shown = undriven(&path);
        out.success(&format!(
            "Opened plugin definition {}",
            theme().style(Token::Accent, &shown)
        ));
        out.info(&format!(
            "After editing, import changes with `ht migrate import {}`.",
            shell_quote(&shown)
        ));
        out.stderr
            .push_str(&undriven_lines(&missing.unwrap_or_default()));
        Some(out)
    })
}
