// SPDX-License-Identifier: AGPL-3.0-only

pub mod articulation;
mod assets;
mod audio_analysis;
mod audio_clock;
mod audio_region;
pub use audio_analysis::{AudioAnalysisEdit, AudioAnalysisReceipt, AudioClipAnalysis};
mod clip_edit;
mod clipboard;
mod command;
mod consolidate_audio;
mod controller_overrides;
pub use controller_overrides::{ControllerOverride, ControllerTarget};
mod curves;
pub use curves::builtin::{
    AutomationBreakpoint, AutomationLaneKey, BuiltinAutomationEdit, MAX_AUTOMATION_EDIT_POINTS,
    MAX_BUILTIN_AUTOMATION_POINTS, automation_tempo_at, builtin_instrument_parameter_index,
    sorted_lane_points,
};
use curves::overrides::ManualTarget;
pub use curves::{ParameterCheckpoint, RecordedParameters, at_hand_tempo};
mod device;
pub use device::clipboard::{DeviceClipboardDestination, DeviceClipboardSource, DeviceSnapshot};
pub use device::eq::read_eq_annotation_state;
pub mod device_patch;
mod edit;
pub use edit::track_move_order;
mod fader_history;
use fader_history::FaderHistory;
mod factory_kit;
pub use factory_kit::{
    FactoryKitDestination, FactoryKitPreview, FactoryKitRecipe, FactoryKitRow, FactoryKitWork,
    PreparedFactoryKit, factory_kit_catalog, rendered_factory_kit,
};
mod hosted;
mod identity;
mod launch_mapping;
pub mod live_freeze;
mod live_mix;
mod mod_wheel;
use curves::caught::KeptParameters;
pub use launch_mapping::{LaunchMapping, LaunchSource, LaunchTarget};
use live_mix::LiveMix;
pub use live_mix::{ListenerEdit, ListenerTarget};
mod midi_import;
pub use midi_import::{MidiImportTarget, MidiImportWork, PreparedMidiImport, read_midi_audition};
mod song_midi;
pub use song_midi::{
    ChildMidiTarget, CustomMidiParameter, MidiProgram, PluginMidiParameter, SongMidiMapping,
    SongMidiTarget,
};
mod midi_input;
pub use midi_input::{MidiInputPort, MidiInputRouting};
mod midi_output_role;
pub use midi_output_role::{
    ExternalMidiDestination, MidiOutputRoleEdit, apply as apply_midi_output_role_edit,
    external_midi_role, external_midi_route,
};
mod mosaic_authoring;
pub use mosaic_authoring::{
    FactoryMosaicPreset, PreparedFactoryMosaicPreset, PreparedMosaicPresetProgram,
    factory_mosaic_presets,
};
pub use mosaic_authoring::{
    MosaicEdit, MosaicGroupEdit, MosaicLoop, MosaicRoundRobin, MosaicSample, MosaicSampleMarker,
    MosaicZoneEdit, PreparedMosaicProgram,
};
mod note_journal;
mod prepared_sample;
pub use prepared_sample::{PadName, PadSample, PreparedSampleInfo, PreparedSampleTarget};
mod played;
pub use played::{MidiEffectAddress, RackMidiEffect};
mod program_authoring;
mod properties;
mod rack_edit;
pub use ndms_racks::{RackReadBudget, RackState};
mod rack_grouping;
pub mod rack_layout;
mod rack_transactions;
mod session_take;
pub use session_take::{SessionTakeFollow, SessionTakeKind, SessionTakeMaterial, SessionTakePlan};
mod recording;
pub use recording::performance::RecordedPass;
mod routing;
mod script_drafts;
pub use routing::validate_audio as validate_audio_routes;
mod section_edit;
pub use section_edit::SessionMedia;
pub mod session_scenes;
mod session_slots;
pub use ndms_clip::{on_project_clock, warp_play_window};
pub use session_slots::{SessionAudioDuration, warped_audio_length};
mod strata;
pub use strata::{
    STRATA_LAYER_GAIN_DB, StrataLayerEdit, StrataLayerInfo, StrataStateInfo, StrataTarget,
};
mod studio;
mod take_impact;
pub use take_impact::TakeImpact;
mod track_authoring;
pub use track_authoring::TrackSnapshot;
pub mod twin;

pub use audio_clock::whole_frames;
pub use audio_region::{
    AudioRegion, AudioSource, end_moved_timing, forget_marked_region, keep_marked_region,
    warp_markers_fit,
};
pub use clip_edit::{audio_warp_editable, sample_extent};
pub use clipboard::ClipSnapshot;
pub use command::SampleInstrumentKind;
pub use command::{
    AutomationPoint, AutomationTarget, BuiltinDeviceEdit, ClipAdsr, ClipEnvelopeLane,
    ClipEnvelopePoint, ClipKind, ClipLoop, ClipWarp, ClipWarpMode, Command, DeviceKind,
    ExpressionDimension, HostedEffect, NoteLiltEdit, NoteSnapshot, RecordInput, SessionNote,
    TrackKind, TrackOutput, WarpMarker,
};
pub use curves::{RackCustomParameter, saved_lane_address};
pub use device::rhythm::{
    RackRhythm, RhythmEdit, RhythmFx, RhythmMacro, RhythmMacroDestination, RhythmMacroEditor,
    RhythmMacroTarget, RhythmRow, RhythmState, RhythmStep, ScriptRhythmControls,
    ScriptRhythmPattern, can_audition_rhythm,
};
pub use device::{
    CutLinks, DeviceTransferResult, LinkEnd, ModulationLink, automation_targets_instrument_slot,
    preset, pristine_instrument, replace_instrument_row,
};
pub use hosted::{
    NotaPlugin, read_hosted_plugin_preview, read_hosted_plugin_state, validate_hosted_automation,
};
pub use identity::{ClipId, DeviceId, NoteId, TrackId, TrackReservation};
pub use ndms_plugins::PluginId;
pub use ndms_project::{PatternRow, PatternRowEdit, PatternScale, PatternTrack};
pub use ndms_racks::MacroMapping as RackMacroMapping;
pub use ndms_transport::TempoMap;
pub use program_authoring::{ScriptAsset, ScriptAssetKind, custom_rack_slots};
pub use properties::Section;
pub use rack_edit::children::{RackChildAddress, RackChildId};
pub use rack_edit::hosted::{
    RackEffectPosition, RackHostedAddress, RackHostedPosition, RackPluginPlace,
};
pub use rack_edit::{NOT_A_RACK, parse_rack_midi_note};
pub use rack_grouping::cards::restore_grouped_card;
pub use rack_transactions::{
    RackEdit, RackMappingCurve, RackMappingTarget, RackMixParameter, rack_mapping_range,
};
pub use script_drafts::{ScriptDraft, document_with_script_drafts, script_drafts};
pub use session_scenes::{
    SessionLandingRule, SessionScenePatch, SessionSlotPatch, SessionTakeLength,
    SessionTimeSignature,
};
pub use studio::{
    CvDevice, CvEdit, CvEndpoints, CvInput, CvLinkIdentity, CvOwner, CvParameter, CvParameterInfo,
    CvRouteRef, CvRouteSource, ModulatorField,
};

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Weak};

use identity::{Identities, next_id};
use ndms_project::{NoteStarts, PreparedAudio, ProjectDocument, ProjectError, StagedAudioBacking};
use serde::{Deserialize, Serialize};
use thiserror::Error;

const UNDO_LIMIT: usize = 128;

/// A live request to the playback owner. Never part of a document or its undo stack.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum TransportCommand {
    Play,
    Stop,
    Seek { beat: f64 },
}

/// A live Session request to the playback owner.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionAction {
    LaunchScene {
        scene: usize,
    },
    LaunchSlot {
        track: TrackId,
        scene: usize,
        velocity: f32,
    },
    ReleaseSlot {
        track: TrackId,
        scene: usize,
    },
    StopSlot {
        track: TrackId,
    },
    StopScene {
        scene: usize,
    },
    StopAll,
    CancelScene {
        scene: usize,
    },
    CancelSlot {
        track: TrackId,
        scene: usize,
    },
    BackToArrangement {
        track: Option<TrackId>,
    },
}

