//! The Claude marketplace registrations of
//! `src/services/claude-marketplace-registration.ts` that `emitHostPluginTrees`
//! writes: `claudeMarketplaceSourceForUrl`, `claudeMarketplaceEntryOwner` and
//! `emitClaudeMarketplaceRegistrations`. Nothing is written to disk here: the
//! registrations are serialized files, `known_marketplaces.json` merged entry
//! by entry (every other marketplace kept as it is, an entry HarnessTap did not
//! write left alone).
//!
//! Errors as the original's (`${name}: ${message}`). Held (`Held:` error):
//! JSON `serde_json` refuses where `JSON.parse` may read it (the original
//! would read such a `known_marketplaces.json` as empty and rewrite it). A
//! marketplace named after an `Object.prototype` property without an entry
//! of its own reads as the original reads it: the inherited value.

use crate::runtime_modules::HELD_PREFIX;
use fs_layer_rs::claude_marketplace_registration::{
    harness_tap_claude_marketplace_dir, harness_tap_claude_marketplace_manifest_path,
    marketplace_plugin_source,
};
use serde_json::{Map, Value, json};

/// `CLAUDE_KNOWN_MARKETPLACES_PATH`.
pub const CLAUDE_KNOWN_MARKETPLACES_PATH: &str = ".claude/plugins/known_marketplaces.json";

use crate::host_serialize::OBJECT_PROTOTYPE_KEYS;

/// `ClaudeMarketplacePlugin`.
#[derive(Clone, Debug, PartialEq)]
pub struct ClaudeMarketplacePlugin {
    pub name: String,
    pub version: Value,
    pub relative_root: String,
}

/// `ClaudeMarketplaceEntryOwner`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    HarnessTap,
    ClaudeChanged,
    Foreign,
}

/// `JSON.parse(text)`: `Ok(None)` where it throws, held where `serde_json`
/// may refuse a text it reads.
fn parse_json(path: &str, text: &str) -> Result<Option<Value>, String> {
    match serde_json::from_str::<Value>(text) {
        Ok(value) => Ok(Some(value)),
        Err(e) => {
            let message = e.to_string();
            if ["surrogate", "hex escape", "out of range", "recursion limit"]
                .iter()
                .any(|m| message.contains(m))
            {
                Err(format!(
                    "{HELD_PREFIX}Claude marketplace registration would read {path}, which JSON.parse may read where serde_json fails ({message})"
                ))
            } else {
                Ok(None)
            }
        }
    }
}

/// `readFileSync(path, "utf-8")` then `JSON.parse`, `Ok(None)` on any failure.
fn read_json_file(path: &str) -> Result<Option<Value>, String> {
    match std::fs::read(path) {
        Ok(bytes) => parse_json(path, &String::from_utf8_lossy(&bytes)),
        Err(_) => Ok(None),
    }
}

/// JavaScript's `\s`.
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// `claudeMarketplaceSourceForUrl(url)`: `{ source: "github", repo }` for a
/// GitHub URL (`/^(?:https?:\/\/|git@)github\.com[/:]([^/\s]+)\/([^/\s]+?)(?:\.git)?\/?$/`),
/// else `{ source: "git", url }`.
pub fn claude_marketplace_source_for_url(url: &str) -> Value {
    let url = models_rs::js_trim(url);
    let github = || -> Option<String> {
        let rest = ["https://", "http://", "git@"]
            .iter()
            .find_map(|p| url.strip_prefix(p))?
            .strip_prefix("github.com")?;
        let rest = rest.strip_prefix('/').or_else(|| rest.strip_prefix(':'))?;
        let rest = rest.strip_suffix('/').unwrap_or(rest);
        let (owner, repo) = rest.split_once('/')?;
        let ok = |s: &str| !s.is_empty() && !s.contains('/') && !s.chars().any(is_js_space);
        if !ok(owner) || !ok(repo) {
            return None;
        }
        let repo = match repo.strip_suffix(".git") {
            Some(stem) if !stem.is_empty() => stem,
            _ => repo,
        };
        Some(format!("{owner}/{repo}"))
    };
    match github() {
        Some(repo) => json!({ "source": "github", "repo": repo }),
        None => json!({ "source": "git", "url": url }),
    }
}

