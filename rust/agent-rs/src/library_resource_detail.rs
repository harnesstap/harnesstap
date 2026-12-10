//! `GET /v1/library/resources/:selector` (`handleLibraryResourceDetail` in
//! `src/agent/profile-library-handlers.ts`, `resourceAttacherPayload` in
//! `src/services/resource-attachers.ts`).

use std::time::UNIX_EPOCH;

use emit_rs::js::trim;
use host_plugins_rs::resource_path::{
    resolve_existing_editor_path, resolve_existing_resource_filesystem_path,
};
use models_rs::resource::Resource;
use serde_json::{Map, Value, json};

use crate::boot::{model, open_library};
use crate::health::resolve_home_root_in;
use crate::library_resource_files::{
    invalid_selector, lookup, not_found, package_files, parse_untracked_selector, process_cwd,
};
use crate::plugin_resource_show::{
    PluginExtras, Roots, contained_plugin_files, plugin_origin_ref, plugin_resource_show_extras,
};
use crate::{Ctx, Response};

/// `DEFAULT_CONTENT_LINE_LIMIT` as the route passes it.
const CONTENT_LINES: usize = 80;

/// `None`: the original answers (a plugin or MCP server resource, a library that cannot be
/// read, an active profile that stacks others, a path that is not UTF-8).
pub(crate) fn handle_library_resource_detail(
    selector: &str,
    path_hint: Option<&str>,
    include_contained: bool,
    ctx: &Ctx,
) -> Option<Response> {
    let trimmed = trim(selector);
    if trimmed.is_empty() {
        return Some(invalid_selector());
    }
    let cwd = process_cwd()?;
    let home = resolve_home_root_in(ctx.env);
    let hint = path_hint.map(trim).filter(|h| !h.is_empty());

    if let Some((resource_type, name)) = parse_untracked_selector(trimmed) {
        let Some(hint) = hint else {
            return Some(not_found(&format!("Resource not found: {trimmed}")));
        };
        let Some(on_disk) = read_from_path_hint(hint, &home, &cwd)?.ok()? else {
            return Some(not_found(&format!("Path is not an openable file: {hint}")));
        };
        return Some(Response::json(
            200,
            &json!({
                "resource": {
                    "id": trimmed,
                    "type": resource_type,
                    "name": name,
                    "namespace": null,
                    "description": null,
                    "source": hint,
                    "origin_kind": "untracked",
                    "origin_ref": on_disk.path,
                    "filesystem_path": on_disk.path,
                    "updated_at": on_disk.updated_at,
                    "content": truncate_content(&on_disk.content),
                    "content_truncated": over_limit(&on_disk.content),
                    "attached_profiles": [],
                    "attached_plugins": [],
                    "active_profile": null,
                    "in_active_profile": false,
                }
            }),
        ));
    }

    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let resource = match lookup(&mctx, trimmed)? {
        Ok(resource) => resource,
        Err(response) => return Some(response),
    };
    let plugin = if resource.resource_type == "plugin" {
        Some(plugin_extras(
            &mctx,
            &resource,
            &home,
            &cwd,
            ctx.env,
            include_contained,
        )?)
    } else {
        None
    };
    // packageResourceShowExtras: only a non-empty list rides along.
    let contained = if plugin.is_some() {
        None
    } else if include_contained {
        package_files(&mctx, &resource, path_hint, &home, &cwd, None, 0)?
            .map(|(files, _)| files)
            .filter(|files| !files.is_empty())
    } else {
        None
    };
    let attachers = attacher_payload(&mctx, &resource.id, ctx.env)?;
    let install_path = plugin
        .as_ref()
        .and_then(|(extras, _)| extras.install_path.clone())
        .filter(|p| !p.is_empty());
    let filesystem_path = match install_path {
        Some(path) => Some(path),
        None => {
            resolve_existing_resource_filesystem_path(&mctx, &resource, path_hint, &home, &cwd)?
        }
    };
    let live = is_live_library_ref(&resource);
    // A plugin keeps its stored body.
    let (content, updated_at) = if plugin.is_some() {
        (resource.content.clone(), resource.updated_at.clone())
    } else if resource.resource_type == "mcp_server" {
        mcp_server_overlay(&resource, path_hint, &home, &cwd)?
    } else {
        live_content_overlay(&resource, live, filesystem_path.as_deref(), &home, &cwd)?
    };
    if (live || resource.origin_kind == "local_snapshot") && filesystem_path.is_none() {
        let live_hint = trim(hint.unwrap_or(&resource.source));
        if !live_hint.is_empty() && live_hint != "manual" && !live_hint.starts_with("composition:")
        {
            return Some(not_found(&format!(
                "Path is not an openable file: {live_hint}"
            )));
        }
    }
    let null_if_empty = |s: &str| {
        if s.is_empty() {
            Value::Null
        } else {
            Value::String(s.to_owned())
        }
    };
    let mut body = json!({
        "id": resource.id,
        "type": resource.resource_type,
        "name": resource.name,
        "namespace": null_if_empty(&resource.namespace),
        "description": null_if_empty(&resource.description),
        "source": resource.source,
        "origin_kind": resource.origin_kind,
        "origin_ref": null_if_empty(&resource.origin_ref),
        "filesystem_path": filesystem_path,
        "updated_at": updated_at,
        "content": truncate_content(&content),
        "content_truncated": over_limit(&content),
    });
    if let Value::Object(map) = &mut body {
        map.extend(attachers);
        if let Some(files) = contained {
            map.insert("contained_resources".into(), Value::Array(files));
        }
        if let Some((extras, files)) = plugin {
            map.extend(extras.into_map(files));
        }
    }
    Some(Response::json(200, &json!({ "resource": body })))
}

