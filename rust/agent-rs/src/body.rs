//! `await request.json()`: the body decoded as UTF-8, then `JSON.parse`.

use js_json_rs::JsonValue;

use crate::Request;

/// `request.json()`. `None` where it throws (not JSON, or an empty body).
pub fn request_json(request: &Request) -> Option<JsonValue> {
    let text = String::from_utf8_lossy(&request.body);
    // The WHATWG UTF-8 decode `text()` runs drops one leading byte order mark.
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    js_json_rs::parse(text).ok()
}

/// Nesting `serde_json` also refuses. Deeper, a `js_json_rs` value overflows the stack when
/// dropped or converted (both recurse), where `JSON.parse` reads it.
const MAX_JSON_DEPTH: usize = 128;

/// `JSON.parse(text)` for a file the user owns, or `None` (hold, so the original answers) when
/// the text opens more than [`MAX_JSON_DEPTH`] arrays or objects at once. Brackets inside
/// strings do not count; text that is not JSON may hold where it would throw.
pub fn parse_file_json(text: &str) -> Option<Result<JsonValue, js_json_rs::JsonSyntaxError>> {
    let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
    for b in text.bytes() {
        match b {
            _ if escaped => escaped = false,
            b'\\' if in_string => escaped = true,
            b'"' => in_string = !in_string,
            _ if in_string => {}
            b'[' | b'{' => {
                depth += 1;
                if depth > MAX_JSON_DEPTH {
                    return None;
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    Some(js_json_rs::parse(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(text: &[u8]) -> Option<JsonValue> {
        request_json(&Request {
            body: text.to_vec(),
            ..Request::default()
        })
    }

    #[test]
    fn json_bodies_parse_and_others_throw() {
        assert_eq!(body(b"null"), Some(JsonValue::Null));
        assert_eq!(body(b"\xef\xbb\xbf true"), Some(JsonValue::Bool(true)));
        assert_eq!(body(b""), None);
        assert_eq!(body(b"{"), None);
    }

    #[test]
    fn file_json_nested_too_deep_holds() {
        let nest = |n: usize| format!("{}1{}", "[".repeat(n), "]".repeat(n));
        assert!(parse_file_json(&nest(MAX_JSON_DEPTH)).unwrap().is_ok());
        assert!(parse_file_json(&nest(MAX_JSON_DEPTH + 1)).is_none());
        assert!(parse_file_json(&format!(r#"{{"a":"\ud800","b":{}}}"#, nest(200_000))).is_none());
        let quoted = format!(r#"["\"{}\\"]"#, "[".repeat(200_000));
        assert!(parse_file_json(&quoted).unwrap().is_ok());
        assert!(parse_file_json("{").unwrap().is_err());
    }
}
