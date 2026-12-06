//! The planning half of the apply writes (`src/services/applier.ts`): the path check
//! (`assertMaterializedPathIsSafe`), the "already on disk" checks (`semanticallyMatchesExisting`,
//! with `fileContentsEquivalentForDrift` from `file-contents-drift.ts`), the conflict plan
//! (`planMaterializationConflicts`, `planMaterialization`, `planMaterializationAcrossHarnesses`)
//! and `materializeFiles` up to the point where it writes: a cancelled plan and a dry run.
//! Nothing here writes, renames or removes.
//!
//! Held (an error with `HELD_PREFIX`): `materializeFiles` past a cancelled plan or a dry run. The
//! writes (with the Cursor local plugin prune and the legacy emit repair that run before them) are
//! not ported yet.

use crate::HELD_PREFIX;
use crate::applier::ApplyResult;
use crate::js::{JsResult, dirname, resolve};
use crate::support::node_fs_error;
use apm_rs::path_containment::has_parent_traversal_segment;
use config_edit_rs::{parse_toml, toml_date};
use fs_layer_rs::host_plugin_views::{
    WrittenHash, host_plugin_view_written_hash, is_in_host_plugin_view_created_by_harness_tap,
};
use fs_layer_rs::js_bytes::{from_base64, utf8_lossy};
use fs_layer_rs::merged_host_config::is_mergeable_host_config_path;
use fs_layer_rs::safe_removal::{
    Ownership, classify_managed_path_ownership, hash_file_or_link, is_harness_tap_owned_path,
    leaf_link_leaves_root,
};
use js_json_rs::JsonValue;
use models_rs::Ctx;
use models_rs::imported_snapshot::find_imported_snapshot_owners_by_file;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

fn held(message: impl AsRef<str>) -> String {
    format!("{HELD_PREFIX}{}", message.as_ref())
}

fn text<'v>(file: &'v Value, key: &str) -> &'v str {
    file.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn path_of(file: &Value) -> &str {
    text(file, "path")
}

fn is_base64(file: &Value) -> bool {
    text(file, "encoding") == "base64"
}

/// `ConflictPolicy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictPolicy {
    Prompt,
    Replace,
    Skip,
    Cancel,
}

/// `ConflictResolution`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    Replace,
    Skip,
    Cancel,
}

impl Resolution {
    pub fn as_str(self) -> &'static str {
        match self {
            Resolution::Replace => "replace",
            Resolution::Skip => "skip",
            Resolution::Cancel => "cancel",
        }
    }
}

/// `MaterializationConflict`. `owners` are `ImportedSnapshotConflictOwner` objects.
#[derive(Debug, Clone, PartialEq)]
pub struct Conflict {
    pub path: String,
    pub full_path: String,
    pub owners: Vec<Value>,
}

impl Conflict {
    pub fn to_value(&self) -> Value {
        serde_json::json!({ "path": self.path, "fullPath": self.full_path, "owners": self.owners })
    }
}

/// `MaterializationPlan`. `decisions` keeps the `Map`'s insertion order.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub cancelled: bool,
    pub conflicts: Vec<Conflict>,
    pub decisions: Vec<(String, Resolution)>,
}

impl Plan {
    fn decision(&self, path: &str) -> Option<Resolution> {
        self.decisions
            .iter()
            .find(|(p, _)| p == path)
            .map(|(_, d)| *d)
    }
}

/// `MaterializeFilesOptions` (`plan` is passed apart).
#[derive(Default)]
pub struct MaterializeOptions<'a> {
    pub conflict_policy: Option<ConflictPolicy>,
    pub conflict_resolver: Option<&'a mut dyn FnMut(&Conflict) -> Resolution>,
    pub current_snapshot_id: Option<&'a str>,
    pub replace_owned_snapshot_ids: &'a [String],
    pub dry_run: bool,
}

/// `MaterializationResult`; `adopted` and `unchanged` are `None` where the original leaves the
/// field out (a cancelled plan, a dry run).
#[derive(Debug, Clone, PartialEq)]
pub struct MaterializationResult {
    pub cancelled: bool,
    pub written_files: Vec<String>,
    pub skipped_files: Vec<String>,
    pub adopted_files: Option<Vec<String>>,
    pub unchanged_files: Option<Vec<String>>,
    pub conflicts: Vec<Conflict>,
}

