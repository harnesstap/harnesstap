//! The port of `src/services/merge-skill-markdown.ts`: merging a thin profile `SKILL.md`
//! into a richer live file. Extra live frontmatter keys and the live body are kept when the
//! generated file is a subset of the live one (a prefix, or a body the live body contains);
//! the generated keys overlay the live ones; a body the live file does not contain replaces
//! the live body. The result is text; nothing is written here.

use emit_rs::js::{is_space, trim};
use frontmatter_rs::{FrontmatterError, JsValue, parse_frontmatter, stringify};

/// `text.replace(/\r\n/g, "\n")`.
fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// `generatedIsLiveSubset`.
fn generated_is_live_subset(live: &str, generated: &str) -> Result<bool, FrontmatterError> {
    let live_norm = normalize_newlines(live);
    // `.replace(/\s+$/u, "")`.
    let generated_norm = normalize_newlines(generated)
        .trim_end_matches(is_space)
        .to_owned();
    if generated_norm.is_empty() {
        return Ok(true);
    }
    // `startsWith || includes`: a prefix is contained too.
    if live_norm.contains(&generated_norm) {
        return Ok(true);
    }
    let live_parsed = parse_frontmatter(&live_norm)?;
    let generated_parsed = parse_frontmatter(&generated_norm)?;
    let generated_body = trim(&generated_parsed.content);
    if generated_body.is_empty() {
        return Ok(true);
    }
    Ok(live_parsed.content.contains(generated_body))
}

/// A canonical array index (`"0"`, `"12"`, below 2^32 - 1), which JavaScript orders first.
fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || (key.len() > 1 && key.starts_with('0')) {
        return None;
    }
    if !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    key.parse::<u32>().ok().filter(|&n| n != u32::MAX)
}

fn set(target: &mut Vec<(String, JsValue)>, key: String, value: JsValue) {
    match target.iter_mut().find(|(k, _)| *k == key) {
        Some(slot) => slot.1 = value,
        None => target.push((key, value)),
    }
}

/// `{ ...target, ...value }` for one source: an object's own keys, a string's characters
/// (one per UTF-16 unit; an astral character's two halves come out as U+FFFD, as everywhere
/// in `frontmatter-rs`), an array's or a `Buffer`'s items; anything else adds nothing.
fn spread(target: &mut Vec<(String, JsValue)>, value: &JsValue) {
    match value {
        JsValue::Object(entries) => {
            for (k, v) in entries {
                set(target, k.clone(), v.clone());
            }
        }
        JsValue::String(s) => {
            let mut i = 0;
            for c in s.chars() {
                let units = c.len_utf16();
                for _ in 0..units {
                    let unit = if units == 1 { c } else { '\u{FFFD}' };
                    set(target, i.to_string(), JsValue::String(unit.to_string()));
                    i += 1;
                }
            }
        }
        JsValue::Array(items) => {
            for (i, v) in items.iter().enumerate() {
                set(target, i.to_string(), v.clone());
            }
        }
        JsValue::Buffer(bytes) => {
            for (i, b) in bytes.iter().enumerate() {
                set(target, i.to_string(), JsValue::Number(f64::from(*b)));
            }
        }
        _ => {}
    }
}

/// `Object.keys` order: array indices ascending, then the other keys as they were added.
fn js_key_order(entries: Vec<(String, JsValue)>) -> Vec<(String, JsValue)> {
    let (mut indexed, rest): (Vec<_>, Vec<_>) = entries
        .into_iter()
        .partition(|(k, _)| array_index(k).is_some());
    indexed.sort_by_key(|(k, _)| array_index(k));
    indexed.extend(rest);
    indexed
}

/// `mergeSkillMarkdown(live, generated)`. `live` is `None` for `null` and `undefined`; an
/// empty live text is falsy too, so the generated text is returned for both. Throws (`Err`)
/// where the original's frontmatter parse or `matter.stringify` throws.
pub fn merge_skill_markdown(
    live: Option<&str>,
    generated: &str,
) -> Result<String, FrontmatterError> {
    let Some(live) = live.filter(|live| !live.is_empty()) else {
        return Ok(generated.to_owned());
    };
    if normalize_newlines(live) == normalize_newlines(generated) {
        return Ok(live.to_owned());
    }
    let live_parsed = parse_frontmatter(&normalize_newlines(live))?;
    let generated_parsed = parse_frontmatter(&normalize_newlines(generated))?;
    let mut data = Vec::new();
    spread(&mut data, &live_parsed.data);
    spread(&mut data, &generated_parsed.data);
    let data = js_key_order(data);
    let keep_live_body = generated_is_live_subset(live, generated)?;
    let body = if keep_live_body {
        live_parsed.content
    } else {
        generated_parsed.content
    };
    let non_empty: Vec<(String, JsValue)> = data
        .into_iter()
        .filter(|(_, v)| {
            !matches!(v, JsValue::Undefined | JsValue::Null) && *v != JsValue::String(String::new())
        })
        .collect();
    let body = body.strip_prefix('\n').unwrap_or(&body);
    if non_empty.is_empty() {
        return Ok(body.to_owned());
    }
    stringify(body, &JsValue::Object(non_empty))
}

#[cfg(test)]
mod tests {
    use super::array_index;

    #[test]
    fn array_indices_are_canonical_and_below_the_limit() {
        assert_eq!(array_index("0"), Some(0));
        assert_eq!(array_index("4294967294"), Some(4_294_967_294));
        assert_eq!(array_index("4294967295"), None);
        assert_eq!(array_index("01"), None);
        assert_eq!(array_index(""), None);
        assert_eq!(array_index("1a"), None);
        assert_eq!(array_index("+1"), None);
    }
}
