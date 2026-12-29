//! `GET /v1/harness/inventory` (`src/agent/harness-inventory-handlers.ts`, with
//! `getHarnessInventory` from `src/services/harness-inventory.ts` and what it reads:
//! `scanCursorHostManagedSkills`, `cursorLoadsForeignHarnessTrees`,
//! `hookInventoryWireFromResource`, `resolveExistingResourceFilesystemPath` and
//! `inventorySourceForMatching`).
//!
//! Held (`None`, the original answers): a library that cannot be read, a registry whose key
//! order this port does not know (a platform added or changed since), what the home scan
//! and the plugin translation check hold, an install root lookup that fails, and a Cursor
//! skill folder or `SKILL.md` that is not UTF-8.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fs;

use models_rs::harness::get_harness_preference;
use models_rs::resource::{ListFilters, Resource, list_resources};
use platforms_rs::{PlatformDefinition, PlatformPaths, get_all_platforms, get_platform};
use serde_json::{Map, Value, json};
use serializers_rs::js::{join, relative, resolve};
use serializers_rs::scanner::{
    detect_home_platforms, is_plugin_translated, resolve_configured_path, shared_global_paths,
};

use crate::auth::require_agent_bearer_auth;
use crate::boot::{model, open_library};
use crate::health::resolve_home_root_in;
use crate::{Ctx, Request, Response};

/// `REGISTRY_PATH_KEYS`.
const REGISTRY_PATH_KEYS: [&str; 10] = [
    "instructions",
    "skills",
    "rules",
    "mcp",
    "permissions",
    "hooks",
    "agents",
    "commands",
    "settings",
    "plugins",
];

/// The order `Object.entries` walks each platform's `globalPaths` and `projectPaths` in (the
/// registry's literal order): the set path keys, then the `pathAlternates` keys. Read from
/// `src/platforms/`; [`key_order`] holds a platform whose set keys differ from these.
type KeyOrder = (&'static str, [&'static [&'static str]; 4]);
const KEY_ORDER: &[KeyOrder] = &[
    (
        "claude-code",
        [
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
            &[
                "instructions",
                "skills",
                "rules",
                "mcp",
                "permissions",
                "hooks",
                "agents",
                "commands",
                "settings",
            ],
            &[],
        ],
    ),
    (
        "codex",
        [
            &["instructions", "skills", "settings", "agents", "commands"],
            &[],
            &[
                "instructions",
                "skills",
                "mcp",
                "permissions",
                "hooks",
                "agents",
                "commands",
                "settings",
            ],
            &[],
        ],
    ),
    (
        "cursor",
        [
            &["rules", "skills", "settings", "agents", "hooks", "plugins"],
            &[],
            &[
                "instructions",
                "legacy_instructions",
                "rules",
                "skills",
                "mcp",
                "agents",
                "hooks",
            ],
            &[],
        ],
    ),
    ("warp", [&["skills"], &[], &["instructions", "skills"], &[]]),
    (
        "opencode",
        [
            &["skills", "agents", "commands", "settings"],
            &["commands", "agents"],
            &["instructions", "skills", "agents", "commands", "mcp"],
            &["commands", "agents", "skills"],
        ],
    ),
    (
        "github-copilot",
        [
            &["skills", "settings"],
            &[],
            &["instructions", "rules", "skills", "agents", "mcp"],
            &[],
        ],
    ),
    (
        "copilot-cli",
        [
            &["skills", "settings", "plugins"],
            &["settings"],
            &["instructions", "skills", "mcp", "agents"],
            &[],
        ],
    ),
    (
        "gemini-cli",
        [
            &["skills", "settings"],
            &[],
            &["instructions", "skills", "commands", "settings", "mcp"],
            &[],
        ],
    ),
    (
        "windsurf",
        [
            &["skills", "rules", "mcp", "settings"],
            &["skills"],
            &["instructions", "rules", "legacy_rules", "skills", "mcp"],
            &["rules", "skills"],
        ],
    ),
    (
        "cline",
        [
            &["skills", "settings"],
            &[],
            &["instructions", "rules", "legacy_rules", "skills"],
            &[],
        ],
    ),
    (
        "roo",
        [
            &["skills", "settings"],
            &[],
            &["instructions", "rules", "skills", "mcp"],
            &[],
        ],
    ),
    (
        "continue",
        [&["skills"], &[], &["instructions", "skills", "mcp"], &[]],
    ),
    (
        "goose",
        [
            &["instructions", "skills", "settings", "plugins"],
            &[],
            &["instructions", "skills", "commands", "mcp"],
            &["instructions", "skills"],
        ],
    ),
    (
        "trae",
        [
            &["skills"],
            &[],
            &["instructions", "rules", "skills", "mcp"],
            &[],
        ],
    ),
    (
        "openhands",
        [
            &["skills", "settings"],
            &[],
            &["instructions", "skills"],
            &[],
        ],
    ),
    (
        "kiro",
        [
            &["skills", "settings", "hooks"],
            &[],
            &["instructions", "rules", "skills", "mcp", "hooks"],
            &["skills"],
        ],
    ),
    ("pi", [&[], &[], &["instructions", "skills"], &[]]),
    (
        "antigravity",
        [
            &["instructions", "skills", "commands", "settings"],
            &["commands"],
            &["instructions", "rules", "skills", "commands", "mcp"],
            &["instructions", "commands"],
        ],
    ),
    (
        "amazon-q",
        [
            &["settings"],
            &[],
            &["instructions", "rules", "mcp"],
            &["instructions"],
        ],
    ),
    (
        "aider",
        [
            &["settings"],
            &[],
            &["instructions", "settings"],
            &["instructions"],
        ],
    ),
    (
        "zed",
        [
            &["instructions", "skills", "settings"],
            &[],
            &["instructions", "skills", "mcp"],
            &["instructions"],
        ],
    ),
    (
        "devin",
        [
            &["instructions", "skills", "rules", "mcp", "settings"],
            &[],
            &["instructions", "skills", "rules", "mcp", "settings"],
            &["instructions", "skills"],
        ],
    ),
    (
        "jules",
        [
            &["skills"],
            &[],
            &["instructions", "skills"],
            &["instructions"],
        ],
    ),
    (
        "cody",
        [&["settings"], &[], &["instructions", "settings"], &[]],
    ),
    (
        "grok-build",
        [
            &["skills", "agents", "hooks", "commands", "settings"],
            &["skills"],
            &[
                "instructions",
                "skills",
                "agents",
                "hooks",
                "commands",
                "mcp",
                "permissions",
                "settings",
            ],
            &["instructions", "skills"],
        ],
    ),
    (
        "deepseek-harness",
        [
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
            &["instructions", "skills", "hooks"],
            &["skills"],
        ],
    ),
    (
        "muse-code",
        [
            &["settings", "mcp", "skills"],
            &["settings"],
            &["instructions", "skills", "hooks"],
            &[],
        ],
    ),
    (
        "minimax-code",
        [
            &["settings", "mcp", "skills", "plugins"],
            &["settings"],
            &["instructions", "skills", "plugins"],
            &["skills"],
        ],
    ),
    (
        "hermes-agent",
        [
            &["settings", "mcp", "skills", "plugins"],
            &["settings"],
            &["instructions", "skills"],
            &["instructions", "skills"],
        ],
    ),
    ("amp", [&["skills"], &[], &["instructions", "skills"], &[]]),
    (
        "kilo",
        [
            &["skills"],
            &["skills"],
            &["instructions", "skills"],
            &["skills"],
        ],
    ),
    (
        "augment",
        [&["skills"], &[], &["instructions", "skills"], &[]],
    ),
    (
        "firebender",
        [&["skills"], &[], &["instructions", "skills"], &[]],
    ),
    (
        "junie",
        [&["skills"], &[], &["instructions", "skills"], &[]],
    ),
    (
        "zencoder",
        [&["skills"], &[], &["instructions", "skills"], &[]],
    ),
    (
        "deepagents",
        [&["skills"], &[], &["instructions", "skills"], &[]],
    ),
    (
        "qwen-code",
        [&["skills"], &[], &["instructions", "skills"], &[]],
    ),
    (
        "crush",
        [&["skills"], &[], &["instructions", "skills"], &[]],
    ),
    (
        "droid",
        [
            &["skills", "settings"],
            &[],
            &["instructions", "skills", "mcp"],
            &[],
        ],
    ),
    (
        "codebuddy",
        [&["skills"], &[], &["instructions", "skills"], &[]],
    ),
    ("mux", [&["skills"], &[], &["instructions", "skills"], &[]]),
    ("kode", [&["skills"], &[], &["instructions", "skills"], &[]]),
    (
        "command-code",
        [&["skills"], &[], &["instructions", "skills"], &[]],
    ),
    (
        "cortex",
        [&["skills"], &[], &["instructions", "skills"], &[]],
    ),
    (
        "neovate",
        [&["skills"], &[], &["instructions", "skills"], &[]],
    ),
];

const PATH_KEYS: [&str; 12] = [
    "instructions",
    "legacy_instructions",
    "skills",
    "rules",
    "legacy_rules",
    "mcp",
    "permissions",
    "hooks",
    "agents",
    "commands",
    "settings",
    "plugins",
];
const ALTERNATE_KEYS: [&str; 6] = [
    "commands",
    "agents",
    "rules",
    "instructions",
    "skills",
    "settings",
];

fn path_field(paths: &PlatformPaths, key: &str) -> Option<&'static str> {
    match key {
        "instructions" => paths.instructions,
        "legacy_instructions" => paths.legacy_instructions,
        "skills" => paths.skills,
        "rules" => paths.rules,
        "legacy_rules" => paths.legacy_rules,
        "mcp" => paths.mcp,
        "permissions" => paths.permissions,
        "hooks" => paths.hooks,
        "agents" => paths.agents,
        "commands" => paths.commands,
        "settings" => paths.settings,
        "plugins" => paths.plugins,
        _ => None,
    }
}

fn alternates_field(paths: &PlatformPaths, key: &str) -> Option<&'static [&'static str]> {
    let alternates = paths.path_alternates?;
    match key {
        "commands" => alternates.commands,
        "agents" => alternates.agents,
        "rules" => alternates.rules,
        "instructions" => alternates.instructions,
        "skills" => alternates.skills,
        "settings" => alternates.settings,
        _ => None,
    }
}

