//! `profile preview [name]` (`handleProfilePreviewCommand` in `commands/profile-preview.ts`): what
//! applying a profile would change, in the home folder, a project or both. The sidecar's
//! `/v1/profiles/apply-preview` works it out. Harness files are not written. A plugin a harness
//! already installed is added to the library when the profile lists it.

use emit_rs::js::trim;
use plugin_model_rs::profile::active_profile_name;
use serde_json::{Value, json};
use ui_rs::{render_header, render_subheader};

use super::mcp::{undriven, undriven_lines};
use super::profile::missing_name;
use super::resource::scope_line;
use super::sidecar::{Reply, call as request};
use super::{Ctx, Format, Printed, fail, opt_str, output_format, print_json, theme, thrown};
use crate::commander::ActionCall;

pub(super) fn preview(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let json = match output_format(call) {
        Ok(format) => matches!(format, Format::Json),
        Err(printed) => return Some(printed),
    };
    let scopes: &[&str] = match opt_str(call, "scope").unwrap_or("home") {
        "home" => &["home"],
        "project" => &["project"],
        "both" => &["home", "project"],
        other => {
            return Some(thrown(&format!(
                "Invalid --scope value: {}. Use home, project, or both.",
                undriven(other)
            )));
        }
    };
    let project = trim(opt_str(call, "project").unwrap_or("."));
    if scopes.contains(&"project") && project.is_empty() {
        return Some(thrown("projectPath is required for project scope"));
    }
    let project = ctx.resolve(project)?;
    let active = active_profile_name(ctx)?;
    let name = call.args.first().and_then(Value::as_str).map(trim);
    let Some(profile) = name.filter(|n| !n.is_empty()).or(active.as_deref()) else {
        return missing_name(ctx, "preview");
    };
    let harness = opt_str(call, "harness").map(trim).filter(|h| !h.is_empty());
    let mut previews = Vec::new();
    for scope in scopes {
        let mut body = json!({ "profile": profile, "scope": scope });
        if *scope == "project" {
            body["projectPath"] = json!(project);
        }
        if let Some(harness) = harness {
            body["harness"] = json!(harness);
        }
        match request(ctx, "POST", "/v1/profiles/apply-preview", Some(&body))? {
            Reply::Ok(preview) => previews.push(preview),
            Reply::Refused { message, .. } => return Some(fail(&undriven(&message), &[])),
        }
    }
    if json {
        return Some(print_json(&match previews.as_slice() {
            [home, project] => json!({ "home": home, "project": project }),
            _ => previews.remove(0),
        }));
    }
    let mut out = Printed::styled();
    for (scope, preview) in scopes.iter().zip(&previews) {
        if scopes.len() > 1 {
            let title = if *scope == "home" { "Home" } else { "Project" };
            out.log(&render_header(&theme(), title));
        }
        print_preview(&mut out, scope, preview);
    }
    Some(out)
}

fn rows(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// A string of the answer, safe to show.
fn text(value: &Value) -> String {
    undriven(value.as_str().unwrap_or_default())
}

fn print_preview(out: &mut Printed, scope: &str, preview: &Value) {
    let section = |out: &mut Printed, title: &str| out.log(&render_subheader(&theme(), title));
    out.info(&format!(
        "Profile {}  scope={scope}  root={}",
        text(&preview["profile"]),
        text(&preview["files"]["root_path"])
    ));
    if preview["relative_to_active"] == true {
        out.info("already active");
    }
    if let Some(warning) = preview["warning"].as_str() {
        out.warn(&undriven_lines(warning));
    }

    section(out, "Contents");
    let contents = &preview["contents"];
    let (plugins, pins) = (rows(&contents["plugins"]), rows(&contents["plugin_pins"]));
    if contents["stack_summary"]
        .as_str()
        .is_some_and(|s| !s.is_empty())
    {
        out.info(&text(&contents["stack_summary"]));
    }
    if plugins.is_empty() && pins.is_empty() {
        out.hint("Add plugins or resources from your library.");
    }
    for plugin in plugins {
        out.info(&format!(
            "plugin {}@{}",
            text(&plugin["name"]),
            text(&plugin["version"])
        ));
        for resource in rows(&plugin["resources"]) {
            let scope = match &resource["harness_scope"] {
                ids @ Value::Array(_) => json!({ "kind": "subset", "harnesses": ids }),
                _ => json!({ "kind": "all" }),
            };
            out.info(&format!(
                "  {}:{}  {}",
                text(&resource["type"]),
                text(&resource["name"]),
                undriven(&scope_line(&scope).unwrap_or_default())
            ));
        }
    }
    for pin in pins {
        out.info(&format!(
            "pin {}@{}",
            text(&pin["ref"]),
            text(&pin["version_constraint"])
        ));
    }

    section(out, "Files");
    let changes = rows(&preview["files"]["changes"]);
    let kept = changes.iter().filter(|c| kept_label(c).is_some()).count();
    let suffix = match kept {
        0 => String::new(),
        n => format!(" \u{b7} {n} kept"),
    };
    out.info(&format!(
        "{} would change{suffix} \u{b7} {} managed",
        changes.len() - kept,
        preview["files"]["expected_count"].as_u64().unwrap_or(0)
    ));
    if changes.is_empty() {
        out.hint("No file changes.");
    }
    for change in changes {
        let label = kept_label(change).unwrap_or(match change["type"].as_str() {
            Some("added") => "Will remove",
            _ => "Will write",
        });
        let resource = match &change["resource"] {
            Value::Null => String::new(),
            r => format!("  [{}:{}]", text(&r["type"]), text(&r["name"])),
        };
        out.info(&format!("{label}  {}{resource}", text(&change["path"])));
    }
    for status in preview["harnesses"].as_object().into_iter().flatten() {
        for plugin in rows(&status.1["plugins"]) {
            if plugin["state"] == "missing" {
                out.info(&format!("plugin {} not installed", text(&plugin["id"])));
            }
        }
        for server in rows(&status.1["mcp"]) {
            let gap = match server["state"].as_str() {
                Some("missing") => "not installed",
                Some("mismatch") => "different value",
                _ => continue,
            };
            out.info(&format!("mcp {} {gap}", text(&server["name"])));
        }
    }

    let untracked = match rows(&preview["not_staged"]) {
        [] => rows(&preview["untracked_resources"]),
        rows => rows,
    };
    if !untracked.is_empty() {
        section(out, "Not in profile");
        for resource in untracked {
            out.info(&format!(
                "{}:{}  {}",
                text(&resource["type"]),
                text(&resource["name"]),
                text(&resource["source"])
            ));
        }
    }

    let recovery = rows(&preview["recovery_actions"]);
    if !recovery.is_empty() {
        section(out, "Recovery");
        for action in recovery {
            out.warn(&format!(
                "{}  {}",
                text(&action["id"]),
                text(&action["label"])
            ));
        }
        out.hint("Recovery stays interactive on apply; preview does not run these.");
        out.hint("File adopt/restore is a separate command.");
    }
    match rows(&preview["host_managed"]["cursor"]["collisions"]).len() {
        0 => {}
        n => out.warn(&format!(
            "{n} Cursor host-managed skill name collision{} with user or profile skills.",
            if n == 1 { "" } else { "s" }
        )),
    }
}

/// Why apply keeps a changed file (`driftChangeIsKept`).
fn kept_label(change: &Value) -> Option<&'static str> {
    match change["removal_group"].as_str()? {
        "owned_modified" => Some("Kept. You changed it."),
        "unmanaged" => Some("Kept. Not made by HarnessTap."),
        _ => None,
    }
}
