//! `tryEditAggregateContent` (`src/services/host-config-strip.ts`): one resource's entry taken
//! out of a shared JSON, JSONC or TOML config, or why it cannot be.

use config_edit_rs::{
    apply_json_object_update_preserving_format, apply_toml_object_update_preserving_format,
    parse_json_object, parse_toml,
};
use models_rs::resource::Resource;
use serde_json::{Map, Value};

pub(crate) const UNIDENTIFIED: &str = "Shared file section cannot be identified";

/// `Object.prototype` members, which the original's `name in record` also finds.
const PROTOTYPE_KEYS: [&str; 12] = [
    "constructor",
    "__proto__",
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toString",
    "toLocaleString",
    "valueOf",
];

/// Whether the port answers as the original would: a name `in` also matches on the prototype,
/// and a `__proto__` key in the text changes what the original's parser builds.
pub(crate) fn is_portable(content: &str, resource: &Resource) -> bool {
    !PROTOTYPE_KEYS.contains(&resource.name.as_str())
        && !content.contains("__proto__")
        // JSON only the original reads identically (a lone surrogate escape, a number past
        // `f64`, deep nesting).
        && parse_json_object(content).is_ok()
}

/// The edited text and whether no keys remain, or the reason it cannot be edited.
pub(crate) fn try_edit_aggregate_content(
    content: &str,
    resource: &Resource,
) -> Result<(String, bool), &'static str> {
    let trimmed = content.trim_start_matches(emit_rs::js::is_space);
    if trimmed.starts_with("//")
        || trimmed.starts_with("/*")
        || trimmed.starts_with('{')
        || trimmed.starts_with('[')
    {
        // A text JSONC rejects is never strict JSON either, and an array is not an object.
        let parsed = parse_json_object(content)
            .ok()
            .flatten()
            .ok_or(UNIDENTIFIED)?;
        let next = strip_json_object(&parsed, resource).ok_or(UNIDENTIFIED)?;
        let text =
            apply_json_object_update_preserving_format(content, &next).map_err(|_| UNIDENTIFIED)?;
        return Ok((text, next.is_empty()));
    }
    let parsed = parse_toml(content).map_err(|_| UNIDENTIFIED)?;
    let next = strip_json_object(&parsed, resource).ok_or(UNIDENTIFIED)?;
    let text =
        apply_toml_object_update_preserving_format(content, &next).map_err(|_| UNIDENTIFIED)?;
    Ok((text, next.is_empty()))
}

/// `context_servers` is Zed's MCP key in `settings.json`.
const MCP_WRAPPERS: [&str; 4] = ["mcpServers", "mcp_servers", "mcp", "context_servers"];

/// `obj` with `record_key`'s object replaced by `inner`, or the key dropped when it is empty.
fn with_inner(
    obj: &Map<String, Value>,
    record_key: &str,
    inner: Map<String, Value>,
) -> Map<String, Value> {
    let mut next = obj.clone();
    if inner.is_empty() {
        next.shift_remove(record_key);
    } else {
        next.insert(record_key.to_owned(), Value::Object(inner));
    }
    next
}

/// `pluginRegistryKeys`: the ref, then `name@namespace` (never the bare name here).
fn plugin_registry_keys(resource: &Resource) -> Vec<String> {
    let mut keys = Vec::new();
    if !resource.origin_ref.is_empty() {
        keys.push(resource.origin_ref.clone());
    }
    if !resource.namespace.is_empty() {
        keys.push(format!("{}@{}", resource.name, resource.namespace));
    }
    keys
}

/// `isInstalledPluginsRegistry`.
fn is_installed_plugins_registry(obj: &Map<String, Value>) -> bool {
    matches!(obj.get("plugins"), Some(Value::Object(p)) if p.values().all(Value::is_array))
}

