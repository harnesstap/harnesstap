//! The scanning half of `src/services/scanner.ts`, with `scanner-ignore.ts`, `scan-dedup.ts`
//! and the read half of `plugin-translation-marker.ts` (`dropPluginTranslatedResources`).
//!
//! It reads only: harness files through each serializer's `scan`/`scanGlobal`, and the
//! plugin pin materialization rows through a read-only query, and a project that is itself a
//! plugin source through `scanPluginSourceForMerge` (`scanProjectWithPluginSource`). The persist
//! step (`persistScanResults` and the rest) is in `scan_persist`.
//!
//! Errors are `${name}: ${message}` like the serializers'; a `HELD_PREFIX` error means the port
//! cannot match the original there and the caller must hand back.

use std::fs;

use db_rs::paths::posix_join;
use harness_rs::scanner::{configured_paths, counts, detect_platforms};
use models_rs::Ctx;
use models_rs::plugin_pin_materialization::matches_plugin_pin_materialization;
use platforms_rs::{PlatformDefinition, PlatformPaths, get_all_platforms};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::HELD_PREFIX;
use crate::js::JsResult;
use crate::platform_serializers::get_platform_serializer;
use crate::plugin_source::scan_plugin_source_for_merge;

/// `SHARED_SCAN_PLATFORM_ID`.
pub const SHARED_SCAN_PLATFORM_ID: &str = "shared";
const SHARED_PROJECT_INSTRUCTION: (&str, &str) = ("AGENTS.md", "agents-instructions");
const SHARED_HOME_AGENTS_MD: &str = "~/.agents/AGENTS.md";
const SHARED_PROJECT_SKILL_ROOT: &str = ".agents/skills/";
pub(crate) const PLUGIN_TRANSLATION_SCHEMA: &str = "urn:harnesstap:plugin-translation:v1";

/// `ScanResult`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ScanResult {
    #[serde(rename = "platformId")]
    pub platform_id: String,
    pub resources: Vec<Value>,
}

/// `HomeScanResult`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HomeScanResult {
    #[serde(rename = "platformId")]
    pub platform_id: String,
    #[serde(rename = "discoveredPaths")]
    pub discovered_paths: Vec<String>,
    pub resources: Vec<Value>,
}

/// `DetectedHomePlatform`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DetectedHomePlatform {
    #[serde(rename = "platformId")]
    pub platform_id: String,
    #[serde(rename = "discoveredPaths")]
    pub discovered_paths: Vec<String>,
}

fn held(message: impl std::fmt::Display) -> String {
    format!("{HELD_PREFIX}scanner {message}")
}

/// `resolveConfiguredPath`.
pub fn resolve_configured_path(root_path: &str, configured_path: &str) -> String {
    posix_join(&[
        root_path,
        configured_path
            .strip_prefix("~/")
            .unwrap_or(configured_path),
    ])
}

/// `existsSync`: follows links, false on any error.
fn exists(path: &str) -> bool {
    fs::metadata(path).is_ok()
}

/// Node's `path.posix.dirname`, its loop as written.
fn dirname(path: &str) -> String {
    let dir = dirname_uncut(path);
    os_rs::keep_root(path, &dir).to_owned()
}

fn dirname_uncut(path: &str) -> String {
    let b = path.as_bytes();
    if b.is_empty() {
        return ".".into();
    }
    let has_root = b[0] == b'/';
    let mut end: Option<usize> = None;
    let mut matched_slash = true;
    for i in (1..b.len()).rev() {
        if b[i] == b'/' {
            if !matched_slash {
                end = Some(i);
                break;
            }
        } else {
            matched_slash = false;
        }
    }
    match end {
        None if has_root => "/".into(),
        None => ".".into(),
        Some(1) if has_root => "//".into(),
        Some(e) => path[..e].to_owned(),
    }
}

/// Node's `path.posix.basename`.
fn basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    trimmed.rsplit('/').next().unwrap_or(trimmed)
}

/// `readFileSync(path, "utf-8")`: invalid UTF-8 decodes to U+FFFD as Node does.
fn read_utf8(path: &str) -> Option<String> {
    fs::read(path)
        .ok()
        .map(|b| String::from_utf8_lossy(&b).into_owned())
}

fn str_field<'a>(resource: &'a Value, key: &str) -> Option<&'a str> {
    resource.get(key).and_then(Value::as_str)
}

