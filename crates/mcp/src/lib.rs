// SPDX-License-Identifier: AGPL-3.0-only

//! Opt-in local MCP transport. The owner thread keeps the live project and runs queued edits.

mod protocol;
mod server;
mod tools;
mod user_tool;

pub use server::McpServer;
pub use tools::Toolsets;
pub use user_tool::{UserTool, UserToolInvocation};

#[derive(Clone, Copy, Debug, Default)]
pub struct TransportView {
    pub playing: bool,
    pub position_beats: f64,
}
