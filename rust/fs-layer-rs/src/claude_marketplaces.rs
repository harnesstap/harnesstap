//! The port of `src/services/claude-settings-marketplaces.ts`: the
//! `extraKnownMarketplaces` entries of `~/.claude/settings.json` HarnessTap
//! added, with a hash of each entry as written, in
//! `<harnesstap>/cache/claude-settings-marketplaces.json`.

use crate::removed_ownership::safe_snapshot_id;
use crate::{as_record, js_assign, js_in, parse_json, read_text, resolve, write_json_file};
use db_rs::paths::harnesstap_dir;
use emit_rs::js::ordered_entries;
use models_rs::Ctx;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

fn records_path(ctx: &Ctx) -> String {
    format!(
        "{}/cache/claude-settings-marketplaces.json",
        harnesstap_dir(ctx.env)
    )
}

fn snapshot_file(ctx: &Ctx, snapshot_id: &str) -> Option<String> {
    safe_snapshot_id(snapshot_id).then(|| {
        format!(
            "{}/cache/removed-ownership/{snapshot_id}.marketplaces.json",
            harnesstap_dir(ctx.env)
        )
    })
}

fn read_json(path: &str) -> Option<Value> {
    read_text(path).and_then(|t| parse_json(&t))
}

fn read_records(ctx: &Ctx) -> Map<String, Value> {
    match read_json(&records_path(ctx)) {
        Some(Value::Object(p)) if p.get("version") == Some(&json!(1)) => p
            .get("files")
            .and_then(as_record)
            .cloned()
            .unwrap_or_default(),
        _ => Map::new(),
    }
}

fn write_records(ctx: &Ctx, files: &Map<String, Value>) {
    write_json_file(&records_path(ctx), &json!({ "version": 1, "files": files }));
}