/// One `PlatformPaths` as `Object.entries` walks it: `(key, value)` for each set path, then
/// `(key, alternates)` for each `pathAlternates` entry.
struct Walk {
    paths: Vec<(&'static str, &'static str)>,
    alternates: Vec<(&'static str, &'static [&'static str])>,
}

/// The walk of `paths` in `keys` and `alternate_keys` order, or `None` when those do not name
/// exactly the keys that are set.
fn walk(
    paths: &PlatformPaths,
    keys: &[&'static str],
    alternate_keys: &[&'static str],
) -> Option<Walk> {
    let set = PATH_KEYS
        .iter()
        .filter(|k| path_field(paths, k).is_some_and(|v| !v.is_empty()))
        .count();
    let set_alternates = ALTERNATE_KEYS
        .iter()
        .filter(|k| alternates_field(paths, k).is_some())
        .count();
    let walk = Walk {
        paths: keys
            .iter()
            .filter_map(|k| Some((*k, path_field(paths, k).filter(|v| !v.is_empty())?)))
            .collect(),
        alternates: alternate_keys
            .iter()
            .filter_map(|k| Some((*k, alternates_field(paths, k)?)))
            .collect(),
    };
    (walk.paths.len() == set
        && walk.paths.len() == keys.len()
        && walk.alternates.len() == set_alternates
        && walk.alternates.len() == alternate_keys.len())
    .then_some(walk)
}

/// The global and project walks of a platform; `None` holds.
fn key_order(platform: &PlatformDefinition) -> Option<(Walk, Walk)> {
    let (_, [global, global_alt, project, project_alt]) =
        KEY_ORDER.iter().find(|(id, _)| *id == platform.id)?;
    Some((
        walk(&platform.global_paths, global, global_alt)?,
        walk(&platform.project_paths, project, project_alt)?,
    ))
}

fn is_registry_key(key: &str) -> bool {
    REGISTRY_PATH_KEYS.contains(&key)
}

/// `PlatformLocation` with `relation` and `relatedFrom` (`InventoryPlatformLocation`).
#[derive(Debug, Clone, PartialEq)]
struct Location {
    path: String,
    surfaces: Vec<&'static str>,
    alternates: Vec<String>,
    relation: &'static str,
    related_from: Option<String>,
}

/// `locationsForPlatform(paths)`.
fn locations_for_platform(walk: &Walk) -> Vec<Location> {
    let mut locations: Vec<Location> = Vec::new();
    let mut by_surface: Vec<(&'static str, usize)> = Vec::new();
    for (key, value) in &walk.paths {
        if !is_registry_key(key) {
            continue;
        }
        let index = match locations.iter().position(|l| l.path == *value) {
            Some(index) => index,
            None => {
                locations.push(Location {
                    path: (*value).to_owned(),
                    surfaces: Vec::new(),
                    alternates: Vec::new(),
                    relation: "native",
                    related_from: None,
                });
                locations.len() - 1
            }
        };
        locations[index].surfaces.push(key);
        by_surface.retain(|(k, _)| k != key);
        by_surface.push((key, index));
    }
    let primary: Vec<String> = locations.iter().map(|l| l.path.clone()).collect();
    let mut add_alternate = |surface: &str, alternate: &str| {
        let Some((_, index)) = by_surface.iter().find(|(k, _)| *k == surface) else {
            return;
        };
        let location = &mut locations[*index];
        if primary.iter().any(|p| p == alternate)
            || location.alternates.iter().any(|a| a == alternate)
        {
            return;
        }
        location.alternates.push(alternate.to_owned());
    };
    for (key, value) in &walk.paths {
        match *key {
            "legacy_instructions" => add_alternate("instructions", value),
            "legacy_rules" => add_alternate("rules", value),
            _ => {}
        }
    }
    for (key, alternates) in &walk.alternates {
        if !is_registry_key(key) {
            continue;
        }
        for alternate in *alternates {
            add_alternate(key, alternate);
        }
    }
    locations
}

/// `nativePathOwners()`: each native global path with the platforms that have it.
fn native_path_owners(
    walks: &[(&'static PlatformDefinition, Walk, Walk)],
) -> HashMap<String, Vec<&'static str>> {
    let mut owners: HashMap<String, Vec<&'static str>> = HashMap::new();
    for (platform, global, _) in walks {
        for location in locations_for_platform(global) {
            owners.entry(location.path).or_default().push(platform.id);
        }
    }
    owners
}

/// `classifyRelatedPath`.
fn classify_related_path(
    path: &str,
    platform_id: &str,
    owners: &HashMap<String, Vec<&'static str>>,
) -> (&'static str, Option<String>) {
    if path.starts_with("~/.agents/") {
        return ("shared", None);
    }
    let others: Vec<&str> = owners
        .get(path)
        .into_iter()
        .flatten()
        .copied()
        .filter(|id| *id != platform_id)
        .collect();
    match others.as_slice() {
        [owner] => (
            "related",
            Some(get_platform(owner).map_or(*owner, |p| p.name).to_owned()),
        ),
        [] => ("related", None),
        _ => ("shared", None),
    }
}

/// `inventoryLocationsForPlatform(platform, owners, { includeForeignHarnessTrees })`.
fn inventory_locations(
    platform: &PlatformDefinition,
    global: &Walk,
    project: &Walk,
    owners: &HashMap<String, Vec<&'static str>>,
    include_foreign: bool,
) -> Vec<Location> {
    let mut locations = locations_for_platform(global);
    let push = |locations: &mut Vec<Location>, location: Location| {
        if location.path.is_empty()
            || location.surfaces.is_empty()
            || locations.iter().any(|l| l.path == location.path)
        {
            return;
        }
        locations.push(location);
    };
    if let Some(skills) = platform
        .host_managed_paths
        .and_then(|h| h.skills)
        .filter(|s| !s.is_empty())
    {
        let walk = Walk {
            paths: vec![("skills", skills)],
            alternates: Vec::new(),
        };
        for location in locations_for_platform(&walk) {
            push(
                &mut locations,
                Location {
                    relation: "host-managed",
                    ..location
                },
            );
        }
    }
    if include_foreign {
        let visits = project.paths.iter().map(|(k, v)| (*k, *v)).chain(
            project
                .alternates
                .iter()
                .flat_map(|(k, alternates)| alternates.iter().map(move |a| (*k, *a))),
        );
        for (key, value) in visits {
            if !is_registry_key(key) || !value.starts_with(".agents/") {
                continue;
            }
            let hub = format!("~/{value}");
            let (relation, related_from) = classify_related_path(&hub, platform.id, owners);
            push(
                &mut locations,
                Location {
                    path: hub,
                    surfaces: vec![key],
                    alternates: Vec::new(),
                    relation,
                    related_from,
                },
            );
        }
        for related in platform.related_locations.unwrap_or_default() {
            let (relation, related_from) = classify_related_path(related.path, platform.id, owners);
            push(
                &mut locations,
                Location {
                    path: related.path.to_owned(),
                    surfaces: related
                        .surfaces
                        .iter()
                        .copied()
                        .filter(|s| is_registry_key(s))
                        .collect(),
                    alternates: Vec::new(),
                    relation,
                    related_from,
                },
            );
        }
    }
    locations
}

const CLAUDE_LOCAL_MCP_SOURCE_PREFIX: &str = "~/.claude.json#local:";

/// `inventorySourceForMatching`: a local-scope Claude MCP source groups under `~/.claude.json`.
fn inventory_source_for_matching(source: &str) -> &str {
    match source.strip_prefix(CLAUDE_LOCAL_MCP_SOURCE_PREFIX) {
        Some(rest) if !rest.is_empty() => "~/.claude.json",
        _ => source,
    }
}

/// `homeRelativeSegments`.
fn home_relative_segments(source: &str, home_root: &str) -> Option<Vec<String>> {
    let source = inventory_source_for_matching(source);
    let rel = if let Some(rest) = source.strip_prefix("~/") {
        rest.to_owned()
    } else if os_rs::is_absolute(source) {
        let from_home = relative(home_root, source);
        if from_home.is_empty() || os_rs::is_absolute(&from_home) {
            return None;
        }
        from_home
    } else {
        return None;
    };
    let segments: Vec<String> = rel
        .split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    (!segments.iter().any(|s| s == "..")).then_some(segments)
}

/// `matchLength`: directory paths (trailing `/`) match on prefix, file paths exactly.
fn match_length(source: &[String], configured: &str) -> i64 {
    let stripped = configured.strip_prefix("~/").unwrap_or(configured);
    let target: Vec<&str> = stripped.split('/').filter(|s| !s.is_empty()).collect();
    if target.is_empty() || target.contains(&"..") {
        return -1;
    }
    let fits = if configured.ends_with('/') {
        source.len() >= target.len()
    } else {
        source.len() == target.len()
    };
    if fits && target.iter().zip(source).all(|(t, s)| t == s) {
        target.len() as i64
    } else {
        -1
    }
}

fn location_match_length(source: &[String], location: &Location) -> i64 {
    std::iter::once(&location.path)
        .chain(&location.alternates)
        .map(|candidate| match_length(source, candidate))
        .fold(-1, i64::max)
}

/// `locationForSource`: the most specific location, the first one on a tie.
fn location_for_source<'a>(
    source: &str,
    locations: &'a [Location],
    home_root: &str,
) -> Option<&'a Location> {
    let segments = home_relative_segments(source, home_root)?;
    let mut best = None;
    let mut best_length = -1;
    for location in locations {
        let length = location_match_length(&segments, location);
        if length > best_length {
            best = Some(location);
            best_length = length;
        }
    }
    best
}

/// `classifyDiskPresence`.
fn classify_disk_presence(detected: bool, existing: &[String], shared: &[&str]) -> &'static str {
    if detected {
        "detected"
    } else if !existing.is_empty() && existing.iter().all(|p| shared.contains(&p.as_str())) {
        "shared-only"
    } else {
        "absent"
    }
}

/// `existsSync`: follows links.
fn exists(path: &str) -> bool {
    fs::metadata(path).is_ok()
}

/// `existingConfiguredPaths`.
fn existing_configured_paths(location: &Location, home_root: &str) -> Vec<String> {
    std::iter::once(&location.path)
        .chain(&location.alternates)
        .filter(|p| exists(&resolve_configured_path(home_root, p)))
        .cloned()
        .collect()
}

/// `isHomeInventoryRow`.
fn is_home_inventory_row(resource: &Resource, home_root: &str) -> bool {
    if home_relative_segments(&resource.source, home_root).is_none() {
        return false;
    }
    let origin = resource.origin_ref.as_str();
    if origin.is_empty() || origin == home_root || !os_rs::is_absolute(origin) {
        return true;
    }
    let from_home = relative(home_root, origin);
    !(from_home.is_empty()
        || os_rs::is_absolute(&from_home)
        || from_home.split('/').any(|s| s == ".."))
}

/// `stringField`: a string, trimmed; `""` otherwise.
fn string_field(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|s| models_rs::js_trim(s).to_owned())
        .unwrap_or_default()
}

/// `hookInventoryWireFromResource`.
fn hook_wire(resource: &Resource) -> Option<Value> {
    if resource.resource_type != "hook" {
        return None;
    }
    let metadata = resource.metadata.as_object();
    let field = |key: &str| string_field(metadata.and_then(|m| m.get(key)));
    let event = field("event");
    let mut script = field("script");
    if script.is_empty() {
        script = models_rs::js_trim(&resource.content).to_owned();
    }
    if event.is_empty() && script.is_empty() {
        return None;
    }
    let mut hook = Map::new();
    hook.insert("event".into(), Value::String(event));
    hook.insert("script".into(), Value::String(script));
    let matcher = field("matcher");
    if !matcher.is_empty() {
        hook.insert("matcher".into(), Value::String(matcher));
    }
    let entry_type = string_field(
        metadata
            .and_then(|m| m.get("hook_entry"))
            .and_then(Value::as_object)
            .and_then(|e| e.get("type")),
    );
    if !entry_type.is_empty() {
        hook.insert("type".into(), Value::String(entry_type));
    }
    Some(Value::Object(hook))
}

/// The process working folder, which `path.resolve` uses for a relative path.
fn cwd() -> String {
    os_rs::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "/".to_owned())
}

/// `expandUserPath`.
fn expand_user_path(candidate: &str, home_root: &str) -> String {
    let trimmed = models_rs::js_trim(candidate);
    if let Some(rest) = trimmed.strip_prefix("~/") {
        join(&[home_root, rest])
    } else if trimmed == "~" {
        home_root.to_owned()
    } else {
        resolve(&[&cwd(), trimmed])
    }
}

fn is_file(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file())
}

