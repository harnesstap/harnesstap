//! The file changes of a profile preview and what they touch
//! (`buildPreviewFileChanges` in `src/services/profile-apply-preview.ts`,
//! `src/services/apply-preview-inherited.ts`, `src/services/scoped-file-content-delta.ts`).
//! Reads only.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use fs_layer_rs::js_bytes::{from_base64, utf8_lossy};
use fs_layer_rs::merged_host_config::{
    is_claude_settings_path, is_claude_user_json_path, is_mergeable_host_config_path,
    is_muse_settings_path,
};
use fs_layer_rs::safe_removal::{
    PlannedRemovals, SafeFileRemovalOptions, SkipReason, group_planned_removals,
    plan_safe_file_removals,
};
use serde_json::{Map, Value, json};
use serializer_services_rs::mcp_config_bridge::{
    mcp_config_contents_equivalent, parse_mcp_servers_document,
};
use serializers_rs::global_profile_drift::{covered_by_another_copy, resource_scopes};
use serializers_rs::harness_live_status::native_mcp_names;
use serializers_rs::installed_packages::HostInstalls;
use serializers_rs::managed_paths::resource_key_from_managed_path;
use serializers_rs::materialize::{
    file_contents_equivalent_for_drift, is_mcp_config_managed_path,
    is_native_agent_plugin_cache_path,
};

use crate::profile_add_resource::Thrown;
use crate::profile_discard::plain;
use crate::profile_expected::Expected;
use crate::profile_file_diff::{hooks_in, scope_to_resource};
use crate::switch;

/// A resource's type and name.
pub(crate) type Identity = (String, String);

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn mapped(path: &str) -> Option<Identity> {
    resource_key_from_managed_path(path, "").map(|(kind, name)| (kind.to_owned(), name))
}

/// The MCP servers a config names, none when it cannot be read.
fn servers(content: &str) -> Map<String, Value> {
    serde_json::from_str(content)
        .map(|document| parse_mcp_servers_document(&document))
        .unwrap_or_default()
}

/// `hostConfigResourcesFromContent`: the permissions, hooks and variables in a settings file.
fn host_config_resources(content: &str) -> Vec<Identity> {
    let Ok(document) = serde_json::from_str::<Value>(content) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for action in ["allow", "deny", "ask"] {
        let patterns = document["permissions"][action].as_array();
        for pattern in patterns.into_iter().flatten().filter_map(Value::as_str) {
            found.push(("permission".to_owned(), format!("{action}-{pattern}")));
        }
    }
    found.extend(
        hooks_in(content, &document)
            .into_iter()
            .map(|hook| ("hook".to_owned(), hook.name)),
    );
    for name in document["env"].as_object().into_iter().flat_map(Map::keys) {
        found.push(("env_var".to_owned(), name.clone()));
    }
    found
        .into_iter()
        .map(|(kind, name)| (kind, name.trim().to_owned()))
        .filter(|(_, name)| !name.is_empty())
        .collect()
}

/// `affectedResourcesForManagedFileDiff`: the resources of a file whose part of it differs.
pub(crate) fn affected_resources(path: &str, expected: &str, current: Option<&str>) -> Value {
    let mcp = is_mcp_config_managed_path(path) || is_claude_user_json_path(path);
    let host = is_claude_settings_path(path) || is_muse_settings_path(path);
    let mut found: Vec<Identity> = mapped(path).into_iter().collect();
    for content in [Some(expected), current].into_iter().flatten() {
        if mcp {
            let names = servers(content);
            found.extend(names.keys().map(|n| ("mcp_server".to_owned(), n.clone())));
        }
        if host {
            found.extend(host_config_resources(content));
        }
    }
    let mut seen = HashSet::new();
    found.retain(|identity| seen.insert(identity.clone()));
    found.retain(|(kind, name)| {
        let Some(current) = current else {
            return true;
        };
        let scoped = |content: &str| {
            scope_to_resource(content, kind, name).unwrap_or_else(|| content.to_owned())
        };
        lines(&scoped(expected)) != lines(&scoped(current))
    });
    found.sort_by(|a, b| {
        collate_rs::locale_compare(&a.0, &b.0).then_with(|| collate_rs::locale_compare(&a.1, &b.1))
    });
    identities(found)
}