/// `resource.source` where the original calls a string method on it.
fn source_str(resource: &Value) -> JsResult<&str> {
    match resource.get("source") {
        Some(Value::String(s)) => Ok(s),
        other => Err(held(format!(
            "would read a resource source that is not a string ({other:?})"
        ))),
    }
}

// ── scanner-ignore.ts ─────────────────────────────────────────────────

/// `ScanIgnoreMatcher`, from `loadScanIgnore`.
pub struct ScanIgnore {
    rules: Vec<(bool, picomatch_rs::Matcher)>,
}

/// `candidatePaths`: the path and each parent until `.` or the root.
fn candidate_paths(source: &str) -> Vec<String> {
    let mut paths = vec![source.to_owned()];
    let mut current_path = source.to_owned();
    let mut current = dirname(&current_path);
    while current != "." && current != current_path {
        paths.push(current.clone());
        current_path = current;
        current = dirname(&current_path);
    }
    paths
}

impl ScanIgnore {
    /// `ignores(source)`: the last rule that matches decides.
    pub fn ignores(&self, source: &str) -> bool {
        let paths = candidate_paths(source);
        let mut ignored = false;
        for (include, matcher) in &self.rules {
            if paths.iter().any(|p| matcher.is_match(p)) {
                ignored = !include;
            }
        }
        ignored
    }
}

/// `loadScanIgnore(projectRoot)`: `.harnesstapignore`, one picomatch glob per line, `#` comments,
/// `!` to include again.
pub fn load_scan_ignore(project_root: &str) -> JsResult<ScanIgnore> {
    let path = posix_join(&[project_root, ".harnesstapignore"]);
    if !exists(&path) {
        return Ok(ScanIgnore { rules: Vec::new() });
    }
    let text = match fs::read(&path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) => {
            let syscall = if e.raw_os_error() == Some(21) {
                "read"
            } else {
                "open"
            };
            return Err(crate::support::node_fs_error(&e, syscall, &path));
        }
    };
    let mut rules = Vec::new();
    for line in text.split('\n') {
        let line = models_rs::js_trim(line.strip_suffix('\r').unwrap_or(line));
        if line.starts_with('#') {
            continue;
        }
        let (include, pattern) = match line.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, line),
        };
        if pattern.is_empty() {
            continue;
        }
        let matcher = picomatch_rs::Matcher::new(pattern)
            .map_err(|e| held(format!("would build the ignore glob {pattern:?} ({e:?})")))?;
        rules.push((include, matcher));
    }
    Ok(ScanIgnore { rules })
}

// ── plugin-translation-marker.ts (read half) ──────────────────────────

/// `markerDirectoryForSource`.
fn marker_directory_for_source(root_path: &str, resource: &Value) -> JsResult<Option<String>> {
    let source = match resource.get("source") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(s)) => models_rs::js_trim(s),
        Some(other) => {
            return Err(held(format!(
                "would trim a source that is not a string ({other})"
            )));
        }
    };
    if source.is_empty() {
        return Ok(None);
    }
    let absolute = resolve_configured_path(root_path, source);
    if resource.get("type").and_then(Value::as_str) == Some("skill") {
        let normalized = source.replace('\\', "/");
        return Ok(Some(if normalized.ends_with("SKILL.md") {
            dirname(&absolute)
        } else {
            absolute
        }));
    }
    Ok(Some(dirname(&absolute)))
}

/// `readPluginTranslationMarker`: the `{type, name}` of each valid entry, or `None`. Holds on
/// a marker nested too deep to read.
fn read_marker_entries(marker_path: &str) -> JsResult<Option<Vec<(String, String)>>> {
    // `existsSync` then `lstatSync().isFile()`: a link is never a file under lstat, so lstat decides
    let is_file = fs::symlink_metadata(marker_path).is_ok_and(|m| m.is_file());
    let Some(text) = is_file.then(|| read_utf8(marker_path)).flatten() else {
        return Ok(None);
    };
    let parsed = js_json_rs::parse_bounded(&text)
        .ok_or_else(|| held(format!("would read {marker_path}, nested too deep")))?;
    Ok(parsed.ok().and_then(|parsed| marker_entries(&parsed)))
}

