//! The apply writes (`src/services/applier.ts`): the path check (`assertMaterializedPathIsSafe`),
//! the "already on disk" checks (`semanticallyMatchesExisting`, with
//! `fileContentsEquivalentForDrift` from `file-contents-drift.ts`), the conflict plan
//! (`planMaterializationConflicts`, `planMaterialization`, `planMaterializationAcrossHarnesses`),
//! `materializeFiles` (with `writeSerializedFile`, the Cursor local plugin prune and the legacy
//! emit repair it runs first) and the removals (`removeGlobalMaterializedFiles`,
//! `removeStaleProjectDeployedFiles`).
//!
//! `materializeFiles` decides everything that can hold before it writes anything. Held (an error
//! with `HELD_PREFIX`, nothing written):
//! - a planned path that leaves the root, when the plan did not check it already (the original
//!   throws there after the prune, the repair and the files before it are written);
//! - a path the Cursor local plugin prune or the legacy emit repair would remove or rewrite whose
//!   folders lead out of the root, or (for a rewrite) that is itself a link out of the root, or
//!   whose path climbs out with `..`. The original resolves those paths as they are
//!   (`applier.ts` `pruneCursorLocalPlugins`, `legacy-emit-repair.ts` `repairLegacyHarnessEmits`).
//!
//! A file system error while writing is thrown as the original throws it, after the writes before
//! it, as in the original; an error whose Node wording this port does not know is held instead.

use crate::HELD_PREFIX;
use crate::applier::ApplyResult;
use crate::js::{JsResult, basename, dirname, resolve};
use crate::legacy_emit_repair::{
    LegacyEmitRepairPlan, execute_legacy_emit_repair, plan_legacy_emit_repair,
};
use crate::support::node_fs_error;
use apm_rs::path_containment::has_parent_traversal_segment;
use config_edit_rs::{parse_toml, toml_date};
use fs_layer_rs::claude_enabled_keys::{
    forget_missing_enabled_keys, is_claude_settings_path, record_added_enabled_keys,
};
use fs_layer_rs::claude_marketplaces::{
    forget_missing_settings_marketplaces, record_added_settings_marketplaces,
};
use fs_layer_rs::host_plugin_views::{
    WrittenHash, host_plugin_view_written_hash, is_in_host_plugin_view_created_by_harness_tap,
    record_host_plugin_view_write,
};
use fs_layer_rs::js_bytes::{from_base64, utf8_lossy};
use fs_layer_rs::merged_host_config::is_mergeable_host_config_path;
use fs_layer_rs::safe_removal::{
    Ownership, SafeFileRemovalOptions, SafeFileRemovalResult, SafeRemovalSkip, SkipReason,
    backup_and_rewrite_file, backup_file_for_removal, classify_managed_path_ownership,
    execute_safe_file_removals, has_current_harness_tap_materialization,
    has_harness_tap_materialization, hash_file_or_link, hash_on_disk_file,
    is_harness_tap_owned_path, leaf_link_leaves_root,
};
use host_plugins_rs::cursor_local::{
    CURSOR_LOCAL_PLUGIN_SCHEMA, CURSOR_LOCAL_PLUGIN_SIDECAR, CURSOR_LOCAL_PLUGINS_RELATIVE_ROOT,
    read_cursor_local_plugin_sidecar,
};
use host_plugins_rs::js as hp_js;
use js_json_rs::JsonValue;
use models_rs::Ctx;
use models_rs::imported_snapshot::find_imported_snapshot_owners_by_file;
use models_rs::preexisting_path::record_preexisting_path;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::OnceLock;

fn held(message: impl AsRef<str>) -> String {
    format!("{HELD_PREFIX}{}", message.as_ref())
}

fn text<'v>(file: &'v Value, key: &str) -> &'v str {
    file.get(key).and_then(Value::as_str).unwrap_or_default()
}

