//! The port of `src/services/revert-plugin-registry.ts`: a revert restores a
//! plugin whole or not at all.
//!
//! When `installed_plugins.json` or `known_marketplaces.json` is kept as it
//! is (it is not HarnessTap's), the plugins and marketplaces the snapshot
//! registered there stay out too, with their cache files and `enabledPlugins`
//! keys. A plugin the user installed with Claude Code (its record holds what
//! Claude Code writes) is the user's and is never held back. The settings
//! rewrites only ever drop a key the live file lacks, and add a key the live
//! file lacks: a key the live file has is never changed.

use crate::claude_record_owner::has_claude_written_record_shape;
use crate::safe_removal::{SafeRemovalSkip, SkipReason};
use crate::{js_keys, js_spread};
use emit_rs::js::ordered_entries;
use serde_json::{Map, Value};
use std::collections::HashMap;

/// `HeldBack`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HeldBack {
    /// Paths (files, or folders ending in `/`) not restored.
    pub prefixes: Vec<String>,
    /// `enabledPlugins` keys in the sibling settings.json not restored.
    pub enabled_keys: Vec<String>,
    /// Plugin refs whose records in the sibling installed_plugins.json are not restored.
    pub record_keys: Vec<String>,
    /// What the user is told.
    pub skips: Vec<SafeRemovalSkip>,
}

/// A JavaScript line terminator: what `.` in a regular expression does not match.
fn line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// `REGISTRY_RE`: `(root, "installed_plugins" | "known_marketplaces")`.
fn registry_match(path: &str) -> Option<(&str, &'static str)> {
    for kind in ["installed_plugins", "known_marketplaces"] {
        let suffix = format!("/plugins/{kind}.json");
        if let Some(root) = path.strip_suffix(&suffix) {
            if root.chars().any(line_terminator) {
                return None;
            }
            return Some((root, kind));
        }
    }
    None
}

/// `CACHE_FILE_RE`, `^(.*)\/plugins\/cache\/([^/]+)\/([^/]+)\/`: the greedy
/// `(.*)` takes the last place the rest matches before any line terminator.
fn cache_file_match(path: &str) -> Option<(&str, &str, &str)> {
    const MARK: &str = "/plugins/cache/";
    let limit = path.find(line_terminator).unwrap_or(path.len());
    let starts: Vec<usize> = path.match_indices(MARK).map(|(i, _)| i).collect();
    for &i in starts.iter().rev() {
        if i > limit {
            continue;
        }
        let rest = &path[i + MARK.len()..];
        let Some(a) = rest.find('/').filter(|&a| a > 0) else {
            continue;
        };
        let Some(b) = rest[a + 1..].find('/').filter(|&b| b > 0) else {
            continue;
        };
        return Some((&path[..i], &rest[..a], &rest[a + 1..a + 1 + b]));
    }
    None
}

/// `JSON.parse(content)`, with `undefined` content and bad JSON as `None`.
fn parse(content: Option<&str>) -> Option<Value> {
    serde_json::from_str(content?).ok()
}

/// `jsonKeys(content)`: `Object.keys` of the parsed value when it is an object.
fn json_keys(content: Option<&str>) -> Vec<String> {
    parse(content).map(|v| js_keys(&v)).unwrap_or_default()
}

/// `harnessTapRegistered`: the refs of `installed_plugins.json` content whose
/// records HarnessTap could have written (all but those whose every record is
/// one Claude Code wrote).
fn harness_tap_registered(content: Option<&str>) -> Vec<String> {
    let Some(parsed) = parse(content) else {
        return Vec::new();
    };
    let Some(plugins) = parsed
        .get("plugins")
        .filter(|p| p.is_object() || p.is_array())
    else {
        return Vec::new();
    };
    js_spread(plugins)
        .into_iter()
        .filter(|(_, rows)| {
            !rows.as_array().is_some_and(|rows| {
                !rows.is_empty() && rows.iter().all(has_claude_written_record_shape)
            })
        })
        .map(|(key, _)| key)
        .collect()
}

fn listed(names: &[String], noun: &str) -> String {
    let shown = names.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    let more = if names.len() > 3 {
        format!(" and {} more", names.len() - 3)
    } else {
        String::new()
    };
    let plural = if names.len() == 1 { "" } else { "s" };
    format!("{noun}{plural} {shown}{more}")
}

fn push_unique(list: &mut Vec<String>, value: String) {
    if !list.contains(&value) {
        list.push(value);
    }
}

fn plugins_in_cache(files: &[(String, String)], cache: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (path, _) in files {
        let Some(rest) = path.strip_prefix(cache) else {
            continue;
        };
        let mut parts = rest.split('/');
        let (marketplace, name) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        if !marketplace.is_empty() && !name.is_empty() {
            push_unique(&mut found, format!("{name}@{marketplace}"));
        }
    }
    found
}

fn skip(path: &str, message: String) -> SafeRemovalSkip {
    SafeRemovalSkip {
        path: path.to_owned(),
        reason: SkipReason::Unmanaged,
        blocked_by: None,
        message,
        forceable: None,
    }
}

