//! `src/agent/auth.ts`: the bearer token check most routes start with.

use serde_json::json;

use crate::{Request, Response};

const BEARER_PREFIX: &str = "Bearer ";

/// `parseBearerToken`: the token after `Bearer `, trimmed, when not empty.
pub fn parse_bearer_token(authorization: Option<&str>) -> Option<&str> {
    let token = authorization?
        .strip_prefix(BEARER_PREFIX)?
        .trim_matches(is_js_whitespace);
    (!token.is_empty()).then_some(token)
}

/// `String.prototype.trim`'s whitespace: WhiteSpace and LineTerminator.
fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{9}' | '\u{a}' | '\u{b}' | '\u{c}' | '\u{d}' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// `unauthorizedAgentResponse`.
pub fn unauthorized_agent_response() -> Response {
    Response::json(
        401,
        &json!({ "error": "unauthorized", "message": "Missing or invalid Bearer token" }),
    )
}

/// `requireAgentBearerAuth`: `None` when the request carries the token, else the 401.
pub fn require_agent_bearer_auth(request: &Request, expected_token: &str) -> Option<Response> {
    match parse_bearer_token(request.header("authorization")) {
        Some(token) if same_text(token, expected_token) => None,
        _ => Some(unauthorized_agent_response()),
    }
}

/// Compares every byte whatever the first difference, so the time taken tells nothing about it.
fn same_text(given: &str, expected: &str) -> bool {
    given.len() == expected.len()
        && given
            .bytes()
            .zip(expected.bytes())
            .fold(0, |difference, (a, b)| difference | (a ^ b))
            == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_follows_the_exact_prefix_and_is_trimmed() {
        assert_eq!(parse_bearer_token(Some("Bearer abc")), Some("abc"));
        assert_eq!(parse_bearer_token(Some("Bearer  abc \u{a0}")), Some("abc"));
        assert_eq!(parse_bearer_token(Some("bearer abc")), None);
        assert_eq!(parse_bearer_token(Some("Bearer ")), None);
        assert_eq!(parse_bearer_token(Some("Bearer \u{3000}")), None);
        assert_eq!(parse_bearer_token(None), None);
    }

    #[test]
    fn a_missing_or_wrong_token_is_a_401() {
        let mut request = Request::default();
        assert_eq!(
            require_agent_bearer_auth(&request, "t").map(|r| r.status),
            Some(401)
        );
        request
            .headers
            .push(("Authorization".into(), "Bearer t".into()));
        assert_eq!(require_agent_bearer_auth(&request, "t"), None);
        assert!(require_agent_bearer_auth(&request, "u").is_some());
    }
}