/// A text's lines; a newline at the end starts no other line.
fn lines(content: &str) -> Vec<String> {
    let content = content.replace("\r\n", "\n");
    let content = content.strip_suffix('\n').unwrap_or(&content);
    content.split('\n').map(str::to_owned).collect()
}

fn identities(found: Vec<Identity>) -> Value {
    found
        .into_iter()
        .map(|(kind, name)| json!({ "type": kind, "name": name }))
        .collect()
}

/// `DriftFileChange` of a preview.
struct Change {
    path: String,
    /// `deleted`: apply writes it. `modified`: apply rewrites it. `added`: apply removes it.
    kind: &'static str,
    removal_group: Option<&'static str>,
    affected: Option<Value>,
}

impl Change {
    fn to_value(&self) -> Value {
        let mut out = json!({ "path": self.path, "type": self.kind });
        if let Some(affected) = &self.affected {
            out["affected_resources"] = affected.clone();
        }
        if let Some(group) = self.removal_group {
            out["removal_group"] = json!(group);
        }
        if let Some((kind, name)) = mapped(&self.path) {
            out["resource"] = json!({ "type": kind, "name": name });
        }
        out
    }
}

fn read(root: &str, path: &str) -> Option<String> {
    std::fs::read(Path::new(root).join(path))
        .ok()
        .map(|bytes| utf8_lossy(&bytes))
}

/// The MCP servers the harness of a config gets from its own plugins.
struct Native {
    home: String,
    by_harness: HashMap<&'static str, Vec<String>>,
}

impl Native {
    /// `nativeMcpNamesForPath`.
    fn names_for(&mut self, path: &str) -> Thrown<&[String]> {
        let lower = path.replace('\\', "/").to_ascii_lowercase();
        let base = lower.rsplit('/').next().unwrap_or_default();
        let harness = match base {
            "mcp.json" if path.replace('\\', "/").contains(".cursor/") => "cursor",
            ".mcp.json" | ".claude.json" => "claude-code",
            _ => return Ok(&[]),
        };
        if !self.by_harness.contains_key(harness) {
            let names = native_mcp_names(&self.home, harness)?;
            self.by_harness.insert(harness, names);
        }
        Ok(&self.by_harness[harness])
    }
}

/// `mcpPreviewContentsEquivalent`: a server the harness has from a plugin is not missing.
fn mcp_equivalent(current: Option<&str>, expected: &str, native: &[String]) -> bool {
    let Ok(expected) = serde_json::from_str::<Value>(expected) else {
        return false;
    };
    let expected = parse_mcp_servers_document(&expected);
    let Some(current) = current else {
        return expected.keys().all(|name| native.contains(name));
    };
    let Ok(current) = serde_json::from_str::<Value>(current) else {
        return false;
    };
    let mut current = parse_mcp_servers_document(&current);
    for (name, server) in &expected {
        if native.contains(name) && !current.contains_key(name) {
            current.insert(name.clone(), server.clone());
        }
    }
    let document = |servers: Map<String, Value>| json!({ "mcpServers": servers }).to_string();
    mcp_config_contents_equivalent(&document(current), &document(expected))
}

/// Text nested too deep to compare counts as different.
fn equivalent(path: &str, current: &str, expected: &str) -> bool {
    file_contents_equivalent_for_drift(path, current, expected).unwrap_or(false)
}

/// `compareExpectedFiles`.
fn compare(root: &str, files: &[Value], native: &mut Native) -> Thrown<Vec<Change>> {
    let mut changes = Vec::new();
    for file in files {
        let (path, content) = (text(file, "path"), text(file, "content"));
        if is_native_agent_plugin_cache_path(path) {
            continue;
        }
        if text(file, "encoding") == "base64"
            && std::fs::read(Path::new(root).join(path))
                .is_ok_and(|bytes| bytes == from_base64(content))
        {
            continue;
        }
        let current = read(root, path);
        let names = if is_mcp_config_managed_path(path) {
            native.names_for(path)?
        } else {
            &[]
        };
        let same = match &current {
            _ if !names.is_empty() => mcp_equivalent(current.as_deref(), content, names),
            None => false,
            Some(current) => equivalent(path, current, content),
        };
        if same
            || current
                .as_ref()
                .is_some_and(|c| equivalent(path, c, content))
        {
            continue;
        }
        changes.push(Change {
            path: path.to_owned(),
            kind: if current.is_none() {
                "deleted"
            } else {
                "modified"
            },
            removal_group: None,
            affected: Some(affected_resources(path, content, current.as_deref())),
        });
    }
    Ok(changes)
}