impl MaterializationResult {
    pub fn to_value(&self) -> Value {
        let mut o = serde_json::Map::new();
        o.insert("cancelled".into(), self.cancelled.into());
        o.insert("writtenFiles".into(), self.written_files.clone().into());
        o.insert("skippedFiles".into(), self.skipped_files.clone().into());
        if let Some(adopted) = &self.adopted_files {
            o.insert("adoptedFiles".into(), adopted.clone().into());
        }
        if let Some(unchanged) = &self.unchanged_files {
            o.insert("unchangedFiles".into(), unchanged.clone().into());
        }
        o.insert(
            "conflicts".into(),
            Value::Array(self.conflicts.iter().map(Conflict::to_value).collect()),
        );
        Value::Object(o)
    }
}

// ---- file-contents-drift.ts ----

/// `normalizeLineEndingsAndTrailingNewlines`.
pub fn normalize_line_endings_and_trailing_newlines(value: &str) -> String {
    value
        .replace("\r\n", "\n")
        .trim_end_matches('\n')
        .to_owned()
}

/// The text with every UTF-16 surrogate code unit, from a `\u` escape or from a raw astral
/// character, written as its own private-use character (U+F0000 plus its offset from U+D800).
/// JavaScript strings hold lone surrogates and compare by code unit; the parser here would read a
/// lone surrogate as U+FFFD. After this, equal texts stand for equal JavaScript strings.
fn surrogates_as_private_use(text: &str) -> String {
    let unit = |u: u32| char::from_u32(0xF0000 + (u - 0xD800)).unwrap_or('\u{FFFD}');
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            let rest: String = chars.clone().take(5).collect();
            let hex = rest.strip_prefix('u').filter(|h| h.len() == 4);
            match hex.and_then(|h| u32::from_str_radix(h, 16).ok()) {
                Some(u @ 0xD800..=0xDFFF) => {
                    out.push(unit(u));
                    for _ in 0..5 {
                        chars.next();
                    }
                }
                _ => {
                    out.push(c);
                    if let Some(next) = chars.next() {
                        push_units(&mut out, next, unit);
                    }
                }
            }
        } else {
            push_units(&mut out, c, unit);
        }
    }
    out
}

fn push_units(out: &mut String, c: char, unit: impl Fn(u32) -> char) {
    if (c as u32) > 0xFFFF {
        let mut buf = [0u16; 2];
        for u in c.encode_utf16(&mut buf) {
            out.push(unit(u32::from(*u)));
        }
    } else {
        out.push(c);
    }
}

/// `jsonValuesEqual`: `Object.is` for leaves (so `-0` and `0` differ), keys as sets.
fn js_equal(left: &JsonValue, right: &JsonValue) -> bool {
    match (left, right) {
        (JsonValue::Null, JsonValue::Null) => true,
        (JsonValue::Bool(a), JsonValue::Bool(b)) => a == b,
        (JsonValue::String(a), JsonValue::String(b)) => a == b,
        // `JSON.parse` never makes NaN.
        (JsonValue::Number(a), JsonValue::Number(b)) => {
            a == b && (*a != 0.0 || a.is_sign_negative() == b.is_sign_negative())
        }
        (JsonValue::Array(a), JsonValue::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| js_equal(x, y))
        }
        // Parsed objects hold each key once (a repeated key keeps its last value).
        (JsonValue::Object(a), JsonValue::Object(b)) => {
            a.len() == b.len()
                && a.iter().all(|(k, v)| {
                    b.iter()
                        .find(|(bk, _)| bk == k)
                        .is_some_and(|(_, bv)| js_equal(v, bv))
                })
        }
        _ => false,
    }
}

/// `jsonContentsEquivalent`.
fn json_contents_equivalent(left: &str, right: &str) -> bool {
    let parse = |text: &str| js_json_rs::parse(&surrogates_as_private_use(text));
    match (parse(left), parse(right)) {
        (Ok(l), Ok(r)) => js_equal(&l, &r),
        _ => false,
    }
}

