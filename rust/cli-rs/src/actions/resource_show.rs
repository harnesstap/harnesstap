//! `resource show` (`src/cli/commands/resource.ts`), with `renderResourceShow`
//! (`services/resource-show.ts`), `resolveExistingResourceFilesystemPath` and
//! `readResourceContentFromPathHint` (`services/resource-editor-path.ts`), and the package half
//! of `services/plugin-resource-show.ts` (`listPackageTreeFiles` on `listContainedFilesPage`).
//! Hands back: plugins (their install folders and marketplaces are not ported), the wizard, a
//! TTY, a time zone other than UTC, timestamps not in `toISOString`'s form, `null`
//! metadata (the original throws), file names or contents that are not UTF-8, and an
//! ambiguous selector's table with text other than printable ASCII.

use std::fs;

use emit_rs::js::{trim, truthy};
use host_plugins_rs::contained_files::{
    is_package_entry, list_contained_files_page, package_directory_display_path,
};
use host_plugins_rs::resource_path::resolve_existing_resource_filesystem_path;
use models_rs::resource::{ListFilters, ResolveMode, Resource, ResourceLookup, list_resources};
use serde_json::{Value, json};

use super::harness::{ctx as model_ctx, open};
use super::resource::{Clock, parse_iso_ms, quote_name, shorten_id, wizard};
use ui_rs::{render_panel, render_subheader};

use super::table::{printable, render_styled};
use super::{Ctx, Format, Printed, fail, output_format, print_json, theme, uncolored};
use crate::commander::ActionCall;
use serializers_rs::resource_display::{display_name, human_name};

/// `DEFAULT_CONTENT_LINE_LIMIT`.
const CONTENT_LINE_LIMIT: usize = 15;

/// `resource show`.
pub(super) fn show(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    let selector = call.args.first().and_then(Value::as_str);
    // The original opens the database before parsing --format.
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => {
            open(host)?;
            return Some(printed);
        }
    };
    let json = matches!(format, Format::Json);
    // resolveOrPrompt prompts only without a value; a human answer on a TTY may be styled or
    // sized to the terminal.
    if (selector.is_none() && wizard(ctx, json)) || (!json && host.stdout_is_tty()) {
        return None;
    }
    let db = open(host)?;
    let env = |name: &str| host.var(name);
    let mctx = model_ctx(&db, &env);
    let Some(selector) = selector.filter(|s| !s.is_empty()) else {
        let listed = list_resources(
            &mctx,
            &ListFilters {
                resource_type: None,
                search: None,
                origin_kind: None,
                include_composition: false,
            },
        )
        .ok()?;
        let message = if listed.is_empty() {
            "No resources found. Scan or import resources first (e.g. `ht init`)."
        } else {
            "error: missing required argument 'resource'"
        };
        return Some(fail(message, &[]));
    };
    let lookup =
        models_rs::resource::resolve_resource(&mctx, selector, ResolveMode::Display).ok()?;
    match (lookup, json) {
        (ResourceLookup::Ambiguous { matches }, true) => Some(print_json(&json!({
            "error": "ambiguous_resource_name",
            "input": selector,
            "matches": serde_json::to_value(&matches).ok()?,
        }))),
        (ResourceLookup::Found { resource }, true) => {
            Some(print_json(&serde_json::to_value(&*resource).ok()?))
        }
        (ResourceLookup::NotFound, _) => Some(fail(
            &format!("No resource named {}.", quote_name(selector)),
            &["Run ht resource list to see your resources."],
        )),
        (ResourceLookup::Ambiguous { matches }, false) => {
            let show_id = call.opts().get("showId").is_some_and(truthy);
            ambiguous(selector, &matches, show_id)
        }
        (ResourceLookup::Found { resource }, false) => {
            let opts = call.opts();
            let text = render(
                ctx,
                &mctx,
                &resource,
                opts.get("allFields").is_some_and(truthy),
                opts.get("full").is_some_and(truthy),
            )?;
            let mut out = Printed::styled();
            out.log(&text);
            Some(out)
        }
    }
}

/// An ambiguous selector: the error, then the matches' table, exit code 1.
fn ambiguous(selector: &str, matches: &[Resource], show_id: bool) -> Option<Printed> {
    let mut out = fail(
        &format!("Ambiguous resource selector: {}.", quote_name(selector)),
        &[],
    );
    let cells = |r: &Resource| [shorten_id(&r.id), r.resource_type.clone(), r.name.clone()];
    if matches
        .iter()
        .any(|r| !cells(r).iter().all(|c| printable(c)))
    {
        return None;
    }
    let theme = theme();
    let kind = |v: &str| theme.style_resource_type(v);
    out.stdout = if show_id {
        let rows: Vec<[String; 3]> = matches.iter().map(cells).collect();
        render_styled(
            [
                ("ID", 12, None),
                ("TYPE", 14, Some(&kind)),
                ("NAME", 26, None),
            ],
            &rows,
            None,
            "",
        )
    } else {
        let rows: Vec<[String; 2]> = matches
            .iter()
            .map(|r| {
                let [_, t, n] = cells(r);
                [t, n]
            })
            .collect();
        render_styled(
            [("TYPE", 14, Some(&kind)), ("NAME", 26, None)],
            &rows,
            None,
            "",
        )
    };
    out.themed = uncolored();
    Some(out)
}