fn marker_entries(parsed: &js_json_rs::JsonValue) -> Option<Vec<(String, String)>> {
    let js_json_rs::JsonValue::Object(_) = parsed else {
        return None;
    };
    match parsed.get("schema") {
        Some(js_json_rs::JsonValue::String(s)) if s == PLUGIN_TRANSLATION_SCHEMA => {}
        _ => return None,
    }
    let Some(js_json_rs::JsonValue::Array(entries)) = parsed.get("entries") else {
        return None;
    };
    let is_str = |e: &js_json_rs::JsonValue, k: &str| {
        matches!(e.get(k), Some(js_json_rs::JsonValue::String(_)))
    };
    Some(
        entries
            .iter()
            .filter(|e| matches!(e, js_json_rs::JsonValue::Object(_)))
            .filter(|e| {
                ["type", "name", "plugin", "marketplace", "origin_ref"]
                    .iter()
                    .all(|k| is_str(e, k))
            })
            .map(|e| {
                let s = |k: &str| match e.get(k) {
                    Some(js_json_rs::JsonValue::String(s)) => s.clone(),
                    _ => unreachable!("filtered above"),
                };
                (s("type"), s("name"))
            })
            .collect(),
    )
}

/// `isPluginTranslatedResource`.
pub fn is_plugin_translated(ctx: &Ctx, root_path: &str, resource: &Value) -> JsResult<bool> {
    let kind = resource.get("type");
    let name = resource.get("name");
    let (Some(Value::String(kind)), Some(Value::String(name))) = (kind, name) else {
        return Err(held(
            "would match a resource whose type or name is not a string",
        ));
    };
    let source = match resource.get("source") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(other) => {
            return Err(held(format!(
                "would read a source that is not a string ({other})"
            )));
        }
    };
    if matches_plugin_pin_materialization(ctx, root_path, kind, name, source) {
        return Ok(true);
    }
    let Some(marker_dir) = marker_directory_for_source(root_path, resource)? else {
        return Ok(false);
    };
    Ok(
        read_marker_entries(&posix_join(&[&marker_dir, ".harnesstap"]))?
            .is_some_and(|entries| entries.iter().any(|(t, n)| t == kind && n == name)),
    )
}

/// `dropPluginTranslatedResources`: what HarnessTap wrote from a plugin is not imported back.
pub fn drop_plugin_translated_resources(
    ctx: &Ctx,
    root_path: &str,
    resources: Vec<Value>,
) -> JsResult<Vec<Value>> {
    let mut kept = Vec::with_capacity(resources.len());
    for resource in resources {
        if !is_plugin_translated(ctx, root_path, &resource)? {
            kept.push(resource);
        }
    }
    Ok(kept)
}

// ── scan-dedup.ts ─────────────────────────────────────────────────────

/// `dropHarnessSkillsDuplicatingPluginSource`: harness skills a plugin source also imports.
/// `plugin` is the `PluginSourceScanResult[]` as JSON.
pub fn drop_harness_skills_duplicating_plugin_source(
    harness: Vec<ScanResult>,
    plugin: &[Value],
) -> JsResult<Vec<ScanResult>> {
    let normalize = |s: &str| s.strip_prefix("./").unwrap_or(s).to_owned();
    let mut plugin_skill_sources: Vec<String> = Vec::new();
    for entry in plugin {
        for r in entry
            .get("resources")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if str_field(r, "type") == Some("skill") {
                plugin_skill_sources.push(normalize(source_str(r)?));
            }
        }
    }
    if plugin_skill_sources.is_empty() {
        return Ok(harness);
    }
    harness
        .into_iter()
        .map(|result| {
            let mut resources = Vec::with_capacity(result.resources.len());
            for resource in result.resources {
                if str_field(&resource, "type") != Some("skill")
                    || !plugin_skill_sources.contains(&normalize(source_str(&resource)?))
                {
                    resources.push(resource);
                }
            }
            Ok(ScanResult {
                platform_id: result.platform_id,
                resources,
            })
        })
        .collect()
}

// ── Detection ─────────────────────────────────────────────────────────