fn is_dir(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_dir())
}

/// `realpathSync`, or the path when it fails.
fn canonical(path: &str) -> String {
    os_rs::canonicalize(path)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_owned())
}

/// `openableFileOrSkill`.
fn openable_file_or_skill(path: &str) -> Option<String> {
    if is_file(path) {
        return Some(canonical(path));
    }
    let skill = join(&[path, "SKILL.md"]);
    is_file(&skill).then(|| canonical(&skill))
}

/// `isPluginRefHint`.
fn is_plugin_ref_hint(candidate: &str) -> bool {
    candidate.contains('@') && !candidate.contains('/') && !candidate.contains('\\')
}

/// `looksLikeFilesystemSource` for a trimmed candidate.
fn looks_like_filesystem_source(trimmed: &str) -> bool {
    !trimmed.is_empty() && trimmed != "manual" && !trimmed.starts_with("composition:")
}

/// `isBareRelativePath` for a trimmed candidate.
fn is_bare_relative_path(trimmed: &str) -> bool {
    looks_like_filesystem_source(trimmed)
        && !trimmed.starts_with('~')
        && !os_rs::is_absolute(trimmed)
        && !is_plugin_ref_hint(trimmed)
}

/// `lookupRootsForResource`: plugin install folders, the origin folder and its `.agents`,
/// then the shared `~/.agents` hub. `None` holds.
fn lookup_roots(
    model: &models_rs::Ctx,
    resource: &Resource,
    home_root: &str,
) -> Option<Vec<String>> {
    let origin = models_rs::js_trim(&resource.origin_ref);
    let mut roots = if origin.is_empty() {
        Vec::new()
    } else {
        host_plugins_rs::install_root::list_existing_install_roots(model, origin, home_root, &cwd())
            .ok()?
    };
    if looks_like_filesystem_source(origin) && !is_plugin_ref_hint(origin) {
        let expanded = expand_user_path(origin, home_root);
        if is_dir(&expanded) {
            let agents = join(&[&expanded, ".agents"]);
            roots.push(expanded);
            roots.push(agents);
        }
    }
    roots.push(join(&[home_root, ".agents"]));
    let mut unique: Vec<String> = Vec::new();
    for root in roots {
        if !unique.contains(&root) {
            unique.push(root);
        }
    }
    Some(unique)
}