/// A smol-toml value after `JSON.stringify` and `JSON.parse`: dates as their ISO text, `-0` as
/// `0` (`nan` and `inf` already read as `null`).
fn toml_as_json(value: &Value) -> JsonValue {
    if let Some(iso) = toml_date(value) {
        return JsonValue::String(iso.to_owned());
    }
    match value {
        Value::Null => JsonValue::Null,
        Value::Bool(b) => JsonValue::Bool(*b),
        Value::Number(n) => JsonValue::Number(n.as_f64().unwrap_or_default() + 0.0),
        Value::String(s) => JsonValue::String(s.clone()),
        Value::Array(items) => JsonValue::Array(items.iter().map(toml_as_json).collect()),
        Value::Object(map) => JsonValue::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), toml_as_json(v)))
                .collect(),
        ),
    }
}

/// `tomlContentsEquivalent`.
fn toml_contents_equivalent(left: &str, right: &str) -> bool {
    match (parse_toml(left), parse_toml(right)) {
        (Ok(l), Ok(r)) => js_equal(
            &toml_as_json(&Value::Object(l)),
            &toml_as_json(&Value::Object(r)),
        ),
        _ => false,
    }
}

/// A parsed value as `serde_json` holds it, a number JSON cannot hold (`1e999`) read as `0`: the
/// MCP comparison keeps strings only and looks at other values through `typeof` and `??`, which a
/// finite number passes as the original's `Infinity` does.
fn finite_value(value: &JsonValue) -> Value {
    match value {
        JsonValue::Null => Value::Null,
        JsonValue::Bool(b) => Value::Bool(*b),
        JsonValue::Number(n) => emit_rs::js::number_value(if n.is_finite() { *n } else { 0.0 }),
        JsonValue::String(s) => Value::String(s.clone()),
        JsonValue::Array(items) => Value::Array(items.iter().map(finite_value).collect()),
        JsonValue::Object(members) => Value::Object(
            members
                .iter()
                .map(|(k, v)| (k.clone(), finite_value(v)))
                .collect(),
        ),
    }
}

/// `mcpConfigContentsEquivalent`, each text read as `JSON.parse` reads it.
fn mcp_contents_equivalent(left: &str, right: &str) -> bool {
    let canonical = |text: &str| {
        js_json_rs::parse(&surrogates_as_private_use(text))
            .ok()
            .map(|parsed| finite_value(&parsed).to_string())
    };
    match (canonical(left), canonical(right)) {
        (Some(l), Some(r)) => {
            serializer_services_rs::mcp_config_bridge::mcp_config_contents_equivalent(&l, &r)
        }
        _ => false,
    }
}

fn ends_with_ignore_case(path: &str, suffix: &str) -> bool {
    path.len() >= suffix.len()
        && path
            .get(path.len() - suffix.len()..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix))
}

/// `fileContentsEquivalentForDrift`.
pub fn file_contents_equivalent_for_drift(path: &str, current: &str, expected: &str) -> bool {
    current == expected
        || normalize_line_endings_and_trailing_newlines(current)
            == normalize_line_endings_and_trailing_newlines(expected)
        || ((ends_with_ignore_case(path, ".json") || ends_with_ignore_case(path, ".jsonc"))
            && json_contents_equivalent(current, expected))
        || (ends_with_ignore_case(path, ".toml") && toml_contents_equivalent(current, expected))
        || (is_mcp_config_managed_path(path) && mcp_contents_equivalent(current, expected))
}

// ---- profile-commit-resource.ts path predicates ----

/// `normalizeManagedPath(path)` (no root).
fn normalize_managed_path(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let normalized = normalized.strip_prefix("~/").unwrap_or(&normalized);
    normalized
        .strip_prefix("./")
        .unwrap_or(normalized)
        .to_owned()
}

