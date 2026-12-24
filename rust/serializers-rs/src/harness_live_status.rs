//! What Claude Code and Cursor have on this machine against what a profile declares: the
//! `harnesses` rows and the panel light of a profile status (`global-profile-status-panel.ts`,
//! `host-native-mcp.ts`). Reads only.

use harness_scope_rs::port::resource_applies_to_harness;
use host_plugins_rs::claude_installed::load_installed;
use host_plugins_rs::cursor_enablement::{
    cursor_projects_mcps_root, plugin_names_from_mcp_folders,
};
use host_plugins_rs::cursor_inventory::{
    list_cursor_plugin_footprint_names, list_cursor_plugin_installs,
};
use host_plugins_rs::host_tree::{is_host_plugin_pin_resource, plugin_ref};
use models_rs::Ctx;
use plugin_model_rs::PluginPin;
use plugin_model_rs::claude_pins::{
    FsClaudeHost, find_installed_ref_for_catalog_pin, parse_plugin_ref,
};
use plugin_model_rs::resolve::{DependencySourceKind, ResolutionResult};
use serde_json::{Map, Value, json};
use serializer_services_rs::mcp_config_bridge::{
    mcp_server_metadata_equivalent, parse_mcp_servers_document,
};
use std::collections::{HashMap, HashSet};

/// `PANEL_HARNESS_IDS`.
pub const PANEL_HARNESSES: [&str; 2] = ["claude-code", "cursor"];

/// `HarnessPluginStatusRow` or `HarnessMcpStatusRow`: a name and its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusRow {
    pub id: String,
    /// Plugins: `installed`, `missing` or `extra`. MCP servers: `present`, `missing`, `mismatch`
    /// or `extra`.
    pub state: &'static str,
}

fn row(id: &str, state: &'static str) -> StatusRow {
    StatusRow {
        id: id.to_owned(),
        state,
    }
}

/// `HarnessLiveStatus`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HarnessLiveStatus {
    pub harness: &'static str,
    pub plugins: Vec<StatusRow>,
    pub mcp: Vec<StatusRow>,
}

/// The `harnesses` object of a status or a preview.
pub fn harnesses_value(rows: &[HarnessLiveStatus]) -> Value {
    rows.iter()
        .map(|h| {
            let plugins: Vec<Value> = h
                .plugins
                .iter()
                .map(|r| json!({ "id": r.id, "state": r.state }))
                .collect();
            let mcp: Vec<Value> = h
                .mcp
                .iter()
                .map(|r| json!({ "name": r.id, "state": r.state }))
                .collect();
            (
                h.harness.to_owned(),
                json!({ "plugins": plugins, "mcp": mcp }),
            )
        })
        .collect::<Map<_, _>>()
        .into()
}

/// `countMissingHarnessRows`: the missing plugins and MCP servers.
pub fn count_missing(rows: &[HarnessLiveStatus]) -> (usize, usize) {
    let count = |rows: &[StatusRow]| {
        rows.iter()
            .filter(|r| ["missing", "mismatch"].contains(&r.state))
            .count()
    };
    rows.iter().fold((0, 0), |(plugins, mcp), h| {
        (plugins + count(&h.plugins), mcp + count(&h.mcp))
    })
}

/// The MCP servers a profile declares for one harness. `configs` is `None` where only the names
/// are known (no apply to compare with).
#[derive(Debug, Clone, Default)]
pub struct DeclaredMcp {
    pub names: Vec<String>,
    pub configs: Option<Map<String, Value>>,
}

