// SPDX-License-Identifier: AGPL-3.0-only

//! Opt-in local MCP transport. The owner thread keeps the live project and runs queued edits.

mod appearance;
mod audio_analysis;
mod controllers;
pub use controllers::{ControllerAction, ControllerGrants};
mod automation_controls;
mod host_request;
mod local_catalog;
pub use tools::mixer::for_scripts::{
    ControllerReadSnapshot, LiveReadPublication, LiveReadSnapshot,
};
mod plugin_tools;
pub use automation_controls::ApprovedHostedAutomation;
mod presets;
pub use presets::{PresetSave, USER_PRESET_LIMIT, UserPreset};
mod preview;
pub use preview::FilePreviewAction;
mod mosaic_import;
mod project_history;
mod protocol;
mod rhythm_audition;
mod sample_load;
pub use rhythm_audition::RhythmAudition;
mod multisample;
pub use multisample::{
    GeneratedMultisamplePreset, MAX_MULTISAMPLE_SOURCES, MAX_SCRIPT_MULTISAMPLE_SOURCES,
    MultisampleFile, MultisampleOptions, MultisampleRequest, MultisampleSheet, MultisampleSource,
    MultisampleWork, NoteOrigin, PreparedMultisample, ScriptMultisampleCatalog, SheetFile,
    SheetInstrument, generated_preset_reference, multisample_note_name, multisample_pitch,
    multisample_pitches_wanted, multisample_title,
};
mod factory_kit;
pub use factory_kit::{FactoryKitLoad, FactoryKitRequest, PreparedFactoryKitLoad};
mod mosaic_packs;
pub use mosaic_packs::{
    MosaicPackAction, MosaicPresetDocument, MosaicPresetKind, MosaicPresetLoadWork,
    MosaicPresetPlan, MosaicPresetRow, MosaicPresetSelection, PreparedMosaicPreset, mosaic_escape,
    mosaic_pack_folders, mosaic_unescape, prepare_mosaic_factory, valid_mosaic_label,
    valid_mosaic_sample_path, valid_mosaic_storage_directory,
};
mod scene_capture;
mod script_tools;
pub use script_tools::{ApprovedUserToolSource, PendingUserTool, ScriptDraft, UserToolDraft};
mod server;
mod theme_preview;
pub use theme_preview::{ThemePreview, ThemePreviewSurface};
mod theme_validation;
mod tools;
mod user_tool;

pub use appearance::{
    AppearanceAction, AppearanceLook, AppearanceView, BuiltInTheme, ThemeAction,
    ThemeReadPublication, ThemeReadSnapshot, ThemeReceipt, ThemeTemplates, UserThemeView,
    bind_script_theme_arguments, parse_script_theme_action,
};
pub use audio_analysis::{AnalysisAction, AnalysisKind};
pub use host_request::{
    DownloadCatalog, DownloadEntry, DownloadOperation, DownloadRequest, DownloadResult,
    DownloadSource, DownloadStatus, ExportDepth, ExportFormat, ExportKind, ExportRequest,
    HostAction, HostOutcome, HostRequest, HostRequestError, RecorderAction, SessionAction,
    SessionActionKind, TakeRetryResult,
};
pub use local_catalog::{
    ApprovedModelInventory, ApprovedSample, ApprovedSampleCatalog, AssetStatus, SampleFolderIndex,
    SampleKind, SamplePublication, TempoSource, Timbre,
};
pub use mosaic_import::{
    MosaicImportEdit, MosaicImportFormat, MosaicImportGrant, MosaicImportOptions,
    MosaicImportRequest, MosaicImportWork, PreparedMosaicImport, SfzSamples,
    prepare_desktop_mosaic_preset, prepare_local_mosaic_import, prepare_script_mosaic_import,
};
pub use plugin_tools::{
    ApprovedPlugin, PluginAddress, PluginEditorAction, PluginPermissions, ScriptPluginState,
};
pub use project_history::{
    ProjectHistoryAction, ProjectHistoryView, ProjectVersion, VersionChanges, VersionMetadata,
    VersionSidecar,
};
pub use sample_load::{PreparedSampleLoad, SampleDestination, SampleLoadRequest, SampleLoadWork};
pub use server::McpServer;
pub use theme_validation::{ThemeDraft, theme_template};
pub use tools::device::{
    DeviceActionReadback, DeviceActionRequest, DeviceActionTarget, DeviceParameterEdit,
    PluginParameterHost, PluginParameterRequest, PreparedPluginParameters, RackLayoutView,
    ScriptDeviceParameters, name_for as builtin_device_name,
};
pub use tools::midi_routes::{
    MidiInputAvailability, MidiRouteView, ScriptMidiAccess, SelectedMidiInput, SelectedMidiOutput,
    midi_input_name,
};
pub use tools::rhythm::{
    ScriptRhythmControlQuery, bind_script_rhythm_pattern, parse_script_rhythm_audition,
    parse_script_rhythm_control, parse_script_rhythm_edit, script_rhythm_control_summary,
    script_rhythm_pattern_voice,
};
pub use tools::twin::{
    bind_script_twin_pattern, parse_script_twin_edit,
    pattern_response as script_twin_pattern_response, route_response as script_twin_route_response,
};
pub use tools::{
    ApprovedDeviceSource, CustomDeviceStatus, SessionRuntimeView, SessionSlotState,
    SessionSlotView, Toolsets, is_tool_name,
};
pub use tools::{AudioInputView, CpuLoad, EngineDiagnosticsView, MeterLevels, MeterView};
pub use tools::{BundledSkill, SkillDocument, SkillSource, bundled_skills};
pub use user_tool::{UserTool, UserToolInvocation};

#[derive(Clone, Copy, Debug, Default)]
pub struct TransportView {
    pub playing: bool,
    pub position_beats: f64,
}

pub use ndms_session::TransportCommand;

/// Actions that must run on the project owner thread.
pub enum ProjectOwnerCommand {
    Transport(TransportCommand),
    DeviceParameters(Box<DeviceParameterEdit>),
    /// Move the tempo by hand, in BPM. AUTO REC writes the move to the Master's tempo lane.
    Tempo(f64),
}