/// `collectRegistryFilePaths`: first spelling of each path, compared without case.
fn collect_registry_file_paths(
    pick: impl Fn(&platforms_rs::PlatformPaths) -> Vec<Option<&'static str>>,
) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    for platform in platforms_rs::get_all_platforms() {
        for group in [&platform.project_paths, &platform.global_paths] {
            for raw in pick(group).into_iter().flatten() {
                if raw.is_empty() || raw.ends_with('/') {
                    continue;
                }
                let normalized = normalize_managed_path(raw);
                let stripped = normalized.strip_prefix("~/").unwrap_or(&normalized);
                if seen.insert(stripped.to_lowercase()) {
                    entries.push(stripped.to_owned());
                }
            }
        }
    }
    entries
}

fn registry_mcp_file_paths() -> &'static [String] {
    static PATHS: OnceLock<Vec<String>> = OnceLock::new();
    PATHS.get_or_init(|| collect_registry_file_paths(|p| vec![p.mcp]))
}

fn path_matches_known_file(path: &str, known: &[String]) -> bool {
    let normalized = normalize_managed_path(path);
    let stripped = normalized.strip_prefix("~/").unwrap_or(&normalized);
    known.iter().any(|candidate| candidate == stripped)
}

/// `isMcpConfigManagedPath(path)`.
pub fn is_mcp_config_managed_path(path: &str) -> bool {
    let normalized = normalize_managed_path(path);
    let base = normalized
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_lowercase();
    matches!(
        base.as_str(),
        "mcp.json" | ".mcp.json" | "mcp-config.json" | "mcp_config.json"
    ) || path_matches_known_file(path, registry_mcp_file_paths())
}

/// `isPluginRegistryManagedPath(path)`.
pub fn is_plugin_registry_managed_path(path: &str) -> bool {
    let normalized = normalize_managed_path(path);
    let normalized = normalized.strip_prefix("~/").unwrap_or(&normalized);
    let lower = normalized.to_lowercase();
    let at_segment = |name: &str| lower == name || lower.ends_with(&format!("/{name}"));
    at_segment(".claude/plugins/installed_plugins.json")
        || at_segment(".claude/plugins/known_marketplaces.json")
        || at_segment(".cursor/plugins/installed_plugins.json")
        || at_segment(".cursor/plugins/installed.json")
}

/// `isNativeAgentPluginCachePath` (`native-agent-plugins.ts`).
pub fn is_native_agent_plugin_cache_path(path: &str) -> bool {
    const CACHE: &str = ".harnesstap/cache/native-agent-plugins";
    let posix = path.replace('\\', "/");
    posix == CACHE
        || posix.starts_with(&format!("{CACHE}/"))
        || posix.contains(&format!("/{CACHE}/"))
        || posix.ends_with(&format!("/{CACHE}"))
}

/// `shouldPreserveUnownedFile`.
fn should_preserve_unowned_file(path: &str) -> bool {
    if ends_with_ignore_case(path, ".md") || ends_with_ignore_case(path, ".mdc") {
        return false;
    }
    // `isAggregateConfigManagedPath` is left out: every path it takes is a mergeable host config
    // (its list comes from the same platform paths, which that check also matches by suffix).
    is_mergeable_host_config_path(path) || is_plugin_registry_managed_path(path)
}

// ---- applier.ts ----

fn outside_root(relative_path: &str) -> String {
    format!("Error: Refusing to materialize path outside root: {relative_path}")
}

fn inside(resolved: &str, root: &str) -> bool {
    resolved == root || resolved.starts_with(&format!("{root}/"))
}

fn realpath(path: &str) -> JsResult<String> {
    fs::canonicalize(path)
        .map(|p| p.to_string_lossy().into_owned())
        .map_err(|e| node_fs_error(&e, "realpath", path))
}

