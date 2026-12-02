//! The parts of `src/services/claude-marketplace-registration.ts` the
//! marketplace plugin trees need: where HarnessTap's marketplace folders are,
//! and whether a folder still holds HarnessTap's manifest.

use crate::{join, parse_json, read_text};
use serde_json::Value;
use std::fs;

/// `HARNESSTAP_CLAUDE_MARKETPLACES_ROOT`.
pub const HARNESSTAP_CLAUDE_MARKETPLACES_ROOT: &str = ".claude/plugins/marketplaces";

/// `MARKETPLACE_PLUGIN_TREE_DIR`.
pub const MARKETPLACE_PLUGIN_TREE_DIR: &str = "plugins";

/// `marketplacePluginSource`.
pub fn marketplace_plugin_source(plugin_name: &str) -> String {
    format!("./{MARKETPLACE_PLUGIN_TREE_DIR}/{plugin_name}")
}

/// `harnessTapClaudeMarketplaceDir`.
pub fn harness_tap_claude_marketplace_dir(marketplace: &str) -> String {
    format!("{HARNESSTAP_CLAUDE_MARKETPLACES_ROOT}/{marketplace}")
}

/// `harnessTapClaudeMarketplaceManifestPath`.
pub fn harness_tap_claude_marketplace_manifest_path(marketplace: &str) -> String {
    format!(
        "{}/.claude-plugin/marketplace.json",
        harness_tap_claude_marketplace_dir(marketplace)
    )
}

/// `hasHarnessTapMarketplaceManifest`: the manifest is there and its owner is HarnessTap.
pub fn has_harness_tap_marketplace_manifest(home_root: &str, marketplace: &str) -> bool {
    let full_path = join(
        home_root,
        &harness_tap_claude_marketplace_manifest_path(marketplace),
    );
    if fs::metadata(&full_path).is_err() {
        return false;
    }
    read_text(&full_path)
        .and_then(|t| parse_json(&t))
        .and_then(|v| v.get("owner").cloned())
        .filter(Value::is_object)
        .and_then(|owner| owner.get("name").cloned())
        == Some(Value::String("HarnessTap".into()))
}
