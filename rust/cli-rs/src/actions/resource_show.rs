//! `resource show` (`src/cli/commands/resource.ts`), with `renderResourceShow`
//! (`services/resource-show.ts`), `resolveExistingResourceFilesystemPath` and
//! `readResourceContentFromPathHint` (`services/resource-editor-path.ts`), and the package half
//! of `services/plugin-resource-show.ts` (`listPackageTreeFiles` on `listContainedFilesPage`).
//! Hands back: plugins (their install folders and marketplaces are not ported), the wizard, a
//! TTY, colors, a time zone other than UTC, timestamps not in `toISOString`'s form, `null`
//! metadata (the original throws), file names or contents that are not UTF-8, and an
//! ambiguous selector's table with text other than printable ASCII.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use emit_rs::js::{trim, truthy, utf16_len};
use host_plugins_rs::install_root::list_existing_install_roots;
use host_plugins_rs::js::join;
use models_rs::resource::{ListFilters, ResolveMode, Resource, ResourceLookup, list_resources};
use serde_json::{Value, json};

use super::harness::{ctx as model_ctx, open, render_table};
use super::resource::{
    Clock, display_name, human_name, parse_iso_ms, quote_name, shorten_id, wizard,
};
use super::table::printable;
use super::{Ctx, Format, Printed, fail, output_format, print_json};
use crate::commander::ActionCall;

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
            let mut out = Printed::ui();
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
    out.stdout = if show_id {
        let rows: Vec<[String; 3]> = matches.iter().map(cells).collect();
        render_table([("ID", 12), ("TYPE", 14), ("NAME", 26)], &rows, None, "")
    } else {
        let rows: Vec<[String; 2]> = matches
            .iter()
            .map(|r| {
                let [_, t, n] = cells(r);
                [t, n]
            })
            .collect();
        render_table([("TYPE", 14), ("NAME", 26)], &rows, None, "")
    };
    out.themed = true;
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
    let file = existing_path(mctx, resource, &home, &cwd)?;
    // packageResourceShowExtras: the package folder's files when the resource is its entry file.
    let contained = match file
        .as_deref()
        .filter(|f| is_package_entry(f.rsplit(['/', '\\']).next().unwrap_or("")))
    {
        Some(f) => tree_files(&db_rs::paths::posix_resolve(
            &cwd,
            &package_directory_display_path(f),
        ))?,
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
    let mut lines = vec![format!(
        "RESOURCE  {}",
        display_name(resource, &human, false)
    )];
    for (key, value) in rows {
        let pad = 20usize.saturating_sub(utf16_len(key));
        lines.push(format!("  {key}{}  {value}", " ".repeat(pad)));
    }
    lines.push("CONTENT".into());
    lines.push(content);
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

/// `isPackageEntryFileName`.
fn is_package_entry(name: &str) -> bool {
    matches!(
        trim(name).to_lowercase().as_str(),
        "skill.md" | "plugin.json"
    )
}

/// `packageDirectoryDisplayPath`.
fn package_directory_display_path(path: &str) -> String {
    let trimmed = trim(path);
    if trimmed.is_empty() {
        return String::new();
    }
    let separator = if trimmed.contains('\\') && !trimmed.contains('/') {
        "\\"
    } else {
        "/"
    };
    let normalized = trimmed.trim_end_matches(['/', '\\']);
    let parts: Vec<&str> = normalized.split(['/', '\\']).collect();
    if parts.len() < 2 || !is_package_entry(parts[parts.len() - 1]) {
        return trimmed.to_owned();
    }
    parts[..parts.len() - 1].join(separator)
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

/// `looksLikeFilesystemSource`.
fn looks_like_fs(candidate: &str) -> bool {
    let t = trim(candidate);
    !t.is_empty() && t != "manual" && !t.starts_with("composition:")
}

/// `isPluginRefHint`.
fn is_plugin_ref_hint(candidate: &str) -> bool {
    candidate.contains('@') && !candidate.contains('/') && !candidate.contains('\\')
}

/// `expandUserPath`.
fn expand(candidate: &str, home: &str, cwd: &str) -> String {
    let t = trim(candidate);
    if let Some(rest) = t.strip_prefix("~/") {
        return join(&[home, rest]);
    }
    if t == "~" {
        return home.to_owned();
    }
    db_rs::paths::posix_resolve(cwd, t)
}

fn is_file(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file())
}

/// `openableFileOrSkill`: the file's real path, else its folder's `SKILL.md`. `None` (hand
/// back) for a real path that is not UTF-8.
fn openable(path: &str) -> Option<Option<String>> {
    let real = |p: &str| match fs::canonicalize(p) {
        Ok(real) => real.into_os_string().into_string().ok(),
        Err(_) => Some(p.to_owned()),
    };
    if is_file(path) {
        return real(path).map(Some);
    }
    let skill = join(&[path, "SKILL.md"]);
    if is_file(&skill) {
        return real(&skill).map(Some);
    }
    Some(None)
}

/// `resolveExistingResourceFilesystemPath(resource)`. `None` hands back.
fn existing_path(
    mctx: &models_rs::Ctx,
    resource: &Resource,
    home: &str,
    cwd: &str,
) -> Option<Option<String>> {
    let source = trim(&resource.source);
    let origin = trim(&resource.origin_ref);
    let mut candidates = Vec::new();
    if !source.is_empty() && resource.source != "manual" {
        candidates.push(source);
    }
    if !origin.is_empty() {
        candidates.push(origin);
    }
    // lookupRootsForResource: plugin install trees, the origin folder, then `~/.agents`.
    let mut roots: Vec<String> = Vec::new();
    if !origin.is_empty() {
        roots.extend(list_existing_install_roots(mctx, origin, home, cwd).ok()?);
        if looks_like_fs(origin) && !is_plugin_ref_hint(origin) {
            let dir = expand(origin, home, cwd);
            if fs::metadata(&dir).is_ok_and(|m| m.is_dir()) {
                roots.push(dir.clone());
                roots.push(join(&[&dir, ".agents"]));
            }
        }
    }
    // uniquePaths is left out: no root is empty, and a root seen twice finds the same file.
    roots.push(join(&[home, ".agents"]));

    for candidate in candidates {
        // resolveExistingEditorPath. An absolute candidate resolves to itself under any root,
        // so the original's isAbsolute test changes nothing.
        let bare = looks_like_fs(candidate)
            && !candidate.starts_with('~')
            && !is_plugin_ref_hint(candidate);
        if bare {
            for root in &roots {
                let root = db_rs::paths::posix_resolve(cwd, root);
                if let Some(found) = openable(&db_rs::paths::posix_resolve(&root, candidate))? {
                    return Some(Some(found));
                }
            }
        }
        if let Some(found) = openable(&expand(candidate, home, cwd))? {
            return Some(Some(found));
        }
    }
    Some(None)
}

/// `listPluginTreeRelativePaths(root)` without a limit: every file under `root` (`.git` and
/// `node_modules` skipped), as `/` paths in `localeCompare` order; empty where
/// `listContainedFilesPage` throws (a missing root, an entry that resolves outside it). `None`
/// hands back a name that is not UTF-8.
fn tree_files(root: &str) -> Option<Vec<String>> {
    enum Stop {
        Thrown,
        Unported,
    }
    fn name_of(path: &Path) -> Result<&str, Stop> {
        path.to_str().ok_or(Stop::Unported)
    }
    fn walk(
        root: &Path,
        dir: &Path,
        visited: &mut HashSet<PathBuf>,
        files: &mut Vec<String>,
    ) -> Result<(), Stop> {
        if !visited.insert(dir.to_path_buf()) {
            return Ok(());
        }
        let mut names = Vec::new();
        for entry in fs::read_dir(dir).map_err(|_| Stop::Thrown)? {
            let entry = entry.map_err(|_| Stop::Thrown)?;
            names.push(
                entry
                    .file_name()
                    .into_string()
                    .map_err(|_| Stop::Unported)?,
            );
        }
        names.sort_by(|a, b| collate_rs::locale_compare(a, b));
        for name in names {
            let absolute = dir.join(&name);
            let real = fs::canonicalize(&absolute).map_err(|_| Stop::Thrown)?;
            name_of(&real)?;
            if real.strip_prefix(root).is_err() {
                return Err(Stop::Thrown);
            }
            if fs::metadata(&real).map_err(|_| Stop::Thrown)?.is_dir() {
                if name == ".git" || name == "node_modules" {
                    continue;
                }
                walk(root, &real, visited, files)?;
                continue;
            }
            let rel = absolute.strip_prefix(root).map_err(|_| Stop::Thrown)?;
            files.push(name_of(rel)?.to_owned());
        }
        Ok(())
    }
    let Ok(root) = fs::canonicalize(root) else {
        return Some(Vec::new());
    };
    name_of(&root).ok()?;
    let mut files = Vec::new();
    match walk(&root, &root, &mut HashSet::new(), &mut files) {
        Ok(()) => {
            collate_rs::sort_locale(&mut files);
            Some(files)
        }
        Err(Stop::Thrown) => Some(Vec::new()),
        Err(Stop::Unported) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_paths_and_labels() {
        assert_eq!(package_directory_display_path(" a/b/SKILL.md/ "), "a/b");
        assert_eq!(package_directory_display_path("a\\Plugin.JSON"), "a");
        assert_eq!(package_directory_display_path("a\\b\\SKILL.md"), "a\\b");
        assert_eq!(package_directory_display_path("a/b\\c/SKILL.md"), "a/b/c");
        assert_eq!(package_directory_display_path("SKILL.md"), "SKILL.md");
        assert_eq!(package_directory_display_path("a/x.md"), "a/x.md");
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
