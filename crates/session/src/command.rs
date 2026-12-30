// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::{PreparedAudio, ProjectKey};
use serde::{Deserialize, Serialize};

use crate::prepared_sample::{InstrumentSample, PreparedDeviceSample};
use crate::{SessionScenePatch, SessionSlotPatch};

use crate::{
    ClipId, ClipSnapshot, CvEdit, CvLinkIdentity, CvOwner, DeviceId, NoteId, ScriptAsset, Section,
    TrackId, TrackReservation,
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    Audio,
    Instrument,
    Return,
    Group,
}

impl TrackKind {
    pub const DEFAULT_INSTRUMENT_NAME: &str = "Instrument";

    pub(crate) fn code(self) -> u8 {
        match self {
            Self::Audio => 0,
            Self::Instrument => 1,
            Self::Return => 2,
            Self::Group => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipKind {
    Midi,
    Audio,
}

impl ClipKind {
    pub(crate) fn field(self) -> &'static str {
        match self {
            Self::Midi => "midiClips",
            Self::Audio => "audioClips",
        }
    }

    pub(crate) fn track_kind(self) -> TrackKind {
        match self {
            Self::Midi => TrackKind::Instrument,
            Self::Audio => TrackKind::Audio,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpressionDimension {
    Bend,
    Pressure,
    Slide,
}

impl ExpressionDimension {
    pub(crate) fn field(self) -> &'static str {
        match self {
            Self::Bend => "bend",
            Self::Pressure => "pressure",
            Self::Slide => "slide",
        }
    }

    pub(crate) fn range(self) -> (f64, f64) {
        match self {
            Self::Bend => (-96., 96.),
            Self::Pressure | Self::Slide => (0., 1.),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ClipLoop {
    pub begin: f64,
    pub end: f64,
    pub offset: f64,
    pub duration: Option<f64>,
}

/// ADSR stage durations in clip-local beats, normalized sustain and signed stage curves.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClipAdsr {
    pub attack: f64,
    pub decay: f64,
    pub sustain: f64,
    pub release: f64,
    pub attack_curve: f64,
    pub decay_curve: f64,
    pub release_curve: f64,
}

impl Default for ClipAdsr {
    fn default() -> Self {
        Self {
            attack: 0.0,
            decay: 0.0,
            sustain: 1.0,
            release: 0.0,
            attack_curve: 0.0,
            decay_curve: 0.0,
            release_curve: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[repr(u8)]
#[serde(rename_all = "snake_case")]
pub enum ClipWarpMode {
    Beats = 0,
    Tones = 1,
    Texture = 2,
    Complex = 3,
    ComplexPro = 4,
    RePitch = 5,
}

impl ClipWarpMode {
    pub const ALL: [Self; 6] = [
        Self::Beats,
        Self::Tones,
        Self::Texture,
        Self::Complex,
        Self::ComplexPro,
        Self::RePitch,
    ];
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClipEnvelopeLane {
    Volume,
    /// An audio clip only.
    Pan,
    /// A MIDI clip only. It scales the velocity of the notes.
    Velocity,
}

impl ClipEnvelopeLane {
    pub fn field(self) -> &'static str {
        match self {
            Self::Volume => "volumeEnvelope",
            Self::Pan => "panEnvelope",
            Self::Velocity => "velocityEnvelope",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct ClipEnvelopePoint {
    pub beat: f64,
    pub value: f64,
    pub curve: f64,
}

impl ClipEnvelopePoint {
    /// Match each occurrence at most once, in source order. The same rule keeps
    /// selections and saved row extensions attached when equal points coincide.
    pub fn match_occurrences<T>(
        points: &[Self],
        previous: impl IntoIterator<Item = (Self, T)>,
    ) -> impl Iterator<Item = Option<T>> {
        use std::collections::{HashMap, VecDeque};
        // Preserve numeric equality for signed zero. Envelope values are finite.
        let key =
            |p: Self| [p.beat, p.value, p.curve].map(|v| if v == 0.0 { 0 } else { v.to_bits() });
        let mut available = HashMap::<_, VecDeque<T>>::new();
        for (point, item) in previous {
            available.entry(key(point)).or_default().push_back(item);
        }
        points
            .iter()
            .map(move |&p| available.get_mut(&key(p))?.pop_front())
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ClipWarp {
    pub beats: f64,
    pub markers: Vec<WarpMarker>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WarpMarker {
    pub beat: f64,
    pub source_frame: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TrackOutput {
    Default,
    Disconnected,
    Master,
    Track { track: TrackId },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RecordInput {
    Hardware {
        first: u16,
        width: u8,
    },
    SavedHardware,
    /// Pick the device channels for later. The track keeps the source it records now.
    SavedChannels {
        first: u16,
        width: u8,
    },
    Master,
    Track {
        track: TrackId,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    Audio,
    Midi,
    Instrument,
}

impl DeviceKind {
    pub fn supports_builtin_effect(self, kind: i32) -> bool {
        match self {
            Self::Audio => {
                kind == 5 || u32::try_from(kind).is_ok_and(ndms_effects::builtin_is_supported)
            }
            Self::Midi => {
                kind == 6
                    || usize::try_from(kind)
                        .is_ok_and(|kind| kind < ndms_midi_effects::MidiEffectKind::ALL.len())
            }
            Self::Instrument => false,
        }
    }

    pub fn accepts_processor_command(kind: u32, id: u32, index: i32, value: f32) -> bool {
        let action = ndms_effects::DeviceAction { id, index, value };
        ndms_effects::accepts_builtin_action(kind, action)
            && ndms_effects::accepts_live_action(kind, action)
    }

    pub fn builtin_sidechain(kind: i32) -> bool {
        u32::try_from(kind)
            .ok()
            .and_then(ndms_effects::builtin_accepts_sidechain)
            .unwrap_or(false)
    }

    pub fn builtin_sidechain_part(kind: i32, parameter: impl Fn(usize) -> Option<f32>) -> bool {
        Self::builtin_sidechain(kind)
            && ndms_effects::builtin_midi_key_mode(kind as u32, parameter).is_none()
    }

    pub fn builtin_sidechain_tap_pre(kind: i32) -> bool {
        ndms_effects::builtin_default_sidechain_tap_pre(kind)
    }

    pub fn supports_builtin_instrument(kind: u32) -> bool {
        matches!(kind, 3 | 4 | 19) || i32::try_from(kind).is_ok_and(Self::is_instrument_leaf)
    }

    pub fn is_instrument_leaf(kind: i32) -> bool {
        ndms_instruments::REGISTRATIONS
            .iter()
            .any(|entry| entry.kind == kind)
    }
}

/// An ordered edit addressed by its position in the current built-in device chain.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum BuiltinDeviceEdit {
    Append {
        chain: DeviceKind,
        kind: i32,
    },
    Remove {
        chain: DeviceKind,
        index: usize,
    },
    MoveAudio {
        from: usize,
        to: usize,
    },
    SetBypass {
        chain: DeviceKind,
        index: usize,
        bypassed: bool,
    },
}

impl BuiltinDeviceEdit {
    pub fn chain(self) -> DeviceKind {
        match self {
            Self::Append { chain, .. }
            | Self::Remove { chain, .. }
            | Self::SetBypass { chain, .. } => chain,
            Self::MoveAudio { .. } => DeviceKind::Audio,
        }
    }

    pub fn index(self) -> Option<usize> {
        match self {
            Self::Append { .. } => None,
            Self::Remove { index, .. } | Self::SetBypass { index, .. } => Some(index),
            Self::MoveAudio { from, .. } => Some(from),
        }
    }
}

/// Note-relative replacement curves for a version-five LILT take.
#[derive(Clone, Debug, PartialEq)]
pub struct NoteLiltEdit {
    pub note: NoteId,
    pub fields: [f64; 18],
    /// Vibrato, attack, release, and drift. A missing curve keeps that layer.
    pub layers: [Option<Vec<[f64; 2]>>; 4],
}

/// A piano-roll copy retains the complete source note, including private extensions
/// that can differ between linked clips. Only the destination geometry is editable.
#[derive(Clone, Debug, PartialEq)]
pub struct NoteSnapshot {
    pub start: f64,
    pub length: f64,
    pub pitch: u8,
    pub(crate) generation: u64,
    pub(crate) originals: std::sync::Arc<[(ClipId, serde_json::Value)]>,
}

/// Authored properties of a Session MIDI note.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SessionNote {
    pub pitch: u8,
    pub start: f64,
    pub length: f64,
    pub velocity: f64,
    pub articulation: u32,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AutomationPoint {
    pub value: f64,
    pub curve: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "owner",
    content = "device",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum HostedEffect {
    Track(DeviceId),
    Master(usize),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AutomationTarget {
    Volume {
        track: TrackId,
    },
    Pan {
        track: TrackId,
    },
    Send {
        track: TrackId,
        bus: u8,
    },
    Device {
        device: DeviceId,
        param: usize,
    },
    RackMidi {
        rack: DeviceId,
        chain: usize,
        slot: usize,
        param: usize,
    },
    /// A built-in effect in a chain of a track's or the master's own rack.
    RackAudio {
        rack: DeviceId,
        chain: usize,
        slot: usize,
        param: usize,
    },
    MasterVolume,
    MasterPan,
    MasterDevice {
        index: usize,
        param: usize,
    },
    #[serde(skip)]
    RackCustom {
        rack: DeviceId,
        control: crate::RackCustomParameter,
    },
    /// A local lane bound to the session identity of an installed plug-in.
    #[serde(skip)]
    HostedDevice {
        device: DeviceId,
        plugin: crate::PluginId,
        parameter: u32,
    },
    HostedEffect {
        effect: HostedEffect,
        plugin: crate::PluginId,
        parameter: u32,
    },
    MidiController {
        track: TrackId,
        controller: u16,
    },
    Tempo,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SampleInstrumentKind {
    Sampler,
    Grain,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    #[serde(skip)]
    CreateReservedFactoryKitTrack {
        reservation: crate::TrackReservation,
        rhythm: bool,
        kit: crate::PreparedFactoryKit,
    },
    #[serde(skip)]
    LoadFactoryKit {
        track: TrackId,
        kit: crate::PreparedFactoryKit,
    },
    #[serde(skip)]
    CreateReservedSampleTrack {
        reservation: TrackReservation,
        sample: InstrumentSample,
    },
    #[serde(skip)]
    LoadInstrumentSample {
        track: TrackId,
        sample: InstrumentSample,
    },
    #[serde(skip)]
    LoadChamberSample {
        track: TrackId,
        index: usize,
        sample: PreparedDeviceSample,
    },
    #[serde(skip)]
    LoadChainSample {
        track: TrackId,
        chain: usize,
        sample: PreparedDeviceSample,
    },
    #[serde(skip)]
    LoadRhythmVoiceSample {
        track: TrackId,
        voice: u8,
        sample: PreparedDeviceSample,
    },
    #[serde(skip)]
    AddMosaicZone {
        track: TrackId,
        changes: crate::MosaicZoneEdit,
        sample: PreparedDeviceSample,
    },
    #[serde(skip)]
    EditAuroraWavetable {
        device: DeviceId,
        osc: usize,
        edit: ndms_instruments::aurora_authoring::TableEdit,
    },
    #[serde(skip)]
    EditPatternRows {
        track: TrackId,
        edit: crate::PatternRowEdit,
    },
    #[serde(skip)]
    LoadFactoryMosaicPreset {
        track: TrackId,
        chain: Option<usize>,
        preset: crate::PreparedFactoryMosaicPreset,
    },
    #[serde(skip)]
    EditMosaic {
        track: TrackId,
        edit: crate::MosaicEdit,
    },
    EditTwin {
        track: TrackId,
        edit: crate::twin::TwinEdit,
    },
    SetVolume {
        track: TrackId,
        value: f64,
    },
    SetPan {
        track: TrackId,
        value: f64,
    },
    SetMute {
        track: TrackId,
        value: bool,
    },
    SetSolo {
        track: TrackId,
        value: bool,
    },
    SetTempo {
        bpm: f64,
    },
    #[serde(skip)]
    MapTempoBoundary {
        beat: f64,
        seconds: f64,
        sample_rate: u32,
    },
    SetProjectKey {
        key: Option<ProjectKey>,
    },
    SetTimeSignature {
        numerator: u8,
        denominator: u8,
    },
    /// Add or edit a meter marker at a zero-based bar.
    SetMeterMarker {
        from_bar: Option<u32>,
        bar: u32,
        numerator: u32,
        denominator: u32,
    },
    DeleteMeterMarker {
        bar: u32,
    },
    SetLoop {
        enabled: bool,
        start_beat: f64,
        end_beat: f64,
    },
    #[serde(skip)]
    SetAutomationLock {
        enabled: bool,
    },
    SetMetronome {
        enabled: bool,
    },
    SetClickPattern {
        bar: u32,
        count: u8,
        accents: u64,
    },
    SetMasterVolume {
        volume: f64,
    },
    SetMasterPan {
        pan: f64,
    },
    SetPanLaw {
        stereo: bool,
    },
    SetSections {
        sections: Vec<Section>,
    },
    #[serde(skip)]
    UpdateSectionMarker {
        index: usize,
        section: Section,
    },
    #[serde(skip)]
    DeleteSectionMarker {
        index: usize,
    },
    #[serde(skip)]
    DuplicateEmptySection {
        index: usize,
    },
    SetGridAccents {
        bar: u32,
        count: u8,
        accents: u32,
    },
    /// The destination is an insertion boundary in the pre-edit section list.
    MoveSectionWithContent {
        index: usize,
        to_boundary: usize,
    },
    DuplicateSectionWithContent {
        index: usize,
    },
    DeleteSectionWithContent {
        index: usize,
    },
    InsertArrangementTime {
        at_beat: f64,
        length_beats: f64,
        duplicate: bool,
    },
    SetTrackColor {
        track: TrackId,
        color_index: i32,
    },
    SetTrackArticulationMap {
        track: TrackId,
        map: Option<serde_json::Value>,
    },
    SetTrackMidiOffset {
        track: TrackId,
        milliseconds: f64,
    },
    SetPianoFold {
        track: TrackId,
        on: bool,
    },
    SetGroupLink {
        track: TrackId,
        on: bool,
    },
    RenameTrack {
        track: TrackId,
        name: String,
    },
    #[serde(skip)]
    ResetTrackName {
        track: TrackId,
    },
    CreateTrack {
        kind: TrackKind,
        name: String,
    },
    /// Local authoring only. Reserved identities cannot cross the command wire format.
    #[serde(skip)]
    CreateReservedTrack {
        reservation: TrackReservation,
        kind: TrackKind,
        name: String,
    },
    /// An instrument track whose slot waits for an instrument.
    #[serde(skip)]
    CreateReservedEmptyInstrumentTrack {
        reservation: TrackReservation,
    },
    #[serde(skip)]
    CreateReservedInstrumentTrack {
        reservation: TrackReservation,
        kind: u32,
    },
    /// Place a newly authored track in a manifest slot without reordering other rows.
    #[serde(skip)]
    PlaceReservedTrack {
        reservation: TrackReservation,
        index: usize,
    },
    /// Destination counts regular tracks only. Returns keep their order.
    MoveTrack {
        track: TrackId,
        index: usize,
    },
    CreateInstrumentTrack {
        kind: u32,
    },
    GroupTracks {
        tracks: Vec<TrackId>,
    },
    #[serde(skip)]
    GroupReservedTracks {
        reservation: TrackReservation,
        tracks: Vec<TrackId>,
    },
    DeleteTrack {
        track: TrackId,
    },
    CreateMidiClip {
        track: TrackId,
        start_beat: f64,
        length_beats: f64,
    },
    /// A MIDI clip that carries the name of what it came from. Local authoring only.
    #[serde(skip)]
    CreateNamedMidiClip {
        track: TrackId,
        start_beat: f64,
        length_beats: f64,
        name: String,
    },
    ConsolidateClips {
        tracks: Vec<TrackId>,
        start_beat: f64,
        end_beat: f64,
        sample_rate: u32,
    },
    ConsolidateMidiClips {
        tracks: Vec<TrackId>,
        start_beat: f64,
        end_beat: f64,
    },
    CreateAudioClip {
        track: TrackId,
        start_beat: f64,
        sample: String,
    },
    MoveClip {
        clip: ClipId,
        track: TrackId,
        start_beat: f64,
    },
    DeleteClip {
        clip: ClipId,
    },
    #[serde(skip)]
    CarveClipRange {
        tracks: Vec<TrackId>,
        bounds: [f64; 2],
        cut: bool,
        manual_tempo: Option<f64>,
    },
    CreateSessionMidiClip {
        track: TrackId,
        scene: usize,
        length_beats: f64,
    },
    /// Replace note rows in order, retaining additional metadata of existing rows.
    ReplaceSessionNotes {
        track: TrackId,
        scene: usize,
        notes: Vec<SessionNote>,
    },
    #[serde(skip)]
    EditSessionClip {
        track: TrackId,
        scene: usize,
        clip: ClipId,
        edits: Vec<Command>,
    },
    ClearSessionSlot {
        track: TrackId,
        scene: usize,
    },
    CopySessionSlot {
        source_track: TrackId,
        source_scene: usize,
        track: TrackId,
        scene: usize,
        move_slot: bool,
    },
    SetSessionSlotLength {
        track: TrackId,
        scene: usize,
        length_beats: f64,
    },
    /// `bpm` is the playing tempo, which gives an unwarped clip its length in beats.
    ArrangementClipToSession {
        clip: ClipId,
        scene: usize,
        bpm: f64,
    },
    /// Resolve the MIDI-then-audio index after earlier edits in this transaction.
    ArrangementClipToSessionAt {
        track: TrackId,
        index: usize,
        scene: usize,
        bpm: f64,
        expected_length: f64,
    },
    SetSessionLaunchQuant {
        beats: f64,
    },
    SetSessionFollowEnabled {
        enabled: bool,
    },
    SetSessionRecordLength {
        beats: f64,
    },
    CaptureSessionScene {
        at: usize,
        active: Vec<(TrackId, usize)>,
    },
    InsertSessionScene {
        scene: usize,
    },
    DeleteSessionScene {
        scene: usize,
    },
    DuplicateSessionScene {
        scene: usize,
    },
    MoveSessionScene {
        from: usize,
        to: usize,
    },
    SetSessionScene {
        scene: usize,
        settings: SessionScenePatch,
    },
    SetSessionSlot {
        track: TrackId,
        scene: usize,
        settings: SessionSlotPatch,
    },
    SetSessionSlotTakeLength {
        track: TrackId,
        scene: usize,
        length: crate::SessionTakeLength,
    },
    SetSessionSlotLandingRule {
        track: TrackId,
        scene: usize,
        rule: crate::SessionLandingRule,
    },
    SetControllerOverride {
        target: crate::ControllerTarget,
        change: crate::ControllerOverride,
    },
    SetSongMidiMapping {
        target: crate::SongMidiTarget,
        mapping: Option<crate::LaunchMapping>,
        name: String,
    },
    SetSessionLaunchMapping {
        target: crate::LaunchTarget,
        mapping: Option<crate::LaunchMapping>,
    },
    SetSessionSlotStopButton {
        track: TrackId,
        scene: usize,
        enabled: bool,
    },
    SessionSlotToArrangement {
        track: TrackId,
        scene: usize,
        start_beat: f64,
    },
    MakeClipUnique {
        clip: ClipId,
    },
    MakeMidiLoopOccurrenceUnique {
        clip: ClipId,
        at_beat: f64,
    },
    MakeAudioLoopOccurrenceUnique {
        clip: ClipId,
        at_beat: f64,
    },
    /// Names an arrangement clip. A Session slot is named by its slot settings.
    SetClipName {
        clip: ClipId,
        name: String,
    },
    #[serde(skip)]
    PasteClip {
        track: TrackId,
        start_beat: f64,
        clip: ClipSnapshot,
    },
    /// Fill each track's slots from `scene` down with its copied clips in time order. `bpm`
    /// is the playing tempo, which gives an unwarped clip its length in beats.
    #[serde(skip)]
    PasteClipsToSession {
        clips: Vec<(TrackId, ClipSnapshot)>,
        scene: usize,
        bpm: f64,
    },
    /// Land the clips at their beats, or all of them later by the same amount when one
    /// would cover a clip.
    #[serde(skip)]
    PasteClipBlock {
        clips: Vec<(TrackId, f64, ClipSnapshot)>,
    },
    /// Land one pass of each slot (its track and scene) on the track that follows it. They
    /// start together, after any clips one of them would cover.
    #[serde(skip)]
    PasteSessionSlots {
        slots: Vec<(TrackId, usize, TrackId)>,
        start_beat: f64,
        move_slots: bool,
    },
    #[serde(skip)]
    PasteClipRange {
        clips: Vec<(TrackId, f64, ClipSnapshot)>,
        manual_tempo: Option<f64>,
    },
    #[serde(skip)]
    MoveClipBlock {
        clips: Vec<(ClipId, TrackId, f64)>,
        manual_tempo: Option<f64>,
    },
    /// Create one empty track per source, in the order they first occur in the drag.
    #[serde(skip)]
    MoveClipsToNewTracks {
        clips: Vec<(ClipId, f64)>,
        manual_tempo: Option<f64>,
    },
    /// Copy a dragged group together, preserving sources and replacing only its landing spans.
    #[serde(skip)]
    DuplicateClipBlock {
        clips: Vec<(ClipId, TrackId, f64)>,
        linked: bool,
        manual_tempo: Option<f64>,
    },
    DuplicateClip {
        clip: ClipId,
        track: TrackId,
        start_beat: f64,
        linked: bool,
    },
    CreateNote {
        clip: ClipId,
        pitch: u8,
        start: f64,
        length: f64,
        velocity: f64,
    },
    /// Pattern rows inherit mute at insertion, before the note has an ID.
    #[serde(skip)]
    CreateMutedNote {
        clip: ClipId,
        pitch: u8,
        start: f64,
        length: f64,
        velocity: f64,
    },
    /// Append authored notes to an arrangement MIDI clip in the current candidate.
    AppendMidiNotes {
        track: TrackId,
        index: usize,
        notes: Vec<SessionNote>,
    },
    /// Replace authored notes of an arrangement MIDI clip in the current candidate.
    ReplaceMidiNotes {
        track: TrackId,
        index: usize,
        notes: Vec<SessionNote>,
    },
    /// Trim both edges of a clip on its track by catalog index (MIDI first).
    SetArrangementClipPlacement {
        track: TrackId,
        index: usize,
        start_beat: f64,
        length_beats: f64,
    },
    /// Move a clip on its track by catalog index (MIDI first). It replaces what it covers,
    /// brings its automation unless envelopes are locked, and becomes the last clip.
    MoveArrangementClip {
        track: TrackId,
        index: usize,
        start_beat: f64,
    },
    /// Update scoped notes and append new notes or shaped copies as one edit.
    #[serde(skip)]
    TransformMidiNotes {
        clip: ClipId,
        changes: Vec<(NoteId, Option<SessionNote>)>,
        additions: Vec<(Option<NoteId>, SessionNote)>,
    },
    #[serde(skip)]
    PasteNotes {
        clip: ClipId,
        notes: Vec<NoteSnapshot>,
        duplicate: bool,
    },
    MoveNote {
        note: NoteId,
        start: f64,
    },
    /// Move notes in the given order within the current transaction.
    MoveNotes {
        moves: Vec<(NoteId, f64)>,
    },
    DuplicateNote {
        note: NoteId,
        start: f64,
    },
    /// Move or copy an unlinked note into another unlinked clip on the same track.
    #[serde(skip)]
    TransferMidiNote {
        note: NoteId,
        clip: ClipId,
        start: f64,
        copy: bool,
    },
    DeleteNote {
        note: NoteId,
    },
    SetNoteMute {
        note: NoteId,
        muted: bool,
    },
    SplitNote {
        note: NoteId,
        beat: f64,
    },
    #[serde(skip)]
    SetNoteBendRoute {
        note: NoteId,
        route: ndms_engine::BendRoute,
    },
    SetNoteExpression {
        note: NoteId,
        dimension: ExpressionDimension,
        points: Vec<[f64; 2]>,
    },
    GenerateNoteVibrato {
        clip: ClipId,
        notes: Vec<NoteId>,
        depth_cents: f64,
        rate_hz: f64,
        phase: f64,
        delay_ms: f64,
        fade_ms: f64,
        replace_bend: bool,
    },
    /// Write a manual vibrato depth envelope to an unused continuous MIDI CC lane on `clip`
    /// (Nota PianoRollView.Vibrato.cs:63-99).
    GenerateNoteVibratoController {
        clip: ClipId,
        notes: Vec<NoteId>,
        controller: u8,
        depth_percent: f64,
        delay_ms: f64,
        fade_ms: f64,
    },
    #[serde(skip)]
    StoreNoteLilt {
        clip: ClipId,
        takes: Vec<NoteLiltEdit>,
    },
    SetNoteLiltBypass {
        clip: ClipId,
        notes: Vec<NoteId>,
        bypassed: bool,
    },
    RemoveNoteLilt {
        clip: ClipId,
        notes: Vec<NoteId>,
    },
    SetArmed {
        track: TrackId,
        value: bool,
    },
    SetInputMonitor {
        track: TrackId,
        value: bool,
    },
    SetNotePitch {
        note: NoteId,
        pitch: u8,
    },
    /// One live update of the piano roll's wheel gesture, identified by its initial revision.
    #[serde(skip)]
    WheelNoteVelocity {
        start: crate::Stamp,
        values: Vec<(NoteId, f64)>,
    },
    SetNoteVelocity {
        note: NoteId,
        velocity: f64,
    },
    SetNoteLength {
        note: NoteId,
        length: f64,
    },
    SetNoteArticulation {
        note: NoteId,
        articulation: Option<u32>,
    },
    SetClipGain {
        clip: ClipId,
        gain: f64,
    },
    SetClipReversed {
        clip: ClipId,
        reversed: bool,
    },
    /// Without warp this also changes the speed, and so the length on the timeline.
    SetClipPitch {
        clip: ClipId,
        semitones: f64,
    },
    SetClipActive {
        clip: ClipId,
        active: bool,
    },
    SetClipLoop {
        clip: ClipId,
        loop_region: Option<ClipLoop>,
    },
    ResizeMidiClip {
        clip: ClipId,
        length_beats: f64,
    },
    #[serde(skip)]
    StretchMidiClip {
        clip: ClipId,
        start_beat: f64,
        length_beats: f64,
    },
    TrimMidiClipStart {
        clip: ClipId,
        start_beat: f64,
    },
    SetAudioClipTrim {
        clip: ClipId,
        source_offset_frames: f64,
        length_frames: u64,
    },
    #[serde(skip)]
    SplitMidiClipAtBeat {
        clip: ClipId,
        beat: f64,
    },
    SplitAudioClip {
        clip: ClipId,
        split_frame: u64,
    },
    #[serde(skip)]
    SplitAudioClipInEditor {
        clip: ClipId,
        split_frame: u64,
        fade_at_cut: bool,
    },
    #[serde(skip)]
    SplitAudioClipAtBeat {
        clip: ClipId,
        beat: f64,
        fade_at_cut: bool,
    },
    #[serde(skip)]
    SetClipEnvelope {
        clip: ClipId,
        lane: ClipEnvelopeLane,
        points: Vec<ClipEnvelopePoint>,
    },
    SetAudioClipAdsr {
        clip: ClipId,
        adsr: ClipAdsr,
    },
    SetAudioClipWarp {
        clip: ClipId,
        warp: Option<ClipWarp>,
    },
    #[serde(skip)]
    SetAudioClipWarpWindow {
        clip: ClipId,
        warp: ClipWarp,
        play_window: [f64; 2],
    },
    SetAudioClipWarpMode {
        clip: ClipId,
        mode: ClipWarpMode,
    },
    SelectAudioTake {
        track: TrackId,
        take_id: i32,
    },
    CompAudioTake {
        track: TrackId,
        take_id: i32,
        beats: Option<[f64; 2]>,
    },
    DeleteAudioTake {
        track: TrackId,
        take_id: i32,
    },
    FlattenAudioTakes {
        track: TrackId,
    },
    SetTrackOutput {
        track: TrackId,
        output: TrackOutput,
    },
    SetTrackGroup {
        track: TrackId,
        group: Option<TrackId>,
    },
    SetTrackMidiSources {
        track: TrackId,
        sources: Vec<TrackId>,
    },
    EditMidiOutputRole {
        edit: crate::MidiOutputRoleEdit,
    },
    SetExternalMidi {
        track: TrackId,
        destination: crate::ExternalMidiDestination,
    },
    SetTrackMidiInput {
        track: TrackId,
        input: crate::MidiInputRouting,
    },
    SetTrackRecordInput {
        track: TrackId,
        input: RecordInput,
    },
    SetSend {
        track: TrackId,
        bus: u8,
        value: f64,
    },
    /// Connecting or disconnecting a patch cable is an undoable routing edit.
    #[serde(skip)]
    SetSendConnection {
        track: TrackId,
        bus: u8,
        value: f64,
    },
    SetSendPre {
        track: TrackId,
        bus: u8,
        value: bool,
    },
    SetCue {
        track: TrackId,
        value: bool,
    },
    SetCueVolume {
        value: f64,
    },
    SetCvDepth {
        owner: CvOwner,
        index: usize,
        expected: CvLinkIdentity,
        depth: f64,
    },
    EditCv {
        edit: CvEdit,
    },
    EditBuiltinDevice {
        track: TrackId,
        action: BuiltinDeviceEdit,
    },
    ReplaceBuiltinInstrument {
        track: TrackId,
        kind: u32,
    },
    InsertDevice {
        track: TrackId,
        kind: DeviceKind,
        builtin_kind: i32,
        index: usize,
    },
    #[serde(skip)]
    AppendMasterBuiltinEffect {
        kind: i32,
        preset: Option<(crate::preset::PresetPatch, (String, String))>,
    },
    /// Put the effect that was just appended to the Master at this position.
    #[serde(skip)]
    PlaceMasterEffect {
        index: usize,
    },
    MoveDevice {
        device: DeviceId,
        index: usize,
    },
    #[serde(skip)]
    MoveMasterDeviceCard {
        device: DeviceId,
        index: usize,
    },
    #[serde(skip)]
    PasteDeviceClipboard {
        destination: crate::DeviceClipboardDestination,
        snapshot: crate::DeviceSnapshot,
    },
    MoveDeviceToTrack {
        device: DeviceId,
        track: TrackId,
        index: usize,
        copy: bool,
    },
    /// A script's transfer, by position. The devices need new playback approval, and a
    /// plug-in has to be in `approved`, the ones that the owner lets scripts place.
    #[serde(skip)]
    TransferApprovedDevice {
        source: TrackId,
        kind: DeviceKind,
        slot: usize,
        track: TrackId,
        index: usize,
        copy: bool,
        approved: std::sync::Arc<[(crate::PluginId, DeviceKind)]>,
    },
    /// Local card transfer, including unavailable plug-ins and dormant Custom state.
    #[serde(skip)]
    TransferDeviceCard {
        device: DeviceId,
        track: TrackId,
        index: usize,
        copy: bool,
    },
    RemoveDevice {
        device: DeviceId,
    },
    ApplyDevicePreset {
        target: crate::preset::PresetTarget,
        patch: crate::preset::PresetPatch,
        tag: Option<(String, String)>,
    },
    #[serde(skip)]
    ApplyRackPreset {
        target: crate::preset::PresetTarget,
        kind: DeviceKind,
        builtin_kind: i32,
        preset: std::sync::Arc<crate::preset::RackPreset>,
    },
    /// Restore a Custom device's values, script and samples. The script still needs approval.
    #[serde(skip)]
    ApplyCustomPreset {
        target: crate::preset::PresetTarget,
        kind: DeviceKind,
        preset: std::sync::Arc<crate::preset::CustomPreset>,
    },
    SetBuiltinDeviceParameters {
        track: TrackId,
        chain: DeviceKind,
        device_index: usize,
        values: Vec<(usize, f64)>,
    },
    SetDeviceParameter {
        device: DeviceId,
        index: usize,
        value: f64,
    },
    /// Replace a single native EQ label while preserving the authoritative NEQ1 state.
    #[serde(skip)]
    SetEqBandLabel {
        device: DeviceId,
        band: usize,
        expected: String,
        label: String,
    },
    #[serde(skip)]
    SetEqBandText {
        device: DeviceId,
        band: usize,
        label: Option<String>,
        note: Option<String>,
    },
    #[serde(skip)]
    InsertCustomDevice {
        track: Option<TrackId>,
        kind: DeviceKind,
        index: usize,
        source: String,
        samples: Vec<(u8, Vec<u8>)>,
    },
    SetCustomDeviceSource {
        device: DeviceId,
        source: String,
    },
    SetCustomDeviceParameter {
        device: DeviceId,
        parameter_id: u32,
        normalized: f32,
    },
    /// Locally verified package WAVs do not pass through command JSON.
    #[serde(skip)]
    SetCustomDeviceSamples {
        device: DeviceId,
        samples: std::sync::Arc<[(u8, Vec<u8>)]>,
    },
    SetCustomDeviceSample {
        device: DeviceId,
        slot: u8,
        wav: Option<Vec<u8>>,
    },
    PutScript {
        asset: ScriptAsset,
    },
    RemoveScript {
        id: String,
    },
    SetDeviceBypass {
        device: DeviceId,
        bypassed: bool,
    },
    /// Save the desktop card's fold state without changing device processing.
    #[serde(skip)]
    SetDeviceFolded {
        device: DeviceId,
        folded: bool,
    },
    /// Set a saved route at the current position in an ordered device edit batch.
    SetTrackSidechain {
        track: TrackId,
        device_index: Option<usize>,
        source: Option<TrackId>,
        part: Option<u8>,
        tap_pre: Option<bool>,
        gain_db: Option<f64>,
    },
    SetDeviceSidechain {
        device: DeviceId,
        source: Option<TrackId>,
    },
    SetHostedSidechainLevels {
        device: DeviceId,
        gain_db: f64,
        mix: f64,
    },
    SetInstrumentSidechain {
        device: DeviceId,
        source: Option<TrackId>,
        part: Option<u8>,
    },
    EditRhythm {
        track: TrackId,
        edit: crate::RhythmEdit,
    },
    SetSampleRoot {
        track: TrackId,
        kind: SampleInstrumentKind,
        root: u8,
    },
    SetSamplerSample {
        device: DeviceId,
        sample: String,
    },
    #[serde(skip)]
    SetSamplerProgram {
        device: DeviceId,
        program: ndms_instruments::SamplerProgram,
    },
    #[serde(skip)]
    SamplerSlicesToDrumRack {
        track: TrackId,
        sample: String,
        start_beat: f64,
    },
    /// Replace one existing lane after matching its position and resolved target.
    #[serde(skip)]
    ReplaceAutomationPoints {
        target: AutomationTarget,
        index: usize,
        points: Vec<crate::AutomationBreakpoint>,
    },
    /// Replace the points of a saved lane of a device in a rack, which has no target of its own.
    /// `expected` is the address from [`crate::saved_lane_address`].
    #[serde(skip)]
    ReplaceLanePoints {
        track: Option<TrackId>,
        index: usize,
        expected: Option<[i64; 5]>,
        points: Vec<crate::AutomationBreakpoint>,
    },
    SetAutomationPoint {
        target: AutomationTarget,
        beat: f64,
        point: Option<AutomationPoint>,
    },
    /// Zero-based position within a run of points on one beat. The position
    /// just past the run appends a point there, preserving equal-beat order.
    #[serde(skip)]
    EditAutomationPointAt {
        target: AutomationTarget,
        beat: f64,
        occurrence: usize,
        point: Option<(f64, AutomationPoint)>,
    },
    ClearMasterVolumeAutomation,
    AddAutomationLane {
        target: AutomationTarget,
    },
    EditBuiltinAutomation {
        track: Option<TrackId>,
        expected: crate::AutomationLaneKey,
        action: crate::BuiltinAutomationEdit,
    },
    /// Hand back supported built-in automation without writing a project document edit.
    ReenableBuiltinAutomation {
        track: Option<TrackId>,
        index: Option<usize>,
    },
    RemoveAutomationLane {
        track: Option<TrackId>,
        index: usize,
    },
    /// Replace one channel-one curve on the addressed arrangement clip. Points are (beat, value).
    ReplaceMidiControllerCurve {
        track: TrackId,
        index: usize,
        controller: u16,
        points: Vec<(f64, f64)>,
    },
    /// Edit the selected MIDI clip's channel-one controller curve in source beats.
    ReplaceClipControllerCurve {
        clip: ClipId,
        controller: u16,
        points: Vec<(f64, AutomationPoint)>,
    },
    SetControllerPoint {
        clip: ClipId,
        controller: u16,
        beat: f64,
        value: Option<f64>,
    },
    MoveRackChain {
        rack: DeviceId,
        chain: usize,
        index: usize,
    },
    DuplicateRackChain {
        rack: DeviceId,
        chain: usize,
        index: usize,
    },
    MoveRackChild {
        rack: DeviceId,
        chain: usize,
        kind: DeviceKind,
        slot: usize,
        index: usize,
    },
    DuplicateRackChild {
        rack: DeviceId,
        chain: usize,
        kind: DeviceKind,
        slot: usize,
        index: usize,
    },
    SetRackDeviceParameter {
        rack: DeviceId,
        chain: usize,
        kind: DeviceKind,
        slot: usize,
        index: usize,
        value: f64,
    },
    EditRack {
        rack: DeviceId,
        edit: crate::RackEdit,
    },
    EditTrackRack {
        track: TrackId,
        edit: crate::RackEdit,
    },
    #[serde(skip)]
    GroupDeviceCards {
        track: TrackId,
        midi: (i32, i32),
        instrument: bool,
        effects: (i32, i32),
    },
    #[serde(skip)]
    UngroupDeviceCard {
        rack: DeviceId,
    },
    #[serde(skip)]
    GroupDevices {
        track: Option<TrackId>,
        midi: (i32, i32),
        instrument: bool,
        effects: (i32, i32),
        /// The plug-ins that the run may hold, beside Custom audio effects. None allows neither.
        approved: Option<std::sync::Arc<[(crate::PluginId, DeviceKind)]>>,
    },
    #[serde(skip)]
    UngroupRack {
        track: Option<TrackId>,
        family: crate::rack_layout::GroupFamily,
        index: usize,
        approved: Option<std::sync::Arc<[(crate::PluginId, DeviceKind)]>>,
    },
    #[serde(skip)]
    EditInsertRack {
        track: TrackId,
        kind: DeviceKind,
        index: usize,
        expected: Option<DeviceId>,
        edit: crate::RackEdit,
    },
    EditNestedDrumRack {
        rack: DeviceId,
        outer_chain: usize,
        edit: crate::RackEdit,
    },
    #[serde(skip)]
    AddPreparedSessionAudio {
        track: TrackId,
        scene: usize,
        sample: crate::session_slots::PreparedSessionAudio,
    },
    #[serde(skip)]
    CreateHostedInstrumentTrack {
        name: String,
        plugin_id: ndms_plugins::PluginId,
    },
    #[serde(skip)]
    CreateReservedHostedInstrumentTrack {
        reservation: TrackReservation,
        name: String,
        plugin_id: ndms_plugins::PluginId,
    },
    InsertHostedInstrument {
        track: TrackId,
        plugin_id: ndms_plugins::PluginId,
    },
    InsertHostedPlugin {
        track: TrackId,
        index: usize,
        plugin_id: ndms_plugins::PluginId,
    },
    /// Insert a scanned plug-in with a display name. No index means an instrument.
    #[serde(skip)]
    InsertNamedHostedPlugin {
        track: TrackId,
        index: Option<usize>,
        plugin_id: ndms_plugins::PluginId,
        name: String,
    },
    /// Append a scanned effect to the Master, initially bypassed.
    #[serde(skip)]
    AppendMasterHostedEffect {
        plugin_id: ndms_plugins::PluginId,
        name: String,
    },
    /// Replace a track's instrument with a fresh, bypassed plug-in.
    #[serde(skip)]
    ReplaceNamedHostedInstrument {
        track: TrackId,
        plugin_id: ndms_plugins::PluginId,
        name: String,
    },
    #[serde(skip)]
    EditTrackBounce {
        track: TrackId,
        edit: crate::live_freeze::Edit,
    },
    #[serde(skip)]
    SetTrackFreeze {
        track: TrackId,
        state: Option<ndms_engine::freeze_blob::FrozenState>,
    },
    /// Insert a bypassed plug-in or recall a preset on an exact existing card.
    /// An absent index addresses the instrument. No processing permission is granted.
    #[serde(skip)]
    ApplyHostedPreset {
        track: TrackId,
        index: Option<usize>,
        existing: Option<DeviceId>,
        plugin_id: ndms_plugins::PluginId,
        plugin_name: String,
        preset_name: String,
        bytes: Vec<u8>,
    },
    #[serde(skip)]
    SetHostedPluginState {
        device: DeviceId,
        expected_state: Option<String>,
        bytes: Vec<u8>,
    },
    /// One mapped move that automation recording writes to a lane. The plug-in plays it already.
    #[serde(skip)]
    RecordHostedParameter {
        device: DeviceId,
        plugin: crate::PluginId,
        parameter: u32,
        value: f64,
        /// The value a new lane starts from. The plug-in reports it shortly after the move.
        before: Option<f64>,
    },
    #[serde(skip)]
    SetHostedPluginPreview {
        device: DeviceId,
        plugin: crate::PluginId,
        bytes: Vec<u8>,
    },
}

impl Command {
    /// Create a native sample instrument with a staged, owner-approved audio asset.
    pub fn create_reserved_sample_track(
        reservation: TrackReservation,
        kind: SampleInstrumentKind,
        asset: PreparedAudio,
        root: u8,
        name: String,
    ) -> Self {
        Self::CreateReservedSampleTrack {
            reservation,
            sample: InstrumentSample::new(kind, asset, root, name),
        }
    }

    /// Replace the sample on a matching native instrument with staged, owner-approved audio.
    pub fn load_instrument_sample(
        track: TrackId,
        kind: SampleInstrumentKind,
        asset: PreparedAudio,
        root: u8,
        name: String,
    ) -> Self {
        Self::LoadInstrumentSample {
            track,
            sample: InstrumentSample::new(kind, asset, root, name),
        }
    }

    /// Load owner-approved audio into a built-in Chamber on a track or the Master audio chain.
    pub fn load_chamber_sample(
        track: TrackId,
        index: usize,
        asset: PreparedAudio,
        name: String,
    ) -> Self {
        Self::LoadChamberSample {
            track,
            index,
            sample: PreparedDeviceSample::new(asset, 60, name),
        }
    }

    /// Load owner-approved audio into the native Sampler on a rack chain.
    pub fn load_chain_sample(
        track: TrackId,
        chain: usize,
        asset: PreparedAudio,
        root: u8,
        name: String,
    ) -> Self {
        Self::LoadChainSample {
            track,
            chain,
            sample: PreparedDeviceSample::new(asset, root, name),
        }
    }

    /// Load owner-approved audio into a native Rhythm voice.
    pub fn load_rhythm_voice_sample(
        track: TrackId,
        voice: u8,
        asset: PreparedAudio,
        name: String,
    ) -> Self {
        Self::LoadRhythmVoiceSample {
            track,
            voice,
            sample: PreparedDeviceSample::new(asset, 60, name),
        }
    }

    /// Add a new zone with owner-approved audio to a native Mosaic instrument (F2315-9).
    pub fn add_mosaic_zone(
        track: TrackId,
        changes: crate::MosaicZoneEdit,
        asset: PreparedAudio,
        root: u8,
        name: String,
    ) -> Self {
        Self::AddMosaicZone {
            track,
            changes,
            sample: PreparedDeviceSample::new(asset, root, name),
        }
    }

    /// Add owner-approved prepared audio to a vacant Session slot.
    pub fn add_prepared_session_audio(
        track: TrackId,
        scene: usize,
        asset: PreparedAudio,
        length_beats: f64,
    ) -> Self {
        Self::AddPreparedSessionAudio {
            track,
            scene,
            sample: crate::session_slots::PreparedSessionAudio::new(asset, length_beats),
        }
    }

    pub(crate) fn is_note_move(&self) -> bool {
        matches!(self, Self::MoveNote { .. } | Self::MoveNotes { .. })
    }
}

// A non-move command marks a boundary. Empty move batches contribute no steps.
pub(crate) fn note_moves(commands: &[Command]) -> impl Iterator<Item = Option<(NoteId, f64)>> + '_ {
    commands.iter().flat_map(|command| {
        let (single, moves): (_, &[_]) = match command {
            Command::MoveNote { note, start } => (Some(Some((*note, *start))), &[]),
            Command::MoveNotes { moves } => (None, moves),
            _ => (Some(None), &[]),
        };
        single.into_iter().chain(moves.iter().copied().map(Some))
    })
}