/// The keys of each platform's `globalPaths` in the registry's own order, then its
/// `pathAlternates` keys: `Object.entries` order decides the order of the discovered paths.
/// Generated from `getAllPlatforms()`; the fixture records the original's order.
const GLOBAL_KEY_ORDER: &[(&str, &[&str], &[&str])] = &[
    (
        "claude-code",
        &[
            "instructions",
            "skills",
            "rules",
            "mcp",
            "agents",
            "commands",
            "settings",
            "plugins",
        ],
        &[],
    ),
    (
        "codex",
        &["instructions", "skills", "settings", "agents", "commands"],
        &[],
    ),
    (
        "cursor",
        &["rules", "skills", "settings", "agents", "hooks", "plugins"],
        &[],
    ),
    ("warp", &["skills"], &[]),
    (
        "opencode",
        &["skills", "agents", "commands", "settings"],
        &["commands", "agents"],
    ),
    ("github-copilot", &["skills", "settings"], &[]),
    (
        "copilot-cli",
        &["skills", "settings", "plugins"],
        &["settings"],
    ),
    ("gemini-cli", &["skills", "settings"], &[]),
    (
        "windsurf",
        &["skills", "rules", "mcp", "settings"],
        &["skills"],
    ),
    ("cline", &["skills", "settings"], &[]),
    ("roo", &["skills", "settings"], &[]),
    ("continue", &["skills"], &[]),
    (
        "goose",
        &["instructions", "skills", "settings", "plugins"],
        &[],
    ),
    ("trae", &["skills"], &[]),
    ("openhands", &["skills", "settings"], &[]),
    ("kiro", &["skills", "settings", "hooks"], &[]),
    ("pi", &[], &[]),
    (
        "antigravity",
        &["instructions", "skills", "commands", "settings"],
        &["commands"],
    ),
    ("amazon-q", &["settings"], &[]),
    ("aider", &["settings"], &[]),
    ("zed", &["instructions", "skills", "settings"], &[]),
    (
        "devin",
        &["instructions", "skills", "rules", "mcp", "settings"],
        &[],
    ),
    ("jules", &["skills"], &[]),
    ("cody", &["settings"], &[]),
    (
        "grok-build",
        &["skills", "agents", "hooks", "commands", "settings"],
        &["skills"],
    ),
    (
        "deepseek-harness",
        &[
            "instructions",
            "skills",
            "hooks",
            "mcp",
            "settings",
            "agents",
            "plugins",
        ],
        &[],
    ),
    ("muse-code", &["settings", "mcp", "skills"], &["settings"]),
    (
        "minimax-code",
        &["settings", "mcp", "skills", "plugins"],
        &["settings"],
    ),
    (
        "hermes-agent",
        &["settings", "mcp", "skills", "plugins"],
        &["settings"],
    ),
    ("amp", &["skills"], &[]),
    ("kilo", &["skills"], &["skills"]),
    ("augment", &["skills"], &[]),
    ("firebender", &["skills"], &[]),
    ("junie", &["skills"], &[]),
    ("zencoder", &["skills"], &[]),
    ("deepagents", &["skills"], &[]),
    ("qwen-code", &["skills"], &[]),
    ("crush", &["skills"], &[]),
    ("droid", &["skills", "settings"], &[]),
    ("codebuddy", &["skills"], &[]),
    ("mux", &["skills"], &[]),
    ("kode", &["skills"], &[]),
    ("command-code", &["skills"], &[]),
    ("cortex", &["skills"], &[]),
    ("neovate", &["skills"], &[]),
];

/// The `globalPaths` keys the order table names; another key reads as unset, so a registry
/// that grows one makes `configured_global_paths` hold.
fn path_field(paths: &PlatformPaths, key: &str) -> Option<&'static str> {
    match key {
        "instructions" => paths.instructions,
        "skills" => paths.skills,
        "rules" => paths.rules,
        "mcp" => paths.mcp,
        "hooks" => paths.hooks,
        "agents" => paths.agents,
        "commands" => paths.commands,
        "settings" => paths.settings,
        "plugins" => paths.plugins,
        _ => None,
    }
}

fn alternates_field(paths: &PlatformPaths, key: &str) -> Option<&'static [&'static str]> {
    let alt = paths.path_alternates?;
    match key {
        "commands" => alt.commands,
        "agents" => alt.agents,
        "skills" => alt.skills,
        "settings" => alt.settings,
        _ => None,
    }
}

fn global_key_order(id: &str) -> JsResult<(&'static [&'static str], &'static [&'static str])> {
    GLOBAL_KEY_ORDER
        .iter()
        .find(|(p, _, _)| *p == id)
        .map(|(_, keys, alts)| (*keys, *alts))
        .ok_or_else(|| held(format!("has no global path order for {id}")))
}