/// `declaredMcpFromExpectedFiles`.
pub fn declared_mcp_from_files(
    harnesses: &[String],
    expected_files: &[Value],
) -> HashMap<String, DeclaredMcp> {
    harnesses
        .iter()
        .map(|harness| {
            let paths: &[&str] = match harness.as_str() {
                "cursor" => &[".cursor/mcp.json"],
                "claude-code" => &[".mcp.json", ".claude.json"],
                _ => &[],
            };
            let mut configs = Map::new();
            for file in expected_files {
                let path = file["path"].as_str().unwrap_or_default().replace('\\', "/");
                if !paths.contains(&path.strip_prefix("~/").unwrap_or(&path)) {
                    continue;
                }
                if let Some(document) = file["content"]
                    .as_str()
                    .and_then(|text| serde_json::from_str(text).ok())
                {
                    configs.extend(parse_mcp_servers_document(&document));
                }
            }
            let declared = DeclaredMcp {
                names: configs.keys().cloned().collect(),
                configs: Some(configs),
            };
            (harness.clone(), declared)
        })
        .collect()
}

fn servers_in(path: &str) -> Map<String, Value> {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .map(|document| parse_mcp_servers_document(&document))
        .unwrap_or_default()
}

/// `readGlobalMcpServers`: the MCP servers in a harness's own config.
fn live_servers(home: &str, harness: &str) -> Map<String, Value> {
    match harness {
        "cursor" => servers_in(&format!("{home}/.cursor/mcp.json")),
        "claude-code" => servers_in(&format!("{home}/.claude.json")),
        _ => Map::new(),
    }
}

