//! `src/agent/fatal.ts`: the `HT_FATAL` line the Desktop shell reads when the sidecar cannot start.

use serde_json::json;

/// `classifyAgentStartError`, from the message alone.
fn classify(message: &str) -> Option<(&'static str, &'static str)> {
    let lower = message.to_lowercase();
    let any = |parts: &[&str]| parts.iter().any(|p| lower.contains(p));
    if any(&["newer than this binary"]) || newer_schema(&lower) {
        return Some((
            "newer_schema",
            "Database schema is newer than this HarnessTap build.",
        ));
    }
    if any(&["address already in use", "unable to bind harnesstap agent"]) {
        return Some((
            "port_in_use",
            "The HarnessTap agent port is already in use.",
        ));
    }
    if any(&[
        "permission denied",
        "operation not permitted",
        "read-only file system",
        "not writable",
    ]) {
        return Some((
            "home_not_writable",
            "The HarnessTap data folder is not writable.",
        ));
    }
    None
}

/// `/schema v\d+ is newer/i`.
fn newer_schema(lower: &str) -> bool {
    lower.match_indices("schema v").any(|(at, prefix)| {
        let rest = &lower[at + prefix.len()..];
        let after = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        after.len() < rest.len() && after.starts_with(" is newer")
    })
}

/// `emitAgentFatalFromError`: the message, then the `HT_FATAL` line when its kind is known.
pub fn report(message: &str) -> String {
    let mut out = String::new();
    let message = message.trim();
    if !message.is_empty() {
        out.push_str(&format!("{message}\n"));
    }
    if let Some((code, message)) = classify(message) {
        out.push_str(&format!(
            "HT_FATAL {}\n",
            json!({ "code": code, "message": message })
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_of_start_error_has_its_code() {
        for (message, code) in [
            (
                "Database schema v99 is newer than supported",
                "newer_schema",
            ),
            (
                "Unable to bind HarnessTap agent on 127.0.0.1 (ports 1-2)",
                "port_in_use",
            ),
            (
                "HarnessTap data folder is not writable: /x",
                "home_not_writable",
            ),
        ] {
            assert_eq!(classify(message).map(|c| c.0), Some(code), "{message}");
        }
        assert_eq!(report("something else"), "something else\n");
    }
}