/// `renderResourceShow` for a resource that is not a plugin.
fn render(
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    resource: &Resource,
    all_fields: bool,
    full: bool,
) -> Option<String> {
    if resource.resource_type == "plugin" || resource.metadata.is_null() {
        return None;
    }
    let clock = Clock::now(ctx.host)?;
    if !clock.utc {
        return None;
    }
    let home = plugin_model_rs::claude_pins::resolve_home_root(ctx);
    let cwd = ctx.host.cwd()?;
    let file = resolve_existing_resource_filesystem_path(mctx, resource, None, &home, &cwd)?;
    // packageResourceShowExtras: the package folder's files when the resource is its entry file.
    let contained = match file
        .as_deref()
        .filter(|f| is_package_entry(f.rsplit(['/', '\\']).next().unwrap_or("")))
    {
        Some(f) => {
            let root = db_rs::paths::posix_resolve(&cwd, &package_directory_display_path(f));
            list_contained_files_page(&root, None, 0)?.files
        }
        None => Vec::new(),
    };

    // resolveResourceBody
    let live = resource
        .metadata
        .get("content_status")
        .and_then(Value::as_str)
        == Some("live");
    let mut body = None;
    if !live && !trim(&resource.content).is_empty() {
        body = Some(resource.content.clone());
    }
    if body.is_none()
        && let Some(path) = &file
    {
        // readResourceContentFromPathHint re-resolves the path from its trimmed text.
        if trim(path) != path {
            return None;
        }
        // A file found but unreadable: the original falls back to the package's SKILL.md, not
        // ported.
        body = Some(read_utf8(path)??);
    }
    let body = body.unwrap_or_else(|| resource.content.clone());

    // renderResourceContent
    let rendered = if full { body } else { truncate_content(&body) };
    let content = if contained.iter().any(|rel| base_lower(rel) != "skill.md") {
        format!("{rendered}\n\n{}", contained.join("\n"))
    } else {
        rendered
    };

    // resourceShowPanelRows
    let shorten = |p: &str| fs_layer_rs::safe_removal::shorten_home_path(p, &home);
    let raw_path = package_directory_display_path(&resource.source);
    let path = if raw_path.is_empty() {
        raw_path
    } else {
        shorten(&raw_path)
    };
    let origin_ref = if resource.origin_ref.is_empty() {
        String::new()
    } else {
        shorten(&resource.origin_ref)
    };
    let human = human_name(resource)?;
    let or_none = |v: &str| {
        if v.is_empty() {
            "none".to_owned()
        } else {
            v.to_owned()
        }
    };
    let updated = parse_iso_ms(&resource.updated_at)?;
    let mut rows: Vec<(&str, String)> = vec![
        ("Type", resource.resource_type.clone()),
        ("Name", human.clone()),
        ("Description", or_none(&resource.description)),
        ("Path", or_none(&path)),
        ("Origin", origin_label(&resource.origin_kind, &origin_ref)),
        (
            "Updated",
            format!(
                "{} ({})",
                clock.relative(updated)?,
                clock.absolute(updated)?
            ),
        ),
    ];
    if !resource.namespace.is_empty() {
        rows.insert(2, ("Namespace", resource.namespace.clone()));
    }
    if all_fields {
        rows.extend([
            ("Source", resource.source.clone()),
            ("Content hash", or_none(&resource.content_hash)),
            ("ID", resource.id.clone()),
            ("Created", resource.created_at.clone()),
            ("Metadata", emit_rs::json::stringify(&resource.metadata, "")),
        ]);
    }
    let theme = theme();
    let title = display_name(resource, &human, false);
    let rows: Vec<(&str, &str)> = rows.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let lines = [
        render_panel(&theme, &["RESOURCE", &title], &rows),
        render_subheader(&theme, "CONTENT"),
        content,
    ];
    Some(lines.join("\n"))
}

/// The lowercased last segment of a `/` path.
fn base_lower(rel: &str) -> String {
    rel.rsplit('/').next().unwrap_or(rel).to_lowercase()
}

/// `truncateResourceContent`.
fn truncate_content(content: &str) -> String {
    let lines: Vec<&str> = content.split('\n').collect();
    if lines.len() <= CONTENT_LINE_LIMIT {
        return content.to_owned();
    }
    format!(
        "{}\n... ({} lines in content)",
        lines[..CONTENT_LINE_LIMIT].join("\n"),
        lines.len()
    )
}

/// `readFileSync(path, "utf-8")` in a `try`: `Some(None)` where it throws, `None` (hand back)
/// for bytes that are not UTF-8.
fn read_utf8(path: &str) -> Option<Option<String>> {
    match fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes).ok().map(Some),
        Err(_) => Some(None),
    }
}

/// `formatOriginDisplayLabel(kind, ref)` for the kinds the schema allows.
fn origin_label(kind: &str, origin_ref: &str) -> String {
    let label = match kind {
        "local_snapshot" | "manual" => "Local",
        "marketplace_link" => "Marketplace",
        other => other,
    };
    let reference = trim(origin_ref);
    if reference.is_empty() {
        label.to_owned()
    } else {
        format!("{label} ({reference})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_paths_and_labels() {
        assert_eq!(origin_label("local_snapshot", " ~/p "), "Local (~/p)");
        assert_eq!(origin_label("marketplace_link", ""), "Marketplace");
        assert_eq!(truncate_content("a\nb"), "a\nb");
        let long = (0..20)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(truncate_content(&long).ends_with("14\n... (20 lines in content)"));
    }
}