#[derive(Clone, Copy, Debug, Default)]
pub struct AudioImportOptions<'a> {
    pub name: Option<&'a str>,
    pub warp_bpm: Option<f64>,
    pub transpose: i8,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AudioImportTarget {
    NewArrangementTrack {
        beat: f64,
    },
    Arrangement {
        track: TrackId,
        beat: f64,
    },
    Session {
        track: TrackId,
        scene: usize,
        beat: f64,
    },
}

impl AudioImportTarget {
    pub fn beat(self) -> f64 {
        match self {
            Self::NewArrangementTrack { beat }
            | Self::Arrangement { beat, .. }
            | Self::Session { beat, .. } => beat,
        }
    }

    fn arrangement_index(self, candidate: &mut edit::Candidate<'_>) -> Result<usize, SessionError> {
        match self {
            Self::NewArrangementTrack { .. } => {
                let index = candidate.ids.0.len();
                candidate.create_track(TrackKind::Audio, "")?;
                Ok(index)
            }
            Self::Arrangement { track, .. } => candidate.track_index(track),
            Self::Session { .. } => Err(SessionError::InvalidEdit("expected arrangement audio")),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Stamp {
    pub generation: u64,
    pub revision: u64,
}

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("stale session stamp: expected {expected:?}, current {current:?}")]
    Stale { expected: Stamp, current: Stamp },
    #[error("track {0:?} is not in this session")]
    UnknownTrack(TrackId),
    #[error("clip {0:?} is not in this session")]
    UnknownClip(ClipId),
    #[error("device {0:?} is not in this session")]
    UnknownDevice(DeviceId),
    #[error("note {0:?} is not in this session")]
    UnknownNote(NoteId),
    #[error("invalid edit: {0}")]
    InvalidEdit(&'static str),
    #[error("cannot edit malformed project field {0}")]
    MalformedField(&'static str),
    #[error("no edit to undo")]
    NoUndo,
    #[error("no edit to redo")]
    NoRedo,
    #[error("session revision space exhausted")]
    RevisionExhausted,
    #[error("saved project does not match the current project")]
    SavedDocumentMismatch,
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Rack(#[from] ndms_racks::RackError),
    #[error(transparent)]
    Plugin(#[from] ndms_plugins::PluginError),
    #[error(transparent)]
    MidiEffect(#[from] ndms_midi_effects::MidiEffectError),
    #[error(transparent)]
    Instrument(#[from] ndms_instruments::InstrumentError),
    #[error(transparent)]
    CustomCompile(#[from] ndms_custom::compiler::Diagnostic),
    #[error(transparent)]
    CustomState(#[from] ndms_custom::Error),
    #[error(transparent)]
    Media(#[from] ndms_media::MediaError),
    #[error(transparent)]
    Time(#[from] ndms_transport::TimeError),
    #[error(transparent)]
    Project(#[from] ProjectError),
    #[error(transparent)]
    MidiImport(#[from] ndms_smf::SmfError),
}

#[derive(Debug)]
pub struct ProjectSession {
    current: Snapshot,
    stamp: Stamp,
    saved: note_journal::Saved,
    saved_identity: Option<(u64, Arc<Identities>)>,
    undo: VecDeque<History>,
    redo: Vec<History>,
    preview_group: Option<UndoGroup>,
    piano_folds: HashMap<TrackId, bool>,
    manual_automation: std::collections::HashSet<ManualTarget>,
    render_sample_rate: Option<u32>,
    direct_parameters: Vec<rack_edit::direct::DirectParameter>,
    last_controller_edit: Option<Stamp>,
    kept_device_automation_at: Option<Stamp>,
    device_transfer_at: Option<(Stamp, DeviceTransferResult)>,
    velocity_wheel: Option<(Stamp, Stamp)>,
    played: played::Played,
}

/// Owned by one request, including while it waits for approval between edits.
#[derive(Debug, Default)]
pub struct UndoGroup {
    last: Option<Stamp>,
}

impl UndoGroup {
    /// Whether another preview would extend the last undo step.
    pub fn can_continue(&self, session: &ProjectSession) -> bool {
        self.last == Some(session.stamp)
            && session
                .saved_identity
                .as_ref()
                .is_none_or(|(revision, _)| *revision != session.stamp.revision)
            && matches!(session.undo.back(), Some(History::Snapshot(..)))
            && session.redo.is_empty()
    }

    /// Scope the group to a synchronous preview commit. Other edits and saves break the chain.
    pub fn commit<T, E>(
        &mut self,
        session: &mut ProjectSession,
        commit: impl FnOnce(&mut ProjectSession) -> Result<T, E>,
    ) -> Result<T, E> {
        struct Scope<'a>(&'a mut ProjectSession);
        impl Drop for Scope<'_> {
            fn drop(&mut self) {
                self.0.preview_group = None;
            }
        }

        session.preview_group = Some(Self { last: self.last });
        let scope = Scope(session);
        let result = commit(scope.0)?;
        *self = scope.0.preview_group.take().unwrap_or_default();
        Ok(result)
    }
}

#[derive(Clone, Debug)]
struct Snapshot {
    document: Arc<ProjectDocument>,
    ids: Arc<Identities>,
}

#[derive(Debug)]
enum History {
    /// The project on the other side, the mix and parameters that stay over it, and whether the
    /// step puts Session rows elsewhere.
    Snapshot(Snapshot, Vec<LiveMix>, KeptParameters, bool),
    NoteStarts(Arc<NoteStarts>),
    Fader(FaderHistory),
}

impl History {
    fn snapshot(snapshot: Snapshot) -> Self {
        Self::Snapshot(snapshot, Vec::new(), KeptParameters::default(), false)
    }

    fn moves_rows(&self) -> bool {
        matches!(self, Self::Snapshot(.., true))
    }

    fn open_fader(&self) -> bool {
        matches!(self, Self::Fader(edit) if edit.is_open())
    }

    fn trim(entries: &mut VecDeque<Self>, limit: usize) {
        let excess = entries
            .iter()
            .filter(|entry| !entry.open_fader())
            .count()
            .saturating_sub(limit);
        for _ in 0..excess {
            if let Some(first) = entries.iter().position(|entry| !entry.open_fader()) {
                entries.remove(first);
            }
        }
    }

    /// The project on the other side of this step.
    fn restore(&self, current: &Snapshot) -> Result<Snapshot, SessionError> {
        match self {
            Self::Snapshot(previous, mix, kept, _) => {
                kept.restore(previous.keep_live_mix(current, mix)?, current)
            }
            Self::NoteStarts(patch) => {
                let mut snapshot = current.clone();
                let mut patch = patch.as_ref().clone();
                Arc::make_mut(&mut snapshot.document).exchange_note_starts(&mut patch)?;
                Ok(snapshot)
            }
            Self::Fader(edit) => edit.restore(current),
        }
    }

    fn map_snapshots<'a>(
        current: &Snapshot,
        entries: impl DoubleEndedIterator<Item = &'a History>,
        mut map: impl FnMut(&Snapshot) -> Result<History, SessionError>,
    ) -> Result<Vec<History>, SessionError> {
        let mut snapshot = current.clone();
        let mut out = Vec::new();
        for entry in entries.rev() {
            snapshot = entry.restore(&snapshot)?;
            if let Self::Fader(edit) = entry {
                out.push(Self::Fader(edit.clone()));
                continue;
            }
            let mut mapped = map(&snapshot)?;
            if let Self::Snapshot(.., moves_rows) = &mut mapped {
                *moves_rows = entry.moves_rows();
            }
            out.push(mapped);
        }
        out.reverse();
        Ok(out)
    }
}

/// A candidate edit derived from a committed revision. Drop it to cancel.
#[derive(Debug)]
pub struct EditPreview {
    stamp: Stamp,
    /// The state the edit was made on.
    base: Snapshot,
    snapshot: Snapshot,
    piano_folds: HashMap<TrackId, bool>,
    record_history: bool,
    /// Its history step remembers this, see `take_impact::moves_rows`.
    moves_rows: bool,
    kept_device_automation: bool,
    device_transfer: Option<Box<DeviceTransferResult>>,
    automation_resumes: std::collections::HashSet<ManualTarget>,
    prepared_samples: Vec<PreparedAudio>,
}

/// A staged WAV that has been read and checked once, away from the UI thread. The song may
/// change before it is placed, but the file must not.
#[derive(Debug)]
pub struct StagedAudio {
    staging_root: std::path::PathBuf,
    backing: Arc<StagedAudioBacking>,
    frames: u64,
    sample_rate: u32,
}

impl StagedAudio {
    pub fn read(staging_root: &Path, wav_path: &Path) -> Result<Self, SessionError> {
        let (_, backing, file) = ProjectDocument::new().with_staged_wav(staging_root, wav_path)?;
        let mut reader = ndms_media::WavReader::open(file)?;
        if reader.is_empty() {
            return Err(SessionError::InvalidEdit("staged audio contains no frames"));
        }
        reader.validate_samples()?;
        Ok(Self {
            staging_root: staging_root.to_owned(),
            backing,
            frames: reader.len() as u64,
            sample_rate: reader.sample_rate(),
        })
    }
}

/// An immutable sample assignment request to prepare on the import worker.
#[derive(Debug)]
pub struct PreparedSampleAssignment {
    expected: Stamp,
    snapshot: Snapshot,
    target: PreparedSampleTarget,
    root: u8,
    published_name: String,
    pad_name: Option<PadName>,
    manual_automation: std::collections::HashSet<ManualTarget>,
}

impl PreparedSampleAssignment {
    /// Name the Drum Rack pad after its sample. Other targets keep the published label.
    pub fn with_pad_name(mut self, name: PadName) -> Self {
        self.pad_name = Some(name);
        self
    }

    /// Load a drop of several samples onto pads of the target's rack, as one edit.
    pub fn prepare_named_pads(self, samples: Vec<PadSample>) -> Result<EditPreview, SessionError> {
        let mut preview = self.snapshot.build_preview(
            self.expected,
            |candidate| prepared_sample::assign_pads(candidate, &self.target, &samples).map(drop),
            false,
        )?;
        preview
            .prepared_samples
            .extend(samples.into_iter().map(|sample| sample.audio));
        Ok(preview)
    }

    /// Validate the staged WAV and build the complete, stamp-bound candidate.
    pub fn prepare(self, asset: PreparedAudio) -> Result<(EditPreview, TrackId), SessionError> {
        self.prepare_with_sampler_program(asset, None)
    }

    /// Fills several drum pads in one edit. Each asset lands on the pad its number of notes
    /// above the target.
    pub fn prepare_pads(
        self,
        assets: Vec<(u8, PreparedAudio)>,
    ) -> Result<(EditPreview, TrackId), SessionError> {
        let mut track = None;
        let mut preview = self.snapshot.build_preview(
            self.expected,
            |candidate| {
                for (above, asset) in &assets {
                    let target = self.target.pad_above(*above)?;
                    let name = &self.published_name;
                    let on =
                        prepared_sample::assign(candidate, target, asset.clone(), self.root, name)?;
                    track = Some(on);
                }
                Ok(())
            },
            false,
        )?;
        let track = track.ok_or(SessionError::InvalidEdit("no sample to load"))?;
        preview
            .prepared_samples
            .extend(assets.into_iter().map(|(_, asset)| asset));
        Ok((preview, track))
    }

    fn prepare_with_sampler_program(
        self,
        asset: PreparedAudio,
        sampler: Option<(DeviceId, ndms_instruments::SamplerProgram)>,
    ) -> Result<(EditPreview, TrackId), SessionError> {
        let mut track = None;
        let mut preview = self.snapshot.build_preview(
            self.expected,
            |candidate| {
                candidate.automation_overrides = Some(&self.manual_automation);
                let select = match self.target {
                    PreparedSampleTarget::RhythmVoice { track, voice } => {
                        Some(Command::EditRhythm {
                            track,
                            edit: RhythmEdit::SelectVoice { voice },
                        })
                    }
                    _ => None,
                };
                track = Some(prepared_sample::assign_named(
                    candidate,
                    self.target,
                    asset.clone(),
                    self.root,
                    &self.published_name,
                    self.pad_name.as_ref(),
                )?);
                if let Some(select) = select {
                    device::apply(candidate, &select)?;
                }
                if let Some((device, program)) = sampler {
                    device::apply(candidate, &Command::SetSamplerProgram { device, program })?;
                }
                Ok(())
            },
            false,
        )?;
        preview.prepared_samples.push(asset);
        Ok((
            preview,
            track.expect("successful assignment has a destination track"),
        ))
    }
}

impl EditPreview {
    /// The id a track has in this preview and keeps when the preview is committed.
    pub fn track_id(&self, index: usize) -> Option<TrackId> {
        Some(self.snapshot.ids.0.get(index)?.id)
    }

    pub fn rhythm_voice_fx(
        &self,
        track: TrackId,
        voice: u8,
    ) -> Result<Vec<RhythmFx>, SessionError> {
        let track = self
            .snapshot
            .ids
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        device::rhythm::read_fx(
            self.document(),
            rhythm_instrument(self.document(), track)?,
            voice,
        )
    }

    pub fn rhythm_macros(&self, track: TrackId) -> Result<Vec<RhythmMacro>, SessionError> {
        let track = self
            .snapshot
            .ids
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        device::rhythm::read_macros(self.document(), rhythm_instrument(self.document(), track)?)
    }

    pub fn rhythm_state(&self, track: TrackId) -> Result<RhythmState, SessionError> {
        let track = self
            .snapshot
            .ids
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        read_rhythm(self.document(), track)
    }

    /// Returns the validated authoring receipt without opening audio files.
    /// When reopened, format and content key are checked against the stored receipt.
    pub fn sample_instrument_info(
        &self,
        track: TrackId,
        kind: SampleInstrumentKind,
    ) -> Result<Option<PreparedSampleInfo>, SessionError> {
        let index = self
            .snapshot
            .ids
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        prepared_sample::info(self.document(), index, kind, None)
    }

    pub fn rack_state(&self, rack: DeviceId) -> Result<ndms_racks::RackState, SessionError> {
        rack_edit::read(
            self.document(),
            &self.snapshot.ids,
            rack,
            &mut Default::default(),
        )
    }

    pub fn document(&self) -> &ProjectDocument {
        &self.snapshot.document
    }

    pub fn stamp(&self) -> Stamp {
        self.stamp
    }
}

/// Maximum distinct whole-track and instrument-part sidechain routes.
pub const SIDECHAIN_ROUTE_CAPACITY: usize = device::SIDECHAIN_ROUTE_CAPACITY;

impl ProjectSession {
    /// Saved source addresses shared by audio effects, racks and instruments.
    pub fn sidechain_routes(&self) -> std::collections::BTreeSet<(usize, i64)> {
        device::sidechain_keys(self.document().manifest())
    }

    pub fn new(document: ProjectDocument) -> Self {
        let current = Snapshot {
            ids: Arc::new(Identities::new(document.manifest())),
            document: Arc::new(document),
        };
        Self {
            saved: note_journal::Saved::current(),
            saved_identity: Some((0, current.ids.clone())),
            current,
            stamp: Stamp {
                generation: next_id(),
                revision: 0,
            },
            undo: VecDeque::new(),
            redo: Vec::new(),
            preview_group: None,
            piano_folds: HashMap::new(),
            manual_automation: Default::default(),
            render_sample_rate: None,
            direct_parameters: Vec::new(),
            last_controller_edit: None,
            kept_device_automation_at: None,
            device_transfer_at: None,
            velocity_wheel: None,
            played: Default::default(),
        }
    }

    /// Read the project as an uncommitted preview leaves it. The view keeps this session's stamp
    /// and identities and has no history. A preview that sets the tempo suspends the Tempo lane.
    pub fn view_preview(&self, preview: &EditPreview, sets_tempo: bool) -> Self {
        let mut manual_automation = self.manual_automation.clone();
        if sets_tempo {
            manual_automation.insert(ManualTarget::Tempo);
        }
        Self {
            current: preview.snapshot.clone(),
            stamp: self.stamp,
            saved: note_journal::Saved::Unsaved,
            saved_identity: None,
            undo: VecDeque::new(),
            redo: Vec::new(),
            preview_group: None,
            piano_folds: self.piano_folds.clone(),
            manual_automation,
            render_sample_rate: self.render_sample_rate,
            direct_parameters: self.direct_parameters.clone(),
            last_controller_edit: None,
            kept_device_automation_at: None,
            device_transfer_at: None,
            velocity_wheel: None,
            played: Default::default(),
        }
    }

    pub fn document(&self) -> &ProjectDocument {
        &self.current.document
    }

    /// Identifies the current document snapshot without keeping the document alive.
    pub fn document_identity(&self) -> Weak<ProjectDocument> {
        Arc::downgrade(&self.current.document)
    }

    pub fn validate_tempo_mapping_audio(&self) -> Result<(), SessionError> {
        curves::mapping::validate_audio(self.document().manifest())
    }

    pub fn stamp(&self) -> Stamp {
        self.stamp
    }

    /// Reserve an identity for an ordered command batch without changing the session.
    pub fn reserve_track(&self) -> TrackReservation {
        TrackReservation {
            stamp: self.stamp,
            id: TrackId::new(),
        }
    }

    pub fn track_id(&self, index: usize) -> Option<TrackId> {
        Some(self.current.ids.0.get(index)?.id)
    }

    pub fn track_index(&self, track: TrackId) -> Option<usize> {
        self.current.ids.track_index(track)
    }

    pub fn pattern_rows(&self, track: TrackId) -> Result<PatternTrack, SessionError> {
        let index = self
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        Ok(self.document().pattern_rows(index))
    }

    pub fn pattern_last_picked(&self) -> Option<&str> {
        self.document().pattern_last_picked()
    }

    pub fn clip_id(&self, track: TrackId, kind: ClipKind, index: usize) -> Option<ClipId> {
        let track = self.track_index(track)?;
        Some(self.current.ids.0[track].clips(kind).get(index)?.id)
    }

    /// Resolve a playable audio clip in the same document used by the preview graph.
    pub fn active_audio_clip_address(&self, id: ClipId) -> Option<ndms_engine::WarpClipId> {
        use ndms_engine::WarpClipId;
        let tracks = &self.document().manifest()["tracks"];
        for (track, ids) in self.current.ids.0.iter().enumerate() {
            if let Some(clip) = ids.audio.iter().position(|row| row.id == id) {
                return (tracks[track]["audioClips"][clip]["active"].as_bool() != Some(false))
                    .then_some(WarpClipId::Arrangement { track, clip });
            }
            if let Some(index) = ids.slots.iter().position(|row| row.id == id) {
                let row = &tracks[track]["sessionSlots"][index];
                let scene = usize::try_from(row["scene"].as_u64().unwrap_or(0)).ok()?;
                return (row["audio"].is_object()
                    && row["audio"]["active"].as_bool() != Some(false)
                    && self.session_clip_id(ids.id, scene) == Some(id))
                .then_some(WarpClipId::Session { track, scene });
            }
        }
        None
    }

    /// The track that plays an active MIDI clip of the arrangement.
    pub fn active_midi_clip_track(&self, id: ClipId) -> Option<usize> {
        let pos = self.current.ids.clip_position(id)?;
        let clips = &self.document().manifest()["tracks"][pos.track][pos.kind.field()];
        (pos.kind == ClipKind::Midi && clips[pos.index]["active"].as_bool() != Some(false))
            .then_some(pos.track)
    }

    pub fn session_clip_id(&self, track: TrackId, scene: usize) -> Option<ClipId> {
        self.current
            .ids
            .session_clip(self.document().manifest(), track, scene)
            .map(|(_, identity)| identity.id)
    }

    /// Authored processor order, including identical devices with different runtime state.
    pub fn device_order(&self) -> impl Iterator<Item = DeviceId> + '_ {
        self.current.ids.0.iter().flat_map(|track| {
            track
                .midi_devices
                .iter()
                .chain(&track.instrument)
                .chain(&track.audio_devices)
                .copied()
        })
    }

    pub fn device_id(&self, track: TrackId, kind: DeviceKind, index: usize) -> Option<DeviceId> {
        if track == TrackId::MASTER && kind == DeviceKind::Audio {
            return self.master_audio_device_id(index);
        }
        self.device_id_at_track_index(self.track_index(track)?, kind, index)
    }

    /// Resolve a Master audio insert to its identity for this session.
    pub fn master_audio_device_id(&self, index: usize) -> Option<DeviceId> {
        self.current.ids.master_audio_device_id(index)
    }

    /// Look up a device on an already resolved track row.
    pub fn device_id_at_track_index(
        &self,
        track_index: usize,
        kind: DeviceKind,
        index: usize,
    ) -> Option<DeviceId> {
        self.current
            .ids
            .0
            .get(track_index)?
            .devices(kind)
            .get(index)
            .copied()
    }

    /// Resolve a track audio device to the ordered track and insert slot of this revision.
    pub fn audio_device_slot(&self, device: DeviceId) -> Option<(usize, usize)> {
        let (track, kind, slot) = self.device_slot(device)?;
        (kind == DeviceKind::Audio).then_some((track, slot))
    }

    /// The track index, stage and slot of a device outside the Master.
    pub fn device_slot(&self, device: DeviceId) -> Option<(usize, DeviceKind, usize)> {
        let position = self.current.ids.device_position(device)?;
        Some((position.track, position.kind, position.index))
    }

    pub fn rhythm_voice_fx(
        &self,
        track: TrackId,
        voice: u8,
    ) -> Result<Vec<RhythmFx>, SessionError> {
        let track = self
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        device::rhythm::read_fx(
            self.document(),
            rhythm_instrument(self.document(), track)?,
            voice,
        )
    }

    pub fn rhythm_macros(&self, track: TrackId) -> Result<Vec<RhythmMacro>, SessionError> {
        let track = self
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        device::rhythm::read_macros(self.document(), rhythm_instrument(self.document(), track)?)
    }

    pub fn rhythm_state(&self, track: TrackId) -> Result<RhythmState, SessionError> {
        let track = self
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        read_rhythm(self.document(), track)
    }

    pub fn script_rhythm_pattern(
        &self,
        track: TrackId,
    ) -> Result<ScriptRhythmPattern, SessionError> {
        let track = self
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        device::rhythm::script_pattern(self.document(), rhythm_instrument(self.document(), track)?)
    }

    pub fn script_rhythm_controls(
        &self,
        track: TrackId,
    ) -> Result<ScriptRhythmControls, SessionError> {
        let track = self
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        device::rhythm::script_controls::capture(
            self.document(),
            rhythm_instrument(self.document(), track)?,
        )
    }

    /// Returns the validated authoring receipt without opening audio files.
    /// When reopened, format and content key are checked against the stored receipt.
    pub fn sample_instrument_info(
        &self,
        track: TrackId,
        kind: SampleInstrumentKind,
    ) -> Result<Option<PreparedSampleInfo>, SessionError> {
        let index = self
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        prepared_sample::info(self.document(), index, kind, None)
    }

    /// Like `sample_instrument_info`, for `audio` that the caller read from the song's own sample.
    /// The sample needs no receipt, so songs from Nota work too.
    pub fn read_sample_info(
        &self,
        track: TrackId,
        kind: SampleInstrumentKind,
        audio: &PreparedAudio,
    ) -> Result<Option<PreparedSampleInfo>, SessionError> {
        let index = self
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        prepared_sample::info(self.document(), index, kind, Some(audio))
    }

    /// Capture the current revision for an off-thread sample assignment.
    pub fn prepare_sample_assignment(
        &self,
        expected: Stamp,
        target: PreparedSampleTarget,
        root: u8,
        published_name: &str,
    ) -> Result<PreparedSampleAssignment, SessionError> {
        self.check_stamp(expected)?;
        Ok(PreparedSampleAssignment {
            expected,
            snapshot: self.current.clone(),
            target,
            root,
            published_name: published_name.to_owned(),
            pad_name: None,
            manual_automation: self.manual_automation.clone(),
        })
    }

    /// Build a sample assignment synchronously. Use the worker request in UI callers.
    pub fn preview_assign_prepared_sample(
        &self,
        expected: Stamp,
        target: PreparedSampleTarget,
        asset: PreparedAudio,
        root: u8,
        published_name: &str,
    ) -> Result<(EditPreview, TrackId), SessionError> {
        self.prepare_sample_assignment(expected, target, root, published_name)?
            .prepare(asset)
    }

    pub fn assign_prepared_sample(
        &mut self,
        expected: Stamp,
        target: PreparedSampleTarget,
        asset: PreparedAudio,
        root: u8,
        published_name: &str,
    ) -> Result<(Stamp, TrackId), SessionError> {
        let (preview, track) =
            self.preview_assign_prepared_sample(expected, target, asset, root, published_name)?;
        Ok((self.commit_preview(preview)?, track))
    }

    pub fn rack_state(&self, rack: DeviceId) -> Result<ndms_racks::RackState, SessionError> {
        self.rack_state_with_budget(rack, &mut RackReadBudget::default())
    }

    /// The rack that `device` is, or `None` for any other device.
    pub fn find_rack(&self, device: DeviceId) -> Result<Option<RackState>, SessionError> {
        rack_edit::find(self.document(), &self.current.ids, device)
    }

    pub fn rack_state_with_budget(
        &self,
        rack: DeviceId,
        budget: &mut RackReadBudget,
    ) -> Result<RackState, SessionError> {
        rack_edit::read(self.document(), &self.current.ids, rack, budget)
    }

    /// Read the eight labels of a native EQ-8 or Dynamic EQ-8.
    pub fn eq_band_labels(&self, device: DeviceId) -> Result<[String; 8], SessionError> {
        let position = device::Location::resolve(&self.current.ids, device)?;
        device::eq::labels(self.document(), position)
    }

    pub fn plugin_id(
        &self,
        device: DeviceId,
    ) -> Result<Option<ndms_plugins::PluginId>, SessionError> {
        let manifest = self.document().manifest();
        if let Some(index) = self.current.ids.master_audio_device_index(device) {
            return hosted::id(&manifest["master"]["devices"][index]);
        }
        let pos = self
            .current
            .ids
            .device_position(device)
            .ok_or(SessionError::UnknownDevice(device))?;
        hosted::id(device::node(manifest, pos))
    }

    /// Stable IDs in the current clip's note order. A removed clip has no view.
    pub fn note_ids(&self, clip: ClipId) -> Option<&[NoteId]> {
        if let Some(position) = self.current.ids.clip_position(clip) {
            return Some(&self.current.ids.clip(position).notes);
        }
        self.current
            .ids
            .0
            .iter()
            .flat_map(|track| &track.slots)
            .find(|slot| slot.id == clip)
            .map(|slot| slot.notes.as_slice())
    }

    pub fn note_id(&self, clip: ClipId, index: usize) -> Option<NoteId> {
        self.note_ids(clip)?.get(index).copied()
    }

    pub fn replace(&mut self, document: ProjectDocument) {
        *self = Self::new(document);
    }

    pub fn is_dirty(&self) -> bool {
        self.saved.is_dirty(&self.current.document)
    }

    /// Whether content and runtime identities match the current save point.
    pub fn is_saved_revision(&self) -> bool {
        self.saved_identity.as_ref().is_some_and(|(revision, ids)| {
            (self.stamp.revision == *revision && !self.played.unsaved())
                || (ids == &self.current.ids && !self.is_dirty())
        })
    }

    /// A recovery copy backs the assets but is not a user-confirmed save point.
    pub fn mark_recovered(&mut self) {
        self.saved = note_journal::Saved::Unsaved;
        self.saved_identity = None;
        self.played.mark_saved();
    }

    pub fn mark_saved(&mut self) {
        self.saved = note_journal::Saved::current();
        self.saved_identity = Some((self.stamp.revision, self.current.ids.clone()));
        self.played.mark_saved();
    }

    /// Rebase retained revisions after a successful Save As of the current project.
    pub fn mark_saved_as(&mut self, document: ProjectDocument) -> Result<(), SessionError> {
        self.adopt_saved_document(document, None)
    }

    /// Adopt an in-place save whose former bundle is now at `previous`.
    pub fn mark_saved_after_exchange(
        &mut self,
        document: ProjectDocument,
        previous: &Path,
    ) -> Result<(), SessionError> {
        let previous = previous.canonicalize()?;
        if document.root() != self.document().root() || document.root() == previous {
            return Err(SessionError::SavedDocumentMismatch);
        }
        self.adopt_saved_document(document, Some(&previous))
    }

    fn adopt_saved_document(
        &mut self,
        document: ProjectDocument,
        previous: Option<&Path>,
    ) -> Result<(), SessionError> {
        let revision = self.next_revision()?;
        let rebase = assets::Rebase::new(self.document(), document)?;
        let mut sidecars = ndms_project::ScriptSidecarRebase::default();
        let mut map = |snapshot: &Snapshot| -> Result<History, SessionError> {
            Ok(History::snapshot(Snapshot {
                document: Arc::new(rebase.apply(
                    &snapshot.document,
                    previous,
                    Some(&mut sidecars),
                    self.current.ids.same_audio_order(&snapshot.ids),
                )?),
                ids: snapshot.ids.clone(),
            }))
        };
        let undo = History::map_snapshots(&self.current, self.undo.iter(), &mut map)?.into();
        let redo = History::map_snapshots(&self.current, self.redo.iter(), map)?;
        self.undo = undo;
        self.redo = redo;
        self.current.document = Arc::new(rebase.finish());
        self.stamp.revision = revision;
        self.mark_saved();
        Ok(())
    }

    /// Adopt a saved recording as one undoable edit after proving existing object identities.
    pub fn commit_recorded_bundle(
        &mut self,
        expected: Stamp,
        document: ProjectDocument,
    ) -> Result<Stamp, SessionError> {
        self.commit_recorded_pass(expected, document, None)
    }

    /// Use the recorder's initial live clock for the pre-pass snapshot, never the saved file's.
    pub fn commit_recorded_pass(
        &mut self,
        expected: Stamp,
        document: ProjectDocument,
        opening_bpm: Option<f64>,
    ) -> Result<Stamp, SessionError> {
        self.adopt_recorded_pass(expected, document, &RecordedPass::new(opening_bpm))
    }

    /// Check the saved geometry against the worker’s span edits before changing the live history.
    pub fn adopt_recorded_pass(
        &mut self,
        expected: Stamp,
        document: ProjectDocument,
        pass: &RecordedPass,
    ) -> Result<Stamp, SessionError> {
        self.check_stamp(expected)?;
        let revision = self.next_revision()?;
        let recording::Projection {
            before,
            projection,
            baseline,
            ids,
        } = self
            .current
            .inspect_recording(expected, &document, pass, recording::Assets::Bundle)?;
        let rebase = assets::Rebase::from_baseline(&projection, document, baseline)?;
        let map = |snapshot: &Snapshot| -> Result<History, SessionError> {
            Ok(History::snapshot(Snapshot {
                document: Arc::new(rebase.apply(&snapshot.document, None, None, false)?),
                ids: snapshot.ids.clone(),
            }))
        };
        let mut undo: VecDeque<_> =
            History::map_snapshots(&self.current, self.undo.iter(), map)?.into();
        undo.push_back(map(&before)?);
        History::trim(&mut undo, UNDO_LIMIT);
        self.current = Snapshot {
            document: Arc::new(rebase.finish()),
            ids: Arc::new(ids),
        };
        self.undo = undo;
        self.redo.clear();
        if let Some(parameters) = &pass.parameters {
            for target in &parameters.targets {
                self.manual_automation.remove(target);
            }
        }
        self.prune_manual_automation();
        self.stamp.revision = revision;
        self.mark_saved();
        Ok(self.stamp)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty() && !self.undo.iter().any(History::open_fader)
    }

    /// Preview a batch against the committed snapshot. Each update starts from that snapshot.
    pub fn preview(
        &self,
        expected: Stamp,
        commands: &[Command],
    ) -> Result<EditPreview, SessionError> {
        self.check_stamp(expected)?;
        self.current
            .preview_commands(expected, commands, &self.manual_automation)
    }

    /// Capture the committed revision for a worker that will construct an edit batch.
    pub fn command_snapshot(&self) -> CommandSnapshot {
        CommandSnapshot {
            current: self.current.clone(),
            stamp: self.stamp,
            manual_automation: self.manual_automation.clone(),
            render_sample_rate: self.render_sample_rate,
        }
    }

    /// The rate of the running audio device, at which a worker renders new audio.
    pub fn set_render_sample_rate(&mut self, rate: Option<u32>) {
        self.render_sample_rate = rate;
    }

    /// Capture a stamp-bound snapshot to render the consolidation on a worker.
    pub fn prepare_consolidation(
        &self,
        tracks: Vec<TrackId>,
        start_beat: f64,
        end_beat: f64,
        sample_rate: u32,
    ) -> impl FnOnce() -> Result<EditPreview, SessionError> + use<> {
        let stamp = self.stamp();
        let snapshot = self.current.clone();
        let command = Command::ConsolidateClips {
            tracks,
            start_beat,
            end_beat,
            sample_rate,
        };
        move || snapshot.build_preview(stamp, |candidate| candidate.apply_all(&[command]), false)
    }

    fn build_preview(
        &self,
        expected: Stamp,
        change: impl FnOnce(&mut edit::Candidate<'_>) -> Result<(), SessionError>,
        empty: bool,
    ) -> Result<EditPreview, SessionError> {
        self.current.build_preview(expected, change, empty)
    }

    pub fn import_audio(
        &mut self,
        expected: Stamp,
        track: TrackId,
        start_beat: f64,
        staging_root: &Path,
        wav_path: &Path,
    ) -> Result<Stamp, SessionError> {
        self.import_selected_audio(
            expected,
            track,
            start_beat,
            staging_root,
            wav_path,
            AudioImportOptions::default(),
        )
    }

    pub fn import_audio_named(
        &mut self,
        expected: Stamp,
        track: TrackId,
        start_beat: f64,
        staging_root: &Path,
        wav_path: &Path,
        name: &str,
    ) -> Result<Stamp, SessionError> {
        self.import_selected_audio(
            expected,
            track,
            start_beat,
            staging_root,
            wav_path,
            AudioImportOptions {
                name: Some(name),
                ..Default::default()
            },
        )
    }

    pub fn import_selected_audio(
        &mut self,
        expected: Stamp,
        track: TrackId,
        start_beat: f64,
        staging_root: &Path,
        wav_path: &Path,
        options: AudioImportOptions<'_>,
    ) -> Result<Stamp, SessionError> {
        self.import_local_audio(
            expected,
            AudioImportTarget::Arrangement {
                track,
                beat: start_beat,
            },
            staging_root,
            wav_path,
            None,
            options,
        )
    }

    /// Author a desktop import using an exact grant for the staged WAV and optional display provenance.
    pub fn import_local_audio(
        &mut self,
        expected: Stamp,
        target: AudioImportTarget,
        staging_root: &Path,
        wav_path: &Path,
        original_source: Option<&Path>,
        options: AudioImportOptions<'_>,
    ) -> Result<Stamp, SessionError> {
        self.check_stamp(expected)?;
        let staged = StagedAudio::read(staging_root, wav_path)?;
        self.place_staged_audio(expected, target, &staged, original_source, options)
            .map(|(stamp, _)| stamp)
    }

    /// Add audio that a worker has read to the song as it is now, and return its track.
    pub fn place_staged_audio(
        &mut self,
        expected: Stamp,
        target: AudioImportTarget,
        staged: &StagedAudio,
        original_source: Option<&Path>,
        options: AudioImportOptions<'_>,
    ) -> Result<(Stamp, TrackId), SessionError> {
        self.check_stamp(expected)?;
        let beat = target.beat();
        edit::validate_position(beat)?;
        let AudioImportOptions {
            name,
            warp_bpm,
            transpose,
        } = options;
        if warp_bpm.is_some_and(|bpm| !bpm.is_finite() || bpm <= 0.0)
            || !(-6..=5).contains(&transpose)
        {
            return Err(SessionError::InvalidEdit(
                "invalid automatic tempo or key adjustment",
            ));
        }
        if let Some(name) = name {
            edit::validate_name(name)?;
        }
        let mut destination = None;
        let mut place = |candidate: &mut edit::Candidate<'_>| {
            let path = staged.backing.path();
            let (approved, backing, _) = candidate
                .document
                .with_staged_wav(&staged.staging_root, path)?;
            if backing != staged.backing {
                return Err(ProjectError::UnsafeReference(path.to_owned()).into());
            }
            candidate.document = std::borrow::Cow::Owned(approved);
            let sample = path
                .to_str()
                .ok_or(SessionError::InvalidEdit("staged audio path is not UTF-8"))?;
            let mut clip = serde_json::json!({
                "sample": sample, "lengthFrames": 0, "sourceOffsetFrames": 0, "gain": 1
            });
            if let Some(source) = original_source
                .filter(|source| {
                    source.is_absolute()
                        && !source.starts_with(&staged.staging_root)
                        && *source != path
                })
                .and_then(Path::to_str)
            {
                clip["source"] = serde_json::json!(source);
            }
            if let AudioImportTarget::Session { track, scene, beat } = target {
                destination = Some(track);
                return session_slots::insert_imported_audio(
                    candidate,
                    track,
                    scene,
                    beat,
                    clip,
                    name,
                    (staged.frames, staged.sample_rate),
                );
            }
            let track = target.arrangement_index(candidate)?;
            destination = Some(candidate.ids.0[track].id);
            clip["startBeat"] = serde_json::json!(beat);
            clip["active"] = serde_json::json!(true);
            if let Some(name) = name {
                clip["name"] = serde_json::json!(name);
            }
            if transpose != 0 {
                clip["pitchSemitones"] = serde_json::json!(transpose);
            }
            if let Some(bpm) = warp_bpm {
                let frames = staged.frames as f64;
                let beats = (frames / f64::from(staged.sample_rate) * bpm / 60.0)
                    .round()
                    .max(1.0);
                let warp = ClipWarp {
                    beats,
                    markers: vec![
                        WarpMarker {
                            beat: 0.0,
                            source_frame: 0.0,
                        },
                        WarpMarker {
                            beat: beats,
                            source_frame: frames,
                        },
                    ],
                };
                clip["warpMode"] = serde_json::json!(ClipWarpMode::Complex as u8);
                clip_edit::set_warp(&mut clip, Some(&warp), Some(staged.frames))?;
            }
            candidate.insert_clip(track, ClipKind::Audio, clip)
        };
        let preview = self.current.build_preview(
            expected,
            |candidate| {
                candidate.automation_overrides = Some(&self.manual_automation);
                place(candidate)
            },
            false,
        )?;
        let stamp = self.commit_preview(preview)?;
        let track = destination.expect("successful import has a destination");
        Ok((stamp, track))
    }

    pub fn set_instrument_state(
        &mut self,
        expected: Stamp,
        track: TrackId,
        bytes: &[u8],
    ) -> Result<Stamp, SessionError> {
        self.check_stamp(expected)?;
        let device = self
            .device_id(track, DeviceKind::Instrument, 0)
            .ok_or(SessionError::InvalidEdit("track has no instrument"))?;
        let preview = self.build_preview(
            expected,
            |candidate| {
                let position = device::position(candidate, device)?;
                device::set_native_state(candidate, position, bytes)
            },
            false,
        )?;
        self.commit_preview(preview)
    }

    /// Stage opaque state from an explicitly approved stock plug-in host.
    pub fn set_plugin_state(
        &mut self,
        expected: Stamp,
        device: DeviceId,
        bytes: &[u8],
    ) -> Result<Stamp, SessionError> {
        self.check_stamp(expected)?;
        let preview = self.build_preview(
            expected,
            |candidate| hosted::set_state(candidate, device, None, bytes),
            false,
        )?;
        self.commit_preview(preview)
    }

    pub fn commit_preview(&mut self, preview: EditPreview) -> Result<Stamp, SessionError> {
        let Some(group) = &self.preview_group else {
            return self.commit_preview_with_history(preview, false);
        };
        let continuing = group.can_continue(self);
        let records = preview.record_history
            && !Arc::ptr_eq(&preview.snapshot.document, &self.current.document);
        let stamp = self.commit_preview_with_history(preview, continuing)?;
        if records {
            self.preview_group = Some(UndoGroup { last: Some(stamp) });
        }
        Ok(stamp)
    }

    fn commit_preview_with_history(
        &mut self,
        preview: EditPreview,
        continuing: bool,
    ) -> Result<Stamp, SessionError> {
        self.check_stamp(preview.stamp)?;
        let preview = self.follow_played(preview)?;
        for asset in &preview.prepared_samples {
            asset.check_backing()?;
        }
        if Arc::ptr_eq(&preview.snapshot.document, &self.current.document) {
            if !preview
                .automation_resumes
                .is_disjoint(&self.manual_automation)
            {
                self.stamp.revision = self.next_revision()?;
                self.manual_automation
                    .retain(|target| !preview.automation_resumes.contains(target));
            }
            return Ok(self.stamp);
        }
        let revision = self.next_revision()?;
        if !preview.piano_folds.is_empty() {
            self.materialize_note_history()?;
        }
        self.saved.consolidate(&self.current.document)?;
        let previous = std::mem::replace(&mut self.current, preview.snapshot);
        if preview.record_history && !continuing {
            self.undo.push_back(History::snapshot(previous));
            History::trim(&mut self.undo, UNDO_LIMIT);
            self.redo.clear();
        }
        // A group of edits is one step, which moves rows if any of them does.
        if preview.record_history
            && preview.moves_rows
            && let Some(History::Snapshot(.., moves_rows)) = self.undo.back_mut()
        {
            *moves_rows = true;
        }
        self.piano_folds.extend(preview.piano_folds);
        self.manual_automation
            .retain(|target| !preview.automation_resumes.contains(target));
        self.prune_manual_automation();
        self.stamp.revision = revision;
        self.kept_device_automation_at = preview.kept_device_automation.then_some(self.stamp);
        self.device_transfer_at = preview
            .device_transfer
            .map(|transfer| (self.stamp, *transfer));
        Ok(self.stamp)
    }

    pub fn apply(&mut self, expected: Stamp, commands: &[Command]) -> Result<Stamp, SessionError> {
        self.check_stamp(expected)?;
        if let Some(plan) = note_journal::plan(self.document(), &self.current.ids, commands) {
            if plan.values.is_empty() {
                return Ok(self.stamp);
            }
            let revision = self.next_revision()?;
            let document = Arc::make_mut(&mut self.current.document);
            let patch = Arc::new(document.move_note_starts(plan.track, plan.clip, plan.values)?);
            self.saved.updated(document, &patch);
            self.undo.push_back(History::NoteStarts(patch));
            History::trim(&mut self.undo, UNDO_LIMIT);
            self.redo.clear();
            self.stamp.revision = revision;
            return Ok(self.stamp);
        }
        let preview = self.preview(expected, commands)?;
        let edits = match commands {
            [Command::EditSessionClip { edits, .. }] => edits.as_slice(),
            edits => edits,
        };
        let [Command::WheelNoteVelocity { start, .. }] = edits else {
            return self.commit_preview(preview);
        };
        let continuing = self.velocity_wheel == Some((*start, expected));
        let stamp = self.commit_preview_with_history(preview, continuing)?;
        if stamp != expected {
            self.velocity_wheel = Some((*start, stamp));
            if continuing
                && let Some(History::Snapshot(before, ..)) = self.undo.back()
                && self.document().manifest() == before.document.manifest()
            {
                self.undo.pop_back();
                self.velocity_wheel = None;
            }
        }
        Ok(stamp)
    }

    fn materialize_note_history(&mut self) -> Result<(), SessionError> {
        // A fold persists across history and can refresh asset warnings when replayed.
        // Keep exact snapshots for entries authored before this change.
        if self
            .undo
            .iter()
            .chain(&self.redo)
            .any(|entry| matches!(entry, History::NoteStarts(_)))
        {
            let keep = |snapshot: &Snapshot| Ok(History::snapshot(snapshot.clone()));
            let undo = History::map_snapshots(&self.current, self.undo.iter(), keep)?.into();
            let redo = History::map_snapshots(&self.current, self.redo.iter(), keep)?;
            self.undo = undo;
            self.redo = redo;
        }
        Ok(())
    }

    fn exchange_note_starts(&mut self, patch: &mut Arc<NoteStarts>) -> Result<(), SessionError> {
        // The newest inverse and the save point share the same exact preimages. When
        // we return to that save point, the inverse can take them back without cloning.
        let returns_to_save_point = self.saved.captures(patch);
        if returns_to_save_point {
            self.saved = note_journal::Saved::current();
        }
        let document = Arc::make_mut(&mut self.current.document);
        let result = document.exchange_note_starts(Arc::make_mut(patch));
        if result.is_err() && returns_to_save_point {
            self.saved = note_journal::Saved::FirstNoteChange(patch.clone());
        }
        result?;
        if !returns_to_save_point {
            self.saved.updated(document, patch);
        }
        Ok(())
    }

    fn exchange_history(&mut self, entry: &mut History) -> Result<(), SessionError> {
        match entry {
            History::Snapshot(snapshot, mix, kept, _) => {
                self.saved.consolidate(&self.current.document)?;
                let next = snapshot.keep_live_mix(&self.current, mix)?;
                let next = kept.restore(next, &self.current)?;
                let next = self.restore_piano_folds(&next)?;
                *snapshot = std::mem::replace(&mut self.current, next);
                mix.clear();
                kept.clear();
                Ok(())
            }
            History::NoteStarts(patch) => self.exchange_note_starts(patch),
            History::Fader(edit) => {
                self.saved.consolidate(&self.current.document)?;
                edit.exchange(&mut self.current)
            }
        }
    }

    pub fn undo(&mut self, expected: Stamp) -> Result<Stamp, SessionError> {
        self.check_stamp(expected)?;
        let revision = self.next_revision()?;
        let had_open_faders = self.undo.iter().any(History::open_fader);
        let mut entry = self.undo.pop_back().ok_or(SessionError::NoUndo)?;
        if let Err(error) = self.exchange_history(&mut entry) {
            self.undo.push_back(entry);
            return Err(error);
        }
        if had_open_faders {
            self.finish_manual_faders(|_, _| false);
            History::trim(&mut self.undo, UNDO_LIMIT - 1);
            self.redo.clear();
        }
        self.redo.push(entry);
        self.drop_reloaded_parameters();
        self.prune_manual_automation();
        self.stamp.revision = revision;
        Ok(self.stamp)
    }

    pub fn redo(&mut self, expected: Stamp) -> Result<Stamp, SessionError> {
        self.check_stamp(expected)?;
        if !self.can_redo() {
            return Err(SessionError::NoRedo);
        }
        let revision = self.next_revision()?;
        let mut entry = self.redo.pop().ok_or(SessionError::NoRedo)?;
        if let Err(error) = self.exchange_history(&mut entry) {
            self.redo.push(entry);
            return Err(error);
        }
        self.undo.push_back(entry);
        self.drop_reloaded_parameters();
        self.prune_manual_automation();
        self.stamp.revision = revision;
        Ok(self.stamp)
    }

    fn restore_piano_folds(&self, snapshot: &Snapshot) -> Result<Snapshot, SessionError> {
        let mut snapshot = snapshot.clone();
        if self.piano_folds.is_empty() {
            return Ok(snapshot);
        }
        let mut manifest = None;
        for (index, track) in snapshot.ids.0.iter().enumerate() {
            if let Some(&on) = self.piano_folds.get(&track.id)
                && snapshot.document.manifest()["tracks"][index]["pianoFold"]
                    .as_bool()
                    .unwrap_or(false)
                    != on
            {
                let value = manifest.get_or_insert_with(|| snapshot.document.manifest().clone());
                properties::set_piano_fold(&mut value["tracks"][index], on)?;
            }
        }
        if let Some(manifest) = manifest {
            snapshot.document = Arc::new(snapshot.document.with_same_audio_order(manifest)?);
        }
        Ok(snapshot)
    }

    fn check_stamp(&self, expected: Stamp) -> Result<(), SessionError> {
        self.stamp.check(expected)
    }

    fn next_revision(&self) -> Result<u64, SessionError> {
        self.stamp
            .revision
            .checked_add(1)
            .ok_or(SessionError::RevisionExhausted)
    }
}

impl Stamp {
    fn check(self, expected: Stamp) -> Result<(), SessionError> {
        if expected == self {
            Ok(())
        } else {
            Err(SessionError::Stale {
                expected,
                current: self,
            })
        }
    }
}

/// The input to a worker preview. The session checks the revision again at commit.
pub struct CommandSnapshot {
    current: Snapshot,
    stamp: Stamp,
    manual_automation: std::collections::HashSet<ManualTarget>,
    render_sample_rate: Option<u32>,
}

impl CommandSnapshot {
    pub fn render_sample_rate(&self) -> u32 {
        self.render_sample_rate.unwrap_or(48_000)
    }

    pub fn preview(self, commands: &[Command]) -> Result<EditPreview, SessionError> {
        self.current
            .preview_commands(self.stamp, commands, &self.manual_automation)
    }
}

impl Snapshot {
    fn preview_commands<'a>(
        &'a self,
        expected: Stamp,
        commands: &[Command],
        automation_overrides: &'a std::collections::HashSet<ManualTarget>,
    ) -> Result<EditPreview, SessionError> {
        let mut reserved = std::collections::HashSet::new();
        for command in commands {
            if let Command::CreateReservedTrack { reservation, .. }
            | Command::CreateReservedEmptyInstrumentTrack { reservation }
            | Command::CreateReservedInstrumentTrack { reservation, .. }
            | Command::CreateReservedHostedInstrumentTrack { reservation, .. }
            | Command::CreateReservedFactoryKitTrack { reservation, .. }
            | Command::CreateReservedSampleTrack { reservation, .. }
            | Command::GroupReservedTracks { reservation, .. } = command
            {
                expected.check(reservation.stamp)?;
                if !reserved.insert(reservation.id()) {
                    return Err(SessionError::InvalidEdit("duplicate track reservation"));
                }
            } else if let Command::PlaceReservedTrack { reservation, .. } = command {
                expected.check(reservation.stamp)?;
                if !reserved.contains(&reservation.id()) {
                    return Err(SessionError::InvalidEdit(
                        "track must be created in this edit",
                    ));
                }
            }
        }
        let mut preview = self.build_preview(
            expected,
            |candidate| {
                candidate.automation_overrides = Some(automation_overrides);
                candidate.apply_all(commands)
            },
            commands.is_empty()
                || edit::unchanged_note_moves(self.document.manifest(), &self.ids, commands),
        )?;
        preview.moves_rows = take_impact::moves_rows(commands);
        preview
            .piano_folds
            .extend(commands.iter().filter_map(|command| match command {
                Command::SetPianoFold { track, on } => Some((*track, *on)),
                _ => None,
            }));
        if !preview.piano_folds.is_empty() {
            preview.record_history = commands
                .iter()
                .any(|command| !matches!(command, Command::SetPianoFold { .. }))
                && self.changes_beyond_piano_fold(&preview);
        }
        Ok(preview)
    }

    fn changes_beyond_piano_fold(&self, preview: &EditPreview) -> bool {
        if self.ids != preview.snapshot.ids
            || !self.document.same_script_edits(preview.document())
            || !self.document.same_track_sidecars(preview.document())
        {
            return true;
        }
        let mut candidate = preview.document().manifest().clone();
        for (index, track) in self.ids.0.iter().enumerate() {
            if preview.piano_folds.contains_key(&track.id)
                && let Some(row) = candidate["tracks"][index].as_object_mut()
            {
                if let Some(original) = self.document.manifest()["tracks"][index].get("pianoFold") {
                    row.insert("pianoFold".into(), original.clone());
                } else {
                    row.remove("pianoFold");
                }
            }
        }
        &candidate != self.document.manifest()
    }

    fn build_preview<'a>(
        &'a self,
        expected: Stamp,
        change: impl FnOnce(&mut edit::Candidate<'a>) -> Result<(), SessionError>,
        empty: bool,
    ) -> Result<EditPreview, SessionError> {
        let mut prepared_samples = Vec::new();
        let mut automation_resumes = std::collections::HashSet::new();
        let mut kept_device_automation = false;
        let mut device_transfer = None;
        let snapshot = if empty {
            self.clone()
        } else {
            let mut candidate =
                edit::Candidate::new(&self.document, &self.ids, expected.generation);
            change(&mut candidate)?;
            prepared_samples = std::mem::take(&mut candidate.prepared_samples);
            automation_resumes = std::mem::take(&mut candidate.automation_resumes);
            kept_device_automation = candidate.kept_device_automation;
            device_transfer = candidate.device_transfer.map(Box::new);
            let (base, manifest, ids) = candidate.finish()?;
            if &manifest == self.document.manifest()
                && (Arc::ptr_eq(&ids, &self.ids) || ids == self.ids)
                && self.document.same_script_edits(&base)
                && self.document.same_track_sidecars(&base)
            {
                self.clone()
            } else {
                Snapshot {
                    document: Arc::new(if self.ids.same_audio_order(&ids) {
                        base.with_same_audio_order(manifest)?
                    } else {
                        base.with_session_manifest(manifest)?
                    }),
                    ids,
                }
            }
        };
        Ok(EditPreview {
            stamp: expected,
            base: self.clone(),
            snapshot,
            piano_folds: HashMap::new(),
            record_history: true,
            moves_rows: false,
            kept_device_automation,
            device_transfer,
            automation_resumes,
            prepared_samples,
        })
    }
}

fn rhythm_instrument(
    document: &ProjectDocument,
    track: usize,
) -> Result<&serde_json::Value, SessionError> {
    let track = &document.manifest()["tracks"][track];
    if track["type"].as_u64() != Some(1) {
        return Err(SessionError::InvalidEdit("expected an instrument track"));
    }
    Ok(&track["instrument"])
}

fn read_rhythm(document: &ProjectDocument, track: usize) -> Result<RhythmState, SessionError> {
    device::rhythm::read(document, rhythm_instrument(document, track)?)
}