/// `pluginResourceShowExtras(resource, {includeContained})` and its contained files.
fn plugin_extras(
    mctx: &models_rs::Ctx,
    resource: &Resource,
    home: &str,
    cwd: &str,
    env: &dyn db_rs::paths::Env,
    include_contained: bool,
) -> Option<(PluginExtras, Vec<Value>)> {
    let harnesstap_dir = db_rs::paths::harnesstap_dir(env);
    let home_harnesstap_dir = db_rs::paths::harnesstap_dir_for_home_root(env, home);
    let roots = Roots {
        home,
        cwd,
        harnesstap_dir: &harnesstap_dir,
        home_harnesstap_dir: &home_harnesstap_dir,
    };
    let extras = plugin_resource_show_extras(mctx, resource, &roots)?;
    let files = match extras.install_path.as_deref().filter(|p| !p.is_empty()) {
        Some(install_path) if include_contained => {
            contained_plugin_files(
                mctx,
                install_path,
                plugin_origin_ref(resource),
                &resource.id,
                cwd,
                None,
                0,
            )?
            .0
        }
        _ => Vec::new(),
    };
    Some((extras, files))
}

/// A file as `readResourceContentFromPathHint` reads it.
struct OnDisk {
    path: String,
    content: String,
    updated_at: String,
}

/// `readResourceContentFromPathHint(hint)`: `Ok(None)` where it throws "Path is not an openable
/// file", `Err(())` where the read or stat throws something else. `None` hands back a path that
/// is not UTF-8.
fn read_from_path_hint(hint: &str, home: &str, cwd: &str) -> Option<Result<Option<OnDisk>, ()>> {
    let Some(path) = resolve_existing_editor_path(hint, home, cwd)? else {
        return Some(Ok(None));
    };
    let read = || -> Result<OnDisk, ()> {
        let modified = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .map_err(|_| ())?;
        let millis = modified
            .duration_since(UNIX_EPOCH)
            .map_err(|_| ())?
            .as_millis();
        // readFileSync(path, "utf-8"): invalid bytes read as U+FFFD.
        let bytes = std::fs::read(&path).map_err(|_| ())?;
        Ok(OnDisk {
            content: String::from_utf8_lossy(&bytes).into_owned(),
            updated_at: models_rs::iso_from_millis(i64::try_from(millis).map_err(|_| ())?),
            path: path.clone(),
        })
    };
    Some(read().map(Some))
}

/// A path the MCP overlay tries: trimmed, not blank, not `manual`.
fn mcp_file_candidate(candidate: &str) -> Option<&str> {
    let trimmed = trim(candidate);
    (!trimmed.is_empty() && trimmed != "manual").then_some(trimmed)
}

