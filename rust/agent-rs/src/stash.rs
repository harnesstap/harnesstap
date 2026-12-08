//! `GET /v1/profiles/stash` (`handleProfileStashList` in `src/agent/profile-stash-handlers.ts`,
//! `listProfileStashEntries` and `readProfileStashFile` in `src/services/profile-stash.ts`).
//!
//! Held (`None`, the original answers): an entry without `contents` holding a `resources`
//! array (the original rebuilds it with `buildProfileContents`, not ported), and a number
//! that `JSON.parse` reads as infinite (`JSON.stringify` writes it as `null`).

use js_json_rs::JsonValue;
use serde_json::{Map, Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::{Ctx, Request, Response};

fn is_string(value: Option<&JsonValue>) -> bool {
    matches!(value, Some(JsonValue::String(_)))
}

/// `entry.<key>` when it is an array, kept to the items `keep` accepts; `[]` otherwise.
fn filtered(entry: &JsonValue, key: &str, keep: impl Fn(&JsonValue) -> bool) -> Vec<JsonValue> {
    match entry.get(key) {
        Some(JsonValue::Array(items)) => items.iter().filter(|i| keep(i)).cloned().collect(),
        _ => Vec::new(),
    }
}

/// `hydrateStashEntry`. `Ok(None)` drops the entry; `Err(())` holds. `get` finds nothing in
/// a value that is not an object, so the original's object checks come with the field checks.
fn hydrate(raw: &JsonValue) -> Result<Option<Value>, ()> {
    let (id, name, created) = (
        raw.get("id"),
        raw.get("profile_name"),
        raw.get("created_at"),
    );
    if !is_string(id) || !is_string(name) || !is_string(created) {
        return Ok(None);
    }
    // `isProfileContents`: an object whose `resources` is an array.
    let contents = match raw.get("contents") {
        Some(c @ JsonValue::Object(_))
            if matches!(c.get("resources"), Some(JsonValue::Array(_))) =>
        {
            c
        }
        _ => return Err(()),
    };
    let file_changes = filtered(raw, "file_changes", |c| {
        is_string(c.get("path")) && is_string(c.get("type"))
    });
    let stashed_files = filtered(raw, "stashed_files", |f| {
        is_string(f.get("path")) && is_string(f.get("content"))
    });
    let mut out = Map::new();
    for (key, value) in [
        ("id", id.cloned()),
        ("profile_name", name.cloned()),
        ("created_at", created.cloned()),
        ("contents", Some(contents.clone())),
        ("file_changes", Some(JsonValue::Array(file_changes))),
        ("stashed_files", Some(JsonValue::Array(stashed_files))),
    ] {
        let value = value.and_then(|v| v.to_value()).ok_or(())?;
        out.insert(key.to_owned(), value);
    }
    Ok(Some(Value::Object(out)))
}

/// `readProfileStashFile().entries`. A missing, unreadable or unparseable file, or one
/// without an `entries` array, reads as no entries.
fn list_entries(path: &str) -> Result<Vec<Value>, ()> {
    let Ok(bytes) = std::fs::read(path) else {
        return Ok(Vec::new());
    };
    let Ok(parsed) = js_json_rs::parse(&String::from_utf8_lossy(&bytes)) else {
        return Ok(Vec::new());
    };
    let Some(JsonValue::Array(entries)) = parsed.get("entries") else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for entry in entries {
        if let Some(entry) = hydrate(entry)? {
            out.push(entry);
        }
    }
    Ok(out)
}

pub(crate) fn handle_stash_list(request: &Request, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let path =
        db_rs::paths::posix_join(&[&db_rs::paths::harnesstap_dir(ctx.env), "profile-stash.json"]);
    let entries = list_entries(&path).ok()?;
    let mut response = Response::json(200, &Value::Null);
    response.body = emit_rs::json::stringify(&json!({ "entries": entries }), "").into_bytes();
    Some(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries_of(name: &str, text: &str) -> Result<Vec<Value>, ()> {
        let path =
            std::env::temp_dir().join(format!("agent-rs-stash-{name}-{}", std::process::id()));
        std::fs::write(&path, text).unwrap();
        let out = list_entries(&path.to_string_lossy());
        std::fs::remove_file(&path).unwrap();
        out
    }

    const ENTRY: &str = r#""id":"i","profile_name":"p","created_at":"c""#;

    #[test]
    fn an_entry_whose_contents_the_original_rebuilds_is_held() {
        for contents in [
            "",
            r#","contents":{}"#,
            r#","contents":{"resources":{}}"#,
            r#","contents":[]"#,
        ] {
            let text = format!(r#"{{"entries":[{{{ENTRY}{contents}}}]}}"#);
            assert_eq!(entries_of("held", &text), Err(()), "{contents}");
        }
    }

    #[test]
    fn an_infinite_number_is_held() {
        let text = format!(r#"{{"entries":[{{{ENTRY},"contents":{{"resources":[1e999]}}}}]}}"#);
        assert_eq!(entries_of("inf", &text), Err(()));
    }

    #[test]
    fn a_file_without_an_entries_array_or_unreadable_reads_as_empty() {
        for text in [
            "null",
            "[]",
            r#"{"entries":{}}"#,
            r#"{"entries":"x"}"#,
            "\"s\"",
        ] {
            assert_eq!(entries_of("empty", text), Ok(Vec::new()), "{text}");
        }
        assert_eq!(
            list_entries(&std::env::temp_dir().to_string_lossy()),
            Ok(Vec::new())
        );
        let kept = entries_of(
            "kept",
            &format!(r#"{{"entries":[{{{ENTRY},"contents":{{"resources":[]}}}}]}}"#),
        );
        assert_eq!(kept.unwrap().len(), 1);
    }
}