/// `assertMaterializedPathIsSafe`: the full path, or the error the original throws when the path
/// or a folder above it leads out of the root. A link at the path itself is not followed.
pub fn assert_materialized_path_is_safe(root_path: &str, relative_path: &str) -> JsResult<String> {
    if relative_path.is_empty()
        || has_parent_traversal_segment(relative_path)
        || relative_path.starts_with('/')
        || relative_path.starts_with('\\')
    {
        return Err(outside_root(relative_path));
    }
    let resolved_root = resolve(&[root_path]);
    let full_path = resolve(&[&resolved_root, relative_path]);
    if !inside(&full_path, &resolved_root) {
        return Err(outside_root(relative_path));
    }
    let real_root = realpath(root_path)?;
    // The original also resolves an existing path that is not itself a link; that resolves
    // inside the root exactly when its folder does, which the probe below checks.
    let mut probe = dirname(&full_path);
    while !Path::new(&probe).exists() {
        let parent = dirname(&probe);
        if parent == probe {
            return Err(outside_root(relative_path));
        }
        probe = parent;
    }
    if !inside(&realpath(&probe)?, &real_root) {
        return Err(format!(
            "Error: Refusing to materialize path outside root via symlink: {relative_path}"
        ));
    }
    Ok(full_path)
}

/// `serializedFileBytes`.
pub fn serialized_file_bytes(file: &Value) -> Vec<u8> {
    let content = text(file, "content");
    if is_base64(file) {
        from_base64(content)
    } else {
        content.as_bytes().to_vec()
    }
}

/// `semanticallyMatchesExisting`: the same bytes, or contents drift treats as the same.
pub fn semantically_matches_existing(full_path: &str, file: &Value) -> bool {
    if !Path::new(full_path).exists() {
        return false;
    }
    let Ok(bytes) = fs::read(full_path) else {
        return false;
    };
    bytes == serialized_file_bytes(file)
        || file_contents_equivalent_for_drift(
            path_of(file),
            &utf8_lossy(&bytes),
            text(file, "content"),
        )
}

/// `holdsHarnessTapHostViewBytes`.
fn holds_harness_tap_host_view_bytes(ctx: &Ctx, full_path: &str) -> bool {
    match host_plugin_view_written_hash(ctx, full_path) {
        WrittenHash::Unknown => is_in_host_plugin_view_created_by_harness_tap(ctx, full_path),
        WrittenHash::NotWritten => false,
        WrittenHash::Hash(written) => Some(written) == hash_file_or_link(full_path),
    }
}

/// `planMaterializationConflicts`.
pub fn plan_materialization_conflicts(
    ctx: &Ctx,
    files: &[Value],
    root_path: &str,
) -> JsResult<Vec<Conflict>> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for file in files {
        *counts.entry(path_of(file)).or_default() += 1;
    }
    let mut seen = HashSet::new();
    let mut conflicts = Vec::new();
    for file in files {
        let path = path_of(file);
        if !seen.insert(path) || is_native_agent_plugin_cache_path(path) {
            continue;
        }
        let full_path = assert_materialized_path_is_safe(root_path, path)?;
        if leaf_link_leaves_root(root_path, &full_path) {
            continue;
        }
        if counts[path] > 1 {
            conflicts.push(Conflict {
                path: path.to_owned(),
                full_path,
                owners: Vec::new(),
            });
            continue;
        }
        if !Path::new(&full_path).exists() || semantically_matches_existing(&full_path, file) {
            continue;
        }
        match classify_managed_path_ownership(ctx, root_path, path) {
            Ownership::Modified => continue,
            Ownership::Owned if is_plugin_registry_managed_path(path) => continue,
            _ => {}
        }
        let owners = find_imported_snapshot_owners_by_file(ctx, path)?
            .into_iter()
            .map(|o| serde_json::to_value(o).unwrap_or_default())
            .collect();
        conflicts.push(Conflict {
            path: path.to_owned(),
            full_path,
            owners,
        });
    }
    Ok(conflicts)
}

/// `isAutoReplaceConflict`.
fn is_auto_replace_conflict(
    conflict: &Conflict,
    snapshot_id: Option<&str>,
    replace_owned: &[String],
) -> bool {
    let allowed: HashSet<&str> = replace_owned
        .iter()
        .map(String::as_str)
        .chain(snapshot_id.filter(|s| !s.is_empty()))
        .collect();
    !allowed.is_empty()
        && !conflict.owners.is_empty()
        && conflict.owners.iter().all(|owner| {
            owner
                .get("snapshot_id")
                .and_then(Value::as_str)
                .is_some_and(|id| allowed.contains(id))
        })
}

