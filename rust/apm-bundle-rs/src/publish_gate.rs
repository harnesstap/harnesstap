//! Whether a package may be published: `assertAgentPluginsPublishable`
//! (`src/services/agent-plugins/publish-gate.ts`).

use fs_layer_rs::js_bytes::{from_base64, utf8_lossy};
use host_plugins_rs::ap_validate::{ApManifestMode, diagnose_ap_manifest};
use host_plugins_rs::schema_registry::AP_MCP_SCHEMA_URL;
use serde_json::Value;

use crate::ap_mcp::{SpecMcp, parse_spec_mcp_json};

/// The document of a package's file; `None` when it is not JSON.
fn document(entry: &Value) -> Option<Value> {
    let content = entry["content"].as_str()?;
    if entry["encoding"] == "base64" {
        return serde_json::from_str(&utf8_lossy(&from_base64(content))).ok();
    }
    serde_json::from_str(content).ok()
}

/// What `envelope` should be told about, or why it cannot be published. `warnings`: what its
/// build reported, which `strict` refuses as well.
pub fn check_publishable(
    envelope: &Value,
    warnings: &[String],
    strict: bool,
) -> Result<Vec<String>, String> {
    let files = &envelope["files"];
    let manifest = files.get("plugin.json").ok_or("plugin.json is required")?;
    let manifest = document(manifest).ok_or("plugin.json is not valid JSON")?;
    let diagnosis = diagnose_ap_manifest(&manifest, ApManifestMode::Strict);
    if !diagnosis.fatal.is_empty() {
        return Err(diagnosis.fatal.join("\n"));
    }
    if diagnosis.manifest.is_none() {
        return Err("plugin.json is not a valid Agent Plugins manifest".to_owned());
    }
    let mut found = Vec::new();
    if let Some(entry) = files.get("mcp.json") {
        let mcp = document(entry).ok_or("mcp.json is not valid JSON")?;
        let invalid = |reason: &str| Err(format!("mcp.json is invalid: {reason}"));
        let Some(mcp) = mcp.as_object() else {
            return invalid("mcp.json must be a JSON object");
        };
        if mcp.get("$schema").and_then(Value::as_str) != Some(AP_MCP_SCHEMA_URL) {
            return invalid(&format!("its $schema is not {AP_MCP_SCHEMA_URL}"));
        }
        match parse_spec_mcp_json(mcp, None) {
            SpecMcp::Disabled(reason) => return invalid(&reason),
            SpecMcp::Servers { skipped, .. } => {
                found.extend(skipped.into_iter().map(|(name, reason)| {
                    format!("mcp.json server \"{name}\" was skipped: {reason}")
                }));
            }
        }
    }
    found.retain(|warning| !warnings.contains(warning));
    if strict && !(warnings.is_empty() && found.is_empty()) {
        let all: Vec<&str> = warnings.iter().chain(&found).map(String::as_str).collect();
        return Err(all.join("\n"));
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::check_publishable;
    use serde_json::{Value, json};

    fn package(files: &[(&str, &str)]) -> Value {
        let mut all = json!({});
        for (path, content) in files {
            all[*path] = json!({ "encoding": "utf8", "content": content });
        }
        json!({ "files": all })
    }

    const PLUGIN: (&str, &str) = (
        "plugin.json",
        r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json","name":"a","version":"1.0.0"}"#,
    );

    #[test]
    fn only_a_sound_package_is_published() {
        let check = |files: &[(&str, &str)]| check_publishable(&package(files), &[], false);
        assert_eq!(check(&[PLUGIN]), Ok(vec![]));
        assert_eq!(check(&[]), Err("plugin.json is required".to_owned()));
        assert!(check(&[("plugin.json", "{")]).is_err());
        assert!(check(&[("plugin.json", r#"{"name":"a"}"#)]).is_err());
        assert!(check(&[PLUGIN, ("mcp.json", "[]")]).is_err());
        assert!(check(&[PLUGIN, ("mcp.json", r#"{"mcpServers":{}}"#)]).is_err());
    }

    #[test]
    fn a_warning_stops_a_strict_publish_only() {
        let mcp = r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/mcp.schema.json","mcpServers":{"x":{}}}"#;
        let package = package(&[PLUGIN, ("mcp.json", mcp)]);
        let found = check_publishable(&package, &[], false).unwrap();
        assert!(found[0].starts_with("mcp.json server \"x\" was skipped"));
        assert!(check_publishable(&package, &[], true).is_err());
        let build = ["renamed".to_owned()];
        let sound = self::package(&[PLUGIN]);
        assert_eq!(check_publishable(&sound, &build, false), Ok(vec![]));
        assert_eq!(
            check_publishable(&sound, &build, true),
            Err("renamed".to_owned())
        );
    }
}