/// `resolveExistingResourceFilesystemPath(resource)`. `Err(())` holds.
fn filesystem_path(
    model: &models_rs::Ctx,
    resource: &Resource,
    home_root: &str,
) -> Result<Option<String>, ()> {
    let roots = lookup_roots(model, resource, home_root).ok_or(())?;
    let source = models_rs::js_trim(&resource.source);
    let origin = models_rs::js_trim(&resource.origin_ref);
    // Only home rows come here, so `source` starts with `~/` or `/` (never empty or `manual`).
    let mut candidates = vec![source];
    if !origin.is_empty() {
        candidates.push(origin);
    }
    for candidate in candidates {
        if is_bare_relative_path(candidate) {
            for root in &roots {
                if let Some(found) = openable_file_or_skill(&resolve(&[root, candidate])) {
                    return Ok(Some(found));
                }
            }
        }
        if let Some(found) = openable_file_or_skill(&expand_user_path(candidate, home_root)) {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// `toLocationResource`.
fn location_resource(
    model: &models_rs::Ctx,
    resource: &Resource,
    home_root: &str,
) -> Result<Value, ()> {
    let mut row = Map::new();
    row.insert("id".into(), json!(resource.id));
    row.insert("type".into(), json!(resource.resource_type));
    row.insert("name".into(), json!(resource.name));
    row.insert("description".into(), json!(resource.description));
    row.insert("source".into(), json!(resource.source));
    if let Some(path) = filesystem_path(model, resource, home_root)? {
        row.insert("filesystem_path".into(), json!(path));
    }
    row.insert("origin_kind".into(), json!(resource.origin_kind));
    row.insert("namespace".into(), json!(resource.namespace));
    let origin_ref = (!resource.origin_ref.is_empty()).then_some(&resource.origin_ref);
    row.insert("origin_ref".into(), json!(origin_ref));
    if let Some(hook) = hook_wire(resource) {
        row.insert("hook".into(), hook);
    }
    Ok(Value::Object(row))
}

/// `scanCursorHostManagedSkills(homeRoot)` as inventory rows. `Err(())` holds.
fn cursor_host_managed_skills(home_root: &str, configured: &str) -> Result<Vec<Value>, ()> {
    Ok(scan_cursor_host_managed_skills(home_root, configured)?
        .into_iter()
        .map(|skill| {
            json!({
                "id": "",
                "type": "skill",
                "name": skill.name,
                "description": skill.description,
                "source": skill.source,
                "origin_kind": "manual",
                "namespace": "",
                "origin_ref": null,
            })
        })
        .collect())
}

/// One `CursorHostManagedSkill`.
pub(crate) struct HostSkill {
    pub(crate) name: String,
    pub(crate) source: String,
    pub(crate) description: String,
}

/// `scanCursorHostManagedSkills(homeRoot)`, sorted by name. `Err(())` holds: a folder or
/// `SKILL.md` that is not UTF-8.
pub(crate) fn scan_cursor_host_managed_skills(
    home_root: &str,
    configured: &str,
) -> Result<Vec<HostSkill>, ()> {
    let full = resolve_configured_path(home_root, configured);
    let Ok(entries) = fs::read_dir(&full) else {
        return Ok(Vec::new());
    };
    let display_root = configured.strip_suffix('/').unwrap_or(configured);
    let mut skills = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else { continue };
        let entry = entry.file_name().into_string().map_err(|_| ())?;
        // The original's `isDirectory` and `existsSync` checks come down to this read failing.
        let skill_md = join(&[&full, &entry, "SKILL.md"]);
        let Ok(bytes) = fs::read(&skill_md) else {
            continue;
        };
        let raw = String::from_utf8(bytes).map_err(|_| ())?;
        let Ok(parsed) = frontmatter_rs::parse_frontmatter(&raw) else {
            continue;
        };
        if raw.starts_with("---") && parsed.content == raw {
            continue;
        }
        let field = |key: &str| match &parsed.data {
            frontmatter_rs::value::JsValue::Object(members) => members
                .iter()
                .rev()
                .find(|(k, _)| k == key)
                .and_then(|(_, v)| match v {
                    frontmatter_rs::value::JsValue::String(s) => Some(s.clone()),
                    _ => None,
                }),
            _ => None,
        };
        let name = field("name")
            .map(|n| models_rs::js_trim(&n).to_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| entry.clone());
        skills.push(HostSkill {
            name,
            source: format!("{display_root}/{entry}/SKILL.md"),
            description: field("description").unwrap_or_default(),
        });
    }
    skills.sort_by(|a, b| collate_rs::locale_compare(&a.name, &b.name));
    Ok(skills)
}

/// `THIRD_PARTY_SETTING_KEYS`.
const THIRD_PARTY_SETTING_KEYS: [&str; 7] = [
    "cursor.thirdPartyExtensibility",
    "cursor.agent.thirdPartyExtensibility",
    "cursor.skills.includeThirdParty",
    "cursor.skills.includeThirdPartyPlugins",
    "cursor.composer.includeThirdPartyPlugins",
    "cursor.enableThirdPartySkills",
    "cursor.general.includeThirdPartyPlugins",
];

/// `isThirdPartySettingsKey`.
fn is_third_party_settings_key(key: &str) -> bool {
    if THIRD_PARTY_SETTING_KEYS.contains(&key) {
        return true;
    }
    // `/i` without the `u` flag folds ASCII letters only here.
    let lower = key.to_ascii_lowercase();
    let third_party = ["thirdparty", "third-party", "third_party"]
        .iter()
        .any(|t| lower.contains(t));
    third_party
        && ["plugin", "skill", "extensib", "config"]
            .iter()
            .any(|t| lower.contains(t))
}

/// `readJsonObject`: a file `JSON.parse` reads as an object. `None` holds.
fn read_json_object(path: &str) -> Option<Option<Vec<(String, js_json_rs::JsonValue)>>> {
    let Ok(bytes) = fs::read(path) else {
        return Some(None);
    };
    match js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes))? {
        Ok(js_json_rs::JsonValue::Object(members)) => Some(Some(members)),
        _ => Some(None),
    }
}

