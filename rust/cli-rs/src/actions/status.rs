//! `status [path]` (`handleProjectStatusCommand` in `src/cli/commands/project.ts`) for a folder
//! with no project record: `buildProjectStatusPayload` with `assessProjectScanStatus`
//! (`src/services/project-scan-status.ts`), rendered by `renderProjectStatusHuman` or
//! `projectStatusPayloadToJson` (`src/ui/project-status-render.ts`), and `--check`.
//!
//! Only reads (besides creating the database, as `getDb` does). Handed back to the original:
//! a tracked project (drift, applied plugins and the resolved stack are not ported), a project to
//! move to its git origin, an active profile or environment file, a lockfile, pending upstream updates,
//! a scanned resource the original would show with a missing or non-string field, and a held
//! plugin source scan.

use std::path::Path;

use harness_rs::project_identity::{Identity, find_project_for_root, resolve_project_identity};
use harness_rs::scanner::detect_platforms;
use models_rs::SystemClock;
use models_rs::project::get_project_by_local_path;
use models_rs::resource::{LISTABLE_RESOURCE_TYPES, Resource, list_resources_by_origin_ref};
use models_rs::services::resource_hash::hash_resource_body;
use serde_json::{Value, json};
use serializers_rs::HELD_PREFIX;
use serializers_rs::plugin_source::scan_plugin_source_for_merge;
use serializers_rs::scanner::{
    drop_harness_skills_duplicating_plugin_source, has_plugin_source_layout, scan_project,
};

use super::audit::count;
use super::harness::{ctx as model_ctx, open};
use super::scan::library;
use super::targets::resolve_user_path;
use super::{Ctx, Format, Printed, fail, output_format, print_json, theme, uncolored};
use crate::commander::ActionCall;
use ui_rs::{render_kv, render_panel, render_subheader};

/// `assessProjectScanStatus`.
struct ScanStatus {
    on_disk: Vec<Resource>,
    harness_count: usize,
    plugin_source: bool,
    platforms: Vec<&'static str>,
    in_library: Vec<Resource>,
    status: &'static str,
    new_count: usize,
    changed_count: usize,
    removed_count: usize,
}

/// `resourceDedupKey`.
fn dedup_key(r: &Resource) -> String {
    format!("{}:{}:{}", r.resource_type, r.name, r.namespace)
}

/// `scanInputToComparableResource`: `None` where the original would show a field that is
/// missing or not a string, or hash metadata that is not an object.
fn comparable(input: &Value, root: &str, persist_namespace: &str) -> Option<Resource> {
    let text = |key: &str| input.get(key)?.as_str().map(str::to_owned);
    let namespace = match input.get("namespace") {
        None | Some(Value::Null) => persist_namespace.to_owned(),
        Some(v) => v.as_str()?.to_owned(),
    };
    let metadata = input.get("metadata").filter(|m| m.is_object())?.clone();
    let (resource_type, content) = (text("type")?, text("content")?);
    let mut resource = Resource {
        id: String::new(),
        content_hash: hash_resource_body(&resource_type, &content, &metadata),
        resource_type,
        name: text("name")?,
        description: text("description")?,
        content,
        metadata,
        source: text("source")?,
        namespace,
        origin_kind: "local_snapshot".into(),
        origin_ref: root.to_owned(),
        content_blob_ref: String::new(),
        created_at: "1970-01-01T00:00:00.000Z".into(),
        updated_at: "1970-01-01T00:00:00.000Z".into(),
    };
    resource.id = format!("scan:{}", dedup_key(&resource));
    Some(resource)
}

/// `flattenHarnessScanResults` / `flattenPluginScanResults`: first of each key.
fn flatten<'a>(
    inputs: impl Iterator<Item = &'a Value>,
    root: &str,
    persist_namespace: &str,
) -> Option<Vec<Resource>> {
    let mut out: Vec<Resource> = Vec::new();
    for input in inputs {
        let resource = comparable(input, root, persist_namespace)?;
        let key = dedup_key(&resource);
        if !out.iter().any(|r| dedup_key(r) == key) {
            out.push(resource);
        }
    }
    Some(out)
}

/// `compareHarnessResources`: status and counts.
fn compare(on_disk: &[Resource], in_library: &[Resource]) -> (&'static str, usize, usize, usize) {
    let mut new_count = 0;
    let mut changed_count = 0;
    for resource in on_disk {
        let key = dedup_key(resource);
        match in_library.iter().find(|r| dedup_key(r) == key) {
            None => new_count += 1,
            Some(existing) if existing.content_hash != resource.content_hash => changed_count += 1,
            Some(_) => {}
        }
    }
    let removed_count = in_library
        .iter()
        .filter(|r| !on_disk.iter().any(|d| dedup_key(d) == dedup_key(r)))
        .count();
    if on_disk.is_empty() {
        return if in_library.is_empty() {
            ("no_harness_files", 0, 0, 0)
        } else {
            ("stale", 0, 0, in_library.len())
        };
    }
    if in_library.is_empty() {
        return ("not_scanned", on_disk.len(), 0, 0);
    }
    if new_count + changed_count + removed_count > 0 {
        return ("stale", new_count, changed_count, removed_count);
    }
    ("up_to_date", 0, 0, 0)
}

