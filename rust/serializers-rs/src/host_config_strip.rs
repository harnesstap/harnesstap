//! The port of `src/services/host-config-strip.ts`: one resource's entry taken out of a shared
//! JSON, JSONC or TOML config, or why it cannot be, and the configs a profile switch leaves
//! behind rewritten without HarnessTap's entries.

use crate::HELD_PREFIX;
use crate::js::JsResult;
use config_edit_rs::{
    apply_json_object_update_preserving_format, apply_toml_object_update_preserving_format,
    parse_json_object, parse_toml,
};
use fs_layer_rs::claude_enabled_keys::{is_claude_settings_path, is_harness_tap_enabled_key};
use fs_layer_rs::merged_host_config::is_mergeable_host_config_path;
use fs_layer_rs::safe_removal::backup_and_rewrite_file;
use models_rs::Ctx;
use models_rs::preexisting_path::is_preexisting_path;
use models_rs::resource::{ResolveMode, Resource, get_resource};
use models_rs::resource_materialization::list_materializations_for_root_path;
use serde_json::{Map, Value};
use std::collections::HashSet;

pub const UNIDENTIFIED: &str = "Shared file section cannot be identified";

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
pub fn is_portable(content: &str, resource: &Resource) -> bool {
    !PROTOTYPE_KEYS.contains(&resource.name.as_str())
        && !content.contains("__proto__")
        // JSON only the original reads identically (a lone surrogate escape, a number past
        // `f64`, deep nesting).
        && parse_json_object(content).is_ok()
}

/// The edited text and whether no keys remain, or the reason it cannot be edited.
/// `can_drop_enabled_key` says whether an `enabledPlugins` key of the resource may go.
pub fn try_edit_aggregate_content(
    content: &str,
    resource: &Resource,
    can_drop_enabled_key: &dyn Fn(&str) -> bool,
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
        let next =
            strip_json_object(&parsed, resource, can_drop_enabled_key).ok_or(UNIDENTIFIED)?;
        let text =
            apply_json_object_update_preserving_format(content, &next).map_err(|_| UNIDENTIFIED)?;
        return Ok((text, next.is_empty()));
    }
    let parsed = parse_toml(content).map_err(|_| UNIDENTIFIED)?;
    let next = strip_json_object(&parsed, resource, can_drop_enabled_key).ok_or(UNIDENTIFIED)?;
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

/// `stripJsonObject`.
fn strip_json_object(
    obj: &Map<String, Value>,
    resource: &Resource,
    can_drop_enabled_key: &dyn Fn(&str) -> bool,
) -> Option<Map<String, Value>> {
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
        enabled.retain(|key, _| !wanted.contains(key) || !can_drop_enabled_key(key));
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

/// How [`rewrite_stale_mergeable_host_configs`] runs.
pub struct RewriteOptions<'a> {
    pub apply_id: &'a str,
    pub snapshot_id: Option<&'a str>,
    pub dry_run: bool,
    /// Plugin refs the user installed with Claude Code: their entries stay.
    pub keep_plugin_refs: &'a [String],
}

/// `HostConfigRewriteResult`, without the skipped paths nobody reads.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HostConfigRewriteResult {
    pub rewritten: Vec<String>,
    pub removed: Vec<String>,
}

/// `rewriteStaleMergeableHostConfigs`: HarnessTap's entries out of shared configs, each backed up
/// first. Instruction files and configs that were there before HarnessTap stay. A file goes only
/// when no keys remain.
pub fn rewrite_stale_mergeable_host_configs(
    ctx: &Ctx,
    root_path: &str,
    relative_paths: &[String],
    options: &RewriteOptions,
) -> JsResult<HostConfigRewriteResult> {
    let mut out = HostConfigRewriteResult::default();
    let mut seen = HashSet::new();
    for relative_path in relative_paths {
        let lower = relative_path.to_ascii_lowercase();
        if !seen.insert(relative_path)
            || is_mergeable_host_config_path(relative_path)
                && (lower.ends_with(".md") || lower.ends_with(".mdc"))
            || is_preexisting_path(ctx, root_path, relative_path)
        {
            continue;
        }
        let full_path = apm_rs::path_containment::posix_resolve(&[root_path, relative_path]);
        let Ok(bytes) = std::fs::read(&full_path) else {
            continue;
        };
        let mut text = String::from_utf8_lossy(&bytes).into_owned();
        let is_settings = is_claude_settings_path(relative_path);
        let can_drop = |key: &str| !is_settings || is_harness_tap_enabled_key(ctx, &full_path, key);
        let mut emptied = None;
        for row in list_materializations_for_root_path(ctx, root_path, relative_path) {
            let Some(resource) = get_resource(ctx, &row.resource_id, ResolveMode::default())?
            else {
                continue;
            };
            if plugin_registry_keys(&resource)
                .iter()
                .any(|key| options.keep_plugin_refs.contains(key))
            {
                continue;
            }
            if !is_portable(&text, &resource) {
                return Err(format!(
                    "{HELD_PREFIX}profile switch would take {} out of {relative_path}, which this port may read otherwise",
                    resource.name
                ));
            }
            if let Ok((next, none_left)) = try_edit_aggregate_content(&text, &resource, &can_drop) {
                text = next;
                emptied = Some(none_left);
            }
        }
        let Some(emptied) = emptied else { continue };
        if !options.dry_run {
            backup_and_rewrite_file(
                ctx,
                root_path,
                relative_path,
                (!emptied).then_some(text.as_bytes()),
                options.apply_id,
                options.snapshot_id,
                None,
            )?;
        }
        let list = if emptied {
            &mut out.removed
        } else {
            &mut out.rewritten
        };
        list.push(relative_path.clone());
    }
    Ok(out)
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
        try_edit_aggregate_content(content, r, &|_| true)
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
        let (text, emptied) = try_edit_aggregate_content(
            "model = \"m\"\n\n[mcp_servers.gh]\ncommand = \"x\"\n",
            &gh,
            &|_| true,
        )
        .expect("toml edit");
        assert!(!emptied);
        assert!(!text.contains("gh"), "{text}");
        // A table header first reads as a JSON array, as in the original.
        assert_eq!(
            try_edit_aggregate_content("[mcp_servers.gh]\ncommand = \"x\"\n", &gh, &|_| true),
            Err(UNIDENTIFIED)
        );
        assert_eq!(
            try_edit_aggregate_content("not = [toml", &gh, &|_| true),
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
