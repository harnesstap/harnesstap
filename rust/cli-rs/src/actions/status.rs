//! `status [path]` (`handleProjectStatusCommand` in `src/cli/commands/project.ts`):
//! `buildProjectStatusPayload` (`src/services/project-status-payload.ts`) with
//! `assessProjectScanStatus` (`src/services/project-scan-status.ts`) and
//! `detectProjectDriftFromLatest` (`src/services/project-drift.ts`), rendered by
//! `renderProjectStatusHuman` or `projectStatusPayloadToJson` (`src/ui/project-status-render.ts`),
//! and `--check`.
//!
//! Human output writes special characters as `\u{..}`, and suggests no command with a root that
//! needs quoting (ADR-023).
//!
//! Only reads (besides creating the database, as `getDb` does). Handed back to the original:
//! a project to move to its git origin, whatever else the original throws on (YAML it cannot
//! parse, a plugin that does not merge), a scanned resource it would show with a missing or non-string
//! field, a held plugin source scan, a date it prints in a local time zone, and a pin table that
//! is not plain ASCII.

use std::path::Path;

use emit_rs::js::ordered_entries;
use harness_rs::project_identity::{Identity, find_project_for_root, resolve_project_identity};
use harness_rs::scanner::detect_platforms;
use lockfile_rs::LockDrift;
use models_rs::SystemClock;
use models_rs::project::{Project, get_project_by_local_path, get_project_plugins};
use models_rs::resource::{LISTABLE_RESOURCE_TYPES, Resource, list_resources_by_origin_ref};
use models_rs::services::resource_hash::hash_resource_body;
use models_rs::snapshot::list_snapshots;
use plugin_model_rs::apply_merge::merge_plugins_for_apply;
use plugin_model_rs::composition::list_attached_plugin_pins;
use plugin_model_rs::profile::{active_profile_name, is_profile_plugin};
use plugin_model_rs::resolve::resolve_composition;
use plugin_model_rs::{get_plugin_by_id, get_plugin_resources, resolve_plugin_selector};
use serde_json::{Map, Value, json};
use serializers_rs::HELD_PREFIX;
use serializers_rs::environment_cascade::{
    load_home_environment_fragment, load_plugin_default_fragments, resolve_environment_cascade,
};
use serializers_rs::plugin_source::scan_plugin_source_for_merge;
use serializers_rs::scanner::{
    drop_harness_skills_duplicating_plugin_source, has_plugin_source_layout, scan_project,
};

