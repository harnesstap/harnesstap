//! Commands whose service the sidecar serves too: the CLI runs the same handler in this process
//! (`agent-rs`), with no server and no socket.

use agent_rs::{Request, handle_sorted};
use serde_json::Value;

use super::Ctx;

/// What a handler answered.
pub(super) enum Reply {
    Ok(Value),
    /// The service's error: its code and its message (the code when it sends none).
    Refused {
        code: String,
        message: String,
    },
}

/// This process is the only caller; the handlers compare it with itself.
const TOKEN: &str = "in-process";

/// `encodeURIComponent`.
pub(super) fn encoded(segment: &str) -> String {
    let mut out = String::new();
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Runs a service of the sidecar in this process.
pub(super) fn with_service<T>(ctx: &Ctx, run: impl FnOnce(&agent_rs::Ctx) -> T) -> T {
    run(&agent_rs::Ctx {
        token: TOKEN,
        port: 0,
        version: "",
        first_run: false,
        env: ctx,
        state: &agent_rs::state::AgentState::default(),
    })
}

/// Runs one request. `None`: the handler does not answer it, and has written nothing.
pub(super) fn call(ctx: &Ctx, method: &str, target: &str, body: Option<&Value>) -> Option<Reply> {
    let body = body.map(Value::to_string).unwrap_or_default();
    let request = Request {
        method: method.to_owned(),
        target: target.to_owned(),
        headers: vec![
            ("Authorization".to_owned(), format!("Bearer {TOKEN}")),
            ("Content-Type".to_owned(), "application/json".to_owned()),
            ("Content-Length".to_owned(), body.len().to_string()),
        ],
        body: body.into_bytes(),
    };
    let response = with_service(ctx, |ctx| handle_sorted(&request, ctx))?;
    // The handler has answered, so it may have written: from here on nothing is handed back.
    let answer: Value = serde_json::from_slice(&response.body).unwrap_or(Value::Null);
    if response.status < 400 {
        return Some(Reply::Ok(answer));
    }
    let text = |key: &str| answer.get(key).and_then(Value::as_str).map(str::to_owned);
    let code = text("error").unwrap_or_else(|| format!("status_{}", response.status));
    let message = text("message").unwrap_or_else(|| code.clone());
    Some(Reply::Refused { code, message })
}

#[cfg(test)]
mod tests {
    use super::encoded;

    #[test]
    fn a_name_is_one_path_segment() {
        assert_eq!(encoded("a/b c?#%é"), "a%2Fb%20c%3F%23%25%C3%A9");
        assert_eq!(encoded("plain-1.0_x"), "plain-1.0_x");
    }
}
