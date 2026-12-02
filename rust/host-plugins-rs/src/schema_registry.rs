//! `src/services/agent-plugins/schema-registry.ts`: the known Agent Plugins
//! `$schema` identifiers.

use serde_json::Value;

/// The one spec version HarnessTap targets.
pub const AP_SPEC_VERSION: &str = "1.0.0";
/// Canonical `plugin.json` `$schema`.
pub const AP_SCHEMA_URL: &str = "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json";
/// Canonical `mcp.json` `$schema`.
pub const AP_MCP_SCHEMA_URL: &str = "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json";

/// Identifiers older HarnessTap releases wrote. Read compat only.
pub const AP_LEGACY_SCHEMA_URLS: [&str; 2] = [
    "https://agentplugins.org/schema/v1/plugin.schema.json",
    "https://agentplugins.org/schemas/v1/plugin.json",
];

const SPEC_SCHEMA_PREFIX: &str = "https://agent-plugins.org/schemas/";

/// `ApSchemaLookup`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApSchemaLookup {
    /// `{ kind: "current", version: AP_SCHEMA_VERSIONS["1.0.0"] }`
    Current,
    /// `{ kind: "legacy", upgradeTo: AP_SCHEMA_URL }`
    Legacy,
    UnsupportedSpec,
    Unknown,
}

/// `lookupApSchema`: exact matches only.
pub fn lookup_ap_schema(schema: &str) -> ApSchemaLookup {
    if schema == AP_SCHEMA_URL {
        return ApSchemaLookup::Current;
    }
    if AP_LEGACY_SCHEMA_URLS.contains(&schema) {
        return ApSchemaLookup::Legacy;
    }
    if schema.starts_with(SPEC_SCHEMA_PREFIX) {
        return ApSchemaLookup::UnsupportedSpec;
    }
    ApSchemaLookup::Unknown
}

/// `isAgentPluginsSchemaId`: any string the lookup knows.
pub fn is_agent_plugins_schema_id(schema: Option<&Value>) -> bool {
    match schema {
        Some(Value::String(s)) => lookup_ap_schema(s) != ApSchemaLookup::Unknown,
        _ => false,
    }
}