use super::audit::count;
use super::environment::read_active_name;
use super::harness::{ctx as model_ctx, open};
use super::lock::{hostile_names, in_hint, refusal, unreadable};
use super::mcp::visible;
use super::resource::{Clock, parse_iso_ms};
use super::scan::library;
use super::table::{printable, render_table};
use super::targets::resolve_user_path;
use super::{Ctx, Format, Printed, fail, output_format, print_json, theme, uncolored};
use crate::apply_resolve::{PluginConstraintPin, validate_plugin_pins_against_inventory};
use crate::commander::ActionCall;
use ui_rs::{Token, render_kv, render_panel, render_subheader};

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
fn type_summary<'a>(types: impl Iterator<Item = &'a str> + Clone) -> String {
    LISTABLE_RESOURCE_TYPES
        .iter()
        .filter_map(|t| {
            let n = types.clone().filter(|r| r == t).count();
            (n > 0).then(|| count(n, t))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// `formatResourceCountLine`.
fn count_line(n: usize, summary: &str) -> String {
    let head = count(n, "resource");
    if n == 0 || summary.is_empty() {
        head
    } else {
        format!("{head} ({summary})")
    }
}

fn resources_line(resources: &[Resource]) -> String {
    let summary = type_summary(resources.iter().map(|r| r.resource_type.as_str()));
    count_line(resources.len(), &summary)
}

/// The count and summary of `materialResources`: everything but the plugin references.
fn material<'a>(types: impl Iterator<Item = &'a str> + Clone) -> (usize, String) {
    let types = types.filter(|t| *t != "plugin");
    (types.clone().count(), type_summary(types))
}

/// `ProjectDriftReport`.
struct Drift {
    root: String,
    snapshot: Option<(String, String)>,
    changes: Vec<Value>,
}

impl Drift {
    fn to_value(&self, has_drift: bool) -> Value {
        let (id, label) = self.snapshot.clone().unzip();
        json!({
            "project_root": self.root,
            "snapshot_id": id,
            "snapshot_label": label,
            "has_drift": has_drift,
            "changes": self.changes,
        })
    }

    /// `formatDriftStatusLabel` of a tracked project.
    fn label(&self) -> String {
        match &self.snapshot {
            None => "(no snapshots)".to_owned(),
            Some(_) if self.changes.is_empty() => "none".to_owned(),
            Some((id, _)) => format!(
                "{} since snapshot {id}",
                count(self.changes.len(), "change")
            ),
        }
    }
}

/// `detectProjectDriftFromLatest`, with the number of snapshots. `None` where the original would
/// throw on a snapshot state that is not shaped as one.
fn drift(model: &models_rs::Ctx, root: &str, project_id: &str) -> Option<(Drift, usize)> {
    let snapshots = list_snapshots(model, project_id).ok()?;
    let mut changes = Vec::new();
    if let Some(latest) = snapshots.first() {
        let platforms = match latest.state.get("platform_files") {
            None | Some(Value::Null) => &Map::new(),
            Some(files) => files.as_object()?,
        };
        for (platform, files) in ordered_entries(platforms) {
            for (path, expected) in ordered_entries(files.as_object()?) {
                let full = db_rs::paths::posix_join(&[root, path]);
                let kind = match std::fs::read(full) {
                    Err(_) => "deleted",
                    Ok(b) if Some(&*String::from_utf8_lossy(&b)) != expected.as_str() => "modified",
                    Ok(_) => continue,
                };
                changes.push(json!({ "path": path, "type": kind, "platform": platform }));
            }
        }
    }
    let report = Drift {
        root: root.to_owned(),
        snapshot: snapshots.first().map(|s| (s.id.clone(), s.label.clone())),
        changes,
    };
    Some((report, snapshots.len()))
}

/// `buildProfileSection`.
#[derive(Default)]
struct Profile {
    active: Option<String>,
    /// `stack_resource_count` and `stack_summary`.
    stack: Option<(usize, String)>,
    warning: Option<String>,
}

fn profile_section(model: &models_rs::Ctx, env: &dyn db_rs::paths::Env) -> Option<Profile> {
    let Some(active) = active_profile_name(env)? else {
        return Some(Profile::default());
    };
    let warned = |warning: String, active: String| Profile {
        active: Some(active),
        warning: Some(warning),
        ..Profile::default()
    };
    Some(match resolve_plugin_selector(model, &active).ok()? {
        None => warned(format!("missing plugin \"{active}\""), active),
        Some(p) if !is_profile_plugin(&p) => warned(
            format!("plugin \"{}\" is not tagged as a profile", p.name),
            active,
        ),
        Some(p) => {
            let merged = merge_plugins_for_apply(model, std::slice::from_ref(&p.id)).ok()?;
            Profile {
                active: Some(format!("{}@{}", p.name, p.version)),
                stack: Some(material(
                    merged
                        .resources
                        .iter()
                        .map(|r| r.resource.resource_type.as_str()),
                )),
                warning: None,
            }
        }
    })
}

/// A row of `buildAppliedPlugins`.
struct Applied {
    name: String,
    version: String,
    resources: (usize, String),
    platforms: Vec<String>,
    applied_at: String,
}

/// A row of `resolved.plugin_pins`.
struct Pin {
    reference: String,
    constraint: String,
    status: &'static str,
    message: Option<String>,
}

/// `buildResolvedSection`, the environment counts aside.
fn resolved_section(
    model: &models_rs::Ctx,
    plugin_ids: &[String],
) -> Option<((usize, String), Vec<Pin>)> {
    if plugin_ids.is_empty() {
        return Some(Default::default());
    }
    let merged = merge_plugins_for_apply(model, plugin_ids).ok()?;
    let total = material(
        merged
            .resources
            .iter()
            .map(|r| r.resource.resource_type.as_str()),
    );
    // `new Map`: a later pin of the same ref takes the first one's place.
    let mut pins: Vec<PluginConstraintPin> = Vec::new();
    for id in plugin_ids {
        for pin in list_attached_plugin_pins(model, id).ok()? {
            let constraint = pin.version_constraint.as_str()?.to_owned();
            match pins.iter_mut().find(|p| p.reference == pin.reference) {
                Some(slot) => slot.version_constraint = constraint,
                None => pins.push(PluginConstraintPin {
                    reference: pin.reference,
                    version_constraint: constraint,
                }),
            }
        }
    }
    let issues = validate_plugin_pins_against_inventory(model, &pins).ok()?;
    let pins = pins
        .into_iter()
        .map(|pin| {
            let issue = issues.iter().find(|i| i.reference == pin.reference);
            Pin {
                status: match issue {
                    None => "synced",
                    Some(i) if i.installed == "never_synced" => "never_synced",
                    Some(_) => "stale",
                },
                message: issue.map(|i| i.message.clone()),
                reference: pin.reference,
                constraint: pin.version_constraint,
            }
        })
        .collect();
    Some((total, pins))
}

/// The lock section: `compareLockToResolution`, or everything removed when the locked root no
/// longer resolves. `Ok(None)` without a lockfile; an unreadable one ends the command.
fn lock_section(model: &models_rs::Ctx, root: &str) -> Option<Result<Option<LockDrift>, Printed>> {
    let lock = match lockfile_rs::read_lockfile(root) {
        Ok(Some(lock)) => lock,
        Ok(None) => return Some(Ok(None)),
        Err(e) => return unreadable(&e, root).map(Err),
    };
    Some(Ok(Some(
        match resolve_composition(model, std::slice::from_ref(&lock.root), None) {
            Ok(result) => lockfile_rs::compare_lock_to_resolution(&lock, &result).ok()?,
            Err(_) => LockDrift {
                drift: true,
                changes: Vec::new(),
                added: Vec::new(),
                removed: lock.plugins.into_iter().map(|p| p.name).collect(),
                root: lock.root,
            },
        },
    )))
}

/// `readUpstreamCheckSummary()`.
struct Updates {
    count: usize,
    major_count: usize,
    items: Vec<Value>,
}

fn updates(model: &models_rs::Ctx) -> Option<Updates> {
    let mut stmt = model
        .db
        .conn
        .prepare(
            "SELECT plugin_name, ref, local_version, latest_in_range, latest_major, status, dismissed_version
       FROM upstream_checks WHERE status IN ('update', 'major') ORDER BY plugin_name, ref",
        )
        .ok()?;
    let rows: Vec<[String; 7]> = stmt
        .query_map([], |r| {
            let mut row: [String; 7] = Default::default();
            for (i, cell) in row.iter_mut().enumerate() {
                *cell = r.get(i)?;
            }
            Ok(row)
        })
        .ok()?
        .collect::<Result<_, _>>()
        .ok()?;
    // Dismissed versions are left out.
    let pending = |status: &'static str, latest: usize| {
        rows.iter()
            .filter(move |r| r[5] == status && r[6] != r[latest])
    };
    Some(Updates {
        count: pending("update", 3).count(),
        major_count: pending("major", 4).count(),
        items: pending("update", 3)
            .chain(pending("major", 4))
            .take(5)
            .map(|r| {
                json!({
                    "plugin_name": r[0],
                    "ref": r[1],
                    "local_version": r[2],
                    "latest_in_range": r[3],
                    "latest_major": r[4],
                    "status": r[5],
                })
            })
            .collect(),
    })
}

impl Updates {
    /// `formatUpdatesLine`.
    fn line(&self) -> Option<String> {
        let mut parts = Vec::new();
        if self.count > 0 {
            parts.push(format!(
                "{} available (ht plugin update --all)",
                count(self.count, "update")
            ));
        }
        if self.major_count > 0 {
            parts.push(format!(
                "{} available, not installed automatically",
                count(self.major_count, "major version")
            ));
        }
        (!parts.is_empty()).then(|| parts.join("; "))
    }
}

/// `ProjectStatusPayload`.
struct Payload {
    root: String,
    git_origin: Option<String>,
    git_origin_raw: Option<String>,
    /// The tracked project's drift and snapshot count.
    project: Option<(Drift, usize)>,
    environment_cascade: Value,
    environment_vars: usize,
    environment_secrets: usize,
    profile: Profile,
    applied: Vec<Applied>,
    resolved: (usize, String),
    pins: Vec<Pin>,
    scan: ScanStatus,
    lock: Option<LockDrift>,
    updates: Updates,
}

/// `buildProjectStatusPayload`. `Err` is what the original throws, printed.
fn payload(
    model: &models_rs::Ctx,
    env: &dyn db_rs::paths::Env,
    root: &str,
    identity: &Identity,
    project: Option<&Project>,
) -> Option<Result<Payload, Printed>> {
    let (git_origin, git_origin_raw) = match identity {
        Identity::Origin {
            git_origin,
            git_origin_raw,
            ..
        } => (Some(git_origin.clone()), Some(git_origin_raw.clone())),
        Identity::Path { .. } => (None, None),
    };
    let rows = match project {
        Some(p) => get_project_plugins(model, &p.id).ok()?,
        None => Vec::new(),
    };
    let plugin_ids: Vec<String> = rows.iter().map(|r| r.plugin_id.clone()).collect();
    let home = load_home_environment_fragment(model).ok()?;
    let defaults = load_plugin_default_fragments(model, &plugin_ids).ok()?;
    let cascade = resolve_environment_cascade(home.as_ref(), &defaults);
    let active_environment = db_rs::paths::posix_join(&[
        &db_rs::paths::harnesstap_dir(env),
        "active-environment.json",
    ]);
    let mut environment_cascade = Map::new();
    environment_cascade.insert(
        "global_environment".into(),
        read_active_name(&active_environment)?.into(),
    );
    if let Some(home) = &home {
        environment_cascade.insert("home".into(), home.to_value());
    }
    environment_cascade.insert(
        "plugin_defaults".into(),
        defaults.iter().map(|f| f.to_value()).collect(),
    );
    environment_cascade.insert("resolved".into(), cascade.to_value());

    let mut applied = Vec::new();
    for row in rows {
        let Some(plugin) = get_plugin_by_id(model, &row.plugin_id).ok()? else {
            continue;
        };
        let resources = get_plugin_resources(model, &plugin.id).ok()?;
        applied.push(Applied {
            resources: material(resources.iter().map(|r| r.resource.resource_type.as_str())),
            platforms: row
                .platforms
                .as_array()?
                .iter()
                .map(|p| p.as_str().map(str::to_owned))
                .collect::<Option<_>>()?,
            applied_at: row.applied_at,
            name: plugin.name,
            version: plugin.version,
        });
    }
    let (resolved, pins) = resolved_section(model, &plugin_ids)?;
    let drift = match project {
        Some(p) => Some(drift(model, root, &p.id)?),
        None => None,
    };
    let scan = assess(model, root)?;
    let lock = match lock_section(model, root)? {
        Ok(lock) => lock,
        Err(printed) => return Some(Err(printed)),
    };
    Some(Ok(Payload {
        root: root.to_owned(),
        git_origin,
        git_origin_raw,
        project: drift,
        environment_cascade: environment_cascade.into(),
        environment_vars: cascade.vars.len(),
        environment_secrets: cascade.secret_refs.len(),
        profile: profile_section(model, env)?,
        applied,
        resolved,
        pins,
        scan,
        lock,
        updates: updates(model)?,
    }))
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

/// `renderProjectStatusHuman`. `None` for a date in a local time zone and a table that is not
/// plain ASCII.
fn human(payload: &Payload, clock: &Clock) -> Option<Printed> {
    let scan = &payload.scan;
    let mut out = Printed::styled();
    let platforms = scan.platforms.join(", ");
    let platforms = if platforms.is_empty() {
        "(none detected)"
    } else {
        &platforms
    };
    let drift = match &payload.project {
        Some((drift, _)) => drift.label(),
        None => "(not tracked)".to_owned(),
    };
    panel(
        &mut out,
        "PROJECT",
        &[
            ("Root", &payload.root),
            (
                "Git origin",
                payload.git_origin_raw.as_deref().unwrap_or("(none)"),
            ),
            ("Platforms", platforms),
            ("Drift", &drift),
        ],
    );
    let profile = &payload.profile;
    let active = profile.active.as_deref().map(visible);
    let warning = profile.warning.as_deref().map(visible);
    let stack = profile
        .stack
        .as_ref()
        .filter(|(_, summary)| !summary.is_empty())
        .map(|(n, summary)| count_line(*n, summary));
    let updates = payload.updates.line();
    let mut rows = vec![("Active", active.as_deref().unwrap_or("(none)"))];
    match (&warning, &stack) {
        (Some(warning), _) => rows.push(("Warning", warning)),
        (None, Some(stack)) => rows.push(("Stack", stack)),
        (None, None) => {}
    }
    rows.extend(updates.as_deref().map(|line| ("Updates", line)));
    panel(&mut out, "PROFILE", &rows);
    out.log(&render_subheader(&theme(), "APPLIED PLUGINS"));
    if payload.applied.is_empty() {
        out.log("  (none applied)");
        out.info("  Run `ht apply <plugin>`");
    }
    for row in &payload.applied {
        let label = theme().style(
            Token::Accent,
            &visible(&format!("{}@{}", row.name, row.version)),
        );
        out.log(&format!(
            "  {label}  {}",
            count_line(row.resources.0, &row.resources.1)
        ));
        let platforms = match row.platforms.join(", ") {
            joined if joined.is_empty() => "(no platforms)".to_owned(),
            joined => joined,
        };
        let when = clock.relative(parse_iso_ms(&row.applied_at)?)?;
        let meta = theme().style(Token::Muted, &format!("{platforms} · {when}"));
        out.log(&format!("  {meta}"));
    }
    let total = count_line(payload.resolved.0, &payload.resolved.1);
    let pinned = format!("{} pinned", payload.pins.len());
    let environment = format!(
        "{} vars · {} secrets",
        payload.environment_vars, payload.environment_secrets
    );
    let mut rows = vec![("Total", total.as_str())];
    if !payload.pins.is_empty() {
        rows.push(("Plugin pins", &pinned));
    }
    rows.push(("Environment", &environment));
    panel(&mut out, "RESOLVED", &rows);
    let in_library = if scan.in_library.is_empty() {
        "0 resources (not scanned)".to_owned()
    } else {
        resources_line(&scan.in_library)
    };
    kv_block(
        &mut out,
        "PROJECT RESOURCES",
        &[
            ("On disk", &resources_line(&scan.on_disk)),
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
    if !payload.pins.is_empty() {
        out.log(&render_subheader(&theme(), "PLUGIN PINS"));
        let rows: Vec<[String; 3]> = payload
            .pins
            .iter()
            .map(|pin| {
                let constraint = match pin.constraint.as_str() {
                    "" => ": ",
                    c => c,
                };
                [&pin.reference, constraint, pin.status].map(visible)
            })
            .collect();
        if !rows.iter().flatten().all(|c| printable(c)) {
            return None;
        }
        out.stdout.push_str(&render_table(
            [("REF", 28), ("CONSTRAINT", 16), ("STATUS", 14)],
            &rows,
            None,
            "",
        ));
    }
    if let Some(lock) = payload.lock.as_ref().filter(|l| l.drift) {
        out.log(&render_subheader(&theme(), "LOCKFILE"));
        for c in &lock.changes {
            let line = format!("  {}  {} → {}", c.name, c.locked, c.resolved);
            out.log(&visible(&line));
        }
        for name in &lock.added {
            out.log(&visible(&format!("  {name}  (added)")));
        }
        for name in &lock.removed {
            out.log(&visible(&format!("  {name}  (removed)")));
        }
        if in_hint(&lock.root) {
            out.info(&format!("  hint: ht apply {} --update", lock.root));
        }
    }
    Some(out)
}

/// `projectStatusPayloadToJson`.
fn json(payload: &Payload) -> Option<Printed> {
    let scan = &payload.scan;
    let platforms = json!(scan.platforms);
    let profile = &payload.profile;
    let mut out = json!({
        "project_root": payload.root,
        "git_origin": payload.git_origin,
        "platforms": platforms,
        "environment_cascade": payload.environment_cascade,
        "drift": payload
            .project
            .as_ref()
            .map(|(drift, _)| drift.to_value(!drift.changes.is_empty())),
        "profile": {
            "active_profile": profile.active,
            "stack_summary": profile.stack.as_ref().map(|(_, summary)| summary),
        },
        "applied_plugins": payload
            .applied
            .iter()
            .map(|row| {
                json!({
                    "name": row.name,
                    "version": row.version,
                    "resource_count": row.resources.0,
                    "resource_summary": row.resources.1,
                    "platforms": row.platforms,
                    "applied_at": row.applied_at,
                })
            })
            .collect::<Vec<_>>(),
        "resolved": {
            "resource_count": payload.resolved.0,
            "resource_summary": payload.resolved.1,
            "plugin_pins": payload
                .pins
                .iter()
                .map(|pin| {
                    let mut row = json!({
                        "ref": pin.reference,
                        "version_constraint": pin.constraint,
                        "status": pin.status,
                    });
                    if let Some(message) = &pin.message {
                        row["message"] = json!(message);
                    }
                    row
                })
                .collect::<Vec<_>>(),
            "environment_vars": payload.environment_vars,
            "environment_secrets": payload.environment_secrets,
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
    });
    if let Some(warning) = &profile.warning {
        out["profile"]["warning"] = json!(warning);
    }
    if let Some(lock) = &payload.lock {
        out["lock"] = serde_json::to_value(lock).ok()?;
    }
    out["updates"] = json!({
        "count": payload.updates.count,
        "major_count": payload.updates.major_count,
        "items": payload.updates.items,
    });
    if let Some((_, snapshots)) = &payload.project {
        out["applied_plugins_count"] = json!(payload.applied.len());
        out["snapshots"] = json!(snapshots);
    }
    Some(print_json(&out))
}

/// `status --check` of a tracked project.
fn check_tracked(payload: &Payload, json_out: bool) -> Option<Printed> {
    let (drift, _) = payload.project.as_ref()?;
    let lock = payload.lock.as_ref();
    let lock_drift = lock.filter(|l| l.drift);
    let has_drift = !drift.changes.is_empty() || lock_drift.is_some();
    if json_out {
        let mut report = drift.to_value(has_drift);
        if let Some(lock) = lock {
            report["lock"] = serde_json::to_value(lock).ok()?;
        }
        let mut out = print_json(&report);
        out.code = u8::from(has_drift);
        return Some(out);
    }
    let mut out = Printed::styled();
    if !has_drift {
        match drift.snapshot {
            None => {
                out.info("No snapshots found. Drift detection requires a prior apply or mirror.")
            }
            Some(_) => out.success("No drift detected since last snapshot."),
        }
        return Some(out);
    }
    // `fail`, once or twice: plain text on stderr.
    let mut lines = Vec::new();
    if let (Some((id, _)), false) = (&drift.snapshot, drift.changes.is_empty()) {
        lines.push(format!(
            "Drift detected: {} since snapshot {id}",
            count(drift.changes.len(), "change")
        ));
    }
    if let Some(lock) = lock_drift {
        lines.push(format!(
            "Lock drift detected for root {} ({}).",
            visible(&lock.root),
            count(lock.changes.len(), "version change")
        ));
    }
    for line in lines {
        out.stderr
            .push_str(&format!("{}\n", crate::ensure_error_prefix(&line)));
    }
    out.code = 1;
    out.themed = false;
    Some(out)
}

/// `status [path]`. A run not answered refuses a plugin source that leads out of its folder.
pub(super) fn status(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let arg = call.args.first().and_then(Value::as_str).unwrap_or(".");
    answer(call, ctx).or_else(|| super::scan::source_refusal(ctx, arg))
}

fn answer(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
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
    let check = call.opts().get("check").is_some_and(emit_rs::js::truthy);
    let json_out = matches!(format, Format::Json);
    // Special characters end the run with an error, whatever holds below (ADR-023).
    let held =
        || refusal(&root, json_out).or_else(|| (!json_out).then(|| hostile_names(ctx)).flatten());
    if !ctx.answers(!json_out && uncolored()) {
        return held();
    }
    library(ctx, |db| {
        let model = model_ctx(db, &env);
        let tracked = find_project_for_root(&model, &identity)?.ok()?;
        if check {
            if let Some(project) = &tracked {
                let payload = match payload(&model, &env, &root, &identity, Some(project))? {
                    Ok(payload) => payload,
                    Err(printed) => return Some(printed),
                };
                return check_tracked(&payload, json_out);
            }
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
        let project = match tracked {
            Some(project) => Some(project),
            None => get_project_by_local_path(&model, &cwd, &root).ok()?,
        };
        let payload = match payload(&model, &env, &root, &identity, project.as_ref())? {
            Ok(payload) => payload,
            Err(printed) => return Some(printed),
        };
        if json_out {
            json(&payload)
        } else {
            human(&payload, &Clock::now(host)?)
        }
    })
    .or_else(held)
}
