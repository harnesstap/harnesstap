//! The port of `src/services/managed-entries.ts`: lists HarnessTap writes into files the
//! user also edits, merged entry by entry, and the record of what HarnessTap added.
//!
//! A record maps a list (`permissions.allow`, `hooks.Stop`, `mcpServers.<name>.command`) to
//! the hashes of the entries HarnessTap added there and still manages. With no record,
//! every live entry is kept.

use crate::{is_undefined, parse_json_object, parse_toml, remove_json_path, toml_date};
use emit_rs::js::ordered_entries;
use regex::Regex;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// A record: list name to the hashes of the entries HarnessTap added there.
pub type ManagedEntryRecord = Map<String, Value>;

/// `canonical`: keys in JavaScript sort order at every depth. A TOML date (a `Date` in
/// the original, which has no own keys) is `{}`.
fn canonical(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        Value::Object(map) => {
            if toml_date(value).is_some() {
                return Value::Object(Map::new());
            }
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            Value::Object(
                keys.into_iter()
                    .map(|key| (key.clone(), canonical(&map[key.as_str()])))
                    .collect(),
            )
        }
        other => other.clone(),
    }
}

fn canonical_text(value: &Value) -> String {
    emit_rs::json::stringify(&canonical(value), "")
}

/// `entryHash`: the identity of one list entry in the record (a hash, so the record never
/// holds config values).
pub fn entry_hash(value: &Value) -> String {
    let digest = Sha256::digest(canonical_text(value).as_bytes());
    digest
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// `ListMerge`.
#[derive(Debug, Clone, PartialEq)]
pub struct ListMerge {
    pub list: Vec<Value>,
    pub recorded: Vec<String>,
}

fn hashes(previous: Option<&Value>) -> Vec<&str> {
    previous
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

/// `mergeManagedList`: live entries stay in place; a live entry is removed only when the
/// record says HarnessTap added it and HarnessTap no longer manages it (one copy per
/// recorded hash); managed entries missing from the list are appended. The new record
/// holds the managed entries HarnessTap added now or before, never one the user had.
pub fn merge_managed_list(
    live: Option<&Value>,
    managed: &[Value],
    previous: Option<&Value>,
) -> ListMerge {
    let live_list: &[Value] = live.and_then(Value::as_array).map_or(&[], Vec::as_slice);
    let managed_hashes: Vec<String> = managed.iter().map(entry_hash).collect();
    let ours = hashes(previous);
    let mut removed: Vec<String> = Vec::new();
    let mut live_hashes: Vec<String> = Vec::new();
    let mut list = Vec::new();
    for entry in live_list {
        let hash = entry_hash(entry);
        if ours.contains(&hash.as_str())
            && !managed_hashes.contains(&hash)
            && !removed.contains(&hash)
        {
            removed.push(hash);
            continue;
        }
        live_hashes.push(hash);
        list.push(entry.clone());
    }
    let mut recorded: Vec<String> = Vec::new();
    for (entry, hash) in managed.iter().zip(managed_hashes) {
        if !live_hashes.contains(&hash) {
            list.push(entry.clone());
            live_hashes.push(hash.clone());
            recorded.push(hash);
        } else if ours.contains(&hash.as_str()) && !recorded.contains(&hash) {
            recorded.push(hash);
        }
    }
    ListMerge { list, recorded }
}

/// `mergeManagedLists`: named lists in one section (permission actions, hook events)
/// merged entry by entry. Returns the lists to overlay and the new record for
/// `prefix.<name>`. A list HarnessTap no longer writes but whose record still names entries
/// is cleaned too; when nothing is left in it, its value is `when_empty` (`None`: the
/// overlay's stand-in for `undefined`, which removes the key).
pub fn merge_managed_lists(
    live_section: Option<&Value>,
    managed_section: &Map<String, Value>,
    record: Option<&ManagedEntryRecord>,
    prefix: &str,
    when_empty: Option<Value>,
) -> (Map<String, Value>, ManagedEntryRecord) {
    let empty = Map::new();
    let live = live_section.and_then(Value::as_object).unwrap_or(&empty);
    let mut section = Map::new();
    let mut recorded = Map::new();
    for (name, entries) in ordered_entries(managed_section) {
        let entries: &[Value] = entries.as_array().map_or(&[], Vec::as_slice);
        let key = format!("{prefix}.{name}");
        let merged = merge_managed_list(live.get(name), entries, record.and_then(|r| r.get(&key)));
        section.insert(name.clone(), Value::Array(merged.list));
        if !merged.recorded.is_empty() {
            recorded.insert(
                key,
                Value::Array(merged.recorded.into_iter().map(Value::String).collect()),
            );
        }
    }
    if let Some(record) = record {
        let start = format!("{prefix}.");
        for (key, previous) in ordered_entries(record) {
            let Some(name) = key.strip_prefix(&start) else {
                continue;
            };
            if managed_section.contains_key(name) {
                continue;
            }
            let Some(live_list) = live.get(name).and_then(Value::as_array) else {
                continue;
            };
            let merged = merge_managed_list(live.get(name), &[], Some(previous));
            if merged.list.len() != live_list.len() {
                let value = if merged.list.is_empty() {
                    when_empty.clone().unwrap_or_else(crate::undefined)
                } else {
                    Value::Array(merged.list)
                };
                section.insert(name.to_owned(), value);
            }
        }
    }
    (section, recorded)
}

/// `liveJsonSection`: `key` of the live JSON object, or none when there is none or it does
/// not parse. Errors with [`crate::HELD_JSONC`] as [`parse_json_object`] does.
pub fn live_json_section(raw: Option<&str>, key: &str) -> Result<Option<Value>, String> {
    let Some(raw) = raw else { return Ok(None) };
    Ok(parse_json_object(raw)?.and_then(|map| map.get(key).cloned()))
}

/// `liveTomlSection`: `key` of the live TOML document, or none when there is none or it
/// does not parse.
pub fn live_toml_section(raw: Option<&str>, key: &str) -> Option<Value> {
    parse_toml(raw?).ok()?.get(key).cloned()
}

/// The format of a shared config for [`drop_stale_server_fields`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigFormat {
    Json,
    Toml,
}

fn server_field_key(servers_key: &str, name: &str, field: &str) -> String {
    format!("{servers_key}.{name}.{field}")
}

/// A set value of an overlay entry (the overlay's `undefined` stand-in is unset).
fn set<'a>(entry: &'a Map<String, Value>, field: &str) -> Option<&'a Value> {
    entry.get(field).filter(|v| !is_undefined(v))
}

