//! `editYamlPreservingComments` (`src/services/yaml-preserving-edit.ts`): a YAML
//! document rewritten as `next` while every part whose value does not change
//! keeps its text, comments and layout included.
//!
//! It works line by line on block mappings and block sequences, by key and by
//! position, exactly as the original: an unchanged entry keeps its lines, a
//! changed mapping in block style is edited entry by entry, anything else that
//! changes is re-emitted with `emit` at its indentation, and new entries go after
//! the last one. The result must parse back to `next` (compared as JSON text);
//! when it does not, or the source has a shape this does not handle,
//! `fallback()` is returned.
//!
//! [`parse`] does not reproduce every document the original reads (`.inf` and
//! `.nan` come back as `null`, the YAML 1.1 tags are unsupported). Where the
//! original would read such a document, or a line of it, this returns
//! [`YamlError::Unsupported`] instead of taking a path the original would not. The same goes
//! for the shapes of the few invalid documents `parse` reads where the original throws.
//!
//! A key of `next` whose value is `undefined` in the original (a JSON value cannot be) is named
//! by its path in [`edit_yaml_preserving_comments_with`]: it counts as a key, as
//! `Object.keys` and `Object.hasOwn` count it, and is left out wherever the original compares
//! (`JSON.stringify`) or emits (`stringify` drops it) the value it is in.

use crate::{YamlError, parse};
use emit_rs::js;
use serde_json::{Map, Value};

/// `editYamlPreservingComments(source, next, emit, fallback)`.
pub fn edit_yaml_preserving_comments(
    source: &str,
    next: &Value,
    emit: &dyn Fn(&Value) -> String,
    fallback: &dyn Fn() -> String,
) -> Result<String, YamlError> {
    edit_yaml_preserving_comments_with(source, next, &[], &[], &|v, _| emit(v), fallback)
}

pub use emit_rs::yaml::PathStep;

/// The collections of `next` that are one object, each as the paths it is reached at.
pub type Shared = [Vec<Vec<PathStep>>];

/// `emit(value)` for a value whose collections at the paths of each group are one object.
pub type EmitShared<'a> = &'a dyn Fn(&Value, &Shared) -> String;

/// The keys of `next` that are `undefined` in the original, by path, and its shared
/// collections.
struct Undefined<'a>(&'a [Vec<PathStep>], &'a Shared);

