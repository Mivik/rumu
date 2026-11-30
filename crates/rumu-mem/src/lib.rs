//! Thin, stateless, read-only CLI and MCP client for a running `rumu` server's
//! memory library over WebSocket (`/ws`).
//!
//! Deliberately knows nothing about harness mounts, session state, or hook
//! protocols — those live in harness-specific wrappers that call `rumu-mem`.

pub mod cli;
pub mod client;
pub mod conn;
pub mod mcp;
pub mod protocol;
pub mod recall;