/// `removeTomlServerField`: `raw` without `field` in the TOML table of server `name`, or
/// none when that cannot be done cleanly (checked by parsing the result back).
fn remove_toml_server_field(
    raw: &str,
    servers_key: &str,
    name: &str,
    field: &str,
    live: &Map<String, Value>,
) -> Option<String> {
    let bare = Regex::new("^[A-Za-z0-9_-]+$").ok()?;
    let quoted = if bare.is_match(name) {
        name.to_owned()
    } else {
        emit_rs::js::quote(name)
    };
    let header = Regex::new(&format!(
        r#"(?mR)^[ \t]*\[[ \t]*{}[ \t]*\.[ \t]*(?:{}|"{}"|'{}')[ \t]*\][ \t]*$"#,
        regex::escape(servers_key),
        regex::escape(&quoted),
        regex::escape(name),
        regex::escape(name),
    ))
    .ok()?;
    let found = header.find(raw)?;
    let after = found.end();
    let next_header = Regex::new(r"\n[ \t]*\[").ok()?;
    let end = next_header
        .find(&raw[after..])
        .map_or(raw.len(), |m| after + m.start());
    let section = &raw[after..end];
    let assignment = Regex::new(&format!(
        r#"\n[ \t]*(?:{}|"{}"|'{}')[ \t]*=[^\n]*"#,
        regex::escape(field),
        regex::escape(field),
        regex::escape(field),
    ))
    .ok()?;
    let at = assignment.find(section)?;
    let next = format!(
        "{}{}{}{}",
        &raw[..after],
        &section[..at.start()],
        &section[at.end()..],
        &raw[end..]
    );
    // Only a one-line assignment can be removed this way: check the result.
    let mut expected = live.clone();
    if let Some(Value::Object(entry)) = expected
        .get_mut(servers_key)
        .and_then(|servers| servers.get_mut(name))
    {
        entry.shift_remove(field);
    }
    let parsed = parse_toml(&next).ok()?;
    (canonical_text(&Value::Object(parsed)) == canonical_text(&Value::Object(expected)))
        .then_some(next)
}