/// `stripJsonObject`, where every `enabledPlugins` key of the resource may go.
fn strip_json_object(obj: &Map<String, Value>, resource: &Resource) -> Option<Map<String, Value>> {
    let name = resource.name.as_str();
    for wrapper in MCP_WRAPPERS {
        if let Some(Value::Object(servers)) = obj.get(wrapper)
            && servers.contains_key(name)
        {
            let mut servers = servers.clone();
            servers.shift_remove(name);
            return Some(with_inner(obj, wrapper, servers));
        }
    }
    let wanted = plugin_registry_keys(resource);
    if is_installed_plugins_registry(obj) {
        let Some(Value::Object(plugins)) = obj.get("plugins") else {
            return None;
        };
        let mut plugins = plugins.clone();
        let before = plugins.len();
        plugins.retain(|key, _| !wanted.contains(key));
        if plugins.len() == before {
            return None;
        }
        let mut next = obj.clone();
        next.insert("plugins".into(), Value::Object(plugins));
        return Some(next);
    }
    if let Some(Value::Object(enabled)) = obj.get("enabledPlugins") {
        let mut enabled = enabled.clone();
        let before = enabled.len();
        enabled.retain(|key, _| !wanted.contains(key));
        if enabled.len() != before {
            return Some(with_inner(obj, "enabledPlugins", enabled));
        }
    }
    if resource.resource_type == "env_var"
        && let Some(Value::Object(env)) = obj.get("env")
        && env.contains_key(name)
    {
        let mut env = env.clone();
        env.shift_remove(name);
        return Some(with_inner(obj, "env", env));
    }
    if obj.contains_key(name) && matches!(resource.resource_type.as_str(), "mcp_server" | "plugin")
    {
        let mut next = obj.clone();
        next.shift_remove(name);
        return Some(next);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn resource(resource_type: &str, name: &str, namespace: &str, origin_ref: &str) -> Resource {
        Resource {
            id: "r".into(),
            resource_type: resource_type.into(),
            name: name.into(),
            description: String::new(),
            content: String::new(),
            metadata: json!({}),
            source: String::new(),
            namespace: namespace.into(),
            origin_kind: "manual".into(),
            origin_ref: origin_ref.into(),
            content_hash: String::new(),
            content_blob_ref: String::new(),
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    fn edit(content: &str, r: &Resource) -> Result<(Value, bool), &'static str> {
        try_edit_aggregate_content(content, r)
            .map(|(text, emptied)| (serde_json::from_str(&text).unwrap_or(Value::Null), emptied))
    }

    #[test]
    fn mcp_wrappers_and_top_level_names() {
        let gh = resource("mcp_server", "gh", "", "");
        assert_eq!(
            edit(r#"{"mcpServers":{"gh":{},"x":{}}}"#, &gh),
            Ok((json!({"mcpServers":{"x":{}}}), false))
        );
        assert_eq!(
            edit(r#"{"context_servers":{"gh":{}}}"#, &gh),
            Ok((json!({}), true))
        );
        assert_eq!(edit(r#"{"gh":1,"y":2}"#, &gh), Ok((json!({"y":2}), false)));
        assert_eq!(edit(r#"{"y":2}"#, &gh), Err(UNIDENTIFIED));
        assert_eq!(edit("[1]", &gh), Err(UNIDENTIFIED));
        assert_eq!(edit("// c\n{\"gh\":1,}", &gh).map(|(_, e)| e), Ok(true));
        let rule = resource("rule", "gh", "", "");
        assert_eq!(edit(r#"{"gh":1}"#, &rule), Err(UNIDENTIFIED));
    }

    #[test]
    fn plugin_registries_and_env() {
        let p = resource("plugin", "p", "mkt", "p@ref");
        assert_eq!(
            edit(r#"{"plugins":{"p@ref":[],"p@mkt":[],"p":[]}}"#, &p),
            Ok((json!({"plugins":{"p":[]}}), false))
        );
        assert_eq!(edit(r#"{"plugins":{"p":[]},"p":1}"#, &p), Err(UNIDENTIFIED));
        assert_eq!(
            edit(r#"{"plugins":{"a":1},"enabledPlugins":{"p@mkt":true}}"#, &p),
            Ok((json!({"plugins":{"a":1}}), false))
        );
        let e = resource("env_var", "TOKEN", "", "");
        assert_eq!(edit(r#"{"env":{"TOKEN":"x"}}"#, &e), Ok((json!({}), true)));
        assert_eq!(edit(r#"{"TOKEN":"x"}"#, &e), Err(UNIDENTIFIED));
    }

    #[test]
    fn toml_configs() {
        let gh = resource("mcp_server", "gh", "", "");
        let (text, emptied) =
            try_edit_aggregate_content("model = \"m\"\n\n[mcp_servers.gh]\ncommand = \"x\"\n", &gh)
                .expect("toml edit");
        assert!(!emptied);
        assert!(!text.contains("gh"), "{text}");
        // A table header first reads as a JSON array, as in the original.
        assert_eq!(
            try_edit_aggregate_content("[mcp_servers.gh]\ncommand = \"x\"\n", &gh),
            Err(UNIDENTIFIED)
        );
        assert_eq!(
            try_edit_aggregate_content("not = [toml", &gh),
            Err(UNIDENTIFIED)
        );
    }

    #[test]
    fn prototype_names_and_keys_hand_back() {
        let r = resource("mcp_server", "toString", "", "");
        assert!(!is_portable("{}", &r));
        let gh = resource("mcp_server", "gh", "", "");
        assert!(!is_portable(r#"{"__proto__":{}}"#, &gh));
        assert!(is_portable(r#"{"gh":{}}"#, &gh));
        assert!(!is_portable("// c\n{\"gh\":{\"x\":\"\\ud800\"}}", &gh));
        assert!(!is_portable(r#"{"gh":{"x":1e400}}"#, &gh));
    }
}