/// `assessProjectScanStatus(root)`.
fn assess(model: &models_rs::Ctx, root: &str) -> Option<ScanStatus> {
    let raw = scan_project(model, root, None).ok()?;
    let plugin_source = has_plugin_source_layout(root);
    let plugin = if plugin_source {
        // The original reads any failure as no plugin; a hold is not one it knows.
        match scan_plugin_source_for_merge(root, &SystemClock) {
            Ok(plugin) => plugin,
            Err(e) if e.starts_with(HELD_PREFIX) => return None,
            Err(_) => Vec::new(),
        }
    } else {
        Vec::new()
    };
    let harness = drop_harness_skills_duplicating_plugin_source(raw, &plugin).ok()?;
    let harness_on_disk = flatten(harness.iter().flat_map(|r| &r.resources), root, "project")?;
    let plugin_on_disk = flatten(
        plugin.iter().flat_map(|p| {
            p.get("resources")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        }),
        root,
        "",
    )?;
    let in_library = list_resources_by_origin_ref(model, root, None).ok()?;
    let (mut status, mut new_count, changed_count, removed_count) =
        compare(&harness_on_disk, &in_library);
    let harness_count = harness_on_disk.len();
    let mut on_disk = harness_on_disk;
    let plugin_found = !plugin_on_disk.is_empty();
    on_disk.extend(plugin_on_disk);
    if status == "no_harness_files" && plugin_found && in_library.is_empty() {
        (status, new_count) = ("not_scanned", on_disk.len());
    }
    Some(ScanStatus {
        on_disk,
        harness_count,
        plugin_source,
        platforms: detect_platforms(root),
        in_library,
        status,
        new_count,
        changed_count,
        removed_count,
    })
}