/// `heldBackByRegistry`: `files` are the plan's `(path, content)` in order,
/// `kept_paths` the paths not restored, in the order they were found.
pub fn held_back_by_registry(
    files: &[(String, String)],
    kept_paths: &[String],
) -> Option<HeldBack> {
    let mut held = HeldBack::default();
    // `new Map(...)`: a later file of the same path wins.
    let content: HashMap<&str, &str> = files
        .iter()
        .map(|(p, c)| (p.as_str(), c.as_str()))
        .collect();
    for registry in kept_paths {
        let Some((root, kind)) = registry_match(registry) else {
            continue;
        };
        let plugins_dir = format!("{root}/plugins");
        let cache = format!("{plugins_dir}/cache/");
        let installed = format!("{plugins_dir}/installed_plugins.json");
        let file = &registry[plugins_dir.len() + 1..];
        let registered = harness_tap_registered(content.get(installed.as_str()).copied());
        if kind == "installed_plugins" {
            let mut names = Vec::new();
            for key in &registered {
                let mut parts = key.split('@');
                let (name, marketplace) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
                if name.is_empty() || marketplace.is_empty() {
                    continue;
                }
                held.prefixes.push(format!("{cache}{marketplace}/{name}/"));
                held.enabled_keys.push(key.clone());
                names.push(key.clone());
            }
            if !names.is_empty() {
                let verb = if names.len() == 1 {
                    "it is"
                } else {
                    "they are"
                };
                held.skips.push(skip(
                    registry,
                    format!(
                        "Skipped restoring {} ({file} was kept as it is, so {verb} not registered there).",
                        listed(&names, "plugin")
                    ),
                ));
            }
        } else {
            let marketplaces = json_keys(content.get(registry.as_str()).copied());
            for marketplace in &marketplaces {
                held.prefixes.push(format!("{cache}{marketplace}/"));
                held.prefixes
                    .push(format!("{plugins_dir}/marketplaces/{marketplace}/"));
                let suffix = format!("@{marketplace}");
                for key in registered
                    .iter()
                    .cloned()
                    .chain(plugins_in_cache(files, &cache))
                {
                    if key.ends_with(&suffix) {
                        held.enabled_keys.push(key);
                    }
                }
            }
            if !marketplaces.is_empty() {
                let one = marketplaces.len() == 1;
                held.skips.push(skip(
                    registry,
                    format!(
                        "Skipped restoring {} and {} plugins ({file} was kept as it is, so {} not registered there).",
                        listed(&marketplaces, "marketplace"),
                        if one { "its" } else { "their" },
                        if one { "it is" } else { "they are" },
                    ),
                ));
            }
        }
    }
    hold_back_blocked_plugins(kept_paths, &content, &mut held);
    let touched = held.prefixes.iter().any(|prefix| {
        files
            .iter()
            .any(|(path, _)| path.starts_with(prefix.as_str()))
    });
    if !touched && held.enabled_keys.is_empty() {
        return None;
    }
    let mut enabled = Vec::new();
    for key in std::mem::take(&mut held.enabled_keys) {
        push_unique(&mut enabled, key);
    }
    held.enabled_keys = enabled;
    let mut records = Vec::new();
    for key in std::mem::take(&mut held.record_keys) {
        push_unique(&mut records, key);
    }
    held.record_keys = records;
    Some(held)
}

/// `holdBackBlockedPlugins`: a plugin some of whose files cannot be put back
/// is not restored at all, nor registered, nor enabled.
fn hold_back_blocked_plugins(
    kept_paths: &[String],
    content: &HashMap<&str, &str>,
    held: &mut HeldBack,
) {
    let mut done: Vec<String> = Vec::new();
    for path in kept_paths {
        let Some((root, marketplace, name)) = cache_file_match(path) else {
            continue;
        };
        let key = format!("{name}@{marketplace}");
        let id = format!("{root}/{key}");
        if done.contains(&id) {
            continue;
        }
        let installed = format!("{root}/plugins/installed_plugins.json");
        if !harness_tap_registered(content.get(installed.as_str()).copied()).contains(&key) {
            continue;
        }
        done.push(id);
        held.prefixes
            .push(format!("{root}/plugins/cache/{marketplace}/{name}/"));
        held.enabled_keys.push(key.clone());
        held.record_keys.push(key.clone());
        held.skips.push(skip(
            path,
            format!("Skipped restoring plugin {key} as a whole: some of its files cannot be put back, so it is not registered or enabled either."),
        ));
    }
}

