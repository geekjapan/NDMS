// SPDX-License-Identifier: AGPL-3.0-only

//! Opt-in local MCP transport. The owner thread keeps the live project and runs queued edits.

mod appearance;
mod host_request;
mod local_catalog;
mod project_history;
mod protocol;
mod sample_load;
mod scene_capture;
mod server;
mod theme_validation;
mod tools;
mod user_tool;

pub use appearance::{
    AppearanceAction, AppearanceLook, AppearanceView, ThemeAction, ThemeReceipt, ThemeTemplates,
};
pub use host_request::{
    DownloadCatalog, DownloadEntry, DownloadOperation, DownloadRequest, DownloadResult,
    DownloadSource, DownloadStatus, ExportDepth, ExportFormat, ExportKind, ExportRequest,
    HostAction, HostOutcome, HostRequest, HostRequestError, RecorderAction, SessionAction,
    SessionActionKind,
};
pub use local_catalog::{
    ApprovedModelInventory, ApprovedSample, ApprovedSampleCatalog, AssetStatus, SampleKind,
    TempoSource, Timbre,
};
pub use project_history::{
    ProjectHistoryAction, ProjectHistoryView, ProjectVersion, VersionMetadata,
};
pub use sample_load::{PreparedSampleLoad, SampleDestination, SampleLoadRequest, SampleLoadWork};
pub use server::McpServer;
pub use theme_validation::{ThemeDraft, theme_template};
pub use tools::midi_routes::{MidiRouteView, SelectedMidiInput};
pub use tools::{
    ApprovedDeviceSource, CustomDeviceStatus, SessionRuntimeView, SessionSlotState,
    SessionSlotView, Toolsets,
};
pub use tools::{AudioInputView, CpuLoad, EngineDiagnosticsView, MeterLevels, MeterView};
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
