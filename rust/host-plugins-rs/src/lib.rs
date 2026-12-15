//! The read side of the host plugin inventories in `src/plugins/`: Claude's
//! `installed_plugins.json` (`claude-installed.ts`), Cursor's plugin folders
//! (`cursor-inventory.ts`, `cursor-installed.ts`, the MCP folder resolution of
//! `cursor-enablement.ts`, the sidecar reader of `cursor-local-plugin.ts`),
//! Copilot CLI's `installed-plugins` folders (`copilot-installed.ts`),
//! `host-plugin-manifest.ts`, `host-plugin-pins.ts`, the version name helpers of
//! `services/host-plugin-versions.ts` and
//! `services/agent-plugins/schema-registry.ts`.
//!
//! Everything reads the disk fresh: the original's per-computation slots and
//! the Cursor signature cache are not ported. The one writer is
//! `writeInstalledPluginRecord` with its safety fix (`claude_installed_write`);
//! `pruneManagedCursorLocalPlugins` stays out.

pub mod ap_validate;
pub mod claude_installed;
pub mod claude_installed_write;
pub mod claude_marketplaces;
pub mod claude_prune;
pub mod contained_files;
pub mod copilot_installed;
pub mod cursor_enablement;
pub mod cursor_installed;
pub mod cursor_inventory;
pub mod cursor_local;
pub mod emit_trees;
pub mod host_serialize;
pub mod host_tree;
pub mod host_versions;
pub mod install_root;
pub mod js;
pub mod manifest;
pub mod pins;
pub mod plugin_data_dir;
pub mod resource_path;
pub mod runtime_modules;
pub mod schema_registry;
pub mod spec_emit;
pub mod spec_mcp;
