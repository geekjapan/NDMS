// SPDX-License-Identifier: AGPL-3.0-only

use std::time::Duration;

use ndms_session::{
    AutomationBreakpoint, AutomationLaneKey, BuiltinAutomationEdit, BuiltinDeviceEdit, Command,
    DeviceKind, SessionLandingRule, SessionNote, SessionScenePatch, SessionSlotPatch,
    SessionTakeLength, SessionTimeSignature, TrackId, TrackKind,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::arrangement::Arrangement;
use crate::controller::{ControllerPoint, replacement};
use crate::project_view::ProjectView;
use crate::sections::SectionInput;
use crate::{ListenerSpec, ScriptError, SourceDiagnostic, StopMode, ToolDeclaration};

pub(crate) const MAX_SOURCE: usize = 256 * 1024;
pub(crate) const MAX_ARGUMENTS: usize = 16 * 1024;
pub(crate) const MAX_TRACKS: usize = 1024;
/// Nota's ScriptLimits.cs 10-22 counts time, work and memory, never edits. This only bounds the
/// staging area.
pub(crate) const MAX_EDITS: usize = 16 * 1024;
/// Rows of one bulk edit: sections, grouped tracks and device parameters.
pub(crate) const MAX_BATCH_ITEMS: usize = 1024;
pub(crate) const MAX_USER_TOOLS: usize = 16;
pub(crate) const MAX_REQUEST: usize = 3 * 1024 * 1024;
pub(crate) const MAX_RESPONSE: usize = 512 * 1024;
/// JSON of every edit in one run, and the worker's reply that carries them.
pub(crate) const MAX_EDIT_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const MAX_OUTPUT: usize = 2 * MAX_EDIT_BYTES;

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RunMode {
    CheckSyntax,
    Run,
    Inspect,
    Published {
        expected: ToolDeclaration,
    },
    Event {
        event: String,
        target: Option<(usize, ListenerSpec)>,
    },
}

pub(crate) const WORKER_TIMEOUT: Duration = Duration::from_secs(2);

impl RunMode {
    pub(crate) fn allows_user_tools(&self) -> bool {
        matches!(
            self,
            Self::Run | Self::Published { .. } | Self::Event { .. }
        )
    }

    #[cfg(feature = "worker")]
    pub(crate) fn execution_limit(&self) -> Duration {
        match self {
            Self::Event { .. } => Duration::from_millis(50),
            _ => WORKER_TIMEOUT,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub mode: RunMode,
    pub source: String,
    pub arguments: Value,
    pub project: ProjectView,
    pub new_track_ids: Option<Vec<u32>>,
    pub arrangement: Arrangement,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub user_tools: Vec<UserTool>,
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UserTool {
    pub id: [u8; 16],
    #[serde(default)]
    pub root: bool,
    pub source: String,
    pub declaration: ToolDeclaration,
}

pub(crate) type Outcome<E = String> = Result<Output, E>;

#[derive(Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub(crate) enum Failure {
    Rejected(String),
    Source(SourceDiagnostic),
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::Rejected(message)
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl Failure {
    #[cfg(feature = "worker")]
    pub(crate) fn message(&self) -> &str {
        match self {
            Self::Rejected(message) => message,
            Self::Source(diagnostic) => &diagnostic.message,
        }
    }

    pub(crate) fn into_error(self, max_line: usize) -> ScriptError {
        match self {
            Self::Rejected(message) => ScriptError::Rejected(message),
            Self::Source(diagnostic) if diagnostic.line.get() as usize <= max_line => {
                ScriptError::Source(diagnostic)
            }
            Self::Source(diagnostic) => ScriptError::Rejected(diagnostic.message),
        }
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Output {
    pub edits: Vec<Edit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_request: Option<crate::VersionRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<crate::tool_draft::Proposal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<crate::HistoryAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport_action: Option<crate::PlaybackAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_controller: Option<crate::MidiControllerAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_action: Option<crate::theme::Action>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_request: Option<crate::host_tools::Request>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answered: Vec<crate::host_tools::Request>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub granted_edits: Vec<GrantedEdit>,
    // An absent list requires retaining the entire original catalogue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_user_tools: Option<Vec<[u8; 16]>>,
    pub result: Value,
    pub log: Vec<String>,
    /// The lines of the log that `warn` wrote.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<usize>,
    pub declaration: Option<ToolDeclaration>,
    pub listeners: Vec<ListenerSpec>,
    pub stop_mode: Option<StopMode>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GrantedEdit {
    pub index: usize,
    pub tool_id: [u8; 16],
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeviceAddress {
    pub track: u32,
    pub chain: DeviceKind,
    #[serde(default)]
    pub index: usize,
    #[serde(rename = "rack", skip_serializing)]
    _rack: Option<()>,
}

impl DeviceAddress {
    pub(crate) fn flat(track: u32, chain: DeviceKind, index: usize) -> Self {
        Self {
            track,
            chain,
            index,
            _rack: None,
        }
    }
}

fn default_midi_channel() -> String {
    "1".into()
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(
    tag = "operation",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum Edit {
    CreateMultisample {
        folder: String,
        #[serde(default = "default_true")]
        dry_run: bool,
        instrument: Option<String>,
        #[serde(default = "negative_one")]
        track_id: i64,
        #[serde(default)]
        save_presets: bool,
        octave: Option<String>,
        #[serde(default = "default_edge_stretch")]
        edge_stretch: i64,
    },
    ImportSf2 {
        path: String,
        #[serde(default = "negative_one")]
        track_id: i64,
        preset: Option<String>,
    },
    ImportSfz {
        path: String,
        #[serde(default = "negative_one")]
        track_id: i64,
        controllers: Option<String>,
    },
    LoadMosaicPreset {
        name: String,
        #[serde(default = "negative_one")]
        track_id: i64,
        #[serde(default = "negative_one")]
        chain: i64,
        #[serde(rename = "folder")]
        _folder: Option<String>,
    },
    ApplyUserPreset {
        path: String,
        target_track_id: i64,
    },
    ApplyFactoryPreset {
        id: String,
        #[serde(default)]
        target_track_id: i64,
    },
    ApplyFactoryPresetInPlace {
        id: String,
        track_id: u32,
        device_index: i32,
    },
    CreateMidiOutputRole {
        name: String,
    },
    RenameMidiOutputRole {
        role: String,
        name: String,
    },
    DeleteMidiOutputRole {
        role: String,
    },
    SetExternalMidi {
        track_id: u32,
        output_uid: String,
        #[serde(default = "default_midi_channel")]
        channel: String,
    },
    RebindMidiOutputRole {
        role: String,
        output_uid: String,
        #[serde(default)]
        preview: bool,
    },
    SetExternalMidiRole {
        track_id: u32,
        role: String,
    },
    AddPluginEffect {
        track_id: u32,
        catalog_index: i32,
    },
    AddPluginParamAutomation {
        track_id: i64,
        device_index: i64,
        param_id: String,
    },
    AddPluginInstrument {
        catalog_index: i32,
    },
    SetTrackInstrumentPlugin {
        track_id: u32,
        catalog_index: i32,
    },
    SetTrackInstrument {
        track_id: u32,
        #[serde(deserialize_with = "builtin_instrument_kind")]
        kind: u32,
    },
    GroupDevices {
        track_id: u32,
        #[serde(default)]
        midi_first: Option<i32>,
        #[serde(default)]
        midi_count: Option<i32>,
        #[serde(default)]
        with_instrument: Option<bool>,
        #[serde(default)]
        fx_first: Option<i32>,
        #[serde(default)]
        fx_count: Option<i32>,
    },
    UngroupRack {
        track_id: u32,
        chain: crate::rack_grouping::Family,
        #[serde(default)]
        index: Option<i32>,
    },
    SetDeviceSidechain {
        track_id: u32,
        device_index: usize,
        source_track_id: i64,
        source_part: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tap_pre: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gain_db: Option<f64>,
    },
    SetInstrumentSidechain {
        track_id: u32,
        source_track_id: i64,
        source_part: Option<i64>,
    },
    Mosaic {
        track_id: u32,
        edit: ndms_session::MosaicEdit,
    },
    AddMosaicZone {
        track_id: u32,
        path: String,
        changes: ndms_session::MosaicZoneEdit,
    },
    Rhythm {
        track_id: u32,
        edit: ndms_session::RhythmEdit,
    },
    Twin {
        track_id: u32,
        edit: ndms_session::twin::TwinEdit,
    },
    AddAudioTrack {},
    AddSamplerTrack(crate::sample_info::import::Args),
    AddGrainTrack(crate::sample_info::import::Args),
    LoadSamplerSample(crate::sample_info::import::Args),
    LoadGrainSample(crate::sample_info::import::Args),
    LoadDeviceFile {
        track_id: u32,
        device_index: usize,
        path: String,
    },
    LoadChainSample {
        track_id: u32,
        chain: usize,
        path: String,
        #[serde(default = "crate::sample_info::import::middle_c")]
        root_note: u8,
    },
    LoadRhythmVoiceSample {
        track_id: u32,
        voice: i64,
        path: String,
    },
    AddDrumKitTrack {
        kit_id: String,
    },
    AddRhythmKitTrack {
        kit_id: String,
    },
    LoadDrumKit {
        track_id: u32,
        kit_id: String,
    },
    AddInstrumentTrack {
        #[serde(deserialize_with = "builtin_instrument_kind")]
        kind: u32,
    },
    AddReturnTrack {},
    SetMacro {
        track_id: u32,
        #[serde(rename = "macro")]
        index: usize,
        value: f64,
    },
    SetMacroName {
        track_id: u32,
        #[serde(rename = "macro")]
        index: usize,
        name: String,
    },
    SetMacroCurve {
        track_id: u32,
        #[serde(rename = "macro")]
        index: usize,
        curve: String,
        device_index: Option<i32>,
    },
    AddMacroMapping {
        track_id: u32,
        #[serde(rename = "macro")]
        index: usize,
        chain: usize,
        device_index: i32,
        param_index: usize,
        range_min: Option<f64>,
        range_max: Option<f64>,
    },
    RemoveMacroMapping {
        track_id: u32,
        index: usize,
    },
    SetMappingRange {
        track_id: u32,
        index: usize,
        range_min: f64,
        range_max: f64,
        device_index: Option<i32>,
    },
    AddRackChain {
        track_id: u32,
        instrument_kind: i32,
    },
    DuplicateRackChain {
        track_id: u32,
        chain: usize,
    },
    RemoveRackChain {
        track_id: u32,
        chain: usize,
    },
    SetChainInstrument {
        track_id: u32,
        chain: usize,
        instrument_kind: i32,
    },
    AddRackChainMidiFx {
        track_id: u32,
        chain: usize,
        kind: i32,
    },
    MoveRackChainMidiFx {
        track_id: u32,
        chain: usize,
        from: usize,
        to: usize,
    },
    SetRackChainMidiFxBypass {
        track_id: u32,
        chain: usize,
        index: usize,
        bypassed: bool,
    },
    RemoveRackChainMidiFx {
        track_id: u32,
        chain: usize,
        index: usize,
    },
    SetChainMix {
        track_id: u32,
        chain: usize,
        field: String,
        value: f64,
    },
    SetChainName {
        track_id: u32,
        chain: usize,
        name: String,
    },
    SetChainTriggerNote {
        track_id: u32,
        chain: usize,
        note: u8,
    },
    SetChainZone {
        track_id: u32,
        chain: usize,
        key_lo: u8,
        key_hi: u8,
        vel_lo: u8,
        vel_hi: u8,
    },
    SetRackGlide {
        track_id: u32,
        value: f64,
    },
    SetRackMono {
        track_id: u32,
        on: bool,
    },
    SetRackVolume {
        track_id: u32,
        value: f64,
    },
    SetEffectRackChainMix {
        track_id: u32,
        device_index: usize,
        chain: usize,
        field: String,
        value: f64,
    },
    SetEffectRackChainSelect {
        track_id: u32,
        device_index: usize,
        value: f64,
    },
    SetEffectRackDrywet {
        track_id: u32,
        device_index: usize,
        value: f64,
    },
    SetEffectRackMode {
        track_id: u32,
        device_index: usize,
        mode: i32,
    },
    SetEffectRackMacro {
        track_id: u32,
        device_index: usize,
        #[serde(rename = "macro")]
        knob: usize,
        value: f64,
    },
    AddEffectRackMapping {
        track_id: u32,
        device_index: usize,
        #[serde(rename = "macro")]
        knob: usize,
        chain: i32,
        target_device: i32,
        param_index: i32,
        range_min: Option<f64>,
        range_max: Option<f64>,
    },
    RemoveEffectRackMapping {
        track_id: u32,
        device_index: usize,
        index: usize,
    },
    SetMidiRackMacro {
        track_id: u32,
        midi_index: usize,
        #[serde(rename = "macro")]
        knob: usize,
        value: Option<f64>,
        name: Option<String>,
    },
    AddMidiRackMapping {
        track_id: u32,
        midi_index: usize,
        #[serde(rename = "macro")]
        knob: usize,
        chain: i32,
        device: i32,
        param: i32,
        min: Option<f64>,
        max: Option<f64>,
    },
    RemoveMidiRackMapping {
        track_id: u32,
        midi_index: usize,
        index: usize,
    },
    SetMidiRackMapping {
        track_id: u32,
        midi_index: usize,
        index: usize,
        min: Option<f64>,
        max: Option<f64>,
        curve: Option<String>,
    },
    SetEffectRackVolume {
        track_id: u32,
        device_index: usize,
        value: f64,
    },
    AddEffectRackChain {
        track_id: u32,
        device_index: usize,
        instrument_kind: Option<i32>,
    },
    DuplicateEffectRackChain {
        track_id: u32,
        device_index: usize,
        chain: usize,
    },
    RemoveEffectRackChain {
        track_id: u32,
        device_index: usize,
        chain: usize,
    },
    SetEffectRackChainInstrument {
        track_id: u32,
        device_index: usize,
        chain: usize,
        instrument_kind: i32,
    },
    SetPadChoke {
        track_id: u32,
        chain: usize,
        group: i32,
    },
    SetPadTune {
        track_id: u32,
        chain: usize,
        semitones: i32,
    },
    SetPadDecay {
        track_id: u32,
        chain: usize,
        value: f64,
    },
    SetKitSwing {
        track_id: u32,
        value: f64,
    },
    SetKitHumanize {
        track_id: u32,
        value: f64,
    },
    AddGroupTrack {},
    GroupTracks {
        track_ids: Vec<u32>,
    },
    MoveTrack {
        track_id: i64,
        to_index: i32,
    },
    RemoveTrack {
        track_id: i64,
    },
    Ungroup {
        group_id: i64,
    },
    RenameTrack {
        track_id: u32,
        name: String,
    },
    SetTrackColor {
        track_id: u32,
        color_index: i32,
    },
    SetTrackVolume {
        track_id: u32,
        volume: f64,
    },
    SetTrackPan {
        track_id: u32,
        pan: f64,
    },
    SetTrackMute {
        track_id: u32,
        mute: bool,
    },
    SetTrackSolo {
        track_id: u32,
        solo: bool,
    },
    SetTrackInput {
        track_id: u32,
        first: u16,
        width: u8,
    },
    SetRecordInput {
        track_id: u32,
        source: i64,
    },
    SetInputChannels {
        track_id: u32,
        channels: u8,
    },
    SetTrackMidiInput {
        track_id: u32,
        #[serde(rename = "uid")]
        _uid: Option<()>,
        channel: Option<u8>,
        inputs: Option<[(); 0]>,
    },
    SetTrackMonitor {
        track_id: u32,
        on: bool,
    },
    SetTrackArm {
        track_id: u32,
        armed: bool,
    },
    SetSend {
        track_id: u32,
        return_bus: u8,
        level: f64,
    },
    SetTempo {
        bpm: f64,
    },
    SetProjectKey {
        #[serde(deserialize_with = "project_key")]
        key: Option<ndms_project::ProjectKey>,
    },
    SetTimeSignature {
        numerator: u8,
        denominator: u8,
    },
    SetMetronome {
        enabled: bool,
    },
    SetMasterVolume {
        volume: f64,
    },
    SetMasterPan {
        pan: f64,
    },
    SetTrackGroup {
        track_id: u32,
        group_id: i64,
    },
    SetGroupLink {
        track_id: u32,
        on: bool,
    },
    SetPianoFold {
        track_id: u32,
        on: bool,
    },
    SetLoop {
        enabled: bool,
        start_beat: f64,
        end_beat: f64,
    },
    AddDevice {
        track_id: u32,
        kind: i32,
    },
    SetSamplerRoot {
        track_id: u32,
        root_note: i32,
    },
    SetGrainRoot {
        track_id: u32,
        root_note: i32,
    },
    SetDeviceParams {
        device: DeviceAddress,
        raw: Value,
    },
    RemoveDevice {
        track_id: u32,
        device_index: usize,
    },
    SetDeviceBypass {
        track_id: u32,
        device_index: i32,
        bypassed: bool,
    },
    MoveDevice {
        track_id: u32,
        from_index: usize,
        to_index: usize,
    },
    MoveDeviceToTrack {
        track_id: u32,
        chain: DeviceKind,
        index: i32,
        target_track_id: u32,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "insertion_index"
        )]
        at_index: Option<i32>,
        #[serde(default)]
        copy: bool,
    },
    AddMidiFx {
        track_id: u32,
        kind: i32,
    },
    RemoveMidiFx {
        track_id: u32,
        index: usize,
    },
    SetMidiFxBypass {
        track_id: u32,
        index: usize,
        bypassed: bool,
    },
    SetMidiRackChainBypass {
        track_id: u32,
        midi_index: usize,
        chain: usize,
        device: usize,
        bypassed: bool,
    },
    SetMidiRackChainMix {
        track_id: u32,
        midi_index: usize,
        chain: usize,
        mute: Option<bool>,
        solo: Option<bool>,
        transpose: Option<i32>,
        vel_scale: Option<f64>,
    },
    SetMidiRackChainName {
        track_id: u32,
        midi_index: usize,
        chain: usize,
        name: String,
    },
    SetMidiRackChainZone {
        track_id: u32,
        midi_index: usize,
        chain: usize,
        key_lo: Option<String>,
        key_hi: Option<String>,
        vel_lo: Option<u8>,
        vel_hi: Option<u8>,
        sel_lo: Option<u8>,
        sel_hi: Option<u8>,
    },
    SetMidiRackMode {
        track_id: u32,
        midi_index: usize,
        mode: String,
    },
    SetMidiRackOutput {
        track_id: u32,
        midi_index: usize,
        merge: Option<bool>,
        thru: Option<bool>,
    },
    SetMidiRackSelector {
        track_id: u32,
        midi_index: usize,
        value: i32,
    },
    AddMidiRackChain {
        track_id: u32,
        midi_index: usize,
        name: Option<String>,
    },
    DuplicateMidiRackChain {
        track_id: u32,
        midi_index: usize,
        chain: usize,
    },
    RemoveMidiRackChain {
        track_id: u32,
        midi_index: usize,
        chain: usize,
    },
    AddMidiRackChainDevice {
        track_id: u32,
        midi_index: usize,
        chain: usize,
        kind: i32,
    },
    MoveMidiRackChainDevice {
        track_id: u32,
        midi_index: usize,
        chain: usize,
        from: usize,
        to: usize,
    },
    RemoveMidiRackChainDevice {
        track_id: u32,
        midi_index: usize,
        chain: usize,
        device: usize,
    },
    AddAutomationLane {
        track_id: u32,
        target: String,
        #[serde(default = "negative_one")]
        device_index: i64,
        #[serde(default = "negative_one")]
        param_index: i64,
        #[serde(default)]
        ctl: Option<String>,
    },
    AddInstrumentParamAutomation {
        track_id: u32,
        param_id: String,
    },
    ReenableAutomation {
        track_id: u32,
        lane_index: Option<i32>,
    },
    RemoveAutomationLane {
        track_id: u32,
        lane_index: usize,
    },
    SetAutomationPoints {
        track_id: u32,
        lane_index: usize,
        points: Vec<AutomationBreakpoint>,
    },
    SetSections {
        #[serde(deserialize_with = "crate::sections::section_arguments")]
        sections: Vec<SectionInput>,
    },
    MoveSection {
        index: usize,
        to_boundary: usize,
    },
    DuplicateSectionWithContent {
        index: usize,
    },
    DeleteSectionWithContent {
        index: usize,
    },
    AddMidiClip {
        track_id: u32,
        start_beat: f64,
        length_beats: f64,
    },
    AddNotes {
        track_id: u32,
        clip_index: usize,
        #[serde(deserialize_with = "note_arguments")]
        notes: Vec<SessionNote>,
    },
    SetClipNotes {
        track_id: u32,
        clip_index: usize,
        #[serde(deserialize_with = "note_arguments")]
        notes: Vec<SessionNote>,
    },
    ClearNotes {
        track_id: u32,
        clip_index: usize,
    },
    SetSessionNotes {
        track_id: u32,
        scene: usize,
        #[serde(deserialize_with = "note_arguments")]
        notes: Vec<SessionNote>,
    },
    AddSessionAudioFile {
        track_id: u32,
        scene: usize,
        path: String,
    },
    AddSessionMidiClip {
        track_id: u32,
        scene: usize,
        #[serde(default = "default_slot_length")]
        length_beats: f64,
    },
    ClearSessionSlot {
        track_id: u32,
        scene: usize,
    },
    CopySessionSlot {
        src_track_id: u32,
        src_scene: usize,
        dst_track_id: u32,
        dst_scene: usize,
        #[serde(default, rename = "move")]
        move_slot: bool,
    },
    SetSessionSlotLength {
        track_id: u32,
        scene: usize,
        length_beats: f64,
    },
    SetSessionClip(SessionClipEdit),
    SetScene(SessionSceneEdit),
    InsertScene {
        at: i32,
    },
    CaptureScene {
        at: i32,
    },
    DuplicateScene {
        scene: i32,
    },
    MoveScene {
        from: i32,
        to: i32,
    },
    DeleteScene {
        scene: i32,
    },
    SetLaunchQuant {
        beats: f64,
    },
    SetSessionFollow {
        on: bool,
    },
    SetSessionRecordLength {
        beats: f64,
    },
    SetSessionSlotStopButton {
        track_id: u32,
        scene: usize,
        on: bool,
    },
    SetSessionSlotTakeLength {
        track_id: u32,
        scene: usize,
        mode: String,
        #[serde(default)]
        bars: i32,
        #[serde(default)]
        beats: i32,
    },
    SetSessionSlotLandingRule {
        track_id: u32,
        scene: usize,
        action: String,
        #[serde(default)]
        target_scene: i32,
        #[serde(default = "default_landing_quant")]
        quant_beats: f64,
    },
    SessionSlotToArrangement {
        track_id: u32,
        scene: i32,
        start_beat: f64,
    },
    ArrangementClipToSession {
        track_id: u32,
        clip_index: usize,
        scene: usize,
    },
    ConsolidateClips {
        track_ids: Vec<u32>,
        start_beat: f64,
        end_beat: f64,
    },
    SetClipController {
        track_id: u32,
        clip_index: usize,
        ctl: String,
        points: Vec<ControllerPoint<f64>>,
    },
    MoveClip {
        track_id: u32,
        clip_index: usize,
        new_start_beat: f64,
    },
    TrimClip {
        track_id: u32,
        clip_index: usize,
        new_start_beat: f64,
        new_length_beats: f64,
    },
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SessionClipEdit {
    pub track_id: u32,
    pub scene: usize,
    pub name: Option<String>,
    color: Option<i32>,
    launch_mode: Option<String>,
    quant_beats: Option<f64>,
    legato: Option<bool>,
    #[serde(rename = "loop")]
    loop_enabled: Option<bool>,
    velocity_amount: Option<f64>,
    follow_a: Option<String>,
    follow_b: Option<String>,
    chance_a: Option<i32>,
    chance_b: Option<i32>,
    follow_beats: Option<f64>,
    jump_scene: Option<i32>,
    follow_bypass: Option<bool>,
}

impl SessionClipEdit {
    pub(crate) fn settings(&self) -> Result<SessionSlotPatch, ScriptError> {
        const LAUNCH: [&str; 4] = ["trigger", "gate", "toggle", "repeat"];
        const FOLLOW: [&str; 10] = [
            "none", "stop", "again", "previous", "next", "first", "last", "any", "other", "jump",
        ];
        let choice = |input: Option<&str>, choices: &[&str], error| {
            input
                .map(|input| {
                    choices
                        .iter()
                        .position(|choice| choice.eq_ignore_ascii_case(input.trim()))
                        .map(|index| index as u8)
                        .ok_or(ScriptError::Input(error))
                })
                .transpose()
        };
        let chance = |value: i32| value.clamp(0, 100) as u8;
        Ok(SessionSlotPatch {
            name: self.name.clone(),
            color: self.color,
            launch_mode: choice(
                self.launch_mode.as_deref(),
                &LAUNCH,
                "invalid session clip launch mode",
            )?,
            quant_beats: self.quant_beats,
            legato: self.legato,
            loop_enabled: self.loop_enabled,
            velocity_amount: self.velocity_amount.map(|value| value.clamp(0., 1.)),
            follow_a: choice(
                self.follow_a.as_deref(),
                &FOLLOW,
                "invalid session clip follow action",
            )?,
            follow_b: choice(
                self.follow_b.as_deref(),
                &FOLLOW,
                "invalid session clip follow action",
            )?,
            chance_a: self.chance_a.map(chance),
            chance_b: self.chance_b.map(chance),
            follow_beats: self.follow_beats.map(|value| value.max(0.)),
            jump_scene: self.jump_scene.map(|scene| scene.max(0) as usize),
            follow_bypass: self.follow_bypass,
        })
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SessionSceneEdit {
    pub scene: usize,
    name: Option<String>,
    color: Option<i32>,
    tempo: Option<f64>,
    signature: Option<String>,
    follow_next_after_beats: Option<f64>,
}

impl SessionSceneEdit {
    pub(crate) fn settings(&self) -> Result<SessionScenePatch, ScriptError> {
        Ok(SessionScenePatch {
            name: self.name.clone(),
            color: self.color,
            tempo: self.tempo.map(|tempo| tempo.max(0.)),
            signature: self.signature.as_deref().map(scene_signature).transpose()?,
            follow_next_after_beats: self.follow_next_after_beats.map(|beats| beats.max(0.)),
        })
    }
}

pub(crate) fn session_take_length(
    mode: &str,
    bars: i32,
    beats: i32,
) -> Result<SessionTakeLength, ScriptError> {
    match mode.trim().to_ascii_lowercase().as_str() {
        "global" => Ok(SessionTakeLength::Global),
        "open" => Ok(SessionTakeLength::Open),
        "fixed" => Ok(SessionTakeLength::Fixed {
            bars: u8::try_from(bars).map_err(|_| ScriptError::Input("invalid bars"))?,
            beats: u8::try_from(beats).map_err(|_| ScriptError::Input("invalid beats"))?,
        }),
        _ => Err(ScriptError::Input("choose global, open or fixed")),
    }
}

pub(crate) fn session_landing_rule(
    action: &str,
    target_scene: i32,
    quant_beats: f64,
) -> Result<SessionLandingRule, ScriptError> {
    if !quant_beats.is_finite() || quant_beats > 32.0 {
        return Err(ScriptError::Input("invalid landing quantization"));
    }
    Ok(match action.trim().to_ascii_lowercase().as_str() {
        "off" => SessionLandingRule::Off,
        "next_scene" => SessionLandingRule::NextScene { quant_beats },
        "scene" => SessionLandingRule::Scene {
            target: usize::try_from(target_scene)
                .map_err(|_| ScriptError::Input("invalid target scene"))?,
            quant_beats,
        },
        _ => return Err(ScriptError::Input("choose off, next_scene or scene")),
    })
}

fn scene_signature(wire: &str) -> Result<SessionTimeSignature, ScriptError> {
    if wire.trim().is_empty() {
        return Ok(SessionTimeSignature::Inherit);
    }
    let invalid = ScriptError::Input("expected a scene signature like 3/4");
    let (numerator, denominator) = wire.split_once('/').ok_or(invalid)?;
    let component = |value: &str| {
        value
            .trim()
            .parse()
            .map_err(|_| ScriptError::Input("invalid scene signature component"))
    };
    Ok(SessionTimeSignature::Custom {
        numerator: component(numerator)?,
        denominator: component(denominator)?,
    })
}

fn scene_index(index: i32) -> Result<usize, ScriptError> {
    usize::try_from(index).map_err(|_| ScriptError::Input("invalid scene index"))
}

fn insertion_index<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<i32>, D::Error> {
    i32::deserialize(deserializer).map(Some)
}

fn builtin_instrument_kind<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u32, D::Error> {
    let kind = u32::deserialize(deserializer)?;
    if !DeviceKind::supports_builtin_instrument(kind) {
        return Err(serde::de::Error::custom(
            "unsupported built-in instrument kind",
        ));
    }
    Ok(kind)
}

fn default_true() -> bool {
    true
}

fn default_edge_stretch() -> i64 {
    12
}

fn negative_one() -> i64 {
    -1
}

pub(crate) const EDIT_OPERATIONS: &[(&str, &[&str])] = &[
    ("play", &[]),
    ("stop", &[]),
    ("seek", &["beat"]),
    (
        "run_device_action",
        &["device", "action", "id", "intArg", "floatArg"],
    ),
    ("audition_rhythm_voice", &["trackId", "voice", "velocity"]),
    ("preview_file", &["path"]),
    ("stop_preview", &[]),
    ("set_loop_record_mode", &["replace"]),
    (
        "create_multisample",
        &[
            "folder",
            "dryRun",
            "instrument",
            "trackId",
            "savePresets",
            "octave",
            "edgeStretch",
        ],
    ),
    ("undo", &[]),
    ("redo", &[]),
    ("create_midi_output_role", &["name", "outputUid"]),
    ("rename_midi_output_role", &["role", "name"]),
    ("set_external_midi_role", &["trackId", "role"]),
    ("set_external_midi", &["trackId", "outputUid", "channel"]),
    ("rebind_midi_output_role", &["role", "outputUid", "preview"]),
    (
        "set_mosaic_group",
        &[
            "trackId",
            "group",
            "name",
            "gainDb",
            "tuneCents",
            "roundRobin",
            "roundRobinMode",
        ],
    ),
    (
        "set_mosaic_zone",
        &[
            "trackId",
            "zone",
            "sampleFile",
            "root",
            "keyLo",
            "keyHi",
            "velLo",
            "velHi",
            "tuneCents",
            "gainDb",
            "pan",
            "loop",
            "crossfadeMs",
            "group",
            "step",
            "release",
            "remove",
        ],
    ),
    (
        "set_device_sidechain",
        &[
            "trackId",
            "deviceIndex",
            "sourceTrackId",
            "sourcePart",
            "tapPre",
            "gainDb",
        ],
    ),
    (
        "set_instrument_sidechain",
        &["trackId", "sourceTrackId", "sourcePart"],
    ),
    ("select_rhythm_bank", &["trackId", "bank"]),
    ("select_rhythm_voice", &["trackId", "voice"]),
    ("copy_rhythm_bank", &["trackId", "from", "to"]),
    (
        "set_rhythm_step",
        &["trackId", "voice", "step", "on", "velocity", "accent"],
    ),
    ("set_rhythm_row", &["trackId", "voice", "onSteps"]),
    ("set_rhythm_pattern", &["trackId", "rows"]),
    (
        "set_rhythm_voice",
        &[
            "trackId",
            "voice",
            "tune",
            "decay",
            "punch",
            "tone",
            "drive",
            "level",
            "pan",
            "semitones",
            "start",
            "length",
            "reverse",
        ],
    ),
    ("set_rhythm_voice_source", &["trackId", "voice", "source"]),
    (
        "set_rhythm_perform",
        &[
            "trackId",
            "swing",
            "humanize",
            "accent",
            "glue",
            "volume",
            "bankSwitch",
        ],
    ),
    ("add_rhythm_voice_fx", &["trackId", "voice", "kind"]),
    (
        "set_rhythm_voice_fx",
        &["trackId", "voice", "index", "values", "bypassed"],
    ),
    ("set_rhythm_macro", &["trackId", "macro", "value", "name"]),
    (
        "map_rhythm_macro",
        &[
            "trackId", "macro", "voice", "param", "device", "rangeMin", "rangeMax",
        ],
    ),
    ("unmap_rhythm_macro", &["trackId", "index", "macro"]),
    ("set_twin_pattern", &["trackId", "rows", "pattern", "play"]),
    ("twin_pattern_to_clip", &["trackId", "pattern", "startBar"]),
    (
        "set_twin_route",
        &[
            "trackId",
            "source",
            "destination",
            "depthA",
            "depthB",
            "slot",
            "remove",
            "part",
        ],
    ),
    ("copy_twin_side", &["trackId", "edit", "part"]),
    ("copy_twin_part", &["trackId", "edit"]),
    (
        "set_twin_morph_side",
        &["trackId", "side", "values", "part"],
    ),
    ("add_audio_track", &[]),
    ("add_instrument_track", &["kind"]),
    ("set_track_instrument", &["trackId", "kind"]),
    ("apply_factory_preset", &["id", "targetTrackId"]),
    (
        "apply_factory_preset_in_place",
        &["id", "trackId", "deviceIndex"],
    ),
    ("add_return_track", &[]),
    ("set_macro", &["trackId", "macro", "value"]),
    ("set_macro_name", &["trackId", "macro", "name"]),
    (
        "set_macro_curve",
        &["trackId", "macro", "curve", "deviceIndex"],
    ),
    (
        "add_macro_mapping",
        &[
            "trackId",
            "macro",
            "chain",
            "deviceIndex",
            "paramIndex",
            "rangeMin",
            "rangeMax",
        ],
    ),
    (
        "set_mapping_range",
        &["trackId", "index", "rangeMin", "rangeMax", "deviceIndex"],
    ),
    ("add_rack_chain", &["trackId", "instrumentKind"]),
    ("duplicate_rack_chain", &["trackId", "chain"]),
    (
        "set_chain_instrument",
        &["trackId", "chain", "instrumentKind"],
    ),
    ("add_rack_chain_midi_fx", &["trackId", "chain", "kind"]),
    (
        "move_rack_chain_midi_fx",
        &["trackId", "chain", "from", "to"],
    ),
    (
        "set_rack_chain_midi_fx_bypass",
        &["trackId", "chain", "index", "bypassed"],
    ),
    ("set_chain_mix", &["trackId", "chain", "field", "value"]),
    ("set_chain_name", &["trackId", "chain", "name"]),
    ("set_chain_trigger_note", &["trackId", "chain", "note"]),
    (
        "set_chain_zone",
        &["trackId", "chain", "keyLo", "keyHi", "velLo", "velHi"],
    ),
    ("set_rack_glide", &["trackId", "value"]),
    ("set_rack_mono", &["trackId", "on"]),
    ("set_rack_volume", &["trackId", "value"]),
    (
        "set_effect_rack_chain_mix",
        &["trackId", "deviceIndex", "chain", "field", "value"],
    ),
    (
        "set_effect_rack_chain_select",
        &["trackId", "deviceIndex", "value"],
    ),
    (
        "set_effect_rack_drywet",
        &["trackId", "deviceIndex", "value"],
    ),
    (
        "set_effect_rack_macro",
        &["trackId", "deviceIndex", "macro", "value"],
    ),
    (
        "add_effect_rack_mapping",
        &[
            "trackId",
            "deviceIndex",
            "macro",
            "chain",
            "targetDevice",
            "paramIndex",
            "rangeMin",
            "rangeMax",
        ],
    ),
    (
        "set_midi_rack_macro",
        &["trackId", "midiIndex", "macro", "value", "name"],
    ),
    (
        "add_midi_rack_mapping",
        &[
            "trackId",
            "midiIndex",
            "macro",
            "chain",
            "device",
            "param",
            "min",
            "max",
        ],
    ),
    (
        "set_midi_rack_mapping",
        &["trackId", "midiIndex", "index", "min", "max", "curve"],
    ),
    ("set_effect_rack_mode", &["trackId", "deviceIndex", "mode"]),
    (
        "set_effect_rack_volume",
        &["trackId", "deviceIndex", "value"],
    ),
    (
        "add_effect_rack_chain",
        &["trackId", "deviceIndex", "instrumentKind"],
    ),
    (
        "duplicate_effect_rack_chain",
        &["trackId", "deviceIndex", "chain"],
    ),
    (
        "set_effect_rack_chain_instrument",
        &["trackId", "deviceIndex", "chain", "instrumentKind"],
    ),
    ("set_pad_choke", &["trackId", "chain", "group"]),
    ("set_pad_tune", &["trackId", "chain", "semitones"]),
    ("set_pad_decay", &["trackId", "chain", "value"]),
    ("set_kit_swing", &["trackId", "value"]),
    ("set_kit_humanize", &["trackId", "value"]),
    ("add_group_track", &[]),
    ("group_tracks", &["trackIds"]),
    (
        "group_devices",
        &[
            "trackId",
            "midiFirst",
            "midiCount",
            "withInstrument",
            "fxFirst",
            "fxCount",
        ],
    ),
    ("ungroup_rack", &["trackId", "chain", "index"]),
    ("move_track", &["trackId", "toIndex"]),
    ("ungroup", &["groupId"]),
    ("rename_track", &["trackId", "name"]),
    ("set_track_color", &["trackId", "colorIndex"]),
    ("set_track_volume", &["trackId", "volume"]),
    ("set_track_pan", &["trackId", "pan"]),
    ("set_track_mute", &["trackId", "mute"]),
    ("set_track_solo", &["trackId", "solo"]),
    ("set_record_input", &["trackId", "source"]),
    ("set_track_input", &["trackId", "first", "width"]),
    ("set_input_channels", &["trackId", "channels"]),
    (
        "set_track_midi_input",
        &["trackId", "uid", "channel", "inputs"],
    ),
    ("set_track_monitor", &["trackId", "on"]),
    ("set_track_arm", &["trackId", "armed"]),
    ("set_send", &["trackId", "returnBus", "level"]),
    ("set_tempo", &["bpm"]),
    ("set_project_key", &["key"]),
    ("set_time_signature", &["numerator", "denominator"]),
    ("set_metronome", &["enabled"]),
    ("set_master_volume", &["volume"]),
    ("set_master_pan", &["pan"]),
    ("set_track_group", &["trackId", "groupId"]),
    ("set_group_link", &["trackId", "on"]),
    ("set_piano_fold", &["trackId", "on"]),
    ("set_loop", &["enabled", "startBeat", "endBeat"]),
    ("add_device", &["trackId", "kind"]),
    ("set_sampler_root", &["trackId", "rootNote"]),
    ("set_grain_root", &["trackId", "rootNote"]),
    (
        "set_device_params",
        &["device", "values", "part", "partIndex", "raw"],
    ),
    ("set_device_bypass", &["trackId", "deviceIndex", "bypassed"]),
    ("move_device", &["trackId", "fromIndex", "toIndex"]),
    (
        "move_device_to_track",
        &[
            "trackId",
            "chain",
            "index",
            "targetTrackId",
            "atIndex",
            "copy",
        ],
    ),
    (
        "set_midi_rack_chain_bypass",
        &["trackId", "midiIndex", "chain", "device", "bypassed"],
    ),
    (
        "set_midi_rack_chain_mix",
        &[
            "trackId",
            "midiIndex",
            "chain",
            "mute",
            "solo",
            "transpose",
            "velScale",
        ],
    ),
    (
        "set_midi_rack_chain_name",
        &["trackId", "midiIndex", "chain", "name"],
    ),
    (
        "set_midi_rack_chain_zone",
        &[
            "trackId",
            "midiIndex",
            "chain",
            "keyLo",
            "keyHi",
            "velLo",
            "velHi",
            "selLo",
            "selHi",
        ],
    ),
    ("set_midi_rack_mode", &["trackId", "midiIndex", "mode"]),
    (
        "set_midi_rack_output",
        &["trackId", "midiIndex", "merge", "thru"],
    ),
    ("set_midi_rack_selector", &["trackId", "midiIndex", "value"]),
    ("add_midi_rack_chain", &["trackId", "midiIndex", "name"]),
    (
        "duplicate_midi_rack_chain",
        &["trackId", "midiIndex", "chain"],
    ),
    (
        "move_midi_rack_chain_device",
        &["trackId", "midiIndex", "chain", "from", "to"],
    ),
    (
        "add_midi_rack_chain_device",
        &["trackId", "midiIndex", "chain", "kind"],
    ),
    ("add_midi_fx", &["trackId", "kind"]),
    ("set_midi_fx_bypass", &["trackId", "index", "bypassed"]),
    (
        "add_automation_lane",
        &["trackId", "target", "deviceIndex", "paramIndex", "ctl"],
    ),
    ("add_instrument_param_automation", &["trackId", "paramId"]),
    ("set_automation_points", &["trackId", "laneIndex", "points"]),
    ("reenable_automation", &["trackId", "laneIndex"]),
    ("set_sections", &["sections"]),
    ("move_section", &["index", "toBoundary"]),
    ("duplicate_section_with_content", &["index"]),
    ("add_midi_clip", &["trackId", "startBeat", "lengthBeats"]),
    ("add_notes", &["trackId", "clipIndex", "notes"]),
    ("set_launch_quant", &["beats"]),
    ("set_session_follow", &["on"]),
    (
        "set_scene",
        &[
            "scene",
            "name",
            "color",
            "tempo",
            "signature",
            "followNextAfterBeats",
        ],
    ),
    ("insert_scene", &["at"]),
    ("capture_scene", &["at"]),
    ("duplicate_scene", &["scene"]),
    ("move_scene", &["from", "to"]),
    ("set_session_record_length", &["beats"]),
    ("set_session_slot_stop_button", &["trackId", "scene", "on"]),
    (
        "set_session_slot_take_length",
        &["trackId", "scene", "mode", "bars", "beats"],
    ),
    (
        "set_session_slot_landing_rule",
        &["trackId", "scene", "action", "targetScene", "quantBeats"],
    ),
    (
        "set_clip_controller",
        &["trackId", "clipIndex", "ctl", "points"],
    ),
    (
        "add_session_midi_clip",
        &["trackId", "scene", "lengthBeats"],
    ),
    (
        "set_session_slot_length",
        &["trackId", "scene", "lengthBeats"],
    ),
    (
        "set_session_clip",
        &[
            "trackId",
            "scene",
            "name",
            "color",
            "launchMode",
            "quantBeats",
            "legato",
            "loop",
            "velocityAmount",
            "followA",
            "followB",
            "chanceA",
            "chanceB",
            "followBeats",
            "jumpScene",
            "followBypass",
        ],
    ),
    (
        "session_slot_to_arrangement",
        &["trackId", "scene", "startBeat"],
    ),
    (
        "arrangement_clip_to_session",
        &["trackId", "clipIndex", "scene"],
    ),
    ("consolidate_clips", &["trackIds", "startBeat", "endBeat"]),
    ("move_clip", &["trackId", "clipIndex", "newStartBeat"]),
    (
        "trim_clip",
        &["trackId", "clipIndex", "newStartBeat", "newLengthBeats"],
    ),
];

pub(crate) const DESTROY_OPERATIONS: &[(&str, &[&str])] = &[
    ("delete_midi_output_role", &["role"]),
    ("clear_rhythm_bank", &["trackId", "bank"]),
    ("clear_rhythm_voice", &["trackId", "voice"]),
    ("remove_rhythm_voice_fx", &["trackId", "voice", "index"]),
    ("remove_track", &["trackId"]),
    ("remove_device", &["trackId", "deviceIndex"]),
    (
        "remove_effect_rack_chain",
        &["trackId", "deviceIndex", "chain"],
    ),
    ("remove_automation_lane", &["trackId", "laneIndex"]),
    (
        "remove_effect_rack_mapping",
        &["trackId", "deviceIndex", "index"],
    ),
    (
        "remove_midi_rack_mapping",
        &["trackId", "midiIndex", "index"],
    ),
    ("remove_midi_rack_chain", &["trackId", "midiIndex", "chain"]),
    (
        "remove_midi_rack_chain_device",
        &["trackId", "midiIndex", "chain", "device"],
    ),
    ("remove_midi_fx", &["trackId", "index"]),
    ("remove_macro_mapping", &["trackId", "index"]),
    ("remove_rack_chain", &["trackId", "chain"]),
    ("remove_rack_chain_midi_fx", &["trackId", "chain", "index"]),
    ("set_clip_notes", &["trackId", "clipIndex", "notes"]),
    ("delete_section_with_content", &["index"]),
    ("clear_notes", &["trackId", "clipIndex"]),
    ("set_session_notes", &["trackId", "scene", "notes"]),
    ("clear_session_slot", &["trackId", "scene"]),
    (
        "copy_session_slot",
        &["srcTrackId", "srcScene", "dstTrackId", "dstScene", "move"],
    ),
    ("delete_scene", &["scene"]),
];

pub(crate) const READ_OPERATIONS: &[(&str, &[&str])] = &[
    ("list_versions", &[]),
    ("list_midi_output_roles", &[]),
    ("get_external_midi", &["trackId"]),
    ("get_midi_routes", &["source", "destination"]),
    ("get_device_sidechain", &["trackId", "deviceIndex"]),
    ("get_instrument_sidechain", &["trackId"]),
    ("list_sidechain_sources", &[]),
    ("get_rhythm", &["trackId", "bank"]),
    ("get_rhythm_macros", &["trackId"]),
    ("get_rhythm_voice_fx", &["trackId", "voice"]),
    ("get_twin_pattern", &["trackId", "pattern"]),
    ("get_sampler_info", &["trackId"]),
    ("get_grain_info", &["trackId"]),
    ("get_theme_catalogue", &[]),
    ("validate_theme", &["theme"]),
    ("list_dsp_library", &[]),
    ("check_dsp", &["source"]),
    ("list_patch_blocks", &["kind"]),
    ("list_skills", &["kind"]),
    ("get_skill", &["id", "file"]),
    (
        "search_skills",
        &[
            "query",
            "kind",
            "tag",
            "deviceKind",
            "pluginId",
            "genre",
            "limit",
            "deviceFamily",
        ],
    ),
    ("list_device_kinds", &[]),
    ("list_midi_fx_kinds", &[]),
    ("list_devices", &["trackId"]),
    ("describe_device", &["device", "group", "offset", "limit"]),
    ("get_device_state", &["device", "raw", "text", "options"]),
    ("list_midi_fx", &["trackId"]),
    ("get_effect_rack_macros", &["trackId", "deviceIndex"]),
    ("list_effect_rack_mappings", &["trackId", "deviceIndex"]),
    ("get_midi_rack_macros", &["trackId", "midiIndex"]),
    ("list_midi_rack_mappings", &["trackId", "midiIndex"]),
    ("get_macros", &["trackId"]),
    ("list_macro_mappings", &["trackId"]),
    ("list_rack_chain_midi_fx", &["trackId", "chain"]),
    ("get_rack", &["trackId", "nestedChain"]),
    ("get_effect_rack", &["trackId", "deviceIndex"]),
    ("get_midi_rack", &["trackId", "midiIndex"]),
    ("list_instrument_kinds", &[]),
    ("list_factory_presets", &[]),
    ("list_mosaic_presets", &[]),
    (
        "read_preset_state",
        &["trackId", "deviceIndex", "midiEffect"],
    ),
    ("list_drum_kits", &[]),
    ("get_overview", &[]),
    ("get_transport", &[]),
    ("list_sections", &[]),
    ("get_project_key", &[]),
    ("get_group_link", &["trackId"]),
    ("get_piano_fold", &["trackId"]),
    ("get_track_input", &["trackId"]),
    ("get_input_channels", &["trackId"]),
    ("get_track_midi_input", &["trackId"]),
    ("get_track_monitor", &["trackId"]),
    ("get_record_input", &["trackId"]),
    ("list_returns", &[]),
    ("get_send", &["trackId", "bus"]),
    ("get_clip_notes", &["trackId", "clipIndex"]),
    ("get_session_notes", &["trackId", "scene"]),
    ("get_session", &[]),
    ("get_session_selection", &[]),
    ("get_clip_controllers", &["trackId", "clipIndex"]),
    ("list_automation", &["trackId"]),
    ("get_automation_points", &["trackId", "laneIndex"]),
];

pub(crate) type Operation = (&'static str, &'static [&'static str]);

pub(crate) fn project_operations() -> impl Iterator<Item = &'static Operation> {
    EDIT_OPERATIONS
        .iter()
        .chain(DESTROY_OPERATIONS)
        .chain(READ_OPERATIONS)
        .chain(crate::theme::READ_OPERATIONS)
        .chain(crate::live::READ_OPERATIONS)
        .chain(crate::plugin_edits::OPERATIONS)
        .chain([&crate::factory_presets::APPLY_USER])
        .chain(crate::source_reads::READ_OPERATIONS)
}

pub(crate) fn operation_fields(operation: &str) -> Option<&'static [&'static str]> {
    project_operations()
        .find(|(name, _)| *name == operation)
        .map(|(_, fields)| *fields)
}

impl Edit {
    pub(crate) fn destructive_operation(&self) -> Option<&'static str> {
        Some(match self {
            Self::DeleteMidiOutputRole { .. } => "delete_midi_output_role",
            Self::DeleteSectionWithContent { .. } => "delete_section_with_content",
            Self::ClearNotes { .. } => "clear_notes",
            Self::Rhythm {
                edit: ndms_session::RhythmEdit::ClearBank { .. },
                ..
            } => "clear_rhythm_bank",
            Self::Rhythm {
                edit: ndms_session::RhythmEdit::ClearVoice { .. },
                ..
            } => "clear_rhythm_voice",
            Self::Rhythm {
                edit: ndms_session::RhythmEdit::RemoveVoiceFx { .. },
                ..
            } => "remove_rhythm_voice_fx",
            Self::SetClipNotes { .. } => "set_clip_notes",
            Self::SetSessionNotes { .. } => "set_session_notes",
            Self::ClearSessionSlot { .. } => "clear_session_slot",
            Self::CopySessionSlot { .. } => "copy_session_slot",
            Self::RemoveTrack { .. } => "remove_track",
            Self::MoveDeviceToTrack {
                chain: DeviceKind::Instrument,
                ..
            } => "move_device_to_track",
            Self::DeleteScene { .. } => "delete_scene",
            Self::RemoveDevice { .. } => "remove_device",
            Self::RemoveEffectRackMapping { .. } => "remove_effect_rack_mapping",
            Self::RemoveMidiRackMapping { .. } => "remove_midi_rack_mapping",
            Self::RemoveEffectRackChain { .. } => "remove_effect_rack_chain",
            Self::RemoveMidiRackChain { .. } => "remove_midi_rack_chain",
            Self::RemoveMidiRackChainDevice { .. } => "remove_midi_rack_chain_device",
            Self::RemoveMidiFx { .. } => "remove_midi_fx",
            Self::RemoveMacroMapping { .. } => "remove_macro_mapping",
            Self::RemoveRackChain { .. } => "remove_rack_chain",
            Self::RemoveRackChainMidiFx { .. } => "remove_rack_chain_midi_fx",
            Self::RemoveAutomationLane { .. } => "remove_automation_lane",
            _ => return None,
        })
    }

    /// What an event may change. Nota keeps these values in a journal and puts them back when the
    /// listener stops (EditJournal.cs 34-45). Arming, monitoring and the transport stay with the
    /// owner here.
    pub(crate) fn listener_edit(&self) -> bool {
        matches!(
            self,
            Self::SetTrackVolume { .. }
                | Self::SetTrackPan { .. }
                | Self::SetTrackMute { .. }
                | Self::SetTrackSolo { .. }
                | Self::SetSend { .. }
                | Self::SetTempo { .. }
                | Self::SetLoop { .. }
                | Self::SetTrackColor { .. }
                | Self::RenameTrack { .. }
                | Self::SetMasterVolume { .. }
                | Self::SetDeviceParams { .. }
                | Self::SetDeviceBypass { .. }
                | Self::SetMacro { .. }
        )
    }

    pub(crate) fn requires_change_tool(&self) -> bool {
        matches!(
            self,
            Self::CreateMultisample { .. }
                | Self::ImportSf2 { .. }
                | Self::ImportSfz { .. }
                | Self::LoadMosaicPreset { .. }
                | Self::ApplyUserPreset { .. }
                | Self::ApplyFactoryPreset { .. }
                | Self::ApplyFactoryPresetInPlace { .. }
                | Self::AddSamplerTrack(_)
                | Self::AddGrainTrack(_)
                | Self::LoadSamplerSample(_)
                | Self::LoadGrainSample(_)
                | Self::LoadDeviceFile { .. }
                | Self::LoadChainSample { .. }
                | Self::LoadRhythmVoiceSample { .. }
                | Self::AddMosaicZone { .. }
                | Self::AddDrumKitTrack { .. }
                | Self::AddRhythmKitTrack { .. }
                | Self::LoadDrumKit { .. }
                | Self::CreateMidiOutputRole { .. }
                | Self::RenameMidiOutputRole { .. }
                | Self::SetExternalMidiRole { .. }
                | Self::SetExternalMidi { .. }
                | Self::RebindMidiOutputRole { .. }
                | Self::SetDeviceSidechain { .. }
                | Self::SetInstrumentSidechain { .. }
                | Self::SetTrackInstrument { .. }
                | Self::AddPluginParamAutomation { .. }
                | Self::AddPluginEffect { .. }
                | Self::AddPluginInstrument { .. }
                | Self::SetTrackInstrumentPlugin { .. }
                | Self::Mosaic { .. }
                | Self::GroupDevices { .. }
                | Self::UngroupRack { .. }
                | Self::AddSessionMidiClip { .. }
                | Self::AddSessionAudioFile { .. }
                | Self::SetChainMix { .. }
                | Self::SetChainName { .. }
                | Self::SetChainTriggerNote { .. }
                | Self::SetChainZone { .. }
                | Self::SetRackGlide { .. }
                | Self::SetRackMono { .. }
                | Self::SetRackVolume { .. }
                | Self::SetEffectRackChainMix { .. }
                | Self::SetEffectRackChainSelect { .. }
                | Self::SetEffectRackDrywet { .. }
                | Self::SetEffectRackMode { .. }
                | Self::SetEffectRackMacro { .. }
                | Self::AddEffectRackMapping { .. }
                | Self::SetMidiRackMacro { .. }
                | Self::AddMidiRackMapping { .. }
                | Self::SetMidiRackMapping { .. }
                | Self::SetEffectRackVolume { .. }
                | Self::AddEffectRackChain { .. }
                | Self::DuplicateEffectRackChain { .. }
                | Self::RemoveEffectRackChain { .. }
                | Self::SetEffectRackChainInstrument { .. }
                | Self::SetMacro { .. }
                | Self::SetMacroName { .. }
                | Self::SetMacroCurve { .. }
                | Self::AddMacroMapping { .. }
                | Self::SetMappingRange { .. }
                | Self::AddRackChain { .. }
                | Self::DuplicateRackChain { .. }
                | Self::SetChainInstrument { .. }
                | Self::AddRackChainMidiFx { .. }
                | Self::MoveRackChainMidiFx { .. }
                | Self::SetRackChainMidiFxBypass { .. }
                | Self::SetPadChoke { .. }
                | Self::SetPadTune { .. }
                | Self::SetPadDecay { .. }
                | Self::SetKitSwing { .. }
                | Self::SetKitHumanize { .. }
                | Self::SetClipNotes { .. }
                | Self::ClearNotes { .. }
                | Self::SetSessionNotes { .. }
                | Self::SetSessionSlotLength { .. }
                | Self::SetSessionClip(_)
                | Self::SetScene(_)
                | Self::InsertScene { .. }
                | Self::CaptureScene { .. }
                | Self::DuplicateScene { .. }
                | Self::MoveScene { .. }
                | Self::DeleteScene { .. }
                | Self::SetLaunchQuant { .. }
                | Self::SetSessionFollow { .. }
                | Self::SetSessionRecordLength { .. }
                | Self::SetSessionSlotStopButton { .. }
                | Self::SetSessionSlotTakeLength { .. }
                | Self::SetSessionSlotLandingRule { .. }
                | Self::SessionSlotToArrangement { .. }
                | Self::ArrangementClipToSession { .. }
                | Self::ConsolidateClips { .. }
                | Self::SetProjectKey { .. }
                | Self::SetTimeSignature { .. }
                | Self::SetMetronome { .. }
                | Self::SetRecordInput { .. }
                | Self::SetTrackInput { .. }
                | Self::SetInputChannels { .. }
                | Self::SetTrackMidiInput { .. }
                | Self::SetTrackMonitor { .. }
                | Self::SetTrackArm { .. }
                | Self::SetMasterVolume { .. }
                | Self::SetMasterPan { .. }
                | Self::GroupTracks { .. }
                | Self::MoveTrack { .. }
                | Self::Ungroup { .. }
                | Self::SetTrackGroup { .. }
                | Self::SetPianoFold { .. }
                | Self::SetGroupLink { .. }
                | Self::Rhythm { .. }
                | Self::Twin { .. }
                | Self::SetSamplerRoot { .. }
                | Self::SetGrainRoot { .. }
                | Self::SetDeviceParams { .. }
                | Self::AddDevice { .. }
                | Self::SetDeviceBypass { .. }
                | Self::MoveDevice { .. }
                | Self::MoveDeviceToTrack { .. }
                | Self::SetMidiRackChainBypass { .. }
                | Self::SetMidiRackChainMix { .. }
                | Self::SetMidiRackChainName { .. }
                | Self::SetMidiRackChainZone { .. }
                | Self::SetMidiRackMode { .. }
                | Self::SetMidiRackOutput { .. }
                | Self::SetMidiRackSelector { .. }
                | Self::AddMidiRackChain { .. }
                | Self::DuplicateMidiRackChain { .. }
                | Self::MoveMidiRackChainDevice { .. }
                | Self::AddMidiRackChainDevice { .. }
                | Self::AddMidiFx { .. }
                | Self::SetMidiFxBypass { .. }
                | Self::AddAutomationLane { .. }
                | Self::AddInstrumentParamAutomation { .. }
                | Self::SetAutomationPoints { .. }
                | Self::ReenableAutomation { .. }
                | Self::SetSections { .. }
                | Self::MoveSection { .. }
                | Self::DuplicateSectionWithContent { .. }
                | Self::DeleteSectionWithContent { .. }
        )
    }

    pub(crate) fn automation_edit(
        &self,
    ) -> Result<Option<(u32, Option<BuiltinAutomationEdit>)>, &'static str> {
        use BuiltinAutomationEdit::*;
        Ok(Some(match self {
            Self::AddAutomationLane {
                track_id,
                target,
                device_index,
                param_index,
                ctl,
            } => (
                *track_id,
                AutomationLaneKey::named(target, *device_index, *param_index, ctl.as_deref())
                    .map_err(|_| "unknown automation target or controller")?
                    .map(|key| Add { key }),
            ),
            Self::AddInstrumentParamAutomation { track_id, param_id } => (
                *track_id,
                Some(AddInstrumentParameter {
                    id: param_id.clone(),
                }),
            ),
            Self::RemoveAutomationLane {
                track_id,
                lane_index,
            } => (*track_id, Some(Remove { index: *lane_index })),
            Self::SetAutomationPoints {
                track_id,
                lane_index,
                points,
            } => (
                *track_id,
                Some(Replace {
                    index: *lane_index,
                    points: points.clone(),
                }),
            ),
            _ => return Ok(None),
        }))
    }

    pub(crate) fn device_edit(&self) -> Option<(u32, BuiltinDeviceEdit)> {
        use DeviceKind::{Audio, Instrument, Midi};
        Some(match *self {
            Self::AddDevice { track_id, kind } => {
                (track_id, BuiltinDeviceEdit::Append { chain: Audio, kind })
            }
            Self::RemoveDevice {
                track_id,
                device_index,
            } => (
                track_id,
                BuiltinDeviceEdit::Remove {
                    chain: Audio,
                    index: device_index,
                },
            ),
            Self::SetDeviceBypass {
                track_id,
                device_index,
                bypassed,
            } => {
                let (chain, index) = if device_index == -1 {
                    (Instrument, 0)
                } else {
                    (Audio, usize::try_from(device_index).unwrap_or(usize::MAX))
                };
                (
                    track_id,
                    BuiltinDeviceEdit::SetBypass {
                        chain,
                        index,
                        bypassed,
                    },
                )
            }
            Self::MoveDevice {
                track_id,
                from_index,
                to_index,
            } => (
                track_id,
                BuiltinDeviceEdit::MoveAudio {
                    from: from_index,
                    to: to_index,
                },
            ),
            Self::AddMidiFx { track_id, kind } => {
                (track_id, BuiltinDeviceEdit::Append { chain: Midi, kind })
            }
            Self::RemoveMidiFx { track_id, index } => {
                (track_id, BuiltinDeviceEdit::Remove { chain: Midi, index })
            }
            Self::SetMidiFxBypass {
                track_id,
                index,
                bypassed,
            } => (
                track_id,
                BuiltinDeviceEdit::SetBypass {
                    chain: Midi,
                    index,
                    bypassed,
                },
            ),
            _ => return None,
        })
    }

    pub(crate) fn new_track(&self) -> Option<(TrackKind, &'static str)> {
        Some(match self {
            Self::AddAudioTrack {} => (TrackKind::Audio, ""),
            Self::AddInstrumentTrack { .. } => (TrackKind::Instrument, ""),
            Self::AddReturnTrack {} => (TrackKind::Return, ""),
            Self::AddGroupTrack {} => (TrackKind::Group, ""),
            _ => return None,
        })
    }

    pub fn command(self, ids: &[(u32, TrackId)]) -> Result<Command, ScriptError> {
        let track = |id| {
            ids.iter()
                .find(|(public_id, _)| *public_id == id)
                .map(|(_, track)| *track)
                .ok_or(ScriptError::Input("unknown trackId"))
        };
        if let Some((track_id, action)) = self.device_edit() {
            return Ok(Command::EditBuiltinDevice {
                track: track(track_id)?,
                action,
            });
        }
        Ok(match self {
            Self::CreateMidiOutputRole { .. }
            | Self::RenameMidiOutputRole { .. }
            | Self::DeleteMidiOutputRole { .. } => unreachable!("handled MIDI output role edit"),
            Self::RebindMidiOutputRole { .. }
            | Self::SetExternalMidi { .. }
            | Self::SetExternalMidiRole { .. } => {
                unreachable!("handled External MIDI role assignment")
            }
            Self::AddSamplerTrack(_)
            | Self::AddGrainTrack(_)
            | Self::LoadSamplerSample(_)
            | Self::LoadGrainSample(_)
            | Self::LoadDeviceFile { .. }
            | Self::LoadChainSample { .. }
            | Self::LoadRhythmVoiceSample { .. }
            | Self::AddMosaicZone { .. }
            | Self::AddSessionAudioFile { .. } => unreachable!("handled sample assignment"),
            Self::AddDrumKitTrack { .. }
            | Self::AddRhythmKitTrack { .. }
            | Self::LoadDrumKit { .. } => {
                unreachable!("handled factory kit edit")
            }
            Self::SetTrackInstrument { .. } => unreachable!("handled track instrument edit"),
            Self::AddPluginParamAutomation { .. } => unreachable!("handled hosted automation"),
            Self::AddPluginEffect { .. }
            | Self::AddPluginInstrument { .. }
            | Self::SetTrackInstrumentPlugin { .. } => unreachable!("handled catalog plug-in edit"),
            Self::CreateMultisample { .. }
            | Self::ImportSf2 { .. }
            | Self::ImportSfz { .. }
            | Self::LoadMosaicPreset { .. } => {
                unreachable!("handled factory Mosaic preset")
            }
            Self::ApplyUserPreset { .. }
            | Self::ApplyFactoryPreset { .. }
            | Self::ApplyFactoryPresetInPlace { .. } => {
                unreachable!("handled factory preset edit")
            }
            Self::GroupDevices { .. } | Self::UngroupRack { .. } => {
                return Err(ScriptError::Input("rack grouping requires a staged layout"));
            }
            Self::SetDeviceSidechain { .. } | Self::SetInstrumentSidechain { .. } => {
                unreachable!("handled sidechain edit")
            }
            Self::ReenableAutomation {
                track_id,
                lane_index,
            } => Command::ReenableBuiltinAutomation {
                track: (track_id != 0).then(|| track(track_id)).transpose()?,
                index: lane_index.and_then(|index| usize::try_from(index).ok()),
            },
            Self::AddAutomationLane { .. }
            | Self::AddInstrumentParamAutomation { .. }
            | Self::RemoveAutomationLane { .. }
            | Self::SetAutomationPoints { .. } => unreachable!("handled automation edit"),
            Self::Mosaic { track_id, edit } => Command::EditMosaic {
                track: track(track_id)?,
                edit,
            },
            Self::Rhythm { track_id, edit } => Command::EditRhythm {
                track: track(track_id)?,
                edit,
            },
            Self::Twin { track_id, edit } => Command::EditTwin {
                track: track(track_id)?,
                edit,
            },
            Self::SetSamplerRoot { .. } | Self::SetGrainRoot { .. } => {
                unreachable!("handled sample root edit")
            }
            Self::SetDeviceParams { device, raw } => Command::SetBuiltinDeviceParameters {
                track: track(device.track)?,
                chain: device.chain,
                device_index: device.index,
                values: serde_json::from_value(raw)?,
            },
            Self::AddDevice { .. }
            | Self::RemoveDevice { .. }
            | Self::SetDeviceBypass { .. }
            | Self::MoveDevice { .. }
            | Self::AddMidiFx { .. }
            | Self::RemoveMidiFx { .. }
            | Self::SetMidiFxBypass { .. } => unreachable!("handled device edit"),
            Self::MoveDeviceToTrack { .. } => unreachable!("handled device transfer"),
            Self::SetRecordInput { .. }
            | Self::SetTrackInput { .. }
            | Self::SetInputChannels { .. }
            | Self::SetTrackMidiInput { .. }
            | Self::SetTrackMonitor { .. }
            | Self::SetTrackArm { .. } => unreachable!("handled track input edit"),
            Self::MoveTrack { .. } | Self::RemoveTrack { .. } | Self::Ungroup { .. } => {
                unreachable!("handled track order edit")
            }
            Self::AddAudioTrack {}
            | Self::AddInstrumentTrack { .. }
            | Self::AddReturnTrack {}
            | Self::AddGroupTrack {}
            | Self::GroupTracks { .. } => {
                return Err(ScriptError::Input(
                    "track creation requires a reserved identity",
                ));
            }
            Self::SetChainMix { .. }
            | Self::SetChainName { .. }
            | Self::SetChainTriggerNote { .. }
            | Self::SetChainZone { .. }
            | Self::SetRackGlide { .. }
            | Self::SetRackMono { .. }
            | Self::SetRackVolume { .. }
            | Self::SetPadChoke { .. }
            | Self::SetMacro { .. }
            | Self::SetMacroName { .. }
            | Self::SetMacroCurve { .. }
            | Self::AddMacroMapping { .. }
            | Self::RemoveMacroMapping { .. }
            | Self::SetMappingRange { .. }
            | Self::AddRackChain { .. }
            | Self::DuplicateRackChain { .. }
            | Self::SetChainInstrument { .. }
            | Self::AddRackChainMidiFx { .. }
            | Self::MoveRackChainMidiFx { .. }
            | Self::SetRackChainMidiFxBypass { .. }
            | Self::RemoveRackChain { .. }
            | Self::RemoveRackChainMidiFx { .. }
            | Self::SetPadTune { .. }
            | Self::SetPadDecay { .. }
            | Self::SetKitSwing { .. }
            | Self::SetKitHumanize { .. } => unreachable!("handled track rack edit"),
            Self::SetEffectRackMacro { .. }
            | Self::AddEffectRackMapping { .. }
            | Self::RemoveEffectRackMapping { .. }
            | Self::SetMidiRackMacro { .. }
            | Self::AddMidiRackMapping { .. }
            | Self::RemoveMidiRackMapping { .. }
            | Self::SetMidiRackMapping { .. } => unreachable!("handled insert macro edit"),
            Self::SetEffectRackChainMix { .. }
            | Self::SetEffectRackChainSelect { .. }
            | Self::SetEffectRackDrywet { .. }
            | Self::SetEffectRackMode { .. }
            | Self::SetEffectRackVolume { .. }
            | Self::AddEffectRackChain { .. }
            | Self::DuplicateEffectRackChain { .. }
            | Self::RemoveEffectRackChain { .. }
            | Self::SetEffectRackChainInstrument { .. } => unreachable!("handled effect rack edit"),
            Self::SetMidiRackChainBypass { .. }
            | Self::SetMidiRackChainMix { .. }
            | Self::SetMidiRackChainName { .. }
            | Self::SetMidiRackChainZone { .. }
            | Self::SetMidiRackMode { .. }
            | Self::SetMidiRackOutput { .. }
            | Self::SetMidiRackSelector { .. }
            | Self::AddMidiRackChain { .. }
            | Self::DuplicateMidiRackChain { .. }
            | Self::RemoveMidiRackChain { .. }
            | Self::AddMidiRackChainDevice { .. }
            | Self::MoveMidiRackChainDevice { .. }
            | Self::RemoveMidiRackChainDevice { .. } => unreachable!("handled MIDI rack edit"),
            Self::RenameTrack { track_id, name } => Command::RenameTrack {
                track: track(track_id)?,
                name,
            },
            Self::SetTrackColor {
                track_id,
                color_index,
            } => Command::SetTrackColor {
                track: track(track_id)?,
                color_index,
            },
            Self::SetTrackVolume { track_id, volume } => {
                if !(0. ..=1.).contains(&volume) {
                    return Err(ScriptError::Input("volume must be between 0 and 1"));
                }
                Command::SetVolume {
                    track: track(track_id)?,
                    value: volume,
                }
            }
            Self::SetTrackPan { track_id, pan } => Command::SetPan {
                track: track(track_id)?,
                value: pan,
            },
            Self::SetTrackMute { track_id, mute } => Command::SetMute {
                track: track(track_id)?,
                value: mute,
            },
            Self::SetTrackSolo { track_id, solo } => Command::SetSolo {
                track: track(track_id)?,
                value: solo,
            },
            Self::SetSend {
                track_id,
                return_bus,
                level,
            } => Command::SetSend {
                track: track(track_id)?,
                bus: return_bus,
                value: level.clamp(0., 1.),
            },
            Self::SetTempo { bpm } => Command::SetTempo { bpm },
            Self::SetProjectKey { key } => Command::SetProjectKey { key },
            Self::SetTimeSignature {
                numerator,
                denominator,
            } => Command::SetTimeSignature {
                numerator,
                denominator,
            },
            Self::SetMetronome { enabled } => Command::SetMetronome { enabled },
            Self::SetMasterVolume { volume } => {
                if !(0.0..=1.0).contains(&volume) {
                    return Err(ScriptError::Input("volume must be between 0 and 1"));
                }
                Command::SetMasterVolume { volume }
            }
            Self::SetMasterPan { pan } => Command::SetMasterPan { pan },
            Self::SetTrackGroup { track_id, group_id } => Command::SetTrackGroup {
                track: track(track_id)?,
                group: match group_id {
                    -1 => None,
                    id => Some(track(
                        u32::try_from(id).map_err(|_| ScriptError::Input("invalid groupId"))?,
                    )?),
                },
            },
            Self::SetGroupLink { track_id, on } => Command::SetGroupLink {
                track: track(track_id)?,
                on,
            },
            Self::SetPianoFold { track_id, on } => Command::SetPianoFold {
                track: track(track_id)?,
                on,
            },
            Self::SetLoop {
                enabled,
                start_beat,
                end_beat,
            } => {
                let (start_beat, end_beat) = loop_range(start_beat, end_beat);
                Command::SetLoop {
                    enabled,
                    start_beat,
                    end_beat,
                }
            }
            Self::SetSections { sections } => Command::SetSections {
                sections: sections.into_iter().map(Into::into).collect(),
            },
            Self::MoveSection { index, to_boundary } => {
                Command::MoveSectionWithContent { index, to_boundary }
            }
            Self::DuplicateSectionWithContent { index } => {
                Command::DuplicateSectionWithContent { index }
            }
            Self::DeleteSectionWithContent { index } => Command::DeleteSectionWithContent { index },
            Self::AddMidiClip {
                track_id,
                start_beat,
                length_beats,
            } => Command::CreateMidiClip {
                track: track(track_id)?,
                start_beat: start_beat.max(0.),
                length_beats: length_beats.max(0.25),
            },
            Self::AddNotes {
                track_id,
                clip_index,
                notes,
            } => Command::AppendMidiNotes {
                track: track(track_id)?,
                index: clip_index,
                notes,
            },
            Self::SetClipNotes {
                track_id,
                clip_index,
                notes,
            } => Command::ReplaceMidiNotes {
                track: track(track_id)?,
                index: clip_index,
                notes,
            },
            Self::ClearNotes {
                track_id,
                clip_index,
            } => Command::ReplaceMidiNotes {
                track: track(track_id)?,
                index: clip_index,
                notes: Vec::new(),
            },
            Self::SetSessionNotes {
                track_id,
                scene,
                notes,
            } => Command::ReplaceSessionNotes {
                track: track(track_id)?,
                scene,
                notes,
            },
            Self::AddSessionMidiClip {
                track_id,
                scene,
                length_beats,
            } => Command::CreateSessionMidiClip {
                track: track(track_id)?,
                scene,
                length_beats: length_beats.max(0.25),
            },
            Self::ClearSessionSlot { track_id, scene } => Command::ClearSessionSlot {
                track: track(track_id)?,
                scene,
            },
            Self::CopySessionSlot {
                src_track_id,
                src_scene,
                dst_track_id,
                dst_scene,
                move_slot,
            } => Command::CopySessionSlot {
                source_track: track(src_track_id)?,
                source_scene: src_scene,
                track: track(dst_track_id)?,
                scene: dst_scene,
                move_slot,
            },
            Self::SetSessionSlotLength {
                track_id,
                scene,
                length_beats,
            } => Command::SetSessionSlotLength {
                track: track(track_id)?,
                scene,
                length_beats: length_beats.max(0.25),
            },
            Self::SetScene(edit) => Command::SetSessionScene {
                scene: edit.scene,
                settings: edit.settings()?,
            },
            Self::InsertScene { at } => Command::InsertSessionScene {
                scene: scene_index(at)?,
            },
            Self::CaptureScene { .. } => {
                return Err(ScriptError::Input(
                    "capture needs the current Session snapshot",
                ));
            }
            Self::DuplicateScene { scene } => Command::DuplicateSessionScene {
                scene: scene_index(scene)?,
            },
            Self::MoveScene { from, to } => Command::MoveSessionScene {
                from: scene_index(from)?,
                to: scene_index(to)?,
            },
            Self::DeleteScene { scene } => Command::DeleteSessionScene {
                scene: scene_index(scene)?,
            },
            Self::SetSessionClip(edit) => Command::SetSessionSlot {
                track: track(edit.track_id)?,
                scene: edit.scene,
                settings: edit.settings()?,
            },
            Self::SetLaunchQuant { beats } => Command::SetSessionLaunchQuant {
                beats: beats.max(0.),
            },
            Self::SetSessionFollow { on } => Command::SetSessionFollowEnabled { enabled: on },
            Self::SetSessionRecordLength { beats } => Command::SetSessionRecordLength {
                beats: beats.max(0.),
            },
            Self::SetSessionSlotStopButton {
                track_id,
                scene,
                on,
            } => Command::SetSessionSlotStopButton {
                track: track(track_id)?,
                scene,
                enabled: on,
            },
            Self::SetSessionSlotTakeLength {
                track_id,
                scene,
                mode,
                bars,
                beats,
            } => Command::SetSessionSlotTakeLength {
                track: track(track_id)?,
                scene,
                length: session_take_length(&mode, bars, beats)?,
            },
            Self::SetSessionSlotLandingRule {
                track_id,
                scene,
                action,
                target_scene,
                quant_beats,
            } => Command::SetSessionSlotLandingRule {
                track: track(track_id)?,
                scene,
                rule: session_landing_rule(&action, target_scene, quant_beats)?,
            },
            Self::ArrangementClipToSession { .. } => {
                unreachable!("arrangement clip copy uses the staged length")
            }
            Self::SessionSlotToArrangement {
                track_id,
                scene,
                start_beat,
            } => Command::SessionSlotToArrangement {
                track: track(track_id)?,
                scene: usize::try_from(scene).map_err(|_| ScriptError::Input("invalid scene"))?,
                start_beat: start_beat.max(0.),
            },
            Self::ConsolidateClips {
                track_ids,
                start_beat,
                end_beat,
            } => Command::ConsolidateClips {
                // An id that names no track is skipped, as it was while the script ran.
                tracks: track_ids
                    .into_iter()
                    .filter_map(|id| track(id).ok())
                    .collect(),
                start_beat: start_beat.max(0.),
                end_beat,
                // The owner knows the device's rate, and only audio tracks need it.
                sample_rate: 48_000,
            },
            Self::SetClipController {
                track_id,
                clip_index,
                ctl,
                points,
            } => {
                let (controller, points) =
                    replacement(&ctl, &points).map_err(ScriptError::Input)?;
                Command::ReplaceMidiControllerCurve {
                    track: track(track_id)?,
                    index: clip_index,
                    controller,
                    points: points
                        .into_iter()
                        .map(|point| (point.beat, f64::from(point.value)))
                        .collect(),
                }
            }
            Self::MoveClip {
                track_id,
                clip_index,
                new_start_beat,
            } => Command::MoveArrangementClip {
                track: track(track_id)?,
                index: clip_index,
                start_beat: new_start_beat.max(0.),
            },
            Self::TrimClip {
                track_id,
                clip_index,
                new_start_beat,
                new_length_beats,
            } => Command::SetArrangementClipPlacement {
                track: track(track_id)?,
                index: clip_index,
                start_beat: new_start_beat.max(0.),
                length_beats: new_length_beats.max(0.25),
            },
        })
    }
}

fn project_key<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<ndms_project::ProjectKey>, D::Error> {
    let text = Option::<String>::deserialize(d)?;
    text.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            ndms_project::ProjectKey::parse(s)
                .ok_or_else(|| serde::de::Error::custom("invalid project key"))
        })
        .transpose()
}

fn default_landing_quant() -> f64 {
    -1.
}

fn default_slot_length() -> f64 {
    4.
}

pub(crate) fn loop_range(start: f64, end: f64) -> (f64, f64) {
    let start = start.max(0.);
    (start, end.max(start))
}

fn note_arguments<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<SessionNote>, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct NoteInput {
        pitch: u8,
        start: f64,
        length: f64,
        velocity: f64,
        #[serde(default)]
        articulation: i32,
    }

    Ok(Vec::<NoteInput>::deserialize(deserializer)?
        .into_iter()
        .map(|note| SessionNote {
            pitch: note.pitch,
            start: note.start,
            length: note.length,
            velocity: note.velocity.clamp(0., 1.),
            articulation: note.articulation.max(0) as u32,
        })
        .collect())
}