/// `configuredProjectPaths(platform.globalPaths)`, in the registry's key order.
fn configured_global_paths(platform: &PlatformDefinition) -> JsResult<Vec<&'static str>> {
    let (keys, alts) = global_key_order(platform.id)?;
    let mut out: Vec<&'static str> = keys
        .iter()
        .filter_map(|k| path_field(&platform.global_paths, k))
        .filter(|p| !p.is_empty())
        .collect();
    for k in alts {
        out.extend(alternates_field(&platform.global_paths, k).unwrap_or_default());
    }
    // The table must name every configured path, or the order would drop one silently.
    if out.len() != configured_paths(&platform.global_paths).len() {
        return Err(held(format!(
            "global path order is stale for {}",
            platform.id
        )));
    }
    Ok(out)
}

/// `configuredRequiredGlobalPaths`: the plain global paths but `plugins` (order is not used).
fn configured_required_global_paths(platform: &PlatformDefinition) -> JsResult<Vec<&'static str>> {
    let (keys, _) = global_key_order(platform.id)?;
    Ok(keys
        .iter()
        .filter(|k| **k != "plugins")
        .filter_map(|k| path_field(&platform.global_paths, k))
        .filter(|p| !p.is_empty())
        .collect())
}

/// `buildSharedGlobalPathSet`: global paths more than one platform configures.
pub fn shared_global_paths() -> Vec<&'static str> {
    let mut counted: Vec<(&'static str, usize)> = Vec::new();
    for platform in get_all_platforms() {
        let mut unique = configured_paths(&platform.global_paths);
        unique.sort_unstable();
        unique.dedup();
        for path in unique {
            match counted.iter_mut().find(|(p, _)| *p == path) {
                Some(slot) => slot.1 += 1,
                None => counted.push((path, 1)),
            }
        }
    }
    counted
        .into_iter()
        .filter(|(_, n)| *n > 1)
        .map(|(p, _)| p)
        .collect()
}

/// `detectionPathsExist`.
fn detection_paths_exist(paths: Option<&'static [&'static str]>, root: &str) -> Vec<&'static str> {
    paths
        .unwrap_or_default()
        .iter()
        .copied()
        .filter(|p| counts(root, p.strip_prefix("~/").unwrap_or(p)))
        .collect()
}

fn push_unique(out: &mut Vec<String>, value: &str) {
    if !out.iter().any(|v| v == value) {
        out.push(value.to_owned());
    }
}

/// `detectHomePlatforms(homeRoot)`.
pub fn detect_home_platforms(home_root: &str) -> JsResult<Vec<DetectedHomePlatform>> {
    let shared = shared_global_paths();
    let mut out = Vec::new();
    for platform in get_all_platforms() {
        let discovered: Vec<&str> = configured_global_paths(platform)?
            .into_iter()
            .filter(|p| exists(&resolve_configured_path(home_root, p)))
            .collect();
        let detection_hits =
            detection_paths_exist(platform.detection_paths.and_then(|d| d.global), home_root);
        if discovered.is_empty() && detection_hits.is_empty() {
            continue;
        }
        let configured = configured_required_global_paths(platform)?;
        let discriminative: Vec<&str> = discovered
            .iter()
            .copied()
            .filter(|p| !shared.contains(p))
            .collect();
        let only_shared = !configured.is_empty() && configured.iter().all(|p| shared.contains(p));
        let requires_own_markers = platform.detection_paths.is_some();
        let detected = !discriminative.is_empty()
            || !detection_hits.is_empty()
            || (!requires_own_markers && only_shared && !discovered.is_empty());
        if !detected {
            continue;
        }
        let mut reported = Vec::new();
        for p in discriminative.iter().chain(&detection_hits) {
            push_unique(&mut reported, p);
        }
        if !requires_own_markers {
            for p in &discovered {
                push_unique(&mut reported, p);
            }
        }
        let discovered_paths = if reported.is_empty() {
            discovered.iter().map(|p| (*p).to_owned()).collect()
        } else {
            reported
        };
        if !discovered_paths.is_empty() {
            out.push(DetectedHomePlatform {
                platform_id: platform.id.to_owned(),
                discovered_paths,
            });
        }
    }
    Ok(out)
}