/// `planMaterialization`: every conflict settled (replace, skip or cancel) before anything is
/// written. The resolver is asked in order and not past the first cancel.
pub fn plan_materialization(
    ctx: &Ctx,
    files: &[Value],
    root_path: &str,
    options: &mut MaterializeOptions,
) -> JsResult<Plan> {
    let policy = options.conflict_policy.unwrap_or(ConflictPolicy::Replace);
    let conflicts = plan_materialization_conflicts(ctx, files, root_path)?;
    let mut decisions: Vec<(String, Resolution)> = Vec::new();
    let mut set =
        |path: &str, decision: Resolution| match decisions.iter_mut().find(|(p, _)| p == path) {
            Some(slot) => slot.1 = decision,
            None => decisions.push((path.to_owned(), decision)),
        };
    for conflict in &conflicts {
        let decision = match policy {
            ConflictPolicy::Replace => Resolution::Replace,
            ConflictPolicy::Skip => Resolution::Skip,
            ConflictPolicy::Cancel => Resolution::Cancel,
            ConflictPolicy::Prompt => match options.conflict_resolver.as_mut() {
                None if is_auto_replace_conflict(
                    conflict,
                    options.current_snapshot_id,
                    options.replace_owned_snapshot_ids,
                ) =>
                {
                    Resolution::Replace
                }
                None => Resolution::Cancel,
                Some(resolve) => resolve(conflict),
            },
        };
        set(&conflict.path, decision);
        if decision == Resolution::Cancel {
            break;
        }
    }
    Ok(Plan {
        cancelled: decisions.iter().any(|(_, d)| *d == Resolution::Cancel),
        conflicts,
        decisions,
    })
}

/// `planMaterializationAcrossHarnesses`: a file two harnesses emit with the same contents counts
/// once.
pub fn plan_materialization_across_harnesses(
    ctx: &Ctx,
    results: &[ApplyResult],
    root_path: &str,
    options: &mut MaterializeOptions,
) -> JsResult<Plan> {
    let mut kept: HashMap<String, Vec<&Value>> = HashMap::new();
    let mut files = Vec::new();
    for file in results.iter().flat_map(|r| &r.files) {
        let path = path_of(file);
        let encoding = |f: &Value| {
            f.get("encoding")
                .and_then(Value::as_str)
                .unwrap_or("utf8")
                .to_owned()
        };
        let repeat = kept.get(path).into_iter().flatten().any(|other| {
            encoding(other) == encoding(file)
                && if is_base64(file) {
                    text(other, "content") == text(file, "content")
                } else {
                    file_contents_equivalent_for_drift(
                        path,
                        text(other, "content"),
                        text(file, "content"),
                    )
                }
        });
        if repeat {
            continue;
        }
        kept.entry(path.to_owned()).or_default().push(file);
        files.push(file.clone());
    }
    plan_materialization(ctx, &files, root_path, options)
}