/// `listHostNativeMcpNames`: the MCP servers a harness gets from its own plugins.
pub fn native_mcp_names(home: &str, harness: &str) -> Result<Vec<String>, String> {
    let (mut names, installs) = match harness {
        "cursor" => {
            let folders: Vec<String> = std::fs::read_dir(cursor_projects_mcps_root(home))
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|name| name.starts_with("plugin-"))
                .collect();
            let mut names = plugin_names_from_mcp_folders(&folders);
            names.sort();
            (
                names,
                list_cursor_plugin_installs(home).map_err(|e| e.message)?,
            )
        }
        "claude-code" => (Vec::new(), load_installed(home).map_err(|e| e.message)?),
        _ => return Ok(Vec::new()),
    };
    for install in installs {
        let Some(path) = install.install_path.as_ref().filter(|p| !p.is_empty()) else {
            continue;
        };
        for file in ["mcp.json", ".mcp.json"] {
            for (name, _) in servers_in(&format!("{path}/{file}")) {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
    }
    Ok(names)
}

/// `filesOnlyMarketplacePinRefs`: the pinned marketplace plugins an apply writes to `harness` as
/// files, without registering them with it. They are not missing when the harness lacks them.
pub fn files_only_pin_refs(
    ctx: &Ctx,
    resolution: &ResolutionResult,
    harness: &str,
) -> Result<HashSet<String>, String> {
    let mut registered = HashSet::new();
    for resource in &resolution.resources {
        if is_host_plugin_pin_resource(&resource.resource)
            && resource_applies_to_harness(
                serde_json::to_value(resource).map_err(|e| e.to_string())?,
                harness.to_owned(),
            )?
        {
            registered.insert(plugin_ref(&resource.resource));
        }
    }
    let with_content: HashSet<&str> = resolution
        .decisions
        .iter()
        .flat_map(|d| std::iter::once(&d.winner).chain(&d.losers))
        .map(|side| side.plugin_name.as_str())
        .collect();
    let mut refs = HashSet::new();
    for plugin in &resolution.selected {
        if plugin.depth == 0.0
            || plugin.source != DependencySourceKind::Marketplace
            || !with_content.contains(plugin.name.as_str())
        {
            continue;
        }
        let locator = plugin_model_rs::get_plugin_by_id(ctx, &plugin.plugin_id)?
            .and_then(|p| p.origin_locator)
            .unwrap_or_default();
        if locator.contains('@') && !registered.contains(&locator) {
            refs.insert(locator);
        }
    }
    Ok(refs)
}

/// `buildHarnessPluginRows`.
fn claude_plugin_rows(
    pins: &[PluginPin],
    home: &str,
    files_only: &HashSet<String>,
) -> Result<Vec<StatusRow>, String> {
    let user = Value::from("user");
    let mut matched = HashSet::new();
    let mut rows = Vec::new();
    for pin in pins {
        match find_installed_ref_for_catalog_pin(&FsClaudeHost, &pin.reference, home, Some(&user))
            .map_err(|e| e.to_string())?
        {
            Some(installed) => {
                matched.insert(installed);
                rows.push(row(&pin.reference, "installed"));
            }
            None if !files_only.contains(&pin.reference) => {
                rows.push(row(&pin.reference, "missing"));
            }
            None => {}
        }
    }
    for install in load_installed(home).map_err(|e| e.message)? {
        if install.scope.as_ref() == Some(&user) && !matched.contains(&install.reference) {
            rows.push(row(&install.reference, "extra"));
        }
    }
    Ok(rows)
}

/// `buildCursorHarnessPluginRows`: a pin with no trace in Cursor is Claude Code's business only.
fn cursor_plugin_rows(
    pins: &[PluginPin],
    home: &str,
    files_only: &HashSet<String>,
) -> Result<Vec<StatusRow>, String> {
    let installs = list_cursor_plugin_installs(home).map_err(|e| e.message)?;
    let footprint = list_cursor_plugin_footprint_names(home).map_err(|e| e.message)?;
    let mut matched = HashSet::new();
    let mut rows = Vec::new();
    for pin in pins {
        let (name, _) = parse_plugin_ref(&pin.reference);
        if !footprint.iter().any(|n| *n == name)
            && !installs.iter().any(|i| i.reference == pin.reference)
        {
            continue;
        }
        let enabled = || installs.iter().filter(|i| i.enabled);
        let found = enabled()
            .find(|i| i.reference == pin.reference)
            .or_else(|| enabled().find(|i| i.name.as_str() == Some(name)));
        match found {
            Some(install) => {
                matched.insert(install.reference.as_str());
                rows.push(row(&pin.reference, "installed"));
            }
            None if !files_only.contains(&pin.reference) => {
                rows.push(row(&pin.reference, "missing"));
            }
            None => {}
        }
    }
    for install in installs.iter().filter(|i| i.enabled) {
        if !matched.contains(install.reference.as_str()) {
            rows.push(row(&install.reference, "extra"));
        }
    }
    Ok(rows)
}

/// `buildHarnessMcpRows`.
fn mcp_rows(
    declared: &DeclaredMcp,
    live: &Map<String, Value>,
    native: &[String],
) -> Vec<StatusRow> {
    let fields = |v: &Value| v.as_object().cloned().unwrap_or_default();
    let is_live = |name: &String| live.contains_key(name) || native.contains(name);
    let mut rows: Vec<StatusRow> = declared
        .names
        .iter()
        .map(|name| {
            let expected = declared.configs.as_ref().and_then(|c| c.get(name));
            let state = match (expected, live.get(name)) {
                _ if !is_live(name) => "missing",
                (Some(expected), Some(live))
                    if !mcp_server_metadata_equivalent(&fields(expected), &fields(live)) =>
                {
                    "mismatch"
                }
                _ => "present",
            };
            row(name, state)
        })
        .collect();
    for name in live
        .keys()
        .chain(native.iter().filter(|n| !live.contains_key(*n)))
    {
        if !declared.names.contains(name) {
            rows.push(row(name, "extra"));
        }
    }
    rows
}

/// `buildHarnessLiveStatusMap` at full depth.
pub fn harness_live_status(
    ctx: &Ctx,
    home: &str,
    pins: &[PluginPin],
    resolution: Option<&ResolutionResult>,
    declared: &HashMap<String, DeclaredMcp>,
) -> Result<Vec<HarnessLiveStatus>, String> {
    PANEL_HARNESSES
        .into_iter()
        .map(|harness| {
            let files_only = match resolution {
                Some(resolution) => files_only_pin_refs(ctx, resolution, harness)?,
                None => HashSet::new(),
            };
            let plugins = if harness == "cursor" {
                cursor_plugin_rows(pins, home, &files_only)?
            } else {
                claude_plugin_rows(pins, home, &files_only)?
            };
            let none = DeclaredMcp::default();
            Ok(HarnessLiveStatus {
                harness,
                plugins,
                mcp: mcp_rows(
                    declared.get(harness).unwrap_or(&none),
                    &live_servers(home, harness),
                    &native_mcp_names(home, harness)?,
                ),
            })
        })
        .collect()
}

/// What [`panel_status`] looks at.
#[derive(Debug, Clone, Default)]
pub struct PanelInput {
    pub fast: bool,
    pub applied: bool,
    pub has_active_profile: bool,
    pub stack_in_sync: bool,
    pub owned_drift: usize,
    pub non_owned_drift: usize,
    pub missing_plugins: usize,
    pub missing_mcp: usize,
    pub project_drifted: bool,
    pub warning: bool,
    pub host_collisions: usize,
}

/// `computeGlobalProfilePanelStatus`: the light and its reasons.
pub fn panel_status(i: &PanelInput) -> (&'static str, Vec<&'static str>) {
    let pick = |rules: &[(bool, &'static str)]| -> Vec<&'static str> {
        rules.iter().filter(|r| r.0).map(|r| r.1).collect()
    };
    let red = pick(&[
        (i.has_active_profile && !i.applied, "profile_not_applied"),
        (!i.stack_in_sync && i.applied, "stack_out_of_sync"),
        (i.owned_drift > 0, "owned_path_drift"),
        (i.missing_plugins > 0, "missing_plugins"),
        (i.missing_mcp > 0, "missing_mcp"),
    ]);
    let mut reasons = pick(&[(i.warning, "status_warning")]);
    let is_red = !red.is_empty() || (i.warning && i.has_active_profile);
    reasons.extend(red);
    if is_red {
        return ("red", reasons);
    }
    reasons.extend(pick(&[
        (i.non_owned_drift > 0, "non_owned_drift"),
        (i.project_drifted, "project_drift"),
        (i.host_collisions > 0, "cursor_host_skill_collision"),
        (i.fast, "fast_depth"),
    ]));
    let light = if reasons.is_empty() {
        "green"
    } else {
        "yellow"
    };
    (light, reasons)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_light_is_red_yellow_or_green() {
        let fine = PanelInput {
            applied: true,
            has_active_profile: true,
            stack_in_sync: true,
            ..PanelInput::default()
        };
        assert_eq!(panel_status(&fine), ("green", vec![]));
        let yellow = PanelInput {
            non_owned_drift: 1,
            fast: true,
            ..fine.clone()
        };
        assert_eq!(
            panel_status(&yellow),
            ("yellow", vec!["non_owned_drift", "fast_depth"])
        );
        let red = PanelInput {
            warning: true,
            missing_mcp: 2,
            ..yellow
        };
        assert_eq!(
            panel_status(&red),
            ("red", vec!["status_warning", "missing_mcp"])
        );
    }

    #[test]
    fn mcp_rows_tell_missing_changed_and_extra_servers() {
        let server = |command: &str| json!({ "command": command });
        let declared = DeclaredMcp {
            names: ["a", "b", "c", "d"].map(str::to_owned).to_vec(),
            configs: Some(
                json!({ "a": server("a"), "b": server("b"), "c": server("c"), "d": server("d") })
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        };
        let live = json!({ "a": server("a"), "b": server("other"), "x": server("x") });
        let rows = mcp_rows(
            &declared,
            live.as_object().unwrap(),
            &["d".to_owned(), "y".to_owned()],
        );
        let states: Vec<_> = rows.iter().map(|r| (r.id.as_str(), r.state)).collect();
        assert_eq!(
            states,
            [
                ("a", "present"),
                ("b", "mismatch"),
                ("c", "missing"),
                ("d", "present"),
                ("x", "extra"),
                ("y", "extra")
            ]
        );
    }
}