impl Undefined<'_> {
    fn is(&self, path: &[PathStep]) -> bool {
        self.0.iter().any(|p| p.as_slice() == path)
    }

    /// The groups inside the items of the sequence at `at` from position `from` on, for
    /// those items written as one sequence.
    fn added_items(&self, at: &[PathStep], from: usize) -> Vec<Vec<Vec<PathStep>>> {
        self.1
            .iter()
            .map(|group| {
                group
                    .iter()
                    .filter_map(|p| match p.get(at.len()) {
                        Some(PathStep::Index(i)) if p.starts_with(at) && *i >= from => {
                            let mut out = vec![PathStep::Index(i - from)];
                            out.extend_from_slice(&p[at.len() + 1..]);
                            Some(out)
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            })
            .filter(|group| group.len() > 1)
            .collect()
    }

    /// The groups below `at`, for a value emitted with the node at `at` as `head`.
    fn below(&self, at: &[PathStep], head: PathStep) -> Vec<Vec<Vec<PathStep>>> {
        self.1
            .iter()
            .map(|group| {
                group
                    .iter()
                    .filter(|p| p.starts_with(at))
                    .map(|p| {
                        let mut out = vec![head.clone()];
                        out.extend_from_slice(&p[at.len()..]);
                        out
                    })
                    .collect::<Vec<_>>()
            })
            .filter(|group| group.len() > 1)
            .collect()
    }

    /// The value at `path` as `JSON.stringify` and `stringify` see it: `None` when it is
    /// `undefined`, and without its `undefined` keys.
    fn strip(&self, value: &Value, path: &mut Vec<PathStep>) -> Option<Value> {
        if self.is(path) {
            return None;
        }
        if self.0.is_empty() {
            return Some(value.clone());
        }
        Some(match value {
            Value::Object(map) => {
                let mut out = Map::new();
                for (k, v) in map {
                    path.push(PathStep::Key(k.clone()));
                    if let Some(v) = self.strip(v, path) {
                        out.insert(k.clone(), v);
                    }
                    path.pop();
                }
                Value::Object(out)
            }
            Value::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for (i, v) in items.iter().enumerate() {
                    path.push(PathStep::Index(i));
                    // In a sequence `undefined` is `null` to both.
                    out.push(self.strip(v, path).unwrap_or(Value::Null));
                    path.pop();
                }
                Value::Array(out)
            }
            other => other.clone(),
        })
    }
}

/// `editYamlPreservingComments(source, next, emit, fallback)` where the keys of `next` at
/// `undefined` are `undefined` (their values in `next` are ignored) and the collections at
/// the paths of each `shared` group are one object: `emit` gets each value it writes with
/// the groups inside it.
pub fn edit_yaml_preserving_comments_with(
    source: &str,
    next: &Value,
    undefined: &[Vec<PathStep>],
    shared: &Shared,
    emit: EmitShared,
    fallback: &dyn Fn() -> String,
) -> Result<String, YamlError> {
    let undef = Undefined(undefined, shared);
    let seen = undef.strip(next, &mut Vec::new());
    let mut path = Vec::new();
    if let Some(e) = unsupported_source(source) {
        return Err(e);
    }
    let old = match parse(source) {
        Ok(old) => old,
        Err(e @ YamlError::Unsupported(_)) => return Err(e),
        Err(YamlError::Parse { .. }) => return Ok(fallback()),
    };
    if same_value(Some(&old), seen.as_ref()) {
        return Ok(source.to_owned());
    }
    let lines: Vec<&str> = source.split('\n').collect();
    let edited = match (&old, next) {
        (Value::Object(old), Value::Object(next)) => {
            edit_mapping(&lines, 0, old, next, &undef, &mut path, emit, true)?
        }
        (Value::Array(old), Value::Array(next)) => {
            edit_sequence(&lines, 0, old, next, &undef, &mut path, emit, true)?
        }
        _ => None,
    };
    let Some(edited) = edited else {
        return Ok(fallback());
    };
    let text = edited.join("\n");
    match parse(&text) {
        Ok(parsed) if same_value(Some(&parsed), seen.as_ref()) => Ok(text),
        Ok(_) | Err(YamlError::Parse { .. }) => Ok(fallback()),
        Err(e @ YamlError::Unsupported(_)) => Err(e),
    }
}

/// Why `parse(source)` may not read `source` as the original does, before parsing: it may
/// hold `.inf` or `.nan` (which `parse` reads as `null`), or have the shape of an invalid
/// document `parse` reads where the original fails. A caller that must match the original
/// refuses such a source.
pub fn unsupported_source(source: &str) -> Option<YamlError> {
    if has_non_finite_number(source) {
        return Some(YamlError::Unsupported(
            "a document that may hold .inf or .nan".into(),
        ));
    }
    if parse_may_accept_invalid(source) {
        return Some(YamlError::Unsupported(
            "a document with a shape parse may read where the original fails".into(),
        ));
    }
    None
}

/// A `.inf` or `.nan` scalar may be in `source` (`parse` reads them as `null`): one of
/// the core schema spellings, with an optional sign, standing alone between white
/// space, flow or mapping punctuation, or the line ends.
fn has_non_finite_number(source: &str) -> bool {
    const SPELLINGS: [&str; 6] = [".inf", ".Inf", ".INF", ".nan", ".NaN", ".NAN"];
    let bytes = source.as_bytes();
    let opens = |b: u8| {
        matches!(
            b,
            b' ' | b'\t' | b'\n' | b'\r' | b':' | b',' | b'[' | b'{' | b'-' | b'?' | b'\'' | b'"'
        )
    };
    let closes = |b: u8| {
        matches!(
            b,
            b' ' | b'\t' | b'\n' | b'\r' | b',' | b']' | b'}' | b'#' | b'\'' | b'"'
        )
    };
    SPELLINGS.iter().any(|spelling| {
        source.match_indices(spelling).any(|(at, _)| {
            let mut before = at;
            if before > 0 && matches!(bytes[before - 1], b'+' | b'-') {
                before -= 1;
            }
            let after = at + spelling.len();
            (before == 0 || opens(bytes[before - 1])) && bytes.get(after).is_none_or(|&b| closes(b))
        })
    })
}

/// The shapes behind the invalid documents `parse` reads where the original throws (see the
/// crate docs): a line whose content starts with a `:` indicator (an empty implicit key, also
/// after a tab) and a `|` or `>` right after a flow indicator. Valid documents with an explicit
/// `? key` line are refused too.
fn parse_may_accept_invalid(source: &str) -> bool {
    let empty_key = source.split('\n').any(|line| {
        let mut rest = line.trim_start_matches([' ', '\t']).chars();
        rest.next() == Some(':') && rest.next().is_none_or(|c| matches!(c, ' ' | '\t' | '\r'))
    });
    let bytes = source.as_bytes();
    let flow_block_indicator = bytes.iter().enumerate().any(|(i, &b)| {
        matches!(b, b'[' | b'{' | b',')
            && bytes[i + 1..]
                .iter()
                .find(|&&c| c != b' ' && c != b'\t')
                .is_some_and(|&c| c == b'|' || c == b'>')
    });
    empty_key || flow_block_indicator
}

/// `JSON.stringify(a) === JSON.stringify(b)`; `None` is `undefined`.
fn same_value(a: Option<&Value>, b: Option<&Value>) -> bool {
    let text = |v: Option<&Value>| v.map(|v| emit_rs::json::stringify(v, ""));
    text(a) == text(b)
}

fn indent_of(line: &str) -> usize {
    line.bytes().take_while(|&b| b == b' ').count()
}

fn is_blank_or_comment(line: &str) -> bool {
    let trimmed = js::trim(line.strip_suffix('\r').unwrap_or(line));
    trimmed.is_empty() || trimmed.starts_with('#')
}

/// `/^-(\s|$)/` on `rest`.
fn is_dash_entry(rest: &str) -> bool {
    let mut chars = rest.chars();
    chars.next() == Some('-') && chars.next().is_none_or(js::is_space)
}

fn is_document_marker(line: &str) -> bool {
    let marker = |m: &str| {
        line.strip_prefix(m)
            .is_some_and(|rest| rest.chars().next().is_none_or(js::is_space))
    };
    marker("---") || marker("...") || line.starts_with('%')
}

/// `value` emitted with `emit`, each non-empty line indented by `indent` spaces.
fn emit_at(value: &Value, shared: &Shared, indent: usize, emit: EmitShared) -> Vec<String> {
    let text = emit(value, shared);
    let text = text.trim_end_matches('\n');
    let pad = " ".repeat(indent);
    text.split('\n')
        .map(|line| {
            if line.is_empty() {
                String::new()
            } else {
                format!("{pad}{line}")
            }
        })
        .collect()
}

/// The last line of `[start, end)` that is not blank or a comment, plus one.
fn content_end(lines: &[&str], start: usize, end: usize) -> usize {
    let mut last = end;
    while last > start && is_blank_or_comment(lines[last - 1]) {
        last -= 1;
    }
    last
}

/// The key a block mapping line names, and whether its value is on the lines below;
/// `None` when the line alone does not parse as one entry.
fn line_key(line: &str) -> Result<Option<(String, bool)>, YamlError> {
    let parsed = match parse(line.trim_start_matches(js::is_space)) {
        Ok(parsed) => parsed,
        Err(e @ YamlError::Unsupported(_)) => return Err(e),
        Err(YamlError::Parse { .. }) => return Ok(None),
    };
    let Value::Object(map) = parsed else {
        return Ok(None);
    };
    if map.len() != 1 {
        return Ok(None);
    }
    let Some((key, value)) = map.into_iter().next() else {
        return Ok(None);
    };
    Ok(Some((key, value.is_null())))
}

/// `Object.keys(map)`.
fn keys(map: &Map<String, Value>) -> Vec<&str> {
    js::ordered_entries(map)
        .into_iter()
        .map(|(k, _)| k.as_str())
        .collect()
}

/// `{ [key]: value }` as `stringify` sees it: `{}` when `value` is `undefined`.
fn entry_seen(key: &str, value: Option<Value>) -> Value {
    let mut map = Map::new();
    if let Some(value) = value {
        map.insert(key.to_owned(), value);
    }
    Value::Object(map)
}

#[allow(clippy::too_many_arguments)]
fn edit_mapping(
    lines: &[&str],
    indent: usize,
    old: &Map<String, Value>,
    next: &Map<String, Value>,
    undef: &Undefined,
    path: &mut Vec<PathStep>,
    emit: EmitShared,
    root: bool,
) -> Result<Option<Vec<String>>, YamlError> {
    let mut starts: Vec<usize> = Vec::new();
    let mut line_keys: Vec<String> = Vec::new();
    let mut block_values: Vec<bool> = Vec::new();
    for (i, &line) in lines.iter().enumerate() {
        if is_blank_or_comment(line) || indent_of(line) > indent {
            continue;
        }
        if root && is_document_marker(line) && starts.is_empty() {
            continue;
        }
        if indent_of(line) < indent || line.as_bytes().get(indent) == Some(&b'?') {
            return Ok(None);
        }
        // An indentless sequence belongs to the entry above it.
        if is_dash_entry(&line[indent..]) {
            if starts.is_empty() {
                return Ok(None);
            }
            continue;
        }
        let Some((key, block_value)) = line_key(line)? else {
            return Ok(None);
        };
        starts.push(i);
        line_keys.push(key);
        block_values.push(block_value);
    }
    let old_keys = keys(old);
    let unique: std::collections::HashSet<&String> = line_keys.iter().collect();
    if line_keys.len() != old_keys.len() || unique.len() != line_keys.len() {
        return Ok(None);
    }
    if line_keys.iter().any(|key| !old.contains_key(key)) {
        return Ok(None);
    }
    // `next` keeps the live keys in their order, then adds new ones.
    let next_keys = keys(next);
    let kept: Vec<&str> = next_keys
        .iter()
        .copied()
        .filter(|key| old.contains_key(*key))
        .collect();
    let kept_in_order: Vec<&str> = line_keys
        .iter()
        .map(String::as_str)
        .filter(|key| next.contains_key(*key))
        .collect();
    if kept != kept_in_order {
        return Ok(None);
    }
    if next_keys[kept.len()..]
        .iter()
        .any(|key| old.contains_key(*key))
    {
        return Ok(None);
    }

    let first_start = starts.first().copied().unwrap_or(lines.len());
    let mut out: Vec<String> = lines[..first_start]
        .iter()
        .map(|l| (*l).to_owned())
        .collect();
    let mut last_content = out.len();
    for k in 0..starts.len() {
        let start = starts[k];
        let end = starts.get(k + 1).copied().unwrap_or(lines.len());
        let stop = content_end(lines, start, end);
        let key = line_keys[k].as_str();
        let trailing = lines[stop..end].iter().map(|l| (*l).to_owned());
        let Some(next_value) = next.get(key) else {
            out.extend(trailing);
            continue;
        };
        let old_value = old.get(key);
        path.push(PathStep::Key(key.to_owned()));
        let seen = undef.strip(next_value, path);
        if same_value(old_value, seen.as_ref()) {
            out.extend(lines[start..stop].iter().map(|l| (*l).to_owned()));
        } else {
            let mut body: Option<Vec<String>> = None;
            let child_lines = &lines[start + 1..stop];
            let first_child = child_lines.iter().find(|l| !is_blank_or_comment(l));
            if let (true, Some(first_child)) = (block_values[k], first_child)
                && indent_of(first_child) >= indent
            {
                let child_indent = indent_of(first_child);
                match (old_value, next_value) {
                    (Some(Value::Object(o)), Value::Object(n))
                        if child_indent > indent && !undef.is(path) =>
                    {
                        body = edit_mapping(
                            child_lines,
                            child_indent,
                            o,
                            n,
                            undef,
                            path,
                            emit,
                            false,
                        )?;
                    }
                    (Some(Value::Array(o)), Value::Array(n))
                        if first_child
                            .trim_start_matches(js::is_space)
                            .starts_with('-')
                            && !undef.is(path) =>
                    {
                        body = edit_sequence(
                            child_lines,
                            child_indent,
                            o,
                            n,
                            undef,
                            path,
                            emit,
                            false,
                        )?;
                    }
                    _ => {}
                }
            }
            match body {
                Some(body) => {
                    out.push(lines[start].to_owned());
                    out.extend(body);
                }
                None => {
                    let shared = undef.below(path, PathStep::Key(key.to_owned()));
                    out.extend(emit_at(&entry_seen(key, seen), &shared, indent, emit));
                }
            }
        }
        path.pop();
        last_content = out.len();
        out.extend(trailing);
    }
    let added = &next_keys[kept.len()..];
    if !added.is_empty() {
        let tail = out.split_off(last_content);
        for key in added {
            path.push(PathStep::Key((*key).to_owned()));
            let seen = undef.strip(&next[*key], path);
            let shared = undef.below(path, PathStep::Key((*key).to_owned()));
            path.pop();
            out.extend(emit_at(&entry_seen(key, seen), &shared, indent, emit));
        }
        out.extend(tail);
    }
    Ok(Some(out))
}

#[allow(clippy::too_many_arguments)]
fn edit_sequence(
    lines: &[&str],
    indent: usize,
    old: &[Value],
    next: &[Value],
    undef: &Undefined,
    path: &mut Vec<PathStep>,
    emit: EmitShared,
    root: bool,
) -> Result<Option<Vec<String>>, YamlError> {
    let mut starts: Vec<usize> = Vec::new();
    for (i, &line) in lines.iter().enumerate() {
        if is_blank_or_comment(line) || indent_of(line) > indent {
            continue;
        }
        if root && is_document_marker(line) && starts.is_empty() {
            continue;
        }
        if indent_of(line) < indent
            || line.as_bytes().get(indent) != Some(&b'-')
            || !is_dash_entry(&line[indent..])
        {
            return Ok(None);
        }
        starts.push(i);
    }
    if starts.len() != old.len() {
        return Ok(None);
    }

    let first_start = starts.first().copied().unwrap_or(lines.len());
    let mut out: Vec<String> = lines[..first_start]
        .iter()
        .map(|l| (*l).to_owned())
        .collect();
    let mut last_content = out.len();
    for k in 0..starts.len() {
        let start = starts[k];
        let end = starts.get(k + 1).copied().unwrap_or(lines.len());
        let stop = content_end(lines, start, end);
        let trailing = lines[stop..end].iter().map(|l| (*l).to_owned());
        if k >= next.len() {
            out.extend(trailing);
            continue;
        }
        path.push(PathStep::Index(k));
        let seen = undef.strip(&next[k], path);
        if same_value(Some(&old[k]), seen.as_ref()) {
            out.extend(lines[start..stop].iter().map(|l| (*l).to_owned()));
        } else {
            let mut body: Option<Vec<String>> = None;
            let first = lines[start];
            let key_column = indent_of(&first[indent + 1..]) + indent + 1;
            if let (Value::Object(old_item), Value::Object(next_item)) = (&old[k], &next[k])
                && key_column < js::utf16_len(first)
            {
                // The item's first entry shares the `-` line: edit it as a mapping at
                // the column after the dash, then put the dash back.
                let head_line = format!("{}{}", " ".repeat(key_column), &first[key_column..]);
                let mut item: Vec<&str> = vec![head_line.as_str()];
                item.extend(&lines[start + 1..stop]);
                let edited = edit_mapping(
                    &item, key_column, old_item, next_item, undef, path, emit, false,
                )?;
                if let Some(mut edited) = edited
                    && let Some(head) = edited.first()
                    && indent_of(head) == key_column
                {
                    edited[0] = format!("{}{}", &first[..key_column], &head[key_column..]);
                    body = Some(edited);
                }
            }
            match body {
                Some(body) => out.extend(body),
                None => {
                    let shared = undef.below(path, PathStep::Index(0));
                    out.extend(emit_at(
                        &Value::Array(vec![seen.unwrap_or(Value::Null)]),
                        &shared,
                        indent,
                        emit,
                    ));
                }
            }
        }
        path.pop();
        last_content = out.len();
        out.extend(trailing);
    }
    if next.len() > old.len() {
        let tail = out.split_off(last_content);
        let added: Vec<Value> = (old.len()..next.len())
            .map(|i| {
                path.push(PathStep::Index(i));
                let seen = undef.strip(&next[i], path).unwrap_or(Value::Null);
                path.pop();
                seen
            })
            .collect();
        // One `stringify` writes every added item: a group may span them.
        let shared = undef.added_items(path, old.len());
        out.extend(emit_at(&Value::Array(added), &shared, indent, emit));
        out.extend(tail);
    }
    Ok(Some(out))
}