/// `cursorUserDataDir(homeRoot)`.
fn cursor_user_data_dir(home_root: &str, env: &dyn db_rs::paths::Env) -> String {
    let homedir = env
        .var("HOME")
        .unwrap_or_else(|| resolve_home_root_in(&|_: &str| None));
    if home_root != homedir || !cfg!(any(target_os = "macos", windows)) {
        return join(&[home_root, ".config", "Cursor"]);
    }
    if cfg!(target_os = "macos") {
        return join(&[&homedir, "Library", "Application Support", "Cursor"]);
    }
    let app_data = env
        .var("APPDATA")
        .unwrap_or_else(|| join(&[&homedir, "AppData", "Roaming"]));
    join(&[&app_data, "Cursor"])
}

/// `cursorLoadsForeignHarnessTrees(homeRoot)`: the first readable settings object decides; an
/// explicit `false` under a third-party key wins, then a `true`, then the default (on). `None`
/// holds.
fn cursor_loads_foreign_harness_trees(
    home_root: &str,
    env: &dyn db_rs::paths::Env,
) -> Option<bool> {
    let candidates = [
        join(&[
            &cursor_user_data_dir(home_root, env),
            "User",
            "settings.json",
        ]),
        join(&[home_root, ".cursor", "settings.json"]),
        join(&[home_root, ".cursor", "mdm.json"]),
        join(&[home_root, ".cursor", "cli-config.json"]),
    ];
    let mut settings = None;
    for path in &candidates {
        settings = read_json_object(path)?;
        if settings.is_some() {
            break;
        }
    }
    let Some(settings) = settings else {
        return Some(true);
    };
    let flags: Vec<bool> = settings
        .iter()
        .filter(|(k, _)| is_third_party_settings_key(k))
        .filter_map(|(_, v)| match v {
            js_json_rs::JsonValue::Bool(b) => Some(*b),
            _ => None,
        })
        .collect();
    Some(!flags.contains(&false))
}

