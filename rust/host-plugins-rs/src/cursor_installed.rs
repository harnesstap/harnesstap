//! `src/plugins/cursor-installed.ts`.

use crate::cursor_inventory::list_cursor_plugin_installs;
use crate::js::{self, JsError};
use crate::pins::{dedupe_plugin_installs, has_install_path, plugin_install_to_pin_input};
use serde_json::Value;

const CURSOR_PLUGINS_SOURCE: &str = "~/.cursor/plugins/";

/// `getInstalledCursorPluginInstallPath`: the deduped row's path when it exists.
pub fn get_installed_cursor_plugin_install_path(
    home_root: &str,
    reference: &str,
) -> Result<Option<String>, JsError> {
    Ok(
        dedupe_plugin_installs(&list_cursor_plugin_installs(home_root)?)
            .into_iter()
            .find(|row| row.reference == reference)
            .and_then(|row| row.install_path)
            .filter(|path| js::exists(path)),
    )
}

/// `listCursorPluginPinCreateInputs`.
pub fn list_cursor_plugin_pin_create_inputs(home_root: &str) -> Result<Vec<Value>, JsError> {
    dedupe_plugin_installs(&list_cursor_plugin_installs(home_root)?)
        .iter()
        .filter(|install| has_install_path(install))
        .map(|install| plugin_install_to_pin_input(install, CURSOR_PLUGINS_SOURCE))
        .collect()
}