/// `materializeFiles` for a cancelled plan (nothing written) and a dry run (what would be written
/// and skipped). A real write is held.
pub fn materialize_files(
    ctx: &Ctx,
    files: &[Value],
    root_path: &str,
    options: &mut MaterializeOptions,
    plan: Option<Plan>,
) -> JsResult<MaterializationResult> {
    let plan = match plan {
        Some(plan) => plan,
        None => plan_materialization(ctx, files, root_path, options)?,
    };
    if plan.cancelled && !options.dry_run {
        return Ok(MaterializationResult {
            cancelled: true,
            written_files: Vec::new(),
            skipped_files: files
                .iter()
                .filter(|f| plan.decision(path_of(f)) == Some(Resolution::Skip))
                .map(|f| path_of(f).to_owned())
                .collect(),
            adopted_files: None,
            unchanged_files: None,
            conflicts: plan.conflicts,
        });
    }
    if !options.dry_run {
        return Err(held(
            "materializeFiles would write files; the writes are not ported yet",
        ));
    }
    let mut preexisting = HashSet::new();
    for file in files {
        let path = path_of(file);
        if plan.decision(path) == Some(Resolution::Skip) {
            continue;
        }
        let full_path = assert_materialized_path_is_safe(root_path, path)?;
        let skipped = if leaf_link_leaves_root(root_path, &full_path) {
            true
        } else if should_preserve_unowned_file(path) {
            semantically_matches_existing(&full_path, file)
        } else {
            (Path::new(&full_path).exists()
                && !is_harness_tap_owned_path(ctx, root_path, path)
                && !holds_harness_tap_host_view_bytes(ctx, &full_path))
                || semantically_matches_existing(&full_path, file)
        };
        if skipped {
            preexisting.insert(path.to_owned());
        }
    }
    let skip = |f: &&Value| {
        plan.decision(path_of(f)) == Some(Resolution::Skip) || preexisting.contains(path_of(f))
    };
    Ok(MaterializationResult {
        cancelled: false,
        written_files: files
            .iter()
            .filter(|f| !skip(f))
            .map(|f| path_of(f).to_owned())
            .collect(),
        skipped_files: files
            .iter()
            .filter(skip)
            .map(|f| path_of(f).to_owned())
            .collect(),
        adopted_files: None,
        unchanged_files: None,
        conflicts: plan.conflicts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_equality_follows_object_is() {
        assert!(!json_contents_equivalent("-0", "0"));
        assert!(json_contents_equivalent("1.0", "1"));
        assert!(json_contents_equivalent(
            r#"{"a":1,"b":[2]}"#,
            r#"{"b":[2],"a":1}"#
        ));
        assert!(json_contents_equivalent(r#"{"a":1,"a":2}"#, r#"{"a":2}"#));
        assert!(!json_contents_equivalent(r#"{"a":1}"#, r#"{"a":1,"b":1}"#));
        assert!(!json_contents_equivalent("[1]", "[1,2]"));
        assert!(!json_contents_equivalent("x", "x"));
        assert!(json_contents_equivalent("[null,true]", "[ null, true ]"));
        assert!(!json_contents_equivalent("[true]", "[ false ]"));
        assert!(!json_contents_equivalent("[null]", "[ 0 ]"));
        // Lone surrogates compare by code unit, a pair as the character it makes.
        assert!(!json_contents_equivalent(r#""\ud800""#, r#""\ud801""#));
        assert!(!json_contents_equivalent(r#""\ud800""#, "\"\u{FFFD}\""));
        assert!(json_contents_equivalent(r#""\ud800""#, r#""\uD800""#));
        assert!(json_contents_equivalent(
            r#"{"\ud83d\ude00":1}"#,
            "{\"\u{1F600}\":1}"
        ));
        assert!(!json_contents_equivalent(r#""\\ud800""#, r#""\ud800""#));
    }

    #[test]
    fn toml_equality_goes_through_json() {
        assert!(toml_contents_equivalent(
            "a = 1\nb = 2\n",
            "b = 2\na = 1.0\n"
        ));
        assert!(toml_contents_equivalent("a = -0.0\n", "a = 0\n"));
        assert!(!toml_contents_equivalent("a = 1\n", "a = 2\n"));
        assert!(!toml_contents_equivalent("= x", "= x"));
    }

    #[test]
    fn path_predicates() {
        assert!(is_plugin_registry_managed_path(
            "~/.claude/plugins/installed_plugins.json"
        ));
        assert!(is_plugin_registry_managed_path(
            "x/.Cursor/Plugins/installed.json"
        ));
        assert!(!is_plugin_registry_managed_path(
            "x.claude/plugins/installed.json"
        ));
        for p in [
            ".claude/plugins/known_marketplaces.json",
            ".cursor/plugins/installed_plugins.json",
            "a/.claude/plugins/installed_plugins.json",
        ] {
            assert!(is_plugin_registry_managed_path(p), "{p}");
            assert!(should_preserve_unowned_file(p), "{p}");
        }
        assert!(is_mcp_config_managed_path("a/MCP_config.json"));
        assert!(!is_mcp_config_managed_path("a/xmcp.json"));
        assert!(is_native_agent_plugin_cache_path(
            "a/.harnesstap/cache/native-agent-plugins"
        ));
        assert!(!should_preserve_unowned_file(".mcp.md"));
    }
}