pub(crate) fn path_of(file: &Value) -> &str {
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
    /// The lines the call printed to stderr (`warning: ...`), in order, kept when it fails.
    pub stderr: Vec<String>,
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
/// `None`: a text nests too deep to read.
fn json_contents_equivalent(left: &str, right: &str) -> Option<bool> {
    let parse = |text: &str| js_json_rs::parse_bounded(&surrogates_as_private_use(text));
    Some(match (parse(left)?, parse(right)?) {
        (Ok(l), Ok(r)) => js_equal(&l, &r),
        _ => false,
    })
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

/// `mcpConfigContentsEquivalent`, each text read as `JSON.parse` reads it. `None`: a text nests
/// too deep to read.
fn mcp_contents_equivalent(left: &str, right: &str) -> Option<bool> {
    let canonical = |text: &str| {
        js_json_rs::parse_bounded(&surrogates_as_private_use(text))
            .map(|parsed| parsed.ok().map(|parsed| finite_value(&parsed).to_string()))
    };
    Some(match (canonical(left)?, canonical(right)?) {
        (Some(l), Some(r)) => {
            serializer_services_rs::mcp_config_bridge::mcp_config_contents_equivalent(&l, &r)
        }
        _ => false,
    })
}

fn ends_with_ignore_case(path: &str, suffix: &str) -> bool {
    path.len() >= suffix.len()
        && path
            .get(path.len() - suffix.len()..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix))
}

/// `fileContentsEquivalentForDrift`. `None`: a JSON text nests too deep to read.
pub fn file_contents_equivalent_for_drift(
    path: &str,
    current: &str,
    expected: &str,
) -> Option<bool> {
    Some(
        current == expected
            || normalize_line_endings_and_trailing_newlines(current)
                == normalize_line_endings_and_trailing_newlines(expected)
            || ((ends_with_ignore_case(path, ".json") || ends_with_ignore_case(path, ".jsonc"))
                && json_contents_equivalent(current, expected)?)
            || (ends_with_ignore_case(path, ".toml")
                && toml_contents_equivalent(current, expected))
            || (is_mcp_config_managed_path(path) && mcp_contents_equivalent(current, expected)?),
    )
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

/// `INSTRUCTION_FILE_BASENAMES`.
const INSTRUCTION_FILE_BASENAMES: [&str; 13] = [
    "claude.md",
    "agents.md",
    "agents.local.md",
    "agent.md",
    "gemini.md",
    "amazonq.md",
    "conventions.md",
    "jules.md",
    ".windsurfrules",
    ".cursorrules",
    ".goosehints",
    ".rules",
    "copilot-instructions.md",
];

/// `isSourceBoundCommitPath(path)`: a file that can hold several resources (a harness's shared
/// config, an instruction file, a plugin registry), committed as a whole.
pub fn is_source_bound_commit_path(path: &str) -> bool {
    static AGGREGATES: OnceLock<Vec<String>> = OnceLock::new();
    static INSTRUCTIONS: OnceLock<Vec<String>> = OnceLock::new();
    let aggregates = AGGREGATES.get_or_init(|| {
        collect_registry_file_paths(|p| {
            let alternates = p.path_alternates.and_then(|a| a.settings);
            [p.mcp, p.settings, p.hooks, p.permissions]
                .into_iter()
                .chain(alternates.unwrap_or_default().iter().map(|raw| Some(*raw)))
                .collect()
        })
    });
    let instructions = INSTRUCTIONS.get_or_init(|| {
        collect_registry_file_paths(|p| vec![p.instructions, p.legacy_instructions])
    });
    let normalized = normalize_managed_path(path).to_lowercase();
    let base = normalized.rsplit('/').next().unwrap_or_default();
    is_mcp_config_managed_path(path)
        || is_mergeable_host_config_path(path)
        || path_matches_known_file(path, aggregates)
        || path_matches_known_file(path, instructions)
        || INSTRUCTION_FILE_BASENAMES.contains(&base)
        || is_plugin_registry_managed_path(path)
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

/// `semanticallyMatchesExisting`: the same bytes, or contents drift treats as the same. Holds
/// on JSON nested too deep to read.
pub fn semantically_matches_existing(full_path: &str, file: &Value) -> JsResult<bool> {
    if !Path::new(full_path).exists() {
        return Ok(false);
    }
    let Ok(bytes) = fs::read(full_path) else {
        return Ok(false);
    };
    if bytes == serialized_file_bytes(file) {
        return Ok(true);
    }
    file_contents_equivalent_for_drift(path_of(file), &utf8_lossy(&bytes), text(file, "content"))
        .ok_or_else(|| {
            held(format!(
                "would compare {full_path}, nested too deep to read"
            ))
        })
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
        if !Path::new(&full_path).exists() || semantically_matches_existing(&full_path, file)? {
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
        let mut repeat = false;
        for other in kept.get(path).into_iter().flatten() {
            repeat = encoding(other) == encoding(file)
                && if is_base64(file) {
                    text(other, "content") == text(file, "content")
                } else {
                    file_contents_equivalent_for_drift(
                        path,
                        text(other, "content"),
                        text(file, "content"),
                    )
                    .ok_or_else(|| held(format!("would compare {path}, nested too deep to read")))?
                };
            if repeat {
                break;
            }
        }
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
        return write_planned_files(ctx, files, root_path, plan, &mut options.stderr);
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
            semantically_matches_existing(&full_path, file)?
        } else {
            (Path::new(&full_path).exists()
                && !is_harness_tap_owned_path(ctx, root_path, path)
                && !holds_harness_tap_host_view_bytes(ctx, &full_path))
                || semantically_matches_existing(&full_path, file)?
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

/// An error from `fs-layer-rs` as the original throws it (`Error: ...`), or held when this port
/// does not know Node's wording for it.
pub(crate) fn layer_error(message: String) -> String {
    const KNOWN: [&str; 16] = [
        "ENOENT:",
        "EACCES:",
        "EPERM:",
        "EEXIST:",
        "ENOTDIR:",
        "EISDIR:",
        "ELOOP:",
        "ENAMETOOLONG:",
        "ENOTEMPTY:",
        "EXDEV:",
        "EBUSY:",
        "EINVAL:",
        "EMFILE:",
        "ENOSPC:",
        "EROFS:",
        "Refusing ",
    ];
    if message.starts_with(HELD_PREFIX) {
        message
    } else if KNOWN.iter().any(|k| message.starts_with(k)) {
        format!("Error: {message}")
    } else {
        held(format!("a write failed ({message})"))
    }
}

/// `readFileSync(path)`, failing as Node does.
fn read_bytes(path: &str) -> JsResult<Vec<u8>> {
    fs::read(path).map_err(|e| {
        let syscall = if e.raw_os_error() == Some(21) {
            "read"
        } else {
            "open"
        };
        node_fs_error(&e, syscall, path)
    })
}

/// `file.mode & 0o777` when the mode is a number.
fn file_mode(file: &Value) -> Option<u32> {
    let mode = file.get("mode")?.as_f64()?;
    let int32 = if mode.is_finite() {
        mode.trunc().rem_euclid(4_294_967_296.0) as u64
    } else {
        0
    };
    Some((int32 & 0o777) as u32)
}

/// `CLAUDE_INSTALLED_PLUGINS_PATH`.
fn is_claude_installed_plugins_path(path: &str) -> bool {
    const FILE: &str = ".claude/plugins/installed_plugins.json";
    path == FILE || path.ends_with(&format!("/{FILE}"))
}

/// `writeSerializedFile`.
pub(crate) fn write_serialized_file(
    ctx: &Ctx,
    root_path: &str,
    full_path: &str,
    file: &Value,
) -> JsResult<()> {
    let path = path_of(file);
    let bytes = serialized_file_bytes(file);
    let exists = Path::new(full_path).exists();
    // Claude Code's plugin registry is shared with Claude itself: back it up before it is
    // rewritten.
    if is_claude_installed_plugins_path(path) && exists {
        return backup_and_rewrite_file(
            ctx,
            root_path,
            path,
            Some(&bytes),
            &ctx.ids.ulid(),
            None,
            file_mode(file),
        )
        .map_err(layer_error);
    }
    let dir = dirname(full_path);
    fs::create_dir_all(&dir).map_err(|e| node_fs_error(&e, "mkdir", &dir))?;
    // `backUpSharedConfigBeforeRewrite`: a config shared with the user and other tools is backed
    // up before an apply changes it.
    if is_mergeable_host_config_path(path) && exists && read_bytes(full_path)? != bytes {
        backup_file_for_removal(ctx, root_path, path, &ctx.ids.ulid(), None)
            .map_err(layer_error)?;
    }
    let settings = is_claude_settings_path(path);
    let before = if settings && exists {
        Some(utf8_lossy(&read_bytes(full_path)?))
    } else {
        None
    };
    fs::write(full_path, &bytes).map_err(|e| node_fs_error(&e, "open", full_path))?;
    if let Some(mode) = file_mode(file) {
        // Some file systems do not support chmod.
        let _ = fs::set_permissions(full_path, fs::Permissions::from_mode(mode));
    }
    if settings {
        let content = text(file, "content");
        // The enabledPlugins keys (and extraKnownMarketplaces entries) this write added are
        // HarnessTap's to take out again.
        record_added_enabled_keys(ctx, full_path, before.as_deref(), content);
        forget_missing_enabled_keys(ctx, full_path, None);
        record_added_settings_marketplaces(ctx, full_path, before.as_deref(), content);
        forget_missing_settings_marketplaces(ctx, full_path, None);
    }
    Ok(())
}

/// `noteHostPluginViewWrite`: keep a host plugin folder's record in step with what an apply
/// writes into it.
fn note_host_plugin_view_write(ctx: &Ctx, full_path: &str) {
    if !full_path.contains("/plugins/cache/")
        || host_plugin_view_written_hash(ctx, full_path) == WrittenHash::Unknown
    {
        return;
    }
    if let Some(hash) = hash_file_or_link(full_path) {
        record_host_plugin_view_write(ctx, full_path, &hash);
    }
}

/// A path a cleanup before the writes would remove or rewrite: held when it leaves the root
/// (through `..`, or a folder that links out), or for a rewrite when it is a link out of the root.
/// Where a write to `full_path` lands: the link chain followed to its end, each link read from
/// the real folder it is in, the last path's folder resolved. `None` when that cannot be told (a
/// loop, an unreadable link, a missing folder).
fn write_target(full_path: &str) -> Option<String> {
    let real = |p: &str| {
        fs::canonicalize(p)
            .ok()
            .map(|r| r.to_string_lossy().into_owned())
    };
    let mut path = full_path.to_owned();
    for _ in 0..40 {
        let Ok(meta) = fs::symlink_metadata(&path) else {
            // The chain ends where nothing is: the write creates the file in that folder.
            return Some(format!("{}/{}", real(&dirname(&path))?, basename(&path)));
        };
        if !meta.file_type().is_symlink() {
            return real(&path);
        }
        let link = fs::read_link(&path).ok()?;
        path = resolve(&[&real(&dirname(&path))?, &link.to_string_lossy()]);
    }
    None
}

/// A leaf link a write would follow out of the root although `leafLinkLeavesRoot` lets it
/// through: a dangling link judged by where its text points (`safe-file-removal.ts:176`), whose
/// real target is reached through a folder link or another link that leaves the root. The
/// original's `writeFileSync` and `chmodSync` then write outside the root.
pub(crate) fn link_write_escapes(root_path: &str, full_path: &str) -> bool {
    if !fs::symlink_metadata(full_path).is_ok_and(|m| m.file_type().is_symlink())
        || leaf_link_leaves_root(root_path, full_path)
    {
        return false;
    }
    let Ok(root) = fs::canonicalize(root_path) else {
        return true;
    };
    let root = root.to_string_lossy();
    write_target(full_path).is_none_or(|t| !inside(&t, &root))
}

fn guard_cleanup_path(root_path: &str, path: &str, rewrite: bool, what: &str) -> JsResult<()> {
    let full_path = assert_materialized_path_is_safe(root_path, path).map_err(|e| {
        held(format!(
            "{what} would {} {path}, which leaves the root ({e}); the original goes through",
            if rewrite { "rewrite" } else { "remove" }
        ))
    })?;
    if rewrite
        && (leaf_link_leaves_root(root_path, &full_path)
            || link_write_escapes(root_path, &full_path))
    {
        return Err(held(format!(
            "{what} would rewrite {path}, a link out of the root; the original writes through it"
        )));
    }
    Ok(())
}

/// Whether the file is one `serde_json` refuses and `JSON.parse` reads (a lone surrogate, a number
/// past `f64`, nesting past 128).
fn only_json_parse_reads(full_path: &str) -> bool {
    let Ok(bytes) = fs::read(full_path) else {
        return false;
    };
    js_json_rs::only_json_parse_reads(&utf8_lossy(&bytes))
}

/// Whether `files` writes a Claude settings file under `root_path` that only `JSON.parse` reads:
/// the enabled keys and marketplaces recorded after the write would read it as empty and count
/// the user's own as ours. The caller holds before it writes anything.
pub fn claude_settings_only_json_parse_reads(root_path: &str, files: &[Value]) -> bool {
    files
        .iter()
        .any(|file| only_json_parse_reads_settings(root_path, path_of(file)))
}

/// [`claude_settings_only_json_parse_reads`] for one path.
pub(crate) fn only_json_parse_reads_settings(root_path: &str, path: &str) -> bool {
    is_claude_settings_path(path) && only_json_parse_reads(&resolve(&[root_path, path]))
}

/// `warnKeptOutsideLink`, as it reaches stderr.
pub(crate) fn kept_outside_link(path: &str) -> String {
    format!(
        "warning: Kept {path}: it is your link to a file outside your home, and HarnessTap never writes through it."
    )
}

/// `materializeFiles` past a cancelled plan and a dry run: the Cursor local plugin prune, the
/// legacy emit repair, then each file written unless skipped, a link out of the root, someone
/// else's file, or already on disk.
fn write_planned_files(
    ctx: &Ctx,
    files: &[Value],
    root_path: &str,
    plan: Plan,
    stderr: &mut Vec<String>,
) -> JsResult<MaterializationResult> {
    // Everything that can hold, before anything is written.
    let CheckedWrites {
        full_paths,
        undesired,
        repair,
    } = check_planned_files(ctx, files, root_path, &plan)?;

    // The writes start here. Handing back now would have the original run over a half-written
    // root, so a failure this port cannot word as Node does stays a failure.
    write_checked_files(
        ctx, files, root_path, plan, full_paths, &undesired, repair, stderr,
    )
    .map_err(|e| match e.strip_prefix(HELD_PREFIX) {
        Some(message) => format!("Error: {message}"),
        None => e,
    })
}

/// What [`write_planned_files`] settles before its first write.
struct CheckedWrites {
    full_paths: Vec<Option<String>>,
    undesired: Vec<String>,
    repair: Result<LegacyEmitRepairPlan, String>,
}

/// Every hold of a `materializeFiles` that replaces, for a caller that writes something of its
/// own before it. Nothing is written.
pub fn check_materialize_files(ctx: &Ctx, files: &[Value], root_path: &str) -> JsResult<()> {
    let plan = plan_materialization(ctx, files, root_path, &mut MaterializeOptions::default())?;
    check_planned_files(ctx, files, root_path, &plan).map(|_| ())
}

fn check_planned_files(
    ctx: &Ctx,
    files: &[Value],
    root_path: &str,
    plan: &Plan,
) -> JsResult<CheckedWrites> {
    let mut full_paths = Vec::with_capacity(files.len());
    for file in files {
        let path = path_of(file);
        if plan.decision(path) == Some(Resolution::Skip) {
            full_paths.push(None);
            continue;
        }
        let full_path = assert_materialized_path_is_safe(root_path, path).map_err(|e| {
            held(format!(
                "materializeFiles would stop at {path} ({e}) after the cleanups and the writes before it"
            ))
        })?;
        if link_write_escapes(root_path, &full_path) {
            return Err(held(format!(
                "materializeFiles would write {path} through a link whose target is outside the root; the original follows it"
            )));
        }
        // The comparison below, after writes, holds here instead.
        semantically_matches_existing(&full_path, file)?;
        // A backstop: callers check [`claude_settings_only_json_parse_reads`] before any write.
        if is_claude_settings_path(path) && only_json_parse_reads(&full_path) {
            return Err(held(format!(
                "materializeFiles would record the keys of {path}, which only JSON.parse reads"
            )));
        }
        full_paths.push(Some(full_path));
    }
    let undesired = prune_managed_cursor_local_plugins(root_path, files);
    for path in &undesired {
        guard_cleanup_path(root_path, path, false, "The Cursor local plugin prune")?;
    }
    let desired: Vec<&str> = files.iter().map(path_of).collect();
    let repair = plan_legacy_emit_repair(ctx, root_path, &desired, &mut |path, rewrite| {
        guard_cleanup_path(root_path, path, rewrite, "The legacy emit repair")
    });
    if let Err(e) = &repair
        && e.starts_with(HELD_PREFIX)
    {
        return Err(e.clone());
    }

    Ok(CheckedWrites {
        full_paths,
        undesired,
        repair,
    })
}

/// The writes of [`write_planned_files`], every check behind them.
#[allow(clippy::too_many_arguments)]
fn write_checked_files(
    ctx: &Ctx,
    files: &[Value],
    root_path: &str,
    plan: Plan,
    full_paths: Vec<Option<String>>,
    undesired: &[String],
    repair: Result<LegacyEmitRepairPlan, String>,
    stderr: &mut Vec<String>,
) -> JsResult<MaterializationResult> {
    let prune = execute_safe_file_removals(
        ctx,
        root_path,
        undesired,
        &SafeFileRemovalOptions::default(),
    )
    .map_err(layer_error)?;
    stderr.extend(prune.warnings.iter().map(|w| format!("warning: {w}")));
    let repaired = execute_legacy_emit_repair(ctx, root_path, repair.map_err(layer_error)?)
        .map_err(layer_error)?;
    stderr.extend(repaired.warnings.iter().map(|w| format!("warning: {w}")));

    let mut written = Vec::new();
    let mut skipped = Vec::new();
    let mut adopted = Vec::new();
    let mut unchanged = Vec::new();
    for (file, full_path) in files.iter().zip(full_paths) {
        let path = path_of(file);
        let Some(full_path) = full_path else {
            skipped.push(path.to_owned());
            continue;
        };
        if leaf_link_leaves_root(root_path, &full_path) {
            stderr.push(kept_outside_link(path));
            skipped.push(path.to_owned());
            continue;
        }
        // A host plugin folder a HarnessTap install created holds HarnessTap's bytes: never
        // record them as preexisting. Anything else in it is the user's and never adopted.
        let exists = Path::new(&full_path).exists();
        let ht_view_bytes = exists && holds_harness_tap_host_view_bytes(ctx, &full_path);
        if exists && !is_harness_tap_owned_path(ctx, root_path, path) && !ht_view_bytes {
            if !has_harness_tap_materialization(ctx, root_path, path) {
                let hash = hash_on_disk_file(&full_path).unwrap_or_default();
                record_preexisting_path(ctx, root_path, path, Some(&hash)).map_err(layer_error)?;
            }
            if !should_preserve_unowned_file(path) {
                skipped.push(path.to_owned());
                continue;
            }
        }
        if semantically_matches_existing(&full_path, file)? {
            if ht_view_bytes && !has_current_harness_tap_materialization(ctx, root_path, path) {
                adopted.push(path.to_owned());
            }
            unchanged.push(path.to_owned());
            skipped.push(path.to_owned());
            continue;
        }
        write_serialized_file(ctx, root_path, &full_path, file)?;
        written.push(path.to_owned());
        note_host_plugin_view_write(ctx, &full_path);
    }
    Ok(MaterializationResult {
        cancelled: false,
        written_files: written,
        skipped_files: skipped,
        adopted_files: Some(adopted),
        unchanged_files: Some(unchanged),
        conflicts: plan.conflicts,
    })
}

// ---- plugins/cursor-local-plugin.ts ----
/// `originRefFromSidecarContent`.
fn origin_ref_from_sidecar_content(content: &str) -> Option<String> {
    let parsed: Value = serde_json::from_str(content).ok()?;
    if parsed.get("schema").and_then(Value::as_str) != Some(CURSOR_LOCAL_PLUGIN_SCHEMA) {
        return None;
    }
    parsed
        .get("origin_ref")
        .and_then(Value::as_str)
        .filter(|r| r.contains('@'))
        .map(str::to_owned)
}

/// `findCursorLocalPluginDirectory`, as the folder's name under the local plugins root.
fn find_cursor_local_plugin_folder(home_root: &str, origin_ref: &str) -> Option<String> {
    let root = hp_js::join(&[home_root, CURSOR_LOCAL_PLUGINS_RELATIVE_ROOT]);
    if !hp_js::exists(&root) {
        return None;
    }
    hp_js::read_dir(&root).ok()?.into_iter().find_map(|entry| {
        (entry.is_dir
            && !entry.name.starts_with('.')
            && read_cursor_local_plugin_sidecar(&hp_js::join(&[&root, &entry.name])).as_deref()
                == Some(origin_ref))
        .then_some(entry.name)
    })
}

/// `cursorLocalPluginFolderFromRelative`.
pub(crate) fn folder_from_relative(path: &str) -> Option<String> {
    let normalized = path.replace('\\', "/");
    let rest = normalized.strip_prefix(&format!("{CURSOR_LOCAL_PLUGINS_RELATIVE_ROOT}/"))?;
    let folder = rest.split('/').next().unwrap_or_default();
    (!folder.is_empty()).then(|| folder.to_owned())
}

/// `collectUndesiredFiles`: files (not links) under the folder that are not desired.
fn collect_undesired_files(
    absolute_dir: &str,
    relative_dir: &str,
    desired: &[String],
    undesired: &mut Vec<String>,
) {
    let Ok(entries) = hp_js::read_dir(absolute_dir) else {
        return;
    };
    for entry in entries {
        let absolute = hp_js::join(&[absolute_dir, &entry.name]);
        let relative_path = format!("{relative_dir}/{}", entry.name);
        if entry.is_dir {
            collect_undesired_files(&absolute, &relative_path, desired, undesired);
            continue;
        }
        if !entry.is_file || desired.contains(&relative_path) {
            continue;
        }
        undesired.push(relative_path);
    }
}

/// `pruneManagedCursorLocalPlugins`: paths under a HarnessTap Cursor local plugin (one whose
/// sidecar this apply writes) that the apply no longer emits, including those left in the
/// plugin's previous folder. `files` are `SerializedFile` objects (`path`, `content`).
pub fn prune_managed_cursor_local_plugins(root_path: &str, files: &[Value]) -> Vec<String> {
    let path_of = |f: &Value| {
        f.get("path")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .replace('\\', "/")
    };
    let mut undesired = Vec::new();
    let mut desired_by_folder: Vec<(String, Vec<String>)> = Vec::new();
    for file in files {
        let path = path_of(file);
        let Some(folder) = folder_from_relative(&path) else {
            continue;
        };
        match desired_by_folder.iter_mut().find(|(f, _)| *f == folder) {
            Some((_, desired)) => desired.push(path),
            None => desired_by_folder.push((folder, vec![path])),
        }
    }
    for (folder, desired) in &desired_by_folder {
        let sidecar_path =
            format!("{CURSOR_LOCAL_PLUGINS_RELATIVE_ROOT}/{folder}/{CURSOR_LOCAL_PLUGIN_SIDECAR}");
        if !desired.contains(&sidecar_path) {
            continue;
        }
        let origin_ref = files
            .iter()
            .find(|f| path_of(f) == sidecar_path)
            .and_then(|f| f.get("content").and_then(Value::as_str))
            .and_then(origin_ref_from_sidecar_content);
        if let Some(origin_ref) = origin_ref
            && let Some(previous) = find_cursor_local_plugin_folder(root_path, &origin_ref)
            && previous != *folder
        {
            collect_undesired_files(
                &hp_js::join(&[root_path, CURSOR_LOCAL_PLUGINS_RELATIVE_ROOT, &previous]),
                &format!("{CURSOR_LOCAL_PLUGINS_RELATIVE_ROOT}/{previous}"),
                &[],
                &mut undesired,
            );
        }
        let absolute_folder = hp_js::join(&[root_path, CURSOR_LOCAL_PLUGINS_RELATIVE_ROOT, folder]);
        if !hp_js::exists(&absolute_folder) {
            continue;
        }
        collect_undesired_files(
            &absolute_folder,
            &format!("{CURSOR_LOCAL_PLUGINS_RELATIVE_ROOT}/{folder}"),
            desired,
            &mut undesired,
        );
    }
    undesired
}

/// `isCursorHostManagedSkillsPath`: Cursor's own `.cursor/skills-cursor` folder and what is in it.
pub fn is_cursor_host_managed_skills_path(path: &str) -> bool {
    const DIR: &str = ".cursor/skills-cursor";
    let path = path.replace('\\', "/");
    let bytes = path.as_bytes();
    path.match_indices(DIR).any(|(at, _)| {
        (at == 0 || bytes[at - 1] == b'/') && matches!(bytes.get(at + DIR.len()), None | Some(b'/'))
    })
}

/// `removeGlobalMaterializedFiles`: the safe removal of the given paths, except Cursor's own
/// skills folder; a path whose folders lead out of the root is never touched, only reported.
pub fn remove_global_materialized_files(
    ctx: &Ctx,
    root_path: &str,
    file_paths: &[String],
    options: &SafeFileRemovalOptions,
) -> JsResult<SafeFileRemovalResult> {
    let mut seen = HashSet::new();
    let mut safe = Vec::new();
    let mut unsafe_skips = Vec::new();
    for path in file_paths {
        if !seen.insert(path.as_str()) || is_cursor_host_managed_skills_path(path) {
            continue;
        }
        if assert_materialized_path_is_safe(root_path, path).is_ok() {
            safe.push(path.clone());
        } else {
            unsafe_skips.push(SafeRemovalSkip {
                path: path.clone(),
                reason: SkipReason::Unmanaged,
                blocked_by: None,
                message: format!(
                    "Skipped removing {path} (a folder above it links outside your home)."
                ),
                forceable: None,
            });
        }
    }
    let mut result =
        execute_safe_file_removals(ctx, root_path, &safe, options).map_err(layer_error)?;
    result
        .warnings
        .extend(unsafe_skips.iter().map(|s| s.message.clone()));
    result.skipped.extend(unsafe_skips);
    Ok(result)
}

/// `removeStaleProjectDeployedFiles`: the paths deployed before that this apply no longer
/// deploys, removed as `removeGlobalMaterializedFiles` removes them.
pub fn remove_stale_project_deployed_files(
    ctx: &Ctx,
    project_root: &str,
    previous_paths: &[String],
    desired_paths: &[String],
    options: &SafeFileRemovalOptions,
) -> JsResult<SafeFileRemovalResult> {
    let normalize = |path: &str| {
        let path = path.replace('\\', "/");
        path.strip_prefix("./").map_or(path.clone(), str::to_owned)
    };
    let desired: HashSet<String> = desired_paths.iter().map(|p| normalize(p)).collect();
    let stale: Vec<String> = previous_paths
        .iter()
        .map(|p| normalize(p))
        .filter(|p| !p.is_empty() && !desired.contains(p))
        .collect();
    remove_global_materialized_files(ctx, project_root, &stale, options)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_host_managed_skills_match_whole_segments() {
        for (path, want) in [
            (".cursor/skills-cursor", true),
            (".cursor/skills-cursor/x/SKILL.md", true),
            ("home/.cursor/skills-cursor/x", true),
            ("home\\.cursor\\skills-cursor\\x", true),
            ("a.cursor/skills-cursor/x", false),
            (".cursor/skills-cursorx/y", false),
            ("x/.cursor/skills", false),
            ("a.cursor/skills-cursor/.cursor/skills-cursor", true),
        ] {
            assert_eq!(is_cursor_host_managed_skills_path(path), want, "{path}");
        }
    }

    #[test]
    fn json_equality_follows_object_is() {
        let eq = |l: &str, r: &str| json_contents_equivalent(l, r).unwrap();
        assert!(!eq("-0", "0"));
        assert!(eq("1.0", "1"));
        assert!(eq(r#"{"a":1,"b":[2]}"#, r#"{"b":[2],"a":1}"#));
        assert!(eq(r#"{"a":1,"a":2}"#, r#"{"a":2}"#));
        assert!(!eq(r#"{"a":1}"#, r#"{"a":1,"b":1}"#));
        assert!(!eq("[1]", "[1,2]"));
        assert!(!eq("x", "x"));
        assert!(eq("[null,true]", "[ null, true ]"));
        assert!(!eq("[true]", "[ false ]"));
        assert!(!eq("[null]", "[ 0 ]"));
        // Lone surrogates compare by code unit, a pair as the character it makes.
        assert!(!eq(r#""\ud800""#, r#""\ud801""#));
        assert!(!eq(r#""\ud800""#, "\"\u{FFFD}\""));
        assert!(eq(r#""\ud800""#, r#""\uD800""#));
        assert!(eq(r#"{"\ud83d\ude00":1}"#, "{\"\u{1F600}\":1}"));
        assert!(!eq(r#""\\ud800""#, r#""\ud800""#));
        let deep = format!("{}1{}", "[".repeat(200_000), "]".repeat(200_000));
        assert_eq!(json_contents_equivalent(&deep, "1"), None);
        assert_eq!(mcp_contents_equivalent("{}", &deep), None);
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
