//! The port of `src/services/claude-plugin-record-owner.ts`: who wrote a
//! record of `~/.claude/plugins/installed_plugins.json`.

use crate::host_plugin_views::read_host_plugin_view_record;
use crate::{parse_json, read_text, resolve};
use models_rs::Ctx;
use serde_json::Value;

/// The keys of the record HarnessTap writes, sorted.
const HARNESSTAP_RECORD_KEYS: [&str; 3] = ["installPath", "scope", "version"];

/// `claudeRecordInstallPath`: the absolute folder a record points at.
pub fn claude_record_install_path(home_root: &str, row: &Value) -> Option<String> {
    let path = row.as_object()?.get("installPath")?.as_str()?;
    Some(if os_rs::is_absolute(path) {
        path.to_owned()
    } else {
        db_rs::paths::posix_join(&[home_root, ".claude", "plugins", path])
    })
}

/// `isHarnessTapClaudeRecord`: exactly HarnessTap's keys, pointing at a
/// plugin folder HarnessTap created.
pub fn is_harness_tap_claude_record(ctx: &Ctx, home_root: &str, row: &Value) -> bool {
    if !has_harness_tap_record_shape(row) {
        return false;
    }
    claude_record_install_path(home_root, row)
        .and_then(|path| read_host_plugin_view_record(ctx, &path))
        .is_some_and(|record| record.created)
}

/// `hasHarnessTapRecordShape`: the keys HarnessTap writes and nothing else.
pub fn has_harness_tap_record_shape(row: &Value) -> bool {
    let Some(map) = row.as_object() else {
        return false;
    };
    let mut keys: Vec<String> = map.keys().cloned().collect();
    crate::js_sort(&mut keys);
    if keys.len() != HARNESSTAP_RECORD_KEYS.len()
        || keys.iter().zip(HARNESSTAP_RECORD_KEYS).any(|(k, w)| k != w)
    {
        return false;
    }
    map.get("scope").and_then(Value::as_str) == Some("user")
        && map.get("version").is_some_and(Value::is_string)
}

/// `hasClaudeWrittenRecordShape`: more than HarnessTap writes, so the user
/// installed that plugin with Claude Code.
pub fn has_claude_written_record_shape(row: &Value) -> bool {
    row.as_object()
        .and_then(|m| m.get("installPath"))
        .is_some_and(Value::is_string)
        && !has_harness_tap_record_shape(row)
}

/// `isUserClaudeInstallFolder`: a record HarnessTap did not write points at `folder`.
pub fn is_user_claude_install_folder(ctx: &Ctx, home_root: &str, folder: &str) -> bool {
    let path =
        db_rs::paths::posix_join(&[home_root, ".claude", "plugins", "installed_plugins.json"]);
    let Some(parsed) = read_text(&path).and_then(|t| parse_json(&t)) else {
        return false;
    };
    let Some(plugins) = parsed.as_object().and_then(|m| m.get("plugins")) else {
        return false;
    };
    let Some(plugins) = plugins.as_object() else {
        return false;
    };
    let wanted = resolve(&[folder]);
    plugins.values().any(|rows| {
        rows.as_array().is_some_and(|rows| {
            rows.iter().any(|row| {
                claude_record_install_path(home_root, row).is_some_and(|p| {
                    resolve(&[&p]) == wanted && !is_harness_tap_claude_record(ctx, home_root, row)
                })
            })
        })
    })
}
