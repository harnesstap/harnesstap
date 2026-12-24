//! The apm services, `src/services/apm-*.ts`, one module per file as they are ported.
//! Replayed against recordings of the TypeScript by `tests/make-fixtures.ts`.

#![forbid(unsafe_code)]

pub mod apply_gate;
pub mod audit;
pub mod dependencies;
pub mod deploy_gate;
pub mod executable_trust;
pub mod git_resolve;
pub mod hook_serialization;
pub mod license;
pub mod manifest;
pub mod mcp_manifest;
pub mod overlay;
pub mod path_containment;
pub mod plugin_lookup;
pub mod policy;
pub mod project_config;
pub mod skill_auxiliary;
pub mod tar_archive;
pub mod targets;
pub mod unicode_scan;
pub mod zip_archive;
