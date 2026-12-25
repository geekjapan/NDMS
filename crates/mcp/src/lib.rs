// SPDX-License-Identifier: AGPL-3.0-only

//! Opt-in local MCP transport. The owner thread keeps the live project and runs queued edits.

mod local_catalog;
mod protocol;
mod server;
mod tools;
mod user_tool;

pub use local_catalog::{
    ApprovedModelInventory, ApprovedSample, ApprovedSampleCatalog, AssetStatus, SampleKind,
    TempoSource, Timbre,
};
pub use server::McpServer;
pub use tools::{
    ApprovedDeviceSource, CustomDeviceStatus, SessionRuntimeView, SessionSlotState,
    SessionSlotView, Toolsets,
};
pub use user_tool::{UserTool, UserToolInvocation};

#[derive(Clone, Copy, Debug, Default)]
pub struct TransportView {
    pub playing: bool,
    pub position_beats: f64,
}

/// Commands available only when the app opts into MCP playback control.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TransportCommand {
    Play,
    Stop,
    Seek { beat: f64 },
}
