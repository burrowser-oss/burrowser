//! Burrowser core: engine (kernel, profiles, persona, launcher, CDP), presence, detectors,
//! handoff coordination, the MCP server and the `Core` API used by the shell.
pub mod bridge;
pub mod cdp;
mod core;
pub mod debounce;
pub mod detectors;
pub mod downloads;
pub mod dist;
pub mod engine;
pub mod error;
pub mod handoff;
pub mod license;
pub mod mcp;
mod mcp_capped;
pub mod presence;
pub mod recipes;
pub mod secrets;
pub mod sites;
pub mod types;

pub use crate::core::{default_profiles_dir, Core, CoreConfig, ENGINE_DOWNLOADING};
pub use mcp::{DenyAllApprovals, McpApprovals, PermissionAnswer, PermissionRequest};
pub use engine::cloud::{SyncChoice, SyncProblem, SyncRemote, SyncState, SyncStatus};
pub use error::{CoreError, Result};
pub use license::{EnvLicense, LicenseProvider, StaticLicense};
pub use secrets::{MemorySecretStore, SecretStore};
pub use cdp::{LiveFrame, LiveFrameSource, LiveView, LiveViewOptions};
pub use types::*;