/// `classifyPreviewRemovals`: the files apply would remove, and those it would leave.
pub(crate) fn removals(mctx: &models_rs::Ctx, expected: &Expected) -> PlannedRemovals {
    let skipped = || {
        expected
            .skipped
            .iter()
            .filter(|skip| skip.reason != SkipReason::Missing)
    };
    let mut candidates = Vec::new();
    for path in expected
        .removed
        .iter()
        .chain(skipped().map(|skip| &skip.path))
    {
        if !candidates.contains(path) {
            candidates.push(path.clone());
        }
    }
    let plan = plan_safe_file_removals(
        mctx,
        &expected.root,
        &candidates,
        &SafeFileRemovalOptions::default(),
    );
    let mut groups = group_planned_removals(&plan);
    for skip in skipped() {
        for list in [
            &mut groups.owned_unmodified,
            &mut groups.owned_modified,
            &mut groups.unmanaged,
        ] {
            list.retain(|path| *path != skip.path);
        }
        let list = if skip.reason == SkipReason::Modified {
            &mut groups.owned_modified
        } else {
            &mut groups.unmanaged
        };
        list.push(skip.path.clone());
    }
    groups
}

pub(crate) fn removals_value(groups: &PlannedRemovals) -> Value {
    json!({
        "owned_unmodified": groups.owned_unmodified,
        "owned_modified": groups.owned_modified,
        "unmanaged": groups.unmanaged,
    })
}

/// `withManagedRemovals`.
fn add_removals(root: &str, changes: &mut Vec<Change>, groups: &PlannedRemovals) {
    let mut seen: HashSet<String> = changes.iter().map(|c| c.path.clone()).collect();
    for change in changes.iter_mut().filter(|c| c.kind == "modified") {
        if groups.owned_modified.contains(&change.path) {
            change.removal_group = Some("owned_modified");
        } else if groups.unmanaged.contains(&change.path) {
            change.removal_group = Some("unmanaged");
        }
    }
    for (group, paths) in [
        ("owned_unmodified", &groups.owned_unmodified),
        ("owned_modified", &groups.owned_modified),
        ("unmanaged", &groups.unmanaged),
    ] {
        for path in paths {
            if is_mergeable_host_config_path(path)
                || read(root, path).is_none()
                || !seen.insert(path.clone())
            {
                continue;
            }
            changes.push(Change {
                path: path.clone(),
                kind: "added",
                removal_group: Some(group),
                affected: None,
            });
        }
    }
}

/// `omitTransparentCrossHarnessAdds`: a resource another harness's copy already holds is no
/// change, though apply still writes or removes the file.
fn omit_covered(
    root: &str,
    files: &[Value],
    changes: &mut Vec<Change>,
    scopes: &HashMap<String, Option<Vec<String>>>,
) {
    let mut siblings: HashMap<Identity, Vec<(&str, &str)>> = HashMap::new();
    for file in files {
        let path = text(file, "path");
        if let Some(key) = mapped(path) {
            siblings
                .entry(key)
                .or_default()
                .push((path, text(file, "content")));
        }
    }
    changes.retain(|change| {
        let Some(key) = mapped(&change.path) else {
            return true;
        };
        let all = siblings.get(&key).map(Vec::as_slice).unwrap_or_default();
        let others = || all.iter().filter(|(path, _)| *path != change.path);
        match change.kind {
            "deleted" => {
                let on_disk: Vec<String> = others()
                    .filter(|(path, _)| read(root, path).is_some())
                    .map(|(path, _)| (*path).to_owned())
                    .collect();
                let scope = scopes
                    .get(&format!("{}:{}", key.0, key.1))
                    .and_then(Option::as_deref);
                !covered_by_another_copy(&change.path, &on_disk, scope)
            }
            "added" => all.is_empty(),
            _ => !others().any(|(path, expected)| {
                read(root, path).is_some_and(|current| equivalent(path, &current, expected))
            }),
        }
    });
}