/// `isPluginSourcePath`.
pub fn is_plugin_source_path(source_path: &str) -> bool {
    if !exists(source_path) {
        return false;
    }
    if basename(source_path) == "marketplace.json" {
        return true;
    }
    [
        ".goose-plugin/plugin.json",
        ".plugin/plugin.json",
        "plugin.json",
        ".cursor-plugin/plugin.json",
        ".claude-plugin/plugin.json",
        ".codex-plugin/plugin.json",
        ".github/plugin/plugin.json",
    ]
    .iter()
    .any(|m| exists(&posix_join(&[source_path, m])))
}

/// `hasPluginSourceLayout`.
pub fn has_plugin_source_layout(project_root: &str) -> bool {
    is_plugin_source_path(project_root)
}

// ── Scanning ──────────────────────────────────────────────────────────

/// `hasSharedProjectInstructionFiles`.
pub fn has_shared_project_instruction_files(project_root: &str) -> JsResult<bool> {
    let ignore = load_scan_ignore(project_root)?;
    let (source, _) = SHARED_PROJECT_INSTRUCTION;
    Ok(counts(project_root, source) && !ignore.ignores(source))
}

/// `hasSharedProjectResourceFiles`.
pub fn has_shared_project_resource_files(project_root: &str) -> JsResult<bool> {
    Ok(has_shared_project_instruction_files(project_root)?
        || exists(&posix_join(&[project_root, SHARED_PROJECT_SKILL_ROOT])))
}

fn instruction(name: &str, content: String, source: &str) -> Value {
    let mut r = Map::new();
    r.insert("type".into(), "instruction".into());
    r.insert("name".into(), name.into());
    r.insert("description".into(), "".into());
    r.insert("content".into(), content.into());
    r.insert("metadata".into(), Value::Object(Map::new()));
    r.insert("source".into(), source.into());
    Value::Object(r)
}

/// `readSharedProjectInstructions`.
fn read_shared_project_instructions(project_root: &str) -> JsResult<Vec<Value>> {
    let ignore = load_scan_ignore(project_root)?;
    let (source, name) = SHARED_PROJECT_INSTRUCTION;
    if !counts(project_root, source) || ignore.ignores(source) {
        return Ok(Vec::new());
    }
    match read_utf8(&posix_join(&[project_root, source])) {
        Some(content) if !models_rs::js_trim(&content).is_empty() => {
            Ok(vec![instruction(name, content, source)])
        }
        _ => Ok(Vec::new()),
    }
}

