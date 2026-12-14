//! The port of `src/services/format-preserving-config.ts`: JSON(C) and TOML config edits that
//! keep the file's layout (comments, indentation, line endings).
//!
//! JSON edits go through [`jsonc`], a port of the `jsonc-parser` calls the original makes.
//! TOML reading follows `smol-toml` 1.6 `parse` on top of the `toml` crate, and
//! [`toml_stringify`] is smol-toml's `stringify`.
//!
//! Values are `serde_json::Value`s, iterated in JavaScript key order. A TOML date (smol-toml's
//! `TomlDate`) is an object holding only [`TOML_DATE_KEY`] with its `toISOString()`: it is an
//! object with no own keys for everything but `stringify`, as in the original.

#![forbid(unsafe_code)]

pub mod jsonc;
pub mod managed_entries;

use std::sync::LazyLock;

use emit_rs::js::{is_space, ordered_entries, quote};
use regex::Regex;
use serde_json::{Map, Value};

pub use toml_doc::{parse_toml, toml_stringify};

mod toml_doc;

/// The key of the object that stands for a TOML date; its value is the date's `toISOString()`.
pub const TOML_DATE_KEY: &str = "\u{0}toml-date";

/// The `toISOString()` of a TOML date value.
pub fn toml_date(value: &Value) -> Option<&str> {
    match value {
        Value::Object(map) if map.len() == 1 => map.get(TOML_DATE_KEY)?.as_str(),
        _ => None,
    }
}

/// The key of the object that stands for `undefined` as a property value in an overlay (an
/// own key whose value JSON drops).
pub const UNDEFINED_KEY: &str = "\u{0}undefined";

/// `undefined`, as an overlay property value.
pub fn undefined() -> Value {
    let mut map = Map::new();
    map.insert(UNDEFINED_KEY.into(), Value::Bool(true));
    Value::Object(map)
}

/// Whether `value` stands for `undefined`.
pub fn is_undefined(value: &Value) -> bool {
    matches!(value, Value::Object(map) if map.len() == 1 && map.contains_key(UNDEFINED_KEY))
}

/// The record `value` is, unless it stands for `undefined` (`isRecord`).
fn as_record(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object().filter(|_| !is_undefined(value))
}