/// `omitInheritedPluginFileChanges`: what an installed host plugin brings by itself.
fn omit_inherited(mctx: &models_rs::Ctx, changes: &mut Vec<Change>, pins: &[String]) -> Thrown<()> {
    let installs = HostInstalls::new(mctx);
    let mut kept = Vec::new();
    for change in changes.drain(..) {
        let key = mapped(&change.path)
            .filter(|(kind, _)| kind != "mcp_server" && !is_mcp_config_managed_path(&change.path));
        let origin = match key {
            Some((kind, name)) => {
                models_rs::resource::find_resource_by_key(mctx, &kind, &name, "").map_err(plain)?
            }
            None => None,
        }
        .filter(|r| r.origin_kind == "marketplace_link" && !r.origin_ref.is_empty())
        .map(|r| r.origin_ref);
        let inherited = match origin {
            Some(origin) if installs.is_installed(&origin).map_err(plain)? => {
                change.kind != "added" || pins.contains(&origin)
            }
            _ => false,
        };
        if !inherited {
            kept.push(change);
        }
    }
    *changes = kept;
    Ok(())
}

/// `buildPreviewFileChanges`.
pub(crate) fn changes(
    mctx: &models_rs::Ctx,
    home: &str,
    expected: &Expected,
    groups: &PlannedRemovals,
) -> Thrown<Value> {
    let ids = expected.plugin_ids.as_deref().unwrap_or_default();
    let mut native = Native {
        home: home.to_owned(),
        by_harness: HashMap::new(),
    };
    let mut changes = compare(&expected.root, &expected.files, &mut native)?;
    add_removals(&expected.root, &mut changes, groups);
    let scopes = resource_scopes(mctx, ids).map_err(switch::apply_error)?;
    omit_covered(&expected.root, &expected.files, &mut changes, &scopes);
    let pins: Vec<String> = plugin_model_rs::apply_merge::merge_plugins_for_apply(mctx, ids)
        .map_err(plain)?
        .plugin_pins
        .into_iter()
        .map(|pin| pin.reference)
        .collect();
    omit_inherited(mctx, &mut changes, &pins)?;
    Ok(changes.iter().map(Change::to_value).collect())
}

/// `collectOwnedPreviewResources`: what the expected files hold.
pub(crate) fn owned_resources(files: &[Value]) -> Value {
    let mut found: Vec<Identity> = Vec::new();
    let mut add = |identity: Identity| {
        if !found.contains(&identity) {
            found.push(identity);
        }
    };
    for file in files {
        let path = text(file, "path");
        if let Some(identity) = mapped(path) {
            add(identity);
        }
        if is_mcp_config_managed_path(path) {
            for (name, _) in servers(text(file, "content")) {
                add(("mcp_server".to_owned(), name));
            }
        }
    }
    identities(found)
}

/// By type, then name, as people read them.
pub(crate) fn by_type_and_name(a: &Value, b: &Value) -> Ordering {
    collate_rs::locale_compare(text(a, "type"), text(b, "type"))
        .then_with(|| collate_rs::locale_compare(text(a, "name"), text(b, "name")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_file_names_only_the_resources_that_differ() {
        let expected = r#"{"mcpServers":{"a":{"command":"a"},"b":{"command":"b"}}}"#;
        let current = r#"{"mcpServers":{"b":{"command":"other"},"a":{"command":"a"},"c":{}}}"#;
        assert_eq!(
            affected_resources(".cursor/mcp.json", expected, Some(current)),
            json!([{"type": "mcp_server", "name": "b"}, {"type": "mcp_server", "name": "c"}])
        );
        let expected = r#"{"permissions":{"allow":["Read"]},"env":{"A":"1","B":"2"}}"#;
        let current = r#"{"permissions":{"allow":["Read"]},"env":{"A":"1","B":"3"}}"#;
        assert_eq!(
            affected_resources(".claude/settings.json", expected, Some(current)),
            json!([{"type": "env_var", "name": "B"}])
        );
        assert_eq!(
            affected_resources(".claude/skills/x/SKILL.md", "x", None),
            json!([{"type": "skill", "name": "x"}])
        );
    }

    #[test]
    fn a_server_the_harness_has_from_a_plugin_is_not_missing() {
        let expected = r#"{"mcpServers":{"a":{"command":"a"},"b":{"command":"b"}}}"#;
        let native = ["b".to_owned()];
        assert!(!mcp_equivalent(None, expected, &native));
        let live = r#"{"mcpServers":{"a":{"command":"a"}}}"#;
        assert!(mcp_equivalent(Some(live), expected, &native));
        assert!(!mcp_equivalent(Some(live), expected, &[]));
        assert!(!mcp_equivalent(Some("{"), expected, &native));
    }
}