/// `dropStaleServerFields`: for servers HarnessTap now writes without a command (they moved
/// to a remote transport), `existing` without the live `fields` whose value is still what
/// the record says HarnessTap last wrote there. A value the user changed, or one with no
/// record, is kept; so is a TOML field that cannot be removed cleanly. Also returns the
/// record of the fields HarnessTap writes now.
pub fn drop_stale_server_fields(
    existing: Option<&str>,
    format: ConfigFormat,
    servers_key: &str,
    servers: &Map<String, Value>,
    record: Option<&ManagedEntryRecord>,
    fields: &[&str],
    command_field: &str,
) -> Result<(Option<String>, ManagedEntryRecord), String> {
    let empty = Map::new();
    let entries: Vec<(&String, &Map<String, Value>)> = ordered_entries(servers)
        .into_iter()
        .map(|(name, entry)| (name, entry.as_object().unwrap_or(&empty)))
        .collect();
    let mut recorded = Map::new();
    for (name, entry) in &entries {
        for field in fields {
            if let Some(value) = set(entry, field) {
                recorded.insert(
                    server_field_key(servers_key, name, field),
                    Value::Array(vec![Value::String(entry_hash(value))]),
                );
            }
        }
    }
    let (Some(existing), Some(record)) = (existing, record) else {
        return Ok((existing.map(str::to_owned), recorded));
    };
    let live = match format {
        ConfigFormat::Json => parse_json_object(existing)?,
        ConfigFormat::Toml => parse_toml(existing).ok(),
    };
    let Some(mut live) = live else {
        return Ok((Some(existing.to_owned()), recorded));
    };
    if !live.get(servers_key).is_some_and(Value::is_object) {
        return Ok((Some(existing.to_owned()), recorded));
    }
    let mut next = existing.to_owned();
    for (name, entry) in &entries {
        if set(entry, command_field).is_some() {
            continue;
        }
        for field in fields {
            let live_value = live
                .get(servers_key)
                .and_then(|servers| servers.get(name.as_str()))
                .and_then(Value::as_object)
                .and_then(|live_entry| live_entry.get(*field));
            let Some(live_value) = live_value else {
                continue;
            };
            if set(entry, field).is_some() {
                continue;
            }
            let key = server_field_key(servers_key, name, field);
            let hash = entry_hash(live_value);
            if !hashes(record.get(&key)).contains(&hash.as_str()) {
                continue;
            }
            match format {
                ConfigFormat::Json => {
                    next = remove_json_path(
                        &next,
                        &[servers_key.to_owned(), (*name).clone(), (*field).to_owned()],
                    )?;
                }
                ConfigFormat::Toml => {
                    let Some(removed) =
                        remove_toml_server_field(&next, servers_key, name, field, &live)
                    else {
                        continue;
                    };
                    next = removed;
                    if let Some(Value::Object(live_entry)) = live
                        .get_mut(servers_key)
                        .and_then(|servers| servers.get_mut(name.as_str()))
                    {
                        live_entry.shift_remove(*field);
                    }
                }
            }
        }
    }
    Ok((Some(next), recorded))
}
