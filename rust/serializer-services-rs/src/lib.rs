//! Services the harness writers (`src/platforms/*.ts`) call, one module per file as they are
//! ported. Replayed against recordings of the TypeScript by `tests/make-fixtures.mjs`.

#![forbid(unsafe_code)]

pub mod agent_bridge;
pub mod instruction_target;
pub mod managed_entries;
pub mod mcp_config_bridge;
pub mod mcp_target;
pub mod merge_skill_markdown;
pub mod skill_command_metadata;