/// `value` as `JSON.stringify` writes it: properties that are `undefined` are dropped.
fn strip_undefined(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(_, v)| !is_undefined(v))
                .map(|(k, v)| (k.clone(), strip_undefined(v)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|v| {
                    if is_undefined(v) {
                        Value::Null
                    } else {
                        strip_undefined(v)
                    }
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

/// `Object.entries(record)`: own keys in JavaScript order (none for a TOML date or
/// `undefined`).
fn entries(map: &Map<String, Value>) -> Vec<(&String, &Value)> {
    if map.len() == 1 && (map.contains_key(TOML_DATE_KEY) || map.contains_key(UNDEFINED_KEY)) {
        return Vec::new();
    }
    ordered_entries(map)
}

/// Keys every plain object inherits from `Object.prototype`: `key in object` is true for them
/// and `object[key]` is a function.
fn inherited(key: &str) -> bool {
    matches!(
        key,
        "constructor"
            | "hasOwnProperty"
            | "isPrototypeOf"
            | "propertyIsEnumerable"
            | "toLocaleString"
            | "toString"
            | "valueOf"
            | "__proto__"
            | "__defineGetter__"
            | "__defineSetter__"
            | "__lookupGetter__"
            | "__lookupSetter__"
    )
}

/// `key in record`.
fn has_key(map: &Map<String, Value>, key: &str) -> bool {
    inherited(key) || entries(map).iter().any(|(k, _)| *k == key)
}

/// `record[key]` for an own key.
fn own<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    entries(map)
        .into_iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v)
}

/// `ensureTrailingNewline(text)`.
pub fn ensure_trailing_newline(text: &str) -> String {
    if text.is_empty() || text.ends_with('\n') {
        text.to_owned()
    } else {
        format!("{text}\n")
    }
}

/// `canonicalJson(value)`; `None` stands for `undefined` (where `JSON.stringify` returns
/// `undefined` too).
pub fn canonical_json(value: Option<&Value>) -> Option<String> {
    let value = value.filter(|v| !is_undefined(v))?;
    Some(match value {
        Value::Array(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(|v| canonical_json(Some(v)).unwrap_or_default())
                .collect();
            format!("[{}]", parts.join(","))
        }
        Value::Object(map) => {
            let mut keys: Vec<(&String, &Value)> = entries(map);
            // `Array.prototype.sort` compares UTF-16 code units.
            keys.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
            let parts: Vec<String> = keys
                .into_iter()
                .map(|(k, v)| {
                    // A template literal prints `undefined` as is.
                    format!(
                        "{}:{}",
                        quote(k),
                        canonical_json(Some(v)).unwrap_or_else(|| "undefined".into())
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        other => emit_rs::json::stringify(other, ""),
    })
}

/// `managedKeyShape(overlay, mergeObjectKeys)`: every top-level key the overlay writes
/// (`true`), and under each of `merge_object_keys` each entry with the keys it writes in it
/// (`true` when the entry is not an object).
pub fn managed_key_shape(overlay: &Map<String, Value>, merge_object_keys: &[String]) -> Value {
    let mut shape = Map::new();
    for (key, value) in ordered_entries(overlay) {
        let Some(value) = as_record(value).filter(|_| merge_object_keys.contains(key)) else {
            jsonc::js_assign(&mut shape, key, Value::Bool(true));
            continue;
        };
        let mut records = Map::new();
        for (name, entry) in ordered_entries(value) {
            let kept = match as_record(entry) {
                Some(entry) => Value::Array(
                    ordered_entries(entry)
                        .into_iter()
                        .map(|(k, _)| Value::String(k.clone()))
                        .collect(),
                ),
                None => Value::Bool(true),
            };
            jsonc::js_assign(&mut records, name, kept);
        }
        jsonc::js_assign(&mut shape, key, Value::Object(records));
    }
    Value::Object(shape)
}

/// `{ "#not-an-object": value }`: a value found where the shape expects an object.
fn not_an_object(value: &Value) -> Value {
    let mut map = Map::new();
    map.insert("#not-an-object".into(), value.clone());
    Value::Object(map)
}

/// `managedKeysProjection(path, content, shape)`: the canonical JSON of the values `shape`
/// names in the file (`.toml` paths parse as TOML, others as JSON), or `None` when it does not
/// parse. Errors with [`HELD_JSONC`] as [`parse_json_object`] does.
pub fn managed_keys_projection(
    path: &str,
    content: &str,
    shape: &Value,
) -> Result<Option<String>, String> {
    // `/\.toml$/i`.
    let toml = path.len() >= 5
        && path.is_char_boundary(path.len() - 5)
        && path[path.len() - 5..].eq_ignore_ascii_case(".toml");
    let parsed = if toml {
        parse_toml(content).ok()
    } else {
        parse_json_object(content)?
    };
    let Some(parsed) = parsed else {
        return Ok(None);
    };
    let empty = Map::new();
    let shape_map = shape.as_object().unwrap_or(&empty);
    let mut projection = Map::new();
    for (key, key_shape) in ordered_entries(shape_map) {
        let Some(value) = own(&parsed, key) else {
            continue;
        };
        let entries_shape = match (key_shape, value) {
            (Value::Object(entries_shape), Value::Object(_)) => entries_shape,
            (Value::Bool(true), _) => {
                jsonc::js_assign(&mut projection, key, value.clone());
                continue;
            }
            _ => {
                jsonc::js_assign(&mut projection, key, not_an_object(value));
                continue;
            }
        };
        let Value::Object(value) = value else {
            unreachable!()
        };
        let mut records = Map::new();
        for (name, entry_shape) in ordered_entries(entries_shape) {
            let Some(entry) = own(value, name) else {
                continue;
            };
            let next = match (entry_shape, entry) {
                (Value::Bool(true), _) => entry.clone(),
                (Value::Array(keys), Value::Object(entry_map)) => {
                    let mut kept = Map::new();
                    for k in keys.iter().filter_map(Value::as_str) {
                        if let Some(v) = own(entry_map, k) {
                            jsonc::js_assign(&mut kept, k, v.clone());
                        }
                    }
                    Value::Object(kept)
                }
                _ => not_an_object(entry),
            };
            jsonc::js_assign(&mut records, name, next);
        }
        jsonc::js_assign(&mut projection, key, Value::Object(records));
    }
    let mut doc = Map::new();
    doc.insert("shape".into(), shape.clone());
    doc.insert("values".into(), Value::Object(projection));
    Ok(canonical_json(Some(&Value::Object(doc))))
}

/// `jsonValuesEqual(left, right)`.
pub fn json_values_equal(left: Option<&Value>, right: Option<&Value>) -> bool {
    canonical_json(left) == canonical_json(right)
}

/// The error of a JSON read the original makes differently: a lone surrogate escape, a number
/// past `f64` or nesting past 128. Nothing is written; the original answers.
pub const HELD_JSONC: &str = "Held: only the original reads this JSON file identically";

/// `parseJsonObject(raw)`: the object, or `None` when the text has any JSONC error or is not
/// an object. Errors with [`HELD_JSONC`] where the original reads the text differently.
pub fn parse_json_object(raw: &str) -> Result<Option<Map<String, Value>>, String> {
    match jsonc::parse(raw) {
        (_, _, true) => Err(HELD_JSONC.to_owned()),
        (Some(Value::Object(map)), false, false) => Ok(Some(map)),
        _ => Ok(None),
    }
}

fn detect_json_formatting(text: &str) -> jsonc::Formatting {
    let insert_final_newline = text.ends_with('\n');
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    // `/\n\t\S/` or `/\n\t"/`
    let tabbed = text
        .match_indices("\n\t")
        .any(|(i, _)| text[i + 2..].chars().next().is_some_and(|c| !is_space(c)));
    if tabbed {
        return jsonc::Formatting {
            tab_size: 1,
            insert_spaces: false,
            insert_final_newline,
            eol,
        };
    }
    // `/\n( +)"/`
    let tab_size = text
        .match_indices('\n')
        .find_map(|(i, _)| {
            let rest = &text[i + 1..];
            let spaces = rest.len() - rest.trim_start_matches(' ').len();
            (spaces > 0 && rest[spaces..].starts_with('"')).then_some(spaces)
        })
        .unwrap_or(2);
    jsonc::Formatting {
        tab_size,
        insert_spaces: true,
        insert_final_newline,
        eol,
    }
}

fn stringify_new_json(value: &Map<String, Value>) -> String {
    emit_rs::json::to_file_string(&strip_undefined(&Value::Object(value.clone())))
}

/// `{ ...a, ...b }`.
fn spread(a: &Map<String, Value>, b: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for (k, v) in entries(a).into_iter().chain(entries(b)) {
        out.insert(k.clone(), v.clone());
    }
    out
}

/// `mergeEntry(live, managed)`: HarnessTap's keys in its own order, then the live keys it
/// does not write.
fn merge_entry(live: &Map<String, Value>, managed: &Map<String, Value>) -> Map<String, Value> {
    let mut merged = spread(managed, &Map::new());
    for (key, value) in entries(live) {
        if !has_key(&merged, key) {
            jsonc::js_assign(&mut merged, key, value.clone());
        }
    }
    merged
}

fn overlay_records(
    existing: &Map<String, Value>,
    overlay: &Map<String, Value>,
    merge_keys: &[String],
) -> Map<String, Value> {
    let mut merged = spread(existing, &Map::new());
    for (key, value) in entries(overlay) {
        let next = match (own(existing, key), value) {
            (Some(prev), value)
                if merge_keys.contains(key)
                    && as_record(prev).is_some()
                    && as_record(value).is_some() =>
            {
                let (Some(prev), Some(value)) = (as_record(prev), as_record(value)) else {
                    unreachable!()
                };
                let mut records = spread(prev, &Map::new());
                for (name, entry) in entries(value) {
                    let next_entry =
                        match (own(&records, name).and_then(as_record), as_record(entry)) {
                            (Some(live), Some(entry)) => Value::Object(merge_entry(live, entry)),
                            _ => entry.clone(),
                        };
                    jsonc::js_assign(&mut records, name, next_entry);
                }
                Value::Object(records)
            }
            _ => value.clone(),
        };
        jsonc::js_assign(&mut merged, key, next);
    }
    merged
}

fn collect_changed_paths(
    existing: &Map<String, Value>,
    merged: &Map<String, Value>,
    prefix: &[String],
    merge_keys: &[String],
    remove_missing: bool,
    diffs: &mut Vec<(Vec<String>, Option<Value>)>,
) {
    for (key, next) in entries(merged) {
        let mut path = prefix.to_vec();
        path.push(key.clone());
        let prev = own(existing, key);
        if json_values_equal(prev, Some(next)) {
            continue;
        }
        if let (true, Some(prev), Some(next)) = (
            prefix.is_empty() && merge_keys.contains(key),
            prev.and_then(as_record),
            as_record(next),
        ) {
            collect_changed_paths(prev, next, &path, &[], remove_missing, diffs);
            continue;
        }
        // `modify` writes the value as `JSON.stringify` does, and removes the key for
        // `undefined`.
        let value = (!is_undefined(next)).then(|| strip_undefined(next));
        diffs.push((path, value));
    }
    if remove_missing {
        for (key, _) in entries(existing) {
            if !has_key(merged, key) {
                let mut path = prefix.to_vec();
                path.push(key.clone());
                diffs.push((path, None));
            }
        }
    }
}

/// `removeJsonPath(raw, path)`: `raw` without the JSON property at `path`, keeping
/// comments and layout. Errors are the ones `jsonc-parser`'s `modify` throws.
pub fn remove_json_path(raw: &str, path: &[String]) -> Result<String, String> {
    jsonc::modify(raw, path, None, &detect_json_formatting(raw))
}

/// `applyJsonObjectPreservingFormat(existingRaw, existing, merged, mergeObjectKeys,
/// removeMissing)`. Errors are the ones `jsonc-parser`'s `modify` throws.
pub fn apply_json_object_preserving_format(
    existing_raw: &str,
    existing: &Map<String, Value>,
    merged: &Map<String, Value>,
    merge_object_keys: &[String],
    remove_missing: bool,
) -> Result<String, String> {
    let (existing_v, merged_v) = (
        Value::Object(existing.clone()),
        Value::Object(merged.clone()),
    );
    if json_values_equal(Some(&existing_v), Some(&merged_v)) {
        return Ok(existing_raw.to_owned());
    }
    let formatting = detect_json_formatting(existing_raw);
    let mut diffs = Vec::new();
    collect_changed_paths(
        existing,
        merged,
        &[],
        merge_object_keys,
        remove_missing,
        &mut diffs,
    );
    let mut text = existing_raw.to_owned();
    for (path, value) in diffs {
        text = jsonc::modify(&text, &path, value.as_ref(), &formatting)?;
    }
    Ok(if formatting.insert_final_newline {
        ensure_trailing_newline(&text)
    } else {
        text
    })
}

/// The message of `UnparseableConfigError` for a JSON file: the overlay refuses to replace a
/// live file it cannot parse.
pub const UNPARSEABLE_JSON: &str = "The file is not valid JSON, so HarnessTap left it unchanged";
/// The same for a TOML file.
pub const UNPARSEABLE_TOML: &str = "The file is not valid TOML, so HarnessTap left it unchanged";
/// The same for a YAML file.
pub const UNPARSEABLE_YAML: &str = "The file is not valid YAML, so HarnessTap left it unchanged";

/// Whether an overlay error is `UnparseableConfigError` (the live file is left alone and the
/// caller warns), as opposed to an edit error.
pub fn is_unparseable(error: &str) -> bool {
    error == UNPARSEABLE_JSON
        || error == UNPARSEABLE_TOML
        || error == UNPARSEABLE_YAML
        || is_uneditable(error)
}

/// `overlayJsonPreservingFormat(existingRaw, overlay, { mergeObjectKeys })`: errors with
/// [`UNPARSEABLE_JSON`] when the live text is not blank and does not parse as an object, and
/// with [`HELD_JSONC`] as [`parse_json_object`] does.
pub fn overlay_json_preserving_format(
    existing_raw: Option<&str>,
    overlay: &Map<String, Value>,
    merge_object_keys: &[String],
) -> Result<String, String> {
    let Some(raw) = existing_raw.filter(|r| !emit_rs::js::trim(r).is_empty()) else {
        return Ok(stringify_new_json(overlay));
    };
    let Some(existing) = parse_json_object(raw)? else {
        return Err(UNPARSEABLE_JSON.to_owned());
    };
    let merged = overlay_records(&existing, overlay, merge_object_keys);
    apply_json_object_preserving_format(raw, &existing, &merged, merge_object_keys, false)
}

/// `applyJsonObjectUpdatePreservingFormat(existingRaw, next)`. Errors with [`HELD_JSONC`]
/// as [`parse_json_object`] does, rather than replacing the file.
pub fn apply_json_object_update_preserving_format(
    existing_raw: &str,
    next: &Map<String, Value>,
) -> Result<String, String> {
    match parse_json_object(existing_raw)? {
        None => Ok(stringify_new_json(next)),
        Some(existing) => {
            apply_json_object_preserving_format(existing_raw, &existing, next, &[], true)
        }
    }
}

// ---- TOML ----

fn quote_toml_key(key: &str) -> String {
    if !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        key.to_owned()
    } else {
        quote(key)
    }
}

fn format_toml_scalar(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => quote(s),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => emit_rs::js::number_to_string(n),
        None | Some(Value::Null) => "\"\"".to_owned(),
        Some(Value::Array(items)) => {
            let parts: Vec<String> = items.iter().map(|v| format_toml_scalar(Some(v))).collect();
            format!("[{}]", parts.join(", "))
        }
        Some(Value::Object(map)) => {
            let parts: Vec<String> = entries(map)
                .into_iter()
                .map(|(k, v)| format!("{} = {}", quote_toml_key(k), format_toml_scalar(Some(v))))
                .collect();
            format!("{{ {} }}", parts.join(", "))
        }
    }
}

/// `recordFromPath(path, value)`: empty segments are skipped, and from a `__proto__` segment on
/// nothing lands in own keys (the assignment sets a prototype).
fn record_from_path(path: &[String], value: &Value) -> Map<String, Value> {
    let mut steps: Vec<(&String, bool)> = path[..path.len().saturating_sub(1)]
        .iter()
        .filter(|k| !k.is_empty())
        .map(|k| (k, false))
        .collect();
    if let Some(last) = path.last().filter(|k| !k.is_empty()) {
        steps.push((last, true));
    }
    if let Some(cut) = steps.iter().position(|(k, _)| *k == "__proto__") {
        steps.truncate(cut);
    }
    let mut acc = Map::new();
    for (key, leaf) in steps.into_iter().rev() {
        let child = if leaf {
            value.clone()
        } else {
            Value::Object(std::mem::take(&mut acc))
        };
        acc.insert(key.clone(), child);
    }
    acc
}

fn trim_end(s: &str) -> &str {
    s.trim_end_matches(is_space)
}

fn append_toml_fragment(text: &str, path: &[String], value: &Value) -> Result<String, String> {
    let fragment = toml_stringify(&record_from_path(path, value))?;
    let base = if text.ends_with('\n') || text.is_empty() {
        text.to_owned()
    } else {
        format!("{text}\n")
    };
    Ok(format!("{base}{}\n", trim_end(&fragment)))
}

/// Offset of the first `/^[ \t]*\[/m` match: a line start (after `\n`, `\r`, U+2028 or U+2029)
/// followed by blanks and `[`.
fn first_table_line(text: &str) -> Option<usize> {
    let starts = std::iter::once(0).chain(
        text.char_indices()
            .filter(|(_, c)| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
            .map(|(i, c)| i + c.len_utf8()),
    );
    starts
        .into_iter()
        .find(|&i| text[i..].trim_start_matches([' ', '\t']).starts_with('['))
}

fn insert_root_assignment(text: &str, key: &str, value: &Value) -> String {
    let formatted = format!(
        "{} = {}\n",
        quote_toml_key(key),
        format_toml_scalar(Some(value))
    );
    let Some(index) = first_table_line(text) else {
        return format!("{}{formatted}", ensure_trailing_newline(text));
    };
    let (prefix, suffix) = text.split_at(index);
    let base = if prefix.ends_with('\n') || prefix.is_empty() {
        prefix.to_owned()
    } else {
        format!("{prefix}\n")
    };
    format!("{base}{formatted}{suffix}")
}

/// JavaScript `\s`.
const JS_SPACE: &str = r"[\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";

/// `tomlKeyPattern(key)`: the key bare, or in double or single quotes.
fn toml_key_pattern(key: &str) -> String {
    let escaped = regex::escape(key);
    format!("(?:{escaped}|\"{escaped}\"|'{escaped}')")
}

fn assignment_pattern(key: &str, remove: bool) -> Regex {
    let source = if remove {
        format!(
            r"(^|\n)[ \t]*{}{JS_SPACE}*={JS_SPACE}*(?:\{{[^\n]*\}}|[^\n]+)\n?",
            regex::escape(key)
        )
    } else {
        format!(
            r"(^|\n)([ \t]*){}{JS_SPACE}*={JS_SPACE}*(?:\{{[^\n]*\}}|[^\n]+)",
            toml_key_pattern(key)
        )
    };
    // INFALLIBLE: the key is escaped and the rest is fixed.
    Regex::new(&source).expect("valid pattern")
}

/// `text.replace(re, replacement)` for the first match, with JavaScript's `$` patterns
/// (`$$`, `$&`, `` $` ``, `$'`, `$1`..`$99`) in `replacement`.
fn js_replace(re: &Regex, text: &str, replacement: &str) -> String {
    let Some(caps) = re.captures(text) else {
        return text.to_owned();
    };
    let whole = caps.get(0).map_or(0..0, |m| m.range());
    let groups = caps.len() - 1;
    let group = |n: usize| caps.get(n).map_or("", |m| m.as_str());
    let mut out = String::from(&text[..whole.start]);
    let bytes = replacement.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'$' || i + 1 >= bytes.len() {
            let c = replacement[i..].chars().next().unwrap_or_default();
            out.push(c);
            i += c.len_utf8().max(1);
            continue;
        }
        let digit = |j: usize| {
            bytes
                .get(j)
                .filter(|b| b.is_ascii_digit())
                .map(|b| usize::from(b - b'0'))
        };
        match bytes[i + 1] {
            b'$' => {
                out.push('$');
                i += 2;
            }
            b'&' => {
                out.push_str(&text[whole.clone()]);
                i += 2;
            }
            b'`' => {
                out.push_str(&text[..whole.start]);
                i += 2;
            }
            b'\'' => {
                out.push_str(&text[whole.end..]);
                i += 2;
            }
            _ => match (digit(i + 1), digit(i + 2)) {
                (Some(a), Some(b)) if (1..=groups).contains(&(a * 10 + b)) => {
                    out.push_str(group(a * 10 + b));
                    i += 3;
                }
                (Some(a), _) if (1..=groups).contains(&a) => {
                    out.push_str(group(a));
                    i += 2;
                }
                _ => {
                    out.push('$');
                    i += 1;
                }
            },
        }
    }
    out.push_str(&text[whole.end..]);
    out
}

fn replace_toml_assignment(text: &str, key: &str, value: &Value) -> String {
    let formatted = format!(
        "{} = {}",
        quote_toml_key(key),
        format_toml_scalar(Some(value))
    );
    js_replace(
        &assignment_pattern(key, false),
        text,
        &format!("$1$2{formatted}"),
    )
}

fn table_header(path: &[String]) -> String {
    let parts: Vec<String> = path.iter().map(|p| quote_toml_key(p)).collect();
    format!("[{}]", parts.join("."))
}

static NEXT_HEADER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\n[ \t]*\[").expect("valid pattern"));

/// The end of the table section that starts at `after`: the next header line, or the end.
fn section_end(text: &str, after: usize) -> usize {
    NEXT_HEADER
        .find(&text[after..])
        .map_or(text.len(), |m| after + m.start())
}

fn replace_in_table(
    text: &str,
    table_path: &[String],
    key: &str,
    value: &Value,
) -> Result<String, String> {
    if table_path.is_empty() {
        let next = replace_toml_assignment(text, key, value);
        if next != text {
            return Ok(next);
        }
        if matches!(value, Value::Object(_)) {
            return append_toml_fragment(text, &[key.to_owned()], value);
        }
        return Ok(insert_root_assignment(text, key, value));
    }
    let header = table_header(table_path);
    let Some(start) = text.find(&header) else {
        let mut path = table_path.to_vec();
        path.push(key.to_owned());
        return append_toml_fragment(text, &path, value);
    };
    let end = section_end(text, start + header.len());
    let section = &text[start..end];
    let mut updated = replace_toml_assignment(section, key, value);
    if updated == section {
        // Not in the table yet: add it after the table's last line.
        let body = section.trim_end_matches('\n');
        updated = format!(
            "{body}\n{} = {}{}",
            quote_toml_key(key),
            format_toml_scalar(Some(value)),
            &section[body.len()..]
        );
    }
    Ok(format!("{}{updated}{}", &text[..start], &text[end..]))
}

fn remove_toml_assignment(text: &str, key: &str) -> String {
    js_replace(&assignment_pattern(key, true), text, "$1")
}

fn remove_toml_table(text: &str, path: &[String]) -> String {
    let parts: Vec<String> = path.iter().map(|p| quote_toml_key(p)).collect();
    let dotted = parts.join(".");
    // INFALLIBLE: the key is escaped and the rest is fixed.
    let header = Regex::new(&format!(r"\[{}(?:\.[^\]]+)?\]", regex::escape(&dotted)))
        .expect("valid pattern");
    let mut next = text.to_owned();
    let mut removed = false;
    while let Some(m) = header.find(&next) {
        let start = m.start();
        let line_start = if start > 0 {
            next[..start].rfind('\n').map_or(0, |i| i + 1)
        } else {
            0
        };
        let end = section_end(&next, m.end());
        let tail = &next[end..];
        next = format!(
            "{}{}",
            &next[..line_start],
            tail.strip_prefix('\n').unwrap_or(tail)
        );
        removed = true;
    }
    if removed {
        static BLANKS: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"\n{3,}").expect("valid pattern"));
        return BLANKS.replace_all(&next, "\n\n").into_owned();
    }
    remove_toml_assignment(text, path.last().map_or("", String::as_str))
}

/// `rewriteInlineTable(text, tablePath, key, value)`: `text` with the inline table assigned
/// to `key` in the table at `tablePath` replaced by `value`, or `None` when that table has
/// no such assignment.
fn rewrite_inline_table(
    text: &str,
    table_path: &[String],
    key: &str,
    value: &Value,
) -> Option<String> {
    let (start, end) = if table_path.is_empty() {
        (0, first_table_line(text).unwrap_or(text.len()))
    } else {
        let header = table_header(table_path);
        let start = text.find(&header)?;
        (start, section_end(text, start + header.len()))
    };
    let section = &text[start..end];
    // INFALLIBLE: the key is escaped and the rest is fixed.
    let inline = Regex::new(&format!(
        r"(^|\n)[ \t]*{}{JS_SPACE}*={JS_SPACE}*\{{",
        toml_key_pattern(key)
    ))
    .expect("valid pattern");
    if !inline.is_match(section) {
        return None;
    }
    Some(format!(
        "{}{}{}",
        &text[..start],
        replace_toml_assignment(section, key, value),
        &text[end..]
    ))
}

/// `withLiveKeys(existing, merged)`: `merged` plus the live keys it leaves out, at every
/// depth where both sides are tables.
fn with_live_keys(
    existing: &Map<String, Value>,
    merged: &Map<String, Value>,
) -> Map<String, Value> {
    let mut result = spread(existing, merged);
    for (key, value) in entries(merged) {
        if let (Value::Object(value), Some(Value::Object(live))) = (value, own(existing, key)) {
            result.insert(key.clone(), Value::Object(with_live_keys(live, value)));
        }
    }
    result
}

/// The message of `UneditableConfigError("TOML")`.
pub const UNEDITABLE_TOML: &str =
    "HarnessTap cannot update this TOML file in place, so it left it unchanged";

/// Whether `error` is `UneditableConfigError`'s message.
pub fn is_uneditable(error: &str) -> bool {
    error == UNEDITABLE_TOML
}

fn upsert_toml_object(
    text: &str,
    table_path: &[String],
    existing: Option<&Map<String, Value>>,
    merged: &Map<String, Value>,
    remove_missing: bool,
) -> Result<String, String> {
    let mut next = text.to_owned();
    let child_path = |key: &str| {
        let mut path = table_path.to_vec();
        path.push(key.to_owned());
        path
    };
    for (key, value) in entries(merged) {
        let previous = existing.and_then(|e| own(e, key));
        if json_values_equal(previous, Some(value)) {
            continue;
        }
        match (value, previous) {
            (Value::Object(value), Some(Value::Object(previous))) => {
                // Written inline (`key = { ... }`): rewrite that assignment, since a
                // `[table]` for the same key would define it twice.
                let inline_value = Value::Object(if remove_missing {
                    value.clone()
                } else {
                    with_live_keys(previous, value)
                });
                next = match rewrite_inline_table(&next, table_path, key, &inline_value) {
                    Some(inline) => inline,
                    None => upsert_toml_object(
                        &next,
                        &child_path(key),
                        Some(previous),
                        value,
                        remove_missing,
                    )?,
                };
            }
            // `previous === undefined`: an inherited name reads as a function.
            (Value::Object(_), None) if !(existing.is_some() && inherited(key)) => {
                next = append_toml_fragment(&next, &child_path(key), value)?;
            }
            _ => next = replace_in_table(&next, table_path, key, value)?,
        }
    }
    if remove_missing && let Some(existing) = existing {
        for (key, value) in entries(existing) {
            if has_key(merged, key) {
                continue;
            }
            if matches!(value, Value::Object(_)) {
                next = remove_toml_table(&next, &child_path(key));
                continue;
            }
            if table_path.is_empty() {
                next = remove_toml_assignment(&next, key);
                continue;
            }
            let header = table_header(table_path);
            let Some(start) = next.find(&header) else {
                continue;
            };
            let end = section_end(&next, start + header.len());
            let section = remove_toml_assignment(&next[start..end], key);
            next = format!("{}{section}{}", &next[..start], &next[end..]);
        }
    }
    Ok(next)
}

/// `overlayTomlPreservingFormat(existingRaw, overlay, mergeDocuments)`. Errors are smol-toml
/// `stringify`'s.
pub fn overlay_toml_preserving_format(
    existing_raw: Option<&str>,
    overlay: &Map<String, Value>,
    merge_documents: impl FnOnce(&Map<String, Value>, &Map<String, Value>) -> Map<String, Value>,
) -> Result<String, String> {
    let Some(raw) = existing_raw.filter(|r| !emit_rs::js::trim(r).is_empty()) else {
        return Ok(ensure_trailing_newline(&toml_stringify(overlay)?));
    };
    let Ok(existing) = parse_toml(raw) else {
        return Err(UNPARSEABLE_TOML.to_owned());
    };
    let merged = merge_documents(&existing, overlay);
    if json_values_equal(
        Some(&Value::Object(existing.clone())),
        Some(&Value::Object(merged.clone())),
    ) {
        return Ok(raw.to_owned());
    }
    let next = ensure_trailing_newline(&upsert_toml_object(
        raw,
        &[],
        Some(&existing),
        &merged,
        false,
    )?);
    // The edit works line by line; check it says what was meant, or leave the file alone.
    let Ok(written) = parse_toml(&next) else {
        return Err(UNEDITABLE_TOML.to_owned());
    };
    if !json_values_equal(
        Some(&Value::Object(written)),
        Some(&Value::Object(with_live_keys(&existing, &merged))),
    ) {
        return Err(UNEDITABLE_TOML.to_owned());
    }
    Ok(next)
}

/// `applyTomlObjectUpdatePreservingFormat(existingRaw, next)`.
pub fn apply_toml_object_update_preserving_format(
    existing_raw: &str,
    next: &Map<String, Value>,
) -> Result<String, String> {
    let Ok(existing) = parse_toml(existing_raw) else {
        return Ok(ensure_trailing_newline(&toml_stringify(next)?));
    };
    if json_values_equal(
        Some(&Value::Object(existing.clone())),
        Some(&Value::Object(next.clone())),
    ) {
        return Ok(existing_raw.to_owned());
    }
    Ok(ensure_trailing_newline(&upsert_toml_object(
        existing_raw,
        &[],
        Some(&existing),
        next,
        true,
    )?))
}

#[cfg(test)]
mod tests {
    /// `removeJsonPath` outputs recorded under Node.
    #[test]
    fn remove_json_path_matches_the_original() {
        let path = |p: &[&str]| p.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let cases: [(&str, &[&str], &str); 4] = [
            (
                "{\n  \"mcpServers\": {\n    \"a\": { \"command\": \"x\", \"url\": \"u\" }\n  }\n}\n",
                &["mcpServers", "a", "command"],
                "{\n  \"mcpServers\": {\n    \"a\": {\n      \"url\": \"u\"\n    }\n  }\n}\n",
            ),
            (
                "{\n\t\"s\": {\n\t\t\"a\": {\n\t\t\t\"args\": [1, 2],\n\t\t\t\"url\": \"u\" // keep\n\t\t}\n\t}\n}",
                &["s", "a", "args"],
                "{\n\t\"s\": {\n\t\t\"a\": {\n\t\t\t\"url\": \"u\" // keep\n\t\t}\n\t}\n}",
            ),
            (
                "{\"s\":{\"a\":{\"command\":\"x\"}}}",
                &["s", "a", "command"],
                "{\n  \"s\": {\n    \"a\": {}\n  }\n}",
            ),
            (
                "{\r\n  \"a\": 1,\r\n  \"b\": 2\r\n}\r\n",
                &["a"],
                "{\r\n  \"b\": 2\r\n}\r\n",
            ),
        ];
        for (raw, p, want) in cases {
            assert_eq!(super::remove_json_path(raw, &path(p)).as_deref(), Ok(want));
        }
    }

    #[test]
    fn undefined_is_the_stand_in_json_drops() {
        let value = super::undefined();
        assert!(super::is_undefined(&value));
        assert_eq!(value, serde_json::json!({ (super::UNDEFINED_KEY): true }));
        let mut overlay = serde_json::Map::new();
        overlay.insert("a".into(), value);
        overlay.insert("b".into(), 1.into());
        assert_eq!(
            super::overlay_json_preserving_format(None, &overlay, &[]),
            Ok("{\n  \"b\": 1\n}\n".to_owned())
        );
    }

    #[test]
    fn a_new_toml_file_skips_undefined_values() {
        // Recorded from smol-toml through `overlayTomlPreservingFormat("", overlay, ...)`:
        // `undefined` values are left out and a table left empty keeps its header.
        let mut overlay = serde_json::Map::new();
        overlay.insert("model".into(), super::undefined());
        overlay.insert(
            "a".into(),
            serde_json::json!({ "b": super::undefined(), "c": 1 }),
        );
        overlay.insert(
            "s".into(),
            serde_json::json!({ "set": { "K": super::undefined() } }),
        );
        let merge = |e: &serde_json::Map<String, serde_json::Value>,
                     o: &serde_json::Map<String, serde_json::Value>| {
            let mut m = e.clone();
            m.extend(o.clone());
            m
        };
        assert_eq!(
            super::overlay_toml_preserving_format(None, &overlay, merge),
            Ok("[a]\nc = 1\n\n[s.set]\n".to_owned())
        );
        // A live file the overlay would put `undefined` in is left alone.
        for raw in ["x = 1\n", "model = \"o3\"\n"] {
            assert_eq!(
                super::overlay_toml_preserving_format(Some(raw), &overlay, merge),
                Err(super::UNEDITABLE_TOML.to_owned())
            );
        }
    }

    #[test]
    fn is_unparseable_names_only_the_refusals() {
        assert!(super::is_unparseable(super::UNPARSEABLE_JSON));
        assert!(super::is_unparseable(super::UNPARSEABLE_TOML));
        assert!(super::is_uneditable(super::UNEDITABLE_TOML));
        assert!(super::is_unparseable(super::UNEDITABLE_TOML));
        assert!(!super::is_uneditable(super::UNPARSEABLE_TOML));
        assert!(super::is_unparseable(super::UNPARSEABLE_YAML));
        assert!(!super::is_uneditable(super::UNPARSEABLE_YAML));
        assert!(!super::is_unparseable(
            "The file is not valid INI, so HarnessTap left it unchanged"
        ));
        assert!(!super::is_unparseable(""));
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn replacement_patterns_follow_javascript() {
        let re = Regex::new(r"(a)(b)?").unwrap();
        assert_eq!(
            js_replace(&re, "xay", "[$1|$2|$&|$$|$`|$'|$3|$0]"),
            "x[a||a|$|x|y|$3|$0]y"
        );
    }

    #[test]
    fn record_from_path_skips_empty_and_proto_segments() {
        let v = json!(1);
        let p = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            Value::Object(record_from_path(&p(&["a", "", "b"]), &v)),
            json!({"a": {"b": 1}})
        );
        assert_eq!(
            Value::Object(record_from_path(&p(&["a", "__proto__", "b"]), &v)),
            json!({"a": {}})
        );
        assert_eq!(
            Value::Object(record_from_path(&p(&["a", ""]), &v)),
            json!({"a": {}})
        );
    }

    /// JSONC the original reads differently holds, comments and trailing commas aside; every
    /// writer holds before it edits.
    #[test]
    fn jsonc_the_original_reads_differently_holds() {
        let held = Some(super::HELD_JSONC.to_owned());
        let nest = |n: usize| format!("{{\"a\": {}1{}}}", "[".repeat(n - 1), "]".repeat(n - 1));
        let holds = [
            "// c\n{\"a\": \"x\\ud800\", /* b */}".to_owned(),
            "{\"\\udc00\": 1,}".to_owned(),
            "// c\n{\"a\": 1e400}".to_owned(),
            format!("{{\"a\": -{}}}", "9".repeat(400)),
            nest(129),
            nest(100_000),
        ];
        for text in &holds {
            assert_eq!(super::parse_json_object(text).err(), held, "{text}");
            let overlay = serde_json::Map::from_iter([("b".to_owned(), json!(1))]);
            let edited = super::overlay_json_preserving_format(Some(text), &overlay, &[]);
            assert_eq!(edited.err(), held);
            let edited = super::apply_json_object_update_preserving_format(text, &overlay);
            assert_eq!(edited.err(), held);
            let section = super::managed_entries::live_json_section(Some(text), "a");
            assert_eq!(section.err(), held);
        }
        let reads = [
            "// c\n{\"a\": \"\\ud83d\\ude00\",}".to_owned(),
            "{\"a\": 1e308}".to_owned(),
            nest(128),
            format!(
                "// [[[ \" {{\n{{\"s\": \"[[[[\", \"a\": {}1{}}}",
                "[".repeat(127),
                "]".repeat(127)
            ),
        ];
        for text in &reads {
            let got = super::parse_json_object(text);
            assert!(matches!(got, Ok(Some(_))), "{text}: {got:?}");
        }
    }
}