/// `objectOf`: a JSON object, not an array.
fn object_of(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

fn enabled_plugins_of(raw: Option<&str>) -> Map<String, Value> {
    object_of(parse(raw).as_ref().and_then(|v| v.get("enabledPlugins")))
        .cloned()
        .unwrap_or_default()
}

/// `/^\{\n( +)"/` on the content, else 2; `JSON.stringify` caps the indent at 10.
fn indent_of(content: &str) -> String {
    let n = content
        .strip_prefix("{\n")
        .and_then(|rest| {
            let spaces = rest.len() - rest.trim_start_matches(' ').len();
            (spaces > 0 && rest[spaces..].starts_with('"')).then_some(spaces)
        })
        .unwrap_or(2);
    " ".repeat(n.min(10))
}

fn rewritten(original: &str, value: &Value) -> String {
    let tail = if original.ends_with('\n') { "\n" } else { "" };
    format!(
        "{}{tail}",
        emit_rs::json::stringify(value, &indent_of(original))
    )
}

/// `next[key] = onDisk[key]` when the live file has the key, else `delete
/// next[key]`. The keys are plugin refs (`name@marketplace`), never a name
/// every object inherits.
fn keep_as_on_disk(
    next: &mut Map<String, Value>,
    keys: &[String],
    on_disk: Option<&Map<String, Value>>,
) {
    for key in keys {
        match on_disk.and_then(|m| m.get(key)) {
            Some(value) => crate::js_assign(next, key, value.clone()),
            None => {
                next.shift_remove(key);
            }
        }
    }
}

/// `withoutEnabledKeys`: the settings content with the held back keys left
/// as they are on disk now: dropped when the live file has no such key, never
/// dropped when it does.
pub fn without_enabled_keys(content: &str, keys: &[String], live: Option<&str>) -> String {
    if keys.is_empty() {
        return content.to_owned();
    }
    let Ok(Value::Object(mut parsed)) = serde_json::from_str::<Value>(content) else {
        return content.to_owned();
    };
    let Some(enabled) = parsed
        .get("enabledPlugins")
        .filter(|e| e.is_object() || e.is_array())
    else {
        return content.to_owned();
    };
    let mut next: Map<String, Value> = js_spread(enabled).into_iter().collect();
    let on_disk = enabled_plugins_of(live);
    keep_as_on_disk(&mut next, keys, Some(&on_disk));
    parsed.insert("enabledPlugins".into(), Value::Object(next));
    rewritten(content, &Value::Object(parsed))
}

const MERGED_SETTINGS_FIELDS: [&str; 2] = ["enabledPlugins", "extraKnownMarketplaces"];

/// `withSnapshotSettingsKeys`: the live settings with the snapshot's
/// `enabledPlugins` and `extraKnownMarketplaces` entries it lacks added, key
/// by key. An entry the live file has is never changed. `None` when either
/// side is not a JSON object, `live` itself when there is nothing to add.
pub fn with_snapshot_settings_keys(snapshot: &str, live: &str) -> Option<String> {
    let wanted: Value = serde_json::from_str(snapshot).ok()?;
    let current: Value = serde_json::from_str(live).ok()?;
    let (wanted, current) = (wanted.as_object()?, current.as_object()?);
    let mut next = current.clone();
    let mut added = false;
    for field in MERGED_SETTINGS_FIELDS {
        let Some(from) = object_of(wanted.get(field)) else {
            continue;
        };
        let have = match current.get(field) {
            None => Map::new(),
            Some(value) => match value.as_object() {
                Some(m) => m.clone(),
                None => continue,
            },
        };
        let mut merged = have;
        for (key, value) in ordered_entries(from) {
            if crate::js_in(&merged, key) {
                continue;
            }
            crate::js_assign(&mut merged, key, value.clone());
            added = true;
        }
        next.insert(field.to_owned(), Value::Object(merged));
    }
    if !added {
        return Some(live.to_owned());
    }
    Some(rewritten(live, &Value::Object(next)))
}

/// `withoutInstalledRecords`: installed_plugins.json content without the
/// records of the held back plugins, except where the live file has the ref.
pub fn without_installed_records(content: &str, refs: &[String], live: Option<&str>) -> String {
    if refs.is_empty() {
        return content.to_owned();
    }
    let Ok(Value::Object(mut parsed)) = serde_json::from_str::<Value>(content) else {
        return content.to_owned();
    };
    let Some(plugins) = object_of(parsed.get("plugins")) else {
        return content.to_owned();
    };
    let mut next = plugins.clone();
    let on_disk = match live {
        None => None,
        Some(live) => match serde_json::from_str::<Value>(live) {
            // `JSON.parse(live).plugins` throws on bad JSON and on `null`.
            Err(_) | Ok(Value::Null) => return content.to_owned(),
            Ok(v) => object_of(v.get("plugins")).cloned(),
        },
    };
    keep_as_on_disk(&mut next, refs, on_disk.as_ref());
    parsed.insert("plugins".into(), Value::Object(next));
    rewritten(content, &Value::Object(parsed))
}

/// `registersNoPlugin`: the content's `plugins` is an empty object.
pub fn registers_no_plugin(content: &str) -> bool {
    serde_json::from_str::<Value>(content)
        .ok()
        .and_then(|v| {
            v.get("plugins")
                .and_then(Value::as_object)
                .map(Map::is_empty)
        })
        .unwrap_or(false)
}
