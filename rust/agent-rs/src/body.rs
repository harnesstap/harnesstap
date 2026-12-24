//! `await request.json()`: the body decoded as UTF-8, then `JSON.parse`.

use js_json_rs::JsonValue;

use crate::Request;

/// `request.json()`. `None` where it throws (not JSON, or an empty body).
pub fn request_json(request: &Request) -> Option<JsonValue> {
    js_json_rs::parse(&request_text(request)).ok()
}

/// `await request.text()`: the WHATWG UTF-8 decode, which drops one leading byte order mark.
pub(crate) fn request_text(request: &Request) -> String {
    let text = String::from_utf8_lossy(&request.body);
    text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned()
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

    /// A body nested too deep is refused before any route parses it.
    #[test]
    fn a_body_nested_too_deep_is_refused() {
        let env = |_: &str| None;
        let ctx = crate::Ctx {
            token: "t",
            port: 0,
            version: "0",
            first_run: false,
            state: &Default::default(),
            env: &env,
        };
        let request = Request {
            method: "POST".into(),
            target: "/v1/sync".into(),
            headers: vec![("Authorization".into(), "Bearer t".into())],
            body: format!("{}1{}", "[".repeat(200_000), "]".repeat(200_000)).into_bytes(),
        };
        assert_eq!(crate::handle(&request, &ctx).map(|r| r.status), Some(400));
    }
}