/// `overlayMcpServerDetail`: the server's entry from the first of the path hint, `source` and
/// `origin_ref` whose file holds it, else the entry the metadata describes, else the stored
/// body. `None` hands back a path that is not UTF-8 or a number JSON cannot hold.
fn mcp_server_overlay(
    resource: &Resource,
    path_hint: Option<&str>,
    home: &str,
    cwd: &str,
) -> Option<(String, String)> {
    for candidate in [
        path_hint,
        Some(resource.source.as_str()),
        Some(resource.origin_ref.as_str()),
    ] {
        let Some(trimmed) = candidate.and_then(mcp_file_candidate) else {
            continue;
        };
        if let Ok(Some(on_disk)) = read_from_path_hint(trimmed, home, cwd)?
            && let Some(extracted) = extract_mcp_server_config(&on_disk.content, &resource.name)?
        {
            return Some((extracted, on_disk.updated_at));
        }
    }
    let from_metadata =
        serializer_services_rs::mcp_config_bridge::parse_mcp_server_entry(&resource.metadata)
            .map(|parsed| {
                serializer_services_rs::mcp_config_bridge::emit_cursor_mcp_server_entry(&parsed)
            })
            .transpose()
            .ok()?
            .filter(|entry| !entry.is_empty());
    Some(match from_metadata {
        Some(entry) => (
            format_mcp_server_config(&resource.name, Value::Object(entry)),
            resource.updated_at.clone(),
        ),
        None => (resource.content.clone(), resource.updated_at.clone()),
    })
}

/// `formatMcpServerConfig`.
fn format_mcp_server_config(name: &str, entry: Value) -> String {
    let mut servers = Map::new();
    servers.insert(name.to_owned(), entry);
    emit_rs::json::to_file_string(&json!({ "mcpServers": servers }))
}

/// `extractMcpServerConfigFromFile`: `Some(None)` when the text is not JSON, has no servers
/// record or no entry of that name.
fn extract_mcp_server_config(content: &str, name: &str) -> Option<Option<String>> {
    let Ok(document) = js_json_rs::parse(content) else {
        return Some(None);
    };
    let Some(document) = document.to_value() else {
        // Infinity from a huge literal: JSON.stringify writes null, not ported.
        return None;
    };
    // mcpServersWrapperKey: the first wrapper whose value is an object.
    let servers = ["mcpServers", "mcp_servers", "mcp"]
        .iter()
        .find_map(|key| document.get(key).and_then(Value::as_object));
    Some(
        servers
            .and_then(|s| s.get(name))
            .map(|entry| format_mcp_server_config(name, entry.clone())),
    )
}

/// `isLiveLibraryRef`.
fn is_live_library_ref(resource: &Resource) -> bool {
    resource
        .metadata
        .get("content_status")
        .and_then(Value::as_str)
        == Some("live")
}

/// `liveContentOverlay`: the file's text and time for a live ref or an empty body, else the
/// stored ones (also when the read throws).
fn live_content_overlay(
    resource: &Resource,
    live: bool,
    filesystem_path: Option<&str>,
    home: &str,
    cwd: &str,
) -> Option<(String, String)> {
    let fallback = (resource.content.clone(), resource.updated_at.clone());
    let Some(path) = filesystem_path else {
        return Some(fallback);
    };
    if !live && !trim(&resource.content).is_empty() {
        return Some(fallback);
    }
    Some(match read_from_path_hint(path, home, cwd)? {
        Ok(Some(on_disk)) => (on_disk.content, on_disk.updated_at),
        _ => fallback,
    })
}