/// `byName`.
fn by_name(a: &Value, b: &Value) -> Ordering {
    let text = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_owned();
    collate_rs::locale_compare(&text(a, "name"), &text(b, "name"))
        .then_with(|| collate_rs::locale_compare(&text(a, "type"), &text(b, "type")))
}

/// `mergeLocationResources`: the extras a library row does not already cover.
fn merge_location_resources(mut rows: Vec<Value>, extras: Vec<Value>) -> Vec<Value> {
    let key = |v: &Value| {
        format!(
            "{}:{}:{}",
            v["type"].as_str().unwrap_or_default(),
            v["name"].as_str().unwrap_or_default(),
            v["source"].as_str().unwrap_or_default()
        )
    };
    let mut seen: Vec<String> = rows.iter().map(key).collect();
    for extra in extras {
        let k = key(&extra);
        if !seen.contains(&k) {
            seen.push(k);
            rows.push(extra);
        }
    }
    rows
}

/// `getHarnessInventory()`; `None` holds.
fn harness_inventory(ctx: &Ctx) -> Option<Value> {
    let home_root = resolve_home_root_in(ctx.env);
    let db = open_library(ctx.env).ok()?;
    let model = model(&db, ctx.env);
    let registered = get_harness_preference(&model)
        .ok()?
        .map(|p| p.registered_harnesses)
        .unwrap_or_default();
    let detected: Vec<String> = detect_home_platforms(&home_root)
        .ok()?
        .into_iter()
        .map(|d| d.platform_id)
        .collect();
    let shared = shared_global_paths();
    let mut walks = Vec::new();
    for platform in get_all_platforms() {
        let (global, project) = key_order(platform)?;
        walks.push((platform, global, project));
    }
    let owners = native_path_owners(&walks);
    let home_rows: Vec<Resource> = list_resources(&model, &ListFilters::default())
        .ok()?
        .into_iter()
        .filter(|r| is_home_inventory_row(r, &home_root))
        .collect();
    let mut translated = Vec::with_capacity(home_rows.len());
    for resource in &home_rows {
        let value = json!({ "type": resource.resource_type, "name": resource.name, "source": resource.source });
        translated.push(is_plugin_translated(&model, &home_root, &value).ok()?);
    }
    let mut harnesses = Vec::new();
    for (entry, (platform, global, project)) in crate::harness::catalog().into_iter().zip(&walks) {
        let Value::Object(mut out) = entry else {
            return None;
        };
        let native = locations_for_platform(global);
        let native_existing: Vec<String> = native
            .iter()
            .flat_map(|l| existing_configured_paths(l, &home_root))
            .collect();
        let disk = classify_disk_presence(
            detected.iter().any(|d| d == platform.id),
            &native_existing,
            &shared,
        );
        out.insert("disk".into(), json!(disk));
        if !registered.iter().any(|r| r == platform.id) && disk == "absent" {
            out.insert("locations".into(), json!([]));
            harnesses.push(Value::Object(out));
            continue;
        }
        let include_foreign =
            platform.id != "cursor" || cursor_loads_foreign_harness_trees(&home_root, ctx.env)?;
        let grouped = inventory_locations(platform, global, project, &owners, include_foreign);
        let mut by_path: HashMap<&str, Vec<Value>> = HashMap::new();
        for (resource, translated) in home_rows.iter().zip(&translated) {
            if *translated {
                continue;
            }
            if let Some(target) = location_for_source(&resource.source, &grouped, &home_root) {
                let row = location_resource(&model, resource, &home_root).ok()?;
                by_path.entry(target.path.as_str()).or_default().push(row);
            }
        }
        let mut locations = Vec::new();
        for location in &grouped {
            let rows = by_path.remove(location.path.as_str()).unwrap_or_default();
            let extras = match platform.host_managed_paths.and_then(|h| h.skills) {
                Some(configured)
                    if location.relation == "host-managed"
                        && platform.id == "cursor"
                        && location.surfaces.contains(&"skills") =>
                {
                    cursor_host_managed_skills(&home_root, configured).ok()?
                }
                _ => Vec::new(),
            };
            let mut resources = merge_location_resources(rows, extras);
            resources.sort_by(by_name);
            let mut entry = Map::new();
            entry.insert("path".into(), json!(location.path));
            entry.insert("surfaces".into(), json!(location.surfaces));
            entry.insert(
                "on_disk".into(),
                json!(!existing_configured_paths(location, &home_root).is_empty()),
            );
            entry.insert("relation".into(), json!(location.relation));
            if let Some(from) = location.related_from.as_ref().filter(|f| !f.is_empty()) {
                entry.insert("related_from".into(), json!(from));
            }
            entry.insert("resources".into(), Value::Array(resources));
            locations.push(Value::Object(entry));
        }
        out.insert("locations".into(), Value::Array(locations));
        harnesses.push(Value::Object(out));
    }
    Some(json!({
        "global": { "registered_harnesses": registered },
        "root": home_root,
        "harnesses": harnesses,
    }))
}