/// `formatResourceTypeSummary`.
fn type_summary(resources: &[Resource]) -> String {
    LISTABLE_RESOURCE_TYPES
        .iter()
        .filter_map(|t| {
            let n = resources.iter().filter(|r| r.resource_type == *t).count();
            (n > 0).then(|| count(n, t))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// `formatResourceCountLine`.
fn count_line(resources: &[Resource]) -> String {
    let head = count(resources.len(), "resource");
    let summary = type_summary(resources);
    if summary.is_empty() {
        head
    } else {
        format!("{head} ({summary})")
    }
}

/// `ui.subheader(title)`, then `kvBlock(rows, { keyWidth: 14 })`.
fn kv_block(out: &mut Printed, title: &str, rows: &[(&str, &str)]) {
    let theme = theme();
    out.log(&render_subheader(&theme, title));
    for (key, value) in rows {
        out.log(&render_kv(&theme, key, value, 14, 2));
    }
}

/// `ui.panel({ title: [title], rows })`.
fn panel(out: &mut Printed, title: &str, rows: &[(&str, &str)]) {
    out.log(&render_panel(&theme(), &[title], rows));
}

/// `renderProjectStatusHuman`.
fn human(root: &str, git_origin: Option<&str>, scan: &ScanStatus) -> Printed {
    let mut out = Printed::styled();
    let platforms = scan.platforms.join(", ");
    let platforms = if platforms.is_empty() {
        "(none detected)"
    } else {
        &platforms
    };
    panel(
        &mut out,
        "PROJECT",
        &[
            ("Root", root),
            ("Git origin", git_origin.unwrap_or("(none)")),
            ("Platforms", platforms),
            ("Drift", "(not tracked)"),
        ],
    );
    panel(&mut out, "PROFILE", &[("Active", "(none)")]);
    out.log(&render_subheader(&theme(), "APPLIED PLUGINS"));
    out.log("  (none applied)");
    out.info("  Run `ht apply <plugin>`");
    panel(
        &mut out,
        "RESOLVED",
        &[
            ("Total", "0 resources"),
            ("Environment", "0 vars · 0 secrets"),
        ],
    );
    let in_library = if scan.in_library.is_empty() {
        "0 resources (not scanned)".to_owned()
    } else {
        count_line(&scan.in_library)
    };
    kv_block(
        &mut out,
        "PROJECT RESOURCES",
        &[
            ("On disk", &count_line(&scan.on_disk)),
            ("In library", &in_library),
        ],
    );
    let status = match scan.status {
        "no_harness_files" => "no harness files".to_owned(),
        "not_scanned" => "not scanned".to_owned(),
        "up_to_date" => "up to date".to_owned(),
        _ => {
            let mut parts = Vec::new();
            if scan.new_count > 0 {
                parts.push(format!("+{} new", scan.new_count));
            }
            if scan.changed_count > 0 {
                parts.push(format!("{} changed", scan.changed_count));
            }
            if scan.removed_count > 0 {
                parts.push(format!("{} removed", scan.removed_count));
            }
            format!("stale ({})", parts.join(", "))
        }
    };
    let hint = match scan.status {
        "no_harness_files" => {
            Some("Scans project files on disk, not harness setup: see `ht harness status`")
        }
        "up_to_date" => None,
        _ => Some("run `ht scan` to import"),
    };
    let mut rows = vec![("Status", status.as_str())];
    rows.extend(hint.map(|h| ("Hint", h)));
    kv_block(&mut out, "SCAN", &rows);
    out
}

fn json(root: &str, git_origin: Option<&str>, scan: &ScanStatus) -> Option<Printed> {
    let platforms = json!(scan.platforms);
    Some(print_json(&json!({
        "project_root": root,
        "git_origin": git_origin,
        "platforms": platforms,
        "environment_cascade": {
            "global_environment": null,
            "plugin_defaults": [],
            "resolved": { "vars": {}, "secretRefs": {} },
        },
        "drift": null,
        "profile": { "active_profile": null, "stack_summary": null },
        "applied_plugins": [],
        "resolved": {
            "resource_count": 0,
            "resource_summary": "",
            "plugin_pins": [],
            "environment_vars": 0,
            "environment_secrets": 0,
        },
        "project_resources": {
            "on_disk": {
                "resources": serde_json::to_value(&scan.on_disk).ok()?,
                "harness_resource_count": scan.harness_count,
                "plugin_source": scan.plugin_source,
                "platforms": platforms,
            },
            "in_library": { "resources": serde_json::to_value(&scan.in_library).ok()? },
            "comparison": {
                "status": scan.status,
                "new_count": scan.new_count,
                "changed_count": scan.changed_count,
                "removed_count": scan.removed_count,
            },
        },
        "updates": { "count": 0, "major_count": 0, "items": [] },
    })))
}

/// `status [path]`.
pub(super) fn status(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    // The original opens the database first, so before each error it prints.
    let format = match output_format(call) {
        Ok(f) => f,
        Err(printed) => {
            open(host)?;
            return Some(printed);
        }
    };
    let arg = call.args.first().and_then(Value::as_str).unwrap_or(".");
    let cwd = host.cwd()?;
    let env = |name: &str| host.var(name);
    let home = plugin_model_rs::claude_pins::resolve_home_root(&env);
    let root = resolve_user_path(arg, &home, &cwd);
    if !Path::new(&root).exists() {
        open(host)?;
        return Some(fail(&format!("Directory not found: {arg}."), &[]));
    }
    let identity = resolve_project_identity(&cwd, &root);
    let (git_origin, git_origin_raw) = match &identity {
        Identity::Origin {
            git_origin,
            git_origin_raw,
            ..
        } => (Some(git_origin.as_str()), Some(git_origin_raw.as_str())),
        Identity::Path { .. } => (None, None),
    };
    let check = call.opts().get("check").is_some_and(emit_rs::js::truthy);
    let json_out = matches!(format, Format::Json);
    if !check {
        // An active profile or environment, or a lockfile, fills sections not ported.
        let dir = db_rs::paths::harnesstap_dir(&env);
        let active = [
            "active-profile.json",
            "active-environment.json",
            "active-environment",
        ];
        if active.iter().any(|f| Path::new(&dir).join(f).exists())
            || !matches!(lockfile_rs::read_lockfile(&root), Ok(None))
        {
            return None;
        }
    }
    if !ctx.answers(!json_out && uncolored()) {
        return None;
    }
    library(ctx, |db| {
        let model = model_ctx(db, &env);
        // Drift, applied plugins and the resolved stack of a tracked project are not ported.
        if find_project_for_root(&model, &identity)?.ok()?.is_some() {
            return None;
        }
        if check {
            if json_out {
                return Some(print_json(&json!({
                    "project_root": root,
                    "snapshot_id": null,
                    "has_drift": false,
                    "changes": [],
                    "message": "No project record. Run ht apply first.",
                })));
            }
            let mut out = Printed::styled();
            out.warn("No project record found. Run `ht apply` first.");
            return Some(out);
        }
        if get_project_by_local_path(&model, &cwd, &root)
            .ok()?
            .is_some()
        {
            return None;
        }
        // ponytail: any pending row hands back, dismissed ones too; port the summary if needed.
        let pending: i64 = db
            .conn
            .query_row(
                "SELECT count(*) FROM upstream_checks WHERE status IN ('update', 'major')",
                [],
                |r| r.get(0),
            )
            .ok()?;
        if pending > 0 {
            return None;
        }
        let scan = assess(&model, &root)?;
        if json_out {
            json(&root, git_origin, &scan)
        } else {
            Some(human(&root, git_origin_raw, &scan))
        }
    })
}