/// `resourceAttacherPayload(resourceId)`. `None` hands back an active profile that stacks other
/// plugins (`collectProfilePluginIds` is not ported) or a library error.
fn attacher_payload(
    mctx: &models_rs::Ctx,
    resource_id: &str,
    env: &dyn db_rs::paths::Env,
) -> Option<Map<String, Value>> {
    let is_profile = |p: &plugin_model_rs::Plugin| p.tags.iter().any(|t| t == "profile");
    let mut profiles = Vec::new();
    let mut plugins = Vec::new();
    for plugin in plugin_model_rs::list_plugins_attaching_resource(mctx, resource_id).ok()? {
        if is_profile(&plugin) {
            profiles.push(plugin.name);
        } else {
            plugins.push(plugin.name);
        }
    }
    let active = active_profile_name(env);
    let in_active = match active.as_deref() {
        None => false,
        Some(name) => match plugin_model_rs::get_plugin(mctx, name).ok()? {
            Some(profile) if is_profile(&profile) => {
                let own = plugin_model_rs::get_plugin_resources(mctx, &profile.id).ok()?;
                if own.iter().any(|r| r.resource.id == resource_id) {
                    true
                } else if plugin_model_rs::list_plugin_dependencies(mctx, &profile.id)
                    .ok()?
                    .is_empty()
                {
                    false
                } else {
                    return None;
                }
            }
            _ => false,
        },
    };
    let mut map = Map::new();
    map.insert("attached_profiles".into(), json!(profiles));
    map.insert("attached_plugins".into(), json!(plugins));
    map.insert("active_profile".into(), json!(active));
    map.insert("in_active_profile".into(), json!(in_active));
    Some(map)
}

/// `getActiveProfileName`: a non-empty string `name` in `active-profile.json`, except `empty`.
pub(crate) fn active_profile_name(env: &dyn db_rs::paths::Env) -> Option<String> {
    let path =
        db_rs::paths::posix_join(&[&db_rs::paths::harnesstap_dir(env), "active-profile.json"]);
    let bytes = std::fs::read(path).ok()?;
    profile_name_from(&String::from_utf8_lossy(&bytes))
}

fn profile_name_from(text: &str) -> Option<String> {
    match js_json_rs::parse(text).ok()?.get("name")? {
        js_json_rs::JsonValue::String(s) if !s.is_empty() && trim(s) != "empty" => Some(s.clone()),
        _ => None,
    }
}

/// `truncateResourceContent(content, 80)`.
fn truncate_content(content: &str) -> String {
    let lines: Vec<&str> = content.split('\n').collect();
    if lines.len() <= CONTENT_LINES {
        return content.to_owned();
    }
    let mut kept = lines[..CONTENT_LINES].join("\n");
    kept.push_str(&format!("\n... ({} lines in content)", lines.len()));
    kept
}

fn over_limit(content: &str) -> bool {
    content.split('\n').count() > CONTENT_LINES
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_file_candidates() {
        assert_eq!(mcp_file_candidate(" a.json "), Some("a.json"));
        assert_eq!(mcp_file_candidate("  "), None);
        assert_eq!(mcp_file_candidate(" manual "), None);
        assert_eq!(mcp_file_candidate("manual.json"), Some("manual.json"));
    }

    #[test]
    fn mcp_entries_from_files() {
        assert_eq!(
            extract_mcp_server_config(r#"{"mcp":{"a":{"x":1e999}}}"#, "a"),
            None
        );
        assert_eq!(extract_mcp_server_config("not json", "a"), Some(None));
        assert_eq!(
            extract_mcp_server_config(r#"{"mcp":{"b":{}}}"#, "a"),
            Some(None)
        );
        assert_eq!(
            extract_mcp_server_config(r#"{"mcp":{"a":{}}}"#, "a"),
            Some(Some(
                "{\n  \"mcpServers\": {\n    \"a\": {}\n  }\n}\n".into()
            ))
        );
    }

    #[test]
    fn profile_names() {
        assert_eq!(
            profile_name_from(r#"{"name":"work"}"#).as_deref(),
            Some("work")
        );
        assert_eq!(profile_name_from(r#"{"name":" empty "}"#), None);
        assert_eq!(profile_name_from(r#"{"name":""}"#), None);
        assert_eq!(profile_name_from(r#"{"name":3}"#), None);
        assert_eq!(profile_name_from("null"), None);
        assert_eq!(profile_name_from("{"), None);
        assert_eq!(
            profile_name_from(r#"{"name":"a","name":"b"}"#).as_deref(),
            Some("b")
        );
    }

    #[test]
    fn content_truncates_past_eighty_lines() {
        let lines = |n: usize| {
            (1..=n)
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(truncate_content(&lines(80)), lines(80));
        assert!(!over_limit(&lines(80)));
        assert_eq!(
            truncate_content(&lines(81)),
            format!("{}\n... (81 lines in content)", lines(80))
        );
        assert!(over_limit(&lines(81)));
    }
}
