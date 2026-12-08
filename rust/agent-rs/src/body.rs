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
}