/// `readSharedProjectSkills`: the codex scan's skills under `.agents/skills/`.
fn read_shared_project_skills(project_root: &str) -> JsResult<Vec<Value>> {
    if !exists(&posix_join(&[project_root, SHARED_PROJECT_SKILL_ROOT])) {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for resource in get_platform_serializer("codex")?.scan(project_root)? {
        if str_field(&resource, "type") == Some("skill")
            && source_str(&resource)?.starts_with(SHARED_PROJECT_SKILL_ROOT)
        {
            out.push(resource);
        }
    }
    Ok(out)
}

/// `readSharedHomeInstructions`.
fn read_shared_home_instructions(home_root: &str) -> Vec<Value> {
    let full = posix_join(&[home_root, ".agents/AGENTS.md"]);
    if !exists(&full) {
        return Vec::new();
    }
    match read_utf8(&full) {
        Some(content) if !models_rs::js_trim(&content).is_empty() => {
            vec![instruction(
                SHARED_PROJECT_INSTRUCTION.1,
                content,
                SHARED_HOME_AGENTS_MD,
            )]
        }
        _ => Vec::new(),
    }
}

/// `scanPlatform(platformId, projectRoot)`.
pub fn scan_platform(ctx: &Ctx, platform_id: &str, project_root: &str) -> JsResult<ScanResult> {
    let resources = get_platform_serializer(platform_id)?.scan(project_root)?;
    Ok(ScanResult {
        platform_id: platform_id.to_owned(),
        resources: drop_plugin_translated_resources(ctx, project_root, resources)?,
    })
}

/// `scanProject(projectRoot, platformFilter)`.
pub fn scan_project(
    ctx: &Ctx,
    project_root: &str,
    platform_filter: Option<&str>,
) -> JsResult<Vec<ScanResult>> {
    let platforms: Vec<String> = match platform_filter {
        Some(f) => vec![f.to_owned()],
        None => detect_platforms(project_root)
            .into_iter()
            .map(str::to_owned)
            .collect(),
    };
    let mut results = Vec::new();
    if platform_filter.is_none() {
        let mut shared = read_shared_project_instructions(project_root)?;
        shared.extend(read_shared_project_skills(project_root)?);
        if !shared.is_empty() {
            results.push(ScanResult {
                platform_id: SHARED_SCAN_PLATFORM_ID.into(),
                resources: shared,
            });
        }
    }
    for pid in &platforms {
        results.push(scan_platform(ctx, pid, project_root)?);
    }
    normalize_project_scan_results(project_root, results)
}

/// `scanProjectWithPluginSource(projectRoot, platformFilter)`: the harness scan and, where the
/// project is itself a plugin source, its plugin scan (`PluginSourceScanResult[]` as JSON).
pub fn scan_project_with_plugin_source(
    ctx: &Ctx,
    project_root: &str,
    platform_filter: Option<&str>,
) -> JsResult<(Vec<ScanResult>, Vec<Value>)> {
    let harness = scan_project(ctx, project_root, platform_filter)?;
    let plugin = if has_plugin_source_layout(project_root) {
        scan_plugin_source_for_merge(project_root, ctx.clock)?
    } else {
        Vec::new()
    };
    Ok((harness, plugin))
}

fn is_shared_skill(resource: &Value) -> JsResult<bool> {
    Ok(str_field(resource, "type") == Some("skill")
        && source_str(resource)?.starts_with(SHARED_PROJECT_SKILL_ROOT))
}

/// `normalizeProjectScanResults`: ignored sources go, a shared `AGENTS.md` is kept once under
/// its canonical name, and shared skills stay with the shared scan.
fn normalize_project_scan_results(
    project_root: &str,
    results: Vec<ScanResult>,
) -> JsResult<Vec<ScanResult>> {
    let ignore = load_scan_ignore(project_root)?;
    let (shared_source, canonical) = SHARED_PROJECT_INSTRUCTION;
    let has_shared_scan = results
        .iter()
        .any(|r| r.platform_id == SHARED_SCAN_PLATFORM_ID);
    let mut shared_scan_has_skills = false;
    if has_shared_scan {
        for r in results
            .iter()
            .filter(|r| r.platform_id == SHARED_SCAN_PLATFORM_ID)
        {
            for resource in &r.resources {
                shared_scan_has_skills |= is_shared_skill(resource)?;
            }
        }
    }
    let mut seen_shared = false;
    let mut out = Vec::with_capacity(results.len());
    for result in results {
        let in_shared = result.platform_id == SHARED_SCAN_PLATFORM_ID;
        let mut resources = Vec::with_capacity(result.resources.len());
        for mut resource in result.resources {
            let source = source_str(&resource)?.to_owned();
            if ignore.ignores(&source) {
                continue;
            }
            let is_shared_instruction =
                str_field(&resource, "type") == Some("instruction") && source == shared_source;
            if is_shared_instruction && has_shared_scan && !in_shared {
                continue;
            }
            if is_shared_skill(&resource)? && shared_scan_has_skills && !in_shared {
                continue;
            }
            if !is_shared_instruction {
                resources.push(resource);
                continue;
            }
            if !has_shared_scan {
                if seen_shared {
                    continue;
                }
                seen_shared = true;
            }
            if let Value::Object(map) = &mut resource {
                map.insert("name".into(), canonical.into());
            }
            resources.push(resource);
        }
        out.push(ScanResult {
            platform_id: result.platform_id,
            resources,
        });
    }
    Ok(out)
}

/// The message of a thrown `${name}: ${message}`.
fn error_message(error: &str) -> &str {
    error.split_once(": ").map_or(error, |(_, m)| m)
}

/// [`scan_home_defaults`], leaving out a platform whose files cannot be read here. The last
/// value is whether every platform was read: when not, a row missing from the results may still
/// be on disk, so the caller must not reconcile.
pub fn scan_home_readable(
    ctx: &Ctx,
    home_root: &str,
) -> JsResult<(Vec<HomeScanResult>, Vec<String>, bool)> {
    let mut complete = true;
    let (results, warnings) = scan_home(ctx, None, home_root, &mut |_| {
        complete = false;
        true
    })?;
    Ok((results, warnings, complete))
}

/// `scanHomeDefaults(platformFilter, homeRoot)`. A harness whose `scanGlobal` throws is skipped
/// with the warning the original prints (`console.warn`), returned as the second value.
pub fn scan_home_defaults(
    ctx: &Ctx,
    platform_filter: Option<&str>,
    home_root: &str,
) -> JsResult<(Vec<HomeScanResult>, Vec<String>)> {
    scan_home(ctx, platform_filter, home_root, &mut |_| false)
}

/// `leave_out` is asked about each platform whose scan is held: `false` ends with that error.
fn scan_home(
    ctx: &Ctx,
    platform_filter: Option<&str>,
    home_root: &str,
    leave_out: &mut dyn FnMut(&str) -> bool,
) -> JsResult<(Vec<HomeScanResult>, Vec<String>)> {
    let detected = detect_home_platforms(home_root)?;
    let mut results = Vec::new();
    let mut warnings = Vec::new();
    if platform_filter.is_none() {
        let shared = read_shared_home_instructions(home_root);
        if !shared.is_empty() {
            results.push(HomeScanResult {
                platform_id: SHARED_SCAN_PLATFORM_ID.into(),
                discovered_paths: vec![SHARED_HOME_AGENTS_MD.into()],
                resources: shared,
            });
        }
    }
    for result in detected
        .into_iter()
        .filter(|d| platform_filter.is_none_or(|f| d.platform_id == f))
    {
        let serializer = get_platform_serializer(&result.platform_id)?;
        let scanned = serializer
            .scan_global(home_root)
            .and_then(|resources| drop_plugin_translated_resources(ctx, home_root, resources));
        let resources = match scanned {
            Ok(resources) => resources,
            Err(e) if e.starts_with(HELD_PREFIX) => {
                if !leave_out(&result.platform_id) {
                    return Err(e);
                }
                warnings.push(format!(
                    "Skipping home scan for {}: {}",
                    result.platform_id,
                    e.trim_start_matches(HELD_PREFIX)
                ));
                continue;
            }
            Err(e) => {
                let message = error_message(&e);
                let first = message.split('\n').next().unwrap_or_default();
                warnings.push(format!(
                    "Skipping home scan for {}: {}",
                    result.platform_id,
                    if first.is_empty() { message } else { first }
                ));
                Vec::new()
            }
        };
        results.push(HomeScanResult {
            platform_id: result.platform_id,
            discovered_paths: result.discovered_paths,
            resources,
        });
    }
    Ok((results, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirname_and_candidates_follow_node() {
        assert_eq!(dirname("a/b/c"), "a/b");
        assert_eq!(dirname("/a"), "/");
        assert_eq!(dirname("a"), ".");
        assert_eq!(dirname("a//b"), "a/");
        assert_eq!(dirname("a/b/"), "a");
        assert_eq!(dirname("//x"), "//");
        assert_eq!(candidate_paths("a/b/c"), ["a/b/c", "a/b", "a"]);
        assert_eq!(candidate_paths("/x/y"), ["/x/y", "/x", "/"]);
        assert_eq!(error_message("TypeError: bad: thing"), "bad: thing");
    }

    /// Fields the original would call string methods on, or bind as is, when not strings: held.
    #[test]
    fn resources_with_fields_that_are_not_strings_are_held() {
        let db = db_rs::connection::Db::from_connection(
            rusqlite::Connection::open_in_memory().unwrap(),
            ":memory:",
        );
        let env = |_: &str| None;
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &models_rs::SystemClock,
            ids: &models_rs::UlidIds,
        };
        let is_held = |r: JsResult<Vec<Value>>| r.is_err_and(|e| e.starts_with(HELD_PREFIX));
        for resource in [
            serde_json::json!({ "type": 1, "name": "a", "source": "a.md" }),
            serde_json::json!({ "type": "skill", "source": "a.md" }),
            serde_json::json!({ "type": "skill", "name": "a", "source": 2 }),
        ] {
            assert!(is_held(drop_plugin_translated_resources(
                &ctx,
                "/nowhere",
                vec![resource]
            )));
        }
        let skill =
            |source: Value| serde_json::json!({ "type": "skill", "name": "a", "source": source });
        let harness = vec![ScanResult {
            platform_id: "codex".into(),
            resources: vec![skill(Value::from(3))],
        }];
        let plugin = [serde_json::json!({ "resources": [skill(Value::from("a/SKILL.md"))] })];
        let held = drop_harness_skills_duplicating_plugin_source(harness, &plugin)
            .is_err_and(|e| e.starts_with(HELD_PREFIX));
        assert!(held);
    }
}