/// `canonicalJson`: JSON with object keys sorted (UTF-16 order).
fn canonical_json(value: &Value) -> String {
    match value {
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(canonical_json)
                .collect::<Vec<_>>()
                .join(",")
        ),
        Value::Object(map) => {
            let mut keys: Vec<String> = map.keys().cloned().collect();
            crate::js_sort(&mut keys);
            format!(
                "{{{}}}",
                keys.iter()
                    .map(|k| format!("{}:{}", emit_rs::js::quote(k), canonical_json(&map[k])))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        other => emit_rs::json::stringify(other, ""),
    }
}

fn sha256(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn entry_hash(entry: &Value) -> String {
    sha256(&canonical_json(entry))
}

/// `matchesRecorded`: the hash as now written, or as records written before
/// the key order was ignored.
fn matches_recorded(recorded: Option<&Value>, entry: &Value) -> bool {
    match recorded {
        None => false,
        Some(r) => {
            let r = r.as_str();
            r == Some(entry_hash(entry).as_str())
                || r == Some(sha256(&emit_rs::json::stringify(entry, "")).as_str())
        }
    }
}

/// `entriesIn`: `None` when the text is missing or not JSON.
fn entries_in(raw: Option<&str>) -> Option<Map<String, Value>> {
    let parsed = parse_json(raw?)?;
    if parsed.is_null() {
        return None;
    }
    Some(
        parsed
            .get("extraKnownMarketplaces")
            .and_then(as_record)
            .cloned()
            .unwrap_or_default(),
    )
}

fn hashes(records: &Map<String, Value>, key: &str) -> Map<String, Value> {
    records
        .get(key)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

/// `isHarnessTapSettingsMarketplace`.
pub fn is_harness_tap_settings_marketplace(
    ctx: &Ctx,
    settings_path: &str,
    name: &str,
    entry: &Value,
) -> bool {
    matches_recorded(
        hashes(&read_records(ctx), &resolve(&[settings_path])).get(name),
        entry,
    )
}

/// `recordAddedSettingsMarketplaces`: record the entries `after` added.
pub fn record_added_settings_marketplaces(
    ctx: &Ctx,
    settings_path: &str,
    before: Option<&str>,
    after: &str,
) {
    let now = entries_in(Some(after)).unwrap_or_default();
    let was = entries_in(before).unwrap_or_default();
    let added: Vec<String> = ordered_entries(&now)
        .into_iter()
        .map(|(k, _)| k.clone())
        .filter(|k| !js_in(&was, k))
        .collect();
    if added.is_empty() {
        return;
    }
    let mut records = read_records(ctx);
    let key = resolve(&[settings_path]);
    let mut next = hashes(&records, &key);
    for name in added {
        let hash = entry_hash(now.get(&name).unwrap_or(&Value::Null));
        js_assign(&mut next, &name, json!(hash));
    }
    js_assign(&mut records, &key, Value::Object(next));
    write_records(ctx, &records);
}

/// `forgetMissingSettingsMarketplaces`: forget the recorded entries the file
/// no longer has with the same value; with a snapshot id the removed ones are
/// saved for a revert.
pub fn forget_missing_settings_marketplaces(
    ctx: &Ctx,
    settings_path: &str,
    snapshot_id: Option<&str>,
) {
    let key = resolve(&[settings_path]);
    let mut records = read_records(ctx);
    let recorded = hashes(&records, &key);
    if recorded.is_empty() {
        return;
    }
    let now = entries_in(read_text(&key).as_deref()).unwrap_or_default();
    let entries = ordered_entries(&recorded);
    let gone: Vec<(String, Value)> = entries
        .iter()
        .filter(|(name, _)| !js_in(&now, name))
        .map(|(n, h)| ((*n).clone(), (*h).clone()))
        .collect();
    let stale: Vec<String> = entries
        .iter()
        .filter(|(name, hash)| {
            js_in(&now, name)
                && !matches_recorded(Some(hash), now.get(*name).unwrap_or(&Value::Null))
        })
        .map(|(n, _)| (*n).clone())
        .collect();
    if gone.is_empty() && stale.is_empty() {
        return;
    }
    let mut rest = Map::new();
    for (name, hash) in &entries {
        if !gone.iter().any(|(g, _)| g == *name) && !stale.contains(name) {
            js_assign(&mut rest, name, (*hash).clone());
        }
    }
    if rest.is_empty() {
        records.shift_remove(&key);
    } else {
        js_assign(&mut records, &key, Value::Object(rest));
    }
    write_records(ctx, &records);
    let Some(file) = snapshot_id
        .filter(|s| !s.is_empty())
        .and_then(|id| snapshot_file(ctx, id))
    else {
        return;
    };
    if gone.is_empty() {
        return;
    }
    let mut saved = match read_json(&file) {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    };
    let mut merged = hashes(&saved, &key);
    for (name, hash) in gone {
        js_assign(&mut merged, &name, hash);
    }
    js_assign(&mut saved, &key, Value::Object(merged));
    write_json_file(&file, &Value::Object(saved));
}

/// `restoreForgottenSettingsMarketplaces`: after a revert restored the file,
/// give back the entries the snapshot's switch removed that the file has
/// again with the same value.
pub fn restore_forgotten_settings_marketplaces(ctx: &Ctx, settings_path: &str, snapshot_id: &str) {
    forget_missing_settings_marketplaces(ctx, settings_path, None);
    let key = resolve(&[settings_path]);
    let saved = snapshot_file(ctx, snapshot_id)
        .and_then(|f| read_json(&f))
        .and_then(|p| p.get(&key).and_then(as_record).cloned());
    let Some(saved) = saved else { return };
    let now = entries_in(read_text(&key).as_deref()).unwrap_or_default();
    let back: Vec<(String, Value)> = ordered_entries(&saved)
        .into_iter()
        .filter(|(name, hash)| {
            js_in(&now, name)
                && matches_recorded(Some(hash), now.get(*name).unwrap_or(&Value::Null))
        })
        .map(|(n, h)| (n.clone(), h.clone()))
        .collect();
    if back.is_empty() {
        return;
    }
    let mut records = read_records(ctx);
    let mut next = hashes(&records, &key);
    for (name, hash) in back {
        js_assign(&mut next, &name, hash);
    }
    js_assign(&mut records, &key, Value::Object(next));
    write_records(ctx, &records);
}