/// `hasHarnessTapMarketplaceManifest`, held as `parse_json` is.
fn has_harness_tap_marketplace_manifest(
    home_root: &str,
    marketplace: &str,
) -> Result<bool, String> {
    let path = crate::js::join(&[
        home_root,
        &harness_tap_claude_marketplace_manifest_path(marketplace),
    ]);
    if !crate::js::exists(&path) {
        return Ok(false);
    }
    Ok(read_json_file(&path)?.is_some_and(|v| {
        v.as_object()
            .and_then(|m| m.get("owner"))
            .and_then(Value::as_object)
            .is_some_and(|o| o.get("name").and_then(Value::as_str) == Some("HarnessTap"))
    }))
}

/// `hasPluginTreeRecord`: HarnessTap once made plugin trees in the folder it
/// registers for `marketplace`.
fn has_plugin_tree_record(
    env: &dyn db_rs::paths::Env,
    home_root: &str,
    marketplace: &str,
) -> Result<bool, String> {
    let path = crate::js::join(&[
        &db_rs::paths::harnesstap_dir_for_home_root(env, home_root),
        "cache",
        "marketplace-plugin-trees.json",
    ]);
    let Some(parsed) = read_json_file(&path)? else {
        return Ok(false);
    };
    let Some(trees) = parsed
        .as_object()
        .and_then(|m| m.get("trees"))
        .and_then(Value::as_object)
    else {
        return Ok(false);
    };
    let prefix = format!(
        "{}/",
        crate::js::join(&[home_root, &harness_tap_claude_marketplace_dir(marketplace)])
    );
    Ok(trees.keys().any(|target| target.starts_with(&prefix)))
}

/// `sameJson(a, b)`.
fn same_json(a: Option<&Value>, b: &Value) -> bool {
    match (a, b) {
        (Some(Value::Object(a)), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, v)| b.get(k).is_some_and(|w| same_json(Some(v), w)))
        }
        (Some(Value::Array(a)), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(v, w)| same_json(Some(v), w))
        }
        (Some(Value::Object(_) | Value::Array(_)), _) | (_, Value::Object(_) | Value::Array(_)) => {
            false
        }
        (Some(Value::Null), Value::Null) => true,
        (Some(a), b) => crate::js::strict_equal_primitives(a, b),
        (None, _) => false,
    }
}

/// `claudeMarketplaceEntryOwner(homeRoot, marketplace, entry)`.
pub fn claude_marketplace_entry_owner(
    env: &dyn db_rs::paths::Env,
    home_root: &str,
    marketplace: &str,
    entry: &Value,
) -> Result<Owner, String> {
    let Value::Object(entry) = entry else {
        return Ok(Owner::Foreign);
    };
    let location = crate::js::join(&[home_root, &harness_tap_claude_marketplace_dir(marketplace)]);
    if entry.get("installLocation").and_then(Value::as_str) != Some(location.as_str()) {
        return Ok(
            if has_harness_tap_marketplace_manifest(home_root, marketplace)? {
                Owner::ClaudeChanged
            } else {
                Owner::Foreign
            },
        );
    }
    let manifest = crate::js::join(&[
        home_root,
        &harness_tap_claude_marketplace_manifest_path(marketplace),
    ]);
    if crate::js::exists(&manifest)
        && !has_harness_tap_marketplace_manifest(home_root, marketplace)?
    {
        return Ok(if has_plugin_tree_record(env, home_root, marketplace)? {
            Owner::ClaudeChanged
        } else {
            Owner::Foreign
        });
    }
    const KEYS: [&str; 4] = ["source", "installLocation", "lastUpdated", "autoUpdate"];
    if entry.keys().any(|k| !KEYS.contains(&k.as_str())) {
        return Ok(Owner::ClaudeChanged);
    }
    if !matches!(entry.get("autoUpdate"), None | Some(Value::Bool(false))) {
        return Ok(Owner::ClaudeChanged);
    }
    let last_updated = entry.get("lastUpdated").and_then(Value::as_str);
    if last_updated.is_none_or(str::is_empty) {
        return Ok(Owner::ClaudeChanged);
    }
    if let Some(url) = crate::install_root::remote_marketplace_url(env, home_root, marketplace)?
        && !same_json(
            entry.get("source"),
            &claude_marketplace_source_for_url(&url),
        )
    {
        return Ok(Owner::ClaudeChanged);
    }
    Ok(Owner::HarnessTap)
}

