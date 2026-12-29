//! Burrowser agent layer: find the agents installed on this machine, connect them to
//! Burrowser's MCP server, and drive conversations with the ones that have a headless mode.

pub mod acp;
pub mod claude;
pub mod codex;
pub mod detect;
pub mod hermes;
pub mod login_path;
pub mod mcp_config;
pub mod openclaw;
pub mod opencode;
pub mod project_mcp;
pub mod run;
pub mod types;
pub mod writers;

pub use types::*;
