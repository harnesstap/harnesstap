//! The harness writers of `src/platforms/`: what each harness reads into
//! resources (`scan`) and the files it would write for them (`serialize`).
//! Serializers return files; they never write, rewrite or remove anything
//! themselves (the apply engine does, through the safe removal layer).

#![forbid(unsafe_code)]

pub mod applier;
pub mod base;
pub mod claude_code;
pub mod claude_plugin_extensions;
pub mod codex;
pub mod copilot;
pub mod cursor;
pub mod deepseek_harness;
pub mod environment_capture;
pub mod environment_cascade;
pub mod gemini_cli;
pub mod generic_agents;
pub mod global_profile_cleanup;
pub mod global_profile_drift;
pub mod goose;
pub mod grok_build;
pub mod harness_live_status;
pub mod harness_sync_material;
pub mod harness_union_sync;
pub mod hermes_agent;
pub mod host_config_strip;
pub mod host_plugin_extract;
pub mod host_plugin_material;
pub mod installed_packages;
pub mod js;
pub mod kiro_hooks;
pub mod legacy_emit_repair;
pub mod managed_paths;
pub mod materialize;
pub mod minimax_code;
pub mod mirror;
pub mod muse_code;
pub mod open_path;
pub mod opencode;
pub mod platform_serializers;
pub mod plugin_folder_drift;
pub mod plugin_source;
pub mod profile_apply;
pub mod profile_owned_paths;
pub mod resource_display;
pub mod resource_tracked_directories;
pub mod scan_persist;
pub mod scanner;
pub mod shared_emit_paths;
mod support;
pub mod sync_replace_guard;
pub use support::HELD_PREFIX;