/// `harnessTapRegisteredSources(homeRoot, knownRaw)`: the `source` of each entry of
/// `knownRaw` (`known_marketplaces.json` text) that HarnessTap wrote and nothing changed since.
/// Text that does not parse, or is not an object, has none.
pub fn harness_tap_registered_sources(
    env: &dyn db_rs::paths::Env,
    home_root: &str,
    known_raw: Option<&str>,
) -> Result<Map<String, Value>, String> {
    let mut sources = Map::new();
    let Some(text) = known_raw.filter(|t| !t.is_empty()) else {
        return Ok(sources);
    };
    let Some(Value::Object(known)) = parse_json(CLAUDE_KNOWN_MARKETPLACES_PATH, text)? else {
        return Ok(sources);
    };
    for (marketplace, entry) in &known {
        if !entry.get("source").is_some_and(Value::is_object) {
            continue;
        }
        if claude_marketplace_entry_owner(env, home_root, marketplace, entry)? == Owner::HarnessTap
        {
            sources.insert(marketplace.clone(), entry["source"].clone());
        }
    }
    Ok(sources)
}

fn warning(path: &str, category: &str, message: String) -> Value {
    json!({
        "harness": "claude-code",
        "path": path,
        "category": category,
        "message": message,
        "alias_harnesses": [],
    })
}

/// `files[index] = { path, content }`, or a new file.
fn put_file(files: &mut Vec<Value>, path: &str, content: String) {
    let file = json!({ "path": path, "content": content });
    match files.iter().position(|f| f["path"] == path) {
        Some(index) => files[index] = file,
        None => files.push(file),
    }
}

/// `writeHarnessTapMarketplaceManifest`.
fn write_manifest(
    files: &mut Vec<Value>,
    marketplace: &str,
    url: &str,
    plugins: &[ClaudeMarketplacePlugin],
) {
    let mut sorted: Vec<&ClaudeMarketplacePlugin> = plugins.iter().collect();
    sorted.sort_by(|a, b| collate_rs::locale_compare(&a.name, &b.name));
    let manifest = json!({
        "name": marketplace,
        "owner": { "name": "HarnessTap" },
        "description": format!("Plugins HarnessTap installed from {url}."),
        "plugins": sorted.iter().map(|p| json!({
            "name": p.name,
            "version": p.version,
            "source": marketplace_plugin_source(&p.name),
        })).collect::<Vec<_>>(),
    });
    put_file(
        files,
        &harness_tap_claude_marketplace_manifest_path(marketplace),
        emit_rs::json::to_file_string(&manifest),
    );
}