pub(crate) fn handle_harness_inventory(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    Some(Response::json(200, &harness_inventory(ctx)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_platform_has_a_known_key_order() {
        for platform in get_all_platforms() {
            assert!(key_order(platform).is_some(), "{}", platform.id);
        }
        let mut stale = *get_platform("cursor").unwrap();
        stale.global_paths.commands = Some("~/.cursor/commands/");
        assert!(key_order(&stale).is_none());
        let mut stale = *get_platform("warp").unwrap();
        stale.id = "unknown";
        assert!(key_order(&stale).is_none());
    }

    #[test]
    fn legacy_paths_are_alternates_of_their_surface() {
        let walk = Walk {
            paths: vec![
                ("instructions", "AGENTS.md"),
                ("legacy_instructions", ".cursorrules"),
                ("rules", ".cursor/rules/"),
                ("legacy_rules", ".windsurfrules"),
                ("skills", "AGENTS.md"),
            ],
            alternates: vec![
                ("skills", &[".agents/skills/", ".cursorrules"]),
                ("plugins_x", &["x/"]),
            ],
        };
        let locations = locations_for_platform(&walk);
        assert_eq!(locations.len(), 2);
        assert_eq!(locations[0].surfaces, ["instructions", "skills"]);
        assert_eq!(locations[0].alternates, [".cursorrules", ".agents/skills/"]);
        assert_eq!(locations[1].alternates, [".windsurfrules"]);
    }

    #[test]
    fn third_party_keys_fold_ascii_only() {
        assert!(is_third_party_settings_key("cursor.enableThirdPartySkills"));
        assert!(is_third_party_settings_key("x.THIRD_PARTY.plugins"));
        assert!(is_third_party_settings_key("third-party-config"));
        assert!(!is_third_party_settings_key("thirdparty"));
        assert!(!is_third_party_settings_key("th\u{130}rdparty.plugin"));
    }

    #[test]
    fn matching_takes_the_longest_configured_path() {
        let seg = |s: &str| home_relative_segments(s, "/h").unwrap();
        assert_eq!(match_length(&seg("~/.a/b/c"), "~/.a/"), 1);
        assert_eq!(match_length(&seg("~/.a/b/c"), "~/.a/b"), -1);
        assert_eq!(match_length(&seg("~/.a/b"), "~/.a/b"), 2);
        assert_eq!(match_length(&seg("~/.a"), "~/"), -1);
        assert_eq!(match_length(&seg("~/.a"), "~/../.a"), -1);
        assert_eq!(home_relative_segments("/h", "/h"), None);
        assert_eq!(home_relative_segments("/x/y", "/h"), None);
        assert_eq!(home_relative_segments("rel", "/h"), None);
        assert_eq!(
            home_relative_segments("~/.claude.json#local:", "/h"),
            Some(vec![".claude.json#local:".to_owned()])
        );
        assert_eq!(
            home_relative_segments("~/.claude.json#local:/p", "/h"),
            Some(vec![".claude.json".to_owned()])
        );
    }

    #[test]
    fn disk_presence() {
        let shared = ["~/.agents/skills/"];
        assert_eq!(classify_disk_presence(true, &[], &shared), "detected");
        assert_eq!(classify_disk_presence(false, &[], &shared), "absent");
        assert_eq!(
            classify_disk_presence(false, &["~/.agents/skills/".into()], &shared),
            "shared-only"
        );
        assert_eq!(
            classify_disk_presence(
                false,
                &["~/.agents/skills/".into(), "~/.x/".into()],
                &shared
            ),
            "absent"
        );
    }

    fn resource(source: &str, origin: &str) -> Resource {
        Resource {
            id: "r".into(),
            resource_type: "skill".into(),
            name: "n".into(),
            description: String::new(),
            content: String::new(),
            metadata: json!({}),
            source: source.into(),
            namespace: String::new(),
            origin_kind: "manual".into(),
            origin_ref: origin.into(),
            content_hash: String::new(),
            content_blob_ref: String::new(),
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn home_rows_keep_origins_inside_home() {
        let row = |origin: &str| is_home_inventory_row(&resource("~/.a/b", origin), "/h");
        assert!(row(""));
        assert!(row("/h"));
        assert!(row("rel"));
        assert!(row("/h/project"));
        assert!(!row("/h/"));
        assert!(!row("/other"));
        assert!(!row("/h/../x"));
        assert!(!is_home_inventory_row(&resource("rel/b", ""), "/h"));
    }

    #[test]
    fn hooks_need_an_event_or_a_script() {
        let mut hook = resource("~/.a", "");
        hook.resource_type = "hook".into();
        hook.metadata = json!({ "event": " Stop " });
        assert_eq!(
            hook_wire(&hook),
            Some(json!({ "event": "Stop", "script": "" }))
        );
        hook.metadata = json!([]);
        hook.content = " run ".into();
        assert_eq!(
            hook_wire(&hook),
            Some(json!({ "event": "", "script": "run" }))
        );
        hook.content = " ".into();
        assert_eq!(hook_wire(&hook), None);
        hook.resource_type = "skill".into();
        hook.content = "run".into();
        assert_eq!(hook_wire(&hook), None);
    }

    #[test]
    fn candidate_kinds() {
        assert!(is_plugin_ref_hint("p@m"));
        assert!(!is_plugin_ref_hint("p@m/x"));
        assert!(!is_plugin_ref_hint("p@m\\x"));
        assert!(!is_plugin_ref_hint("pm"));
        assert!(looks_like_filesystem_source("a"));
        assert!(!looks_like_filesystem_source(""));
        assert!(!looks_like_filesystem_source("manual"));
        assert!(!looks_like_filesystem_source("composition:x"));
        assert!(is_bare_relative_path("skills/x"));
        assert!(!is_bare_relative_path("~x"));
        assert!(!is_bare_relative_path("/x"));
        assert!(!is_bare_relative_path("p@m"));
        assert!(!is_bare_relative_path("manual"));
    }

    #[test]
    fn user_paths_expand_against_home_or_the_working_folder() {
        assert_eq!(expand_user_path(" ~/a/../b ", "/h"), "/h/b");
        assert_eq!(expand_user_path("~", "/h"), "/h");
        let here = os_rs::current_dir().unwrap();
        assert_eq!(
            expand_user_path("x", "/h"),
            here.join("x").to_string_lossy()
        );
        assert_eq!(cwd(), here.to_string_lossy());
    }

    #[test]
    fn lookup_roots_add_an_existing_origin_folder_and_the_hub() {
        // The real path: macOS's temporary folder sits behind a link, and answers are resolved.
        let temp = os_rs::canonicalize(std::env::temp_dir()).unwrap();
        let root = temp.join(format!("agent-rs-roots-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let home = root.join("home");
        let origin = root.join("origin");
        fs::create_dir_all(&origin).unwrap();
        fs::create_dir_all(origin.join("skills/x")).unwrap();
        fs::write(origin.join("skills/x/SKILL.md"), "x").unwrap();
        let home = home.to_string_lossy().into_owned();
        let origin = origin.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home.clone());
        let db = open_library(&env).unwrap();
        let model = model(&db, &env);
        let roots = lookup_roots(&model, &resource("~/.a", &origin), &home).unwrap();
        assert_eq!(
            roots,
            [
                origin.clone(),
                format!("{origin}/.agents"),
                format!("{home}/.agents")
            ]
        );
        let roots = lookup_roots(&model, &resource("~/.a", "/no/such/dir"), &home).unwrap();
        assert_eq!(roots, [format!("{home}/.agents")]);
        let roots = lookup_roots(&model, &resource("~/.a", "p@m"), &home).unwrap();
        assert_eq!(roots, [format!("{home}/.agents")]);
        let hub = format!("{home}/.agents");
        fs::create_dir_all(&hub).unwrap();
        let roots = lookup_roots(&model, &resource("~/.a", &hub), &home).unwrap();
        assert_eq!(roots, [hub.clone(), format!("{hub}/.agents")]);
        // Folders in the working folder named like a plugin ref or a composition are not roots.
        let tag = format!("agent-rs-roots-{}", std::process::id());
        for name in [format!("{tag}@m"), format!("composition:{tag}")] {
            fs::create_dir_all(&name).unwrap();
            let roots = lookup_roots(&model, &resource("~/.a", &name), &home).unwrap();
            fs::remove_dir_all(&name).unwrap();
            assert_eq!(roots, std::slice::from_ref(&hub), "{name}");
        }
        fs::create_dir_all(&tag).unwrap();
        let roots = lookup_roots(&model, &resource("~/.a", &tag), &home).unwrap();
        fs::remove_dir_all(&tag).unwrap();
        assert_eq!(roots.len(), 3);
        let mut row = resource("~/.missing", "skills/x");
        assert_eq!(filesystem_path(&model, &row, &home), Ok(None));
        row.origin_ref = format!("{origin}/skills/x");
        assert_eq!(
            filesystem_path(&model, &row, &home),
            Ok(Some(format!("{origin}/skills/x/SKILL.md")))
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn related_locations_without_a_registry_surface_are_skipped() {
        static RELATED: [platforms_rs::RelatedLocation; 2] = [
            platforms_rs::RelatedLocation {
                path: "~/.x/",
                surfaces: &["unknown"],
            },
            platforms_rs::RelatedLocation {
                path: "",
                surfaces: &["skills"],
            },
        ];
        let mut platform = *get_platform("warp").unwrap();
        platform.related_locations = Some(&RELATED);
        let (global, project) = key_order(&platform).unwrap();
        let locations = inventory_locations(&platform, &global, &project, &HashMap::new(), true);
        assert!(
            locations
                .iter()
                .all(|l| !l.path.is_empty() && l.path != "~/.x/")
        );
    }

    #[test]
    fn cursor_settings_come_from_the_user_data_folder_first() {
        let env = |name: &str| match name {
            "HOME" => Some("/h".to_owned()),
            "APPDATA" => Some("/appdata".to_owned()),
            _ => None,
        };
        let expected = if cfg!(target_os = "macos") {
            "/h/Library/Application Support/Cursor"
        } else if cfg!(windows) {
            "/appdata/Cursor"
        } else {
            "/h/.config/Cursor"
        };
        assert_eq!(cursor_user_data_dir("/h", &env), expected);
        assert_eq!(
            cursor_user_data_dir("/other", &env),
            "/other/.config/Cursor"
        );
    }
}