/// `emitClaudeMarketplaceRegistrations(files, homeRoot, byMarketplace, surfaceWarnings)`:
/// the marketplaces Claude Code can resolve after the write, in the order
/// they were added.
pub fn emit_claude_marketplace_registrations(
    env: &dyn db_rs::paths::Env,
    clock: &dyn models_rs::Clock,
    files: &mut Vec<Value>,
    home_root: &str,
    by_marketplace: &[(String, Vec<ClaudeMarketplacePlugin>)],
    warnings: &mut Vec<Value>,
) -> Result<Vec<String>, String> {
    let mut registered: Vec<String> = Vec::new();
    if by_marketplace.is_empty() {
        return Ok(registered);
    }
    let pending = files
        .iter()
        .find(|f| f["path"] == CLAUDE_KNOWN_MARKETPLACES_PATH)
        .map(|f| crate::js::to_string(&f["content"]));
    // The original reads the file before it looks at the pending one.
    let on_disk = crate::host_serialize::read_live(&crate::js::join(&[
        home_root,
        CLAUDE_KNOWN_MARKETPLACES_PATH,
    ]))?;
    let raw = pending.or(on_disk);
    // `readKnownMarketplaces`: `{}` for no text, text that does not parse, or
    // anything but an object.
    let mut known: Map<String, Value> = match raw.as_deref() {
        Some(text) if !text.is_empty() => match parse_json(CLAUDE_KNOWN_MARKETPLACES_PATH, text)? {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        },
        _ => Map::new(),
    };
    let mut changed = false;
    let mut sorted: Vec<&(String, Vec<ClaudeMarketplacePlugin>)> = by_marketplace.iter().collect();
    sorted.sort_by(|a, b| collate_rs::locale_compare(&a.0, &b.0));
    for (marketplace, plugins) in sorted {
        // `known[marketplace]` reads an inherited `Object.prototype` property
        // when there is no own entry: a function for most names (foreign),
        // `Object.prototype` itself for `__proto__` (an object without keys).
        let existing = known.get(marketplace).cloned();
        let owner = match &existing {
            None if marketplace == "__proto__" => {
                claude_marketplace_entry_owner(env, home_root, marketplace, &json!({}))?
            }
            None if OBJECT_PROTOTYPE_KEYS.contains(&marketplace.as_str()) => Owner::Foreign,
            None => Owner::HarnessTap,
            Some(entry) => claude_marketplace_entry_owner(env, home_root, marketplace, entry)?,
        };
        let add = |registered: &mut Vec<String>| {
            if !registered.contains(marketplace) {
                registered.push(marketplace.clone());
            }
        };
        if owner == Owner::Foreign {
            add(&mut registered);
            continue;
        }
        let Some(url) = crate::install_root::remote_marketplace_url(env, home_root, marketplace)?
        else {
            warnings.push(warning(
                CLAUDE_KNOWN_MARKETPLACES_PATH,
                "claude-marketplace",
                format!("HarnessTap does not know where marketplace {marketplace} comes from, so Claude Code cannot load its plugins. Add it with `ht marketplace add`."),
            ));
            continue;
        };
        if owner == Owner::ClaudeChanged {
            warnings.push(warning(
                CLAUDE_KNOWN_MARKETPLACES_PATH,
                "claude-marketplace-changed",
                format!("Claude Code changed the entry for marketplace {marketplace} in ~/{CLAUDE_KNOWN_MARKETPLACES_PATH} after HarnessTap registered it, so HarnessTap leaves it as it is."),
            ));
            write_manifest(files, marketplace, &url, plugins);
            add(&mut registered);
            continue;
        }
        let prior = existing
            .as_ref()
            .and_then(Value::as_object)
            .and_then(|e| e.get("lastUpdated"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        known.insert(
            marketplace.clone(),
            json!({
                "source": claude_marketplace_source_for_url(&url),
                "installLocation": crate::js::join(&[home_root, &harness_tap_claude_marketplace_dir(marketplace)]),
                "lastUpdated": prior.unwrap_or_else(|| clock.now_iso()),
                "autoUpdate": false,
            }),
        );
        changed = true;
        write_manifest(files, marketplace, &url, plugins);
        add(&mut registered);
    }
    if changed {
        put_file(
            files,
            CLAUDE_KNOWN_MARKETPLACES_PATH,
            emit_rs::json::to_file_string(&Value::Object(known)),
        );
    }
    Ok(registered)
}
