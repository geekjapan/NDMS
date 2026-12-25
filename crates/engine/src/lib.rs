// SPDX-License-Identifier: AGPL-3.0-only
// Audio mixing, pan gains and clip playback adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

pub mod custom;
mod effects;
#[cfg(unix)]
mod hosted;
mod instrument;
mod live_midi;
pub use live_midi::{
    ControllerReceipts, InstrumentReadback, LIVE_MIDI_CAPACITY, LiveMidiError, LiveMidiEvent,
    LiveMidiKind, MidiWireEvent,
};
mod midi_effects;
pub use midi_effects::MidiEffectReadback;
pub use ndms_midi_effects::{MIDI_SCOPE_CAPACITY, MidiEffectObserver};
mod metronome;
mod modulation;
pub use metronome::ClickDestination;
mod prepare;
mod rack;
mod rack_observation;
pub use rack_observation::{RackAddress, RackObserver};
mod session_playback;
mod streaming;
pub use streaming::{
    MAX_STREAMED_CLIPS, StreamingCancellation, StreamingObserver, StreamingPolicy, StreamingStats,
};

use std::{
    collections::{BTreeMap, TryReserveError},
    fmt,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{custom::CustomPrograms, effects::Effects, modulation::Modulation};
use ndms_clip::Clip;
pub use ndms_mixer::{
    AutomationError, MixTarget, NodeId, PanLaw,
    modulation::{
        Kind as CvModulatorKind, Modulator as CvModulator, SCOPE_CAPACITY, ScopeObserver,
        ScopeSample, ScopeTrace, ValueObserver, scope_trace,
    },
};
use ndms_mixer::{Mixer, MixerError};

#[cfg(unix)]
use hosted::HostedInserts;
#[cfg(not(unix))]
type HostedInserts = ();
#[cfg(unix)]
pub use hosted::{
    HostedInsertError, HostedNode, HostedOfflineRenderer, HostedTelemetry, PreparedHostedInsert,
    PreparedOfflineHostedInsert,
};
use instrument::{MidiRender, PlayedInstrument, SessionClip};
use ndms_instruments::InstrumentError;
use ndms_media::{Audio, MediaError};
use ndms_midi::MidiError;
use ndms_midi_effects::MidiEffectError;
use ndms_project::{ProjectDocument, ProjectError};
use ndms_transport::TimeError;
use streaming::StreamConfig;
use thiserror::Error;

pub use session_playback::{SceneError, SessionMeter, SessionTransition};

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("sample rate must be nonzero")]
    InvalidSampleRate,
    #[error("render block size must be nonzero")]
    InvalidBlockSize,
    #[error("cannot allocate the offline output")]
    OutputAllocation(#[source] TryReserveError),
    #[error("invalid render setting: {0}")]
    InvalidSetting(String),
    #[error("{location} uses unsupported processing: {feature}")]
    Unsupported { location: String, feature: String },
    #[error("cannot resolve sample {reference:?}: {source}")]
    SampleReference {
        reference: String,
        #[source]
        source: ProjectError,
    },
    #[error("cannot decode sample {reference:?}: {source}")]
    SampleDecode {
        reference: String,
        #[source]
        source: MediaError,
    },
    #[error("cannot start WAV streaming worker: {0}")]
    StreamWorker(#[source] std::io::Error),
    #[error("{0}")]
    Streaming(&'static str),
    #[error(transparent)]
    Tempo(#[from] TimeError),
    #[error(transparent)]
    Mixer(#[from] MixerError),
    #[error("cannot prepare frozen track audio: {0}")]
    FrozenAudio(#[source] MediaError),
    #[error(transparent)]
    Midi(#[from] MidiError),
    #[error("{location} cannot prepare MIDI effects: {source}")]
    MidiEffects {
        location: String,
        #[source]
        source: MidiEffectError,
    },
    #[error("{location} cannot prepare instrument: {source}")]
    Instrument {
        location: String,
        #[source]
        source: InstrumentError,
    },
    #[error("cannot allocate MIDI event buffers")]
    MidiAllocation(#[source] TryReserveError),
    #[error("MIDI processing exceeded its prepared event capacity")]
    MidiCapacity,
    #[error("{location} cannot prepare custom device: {source}")]
    Custom {
        location: String,
        #[source]
        source: custom::CustomError,
    },
    #[error("custom device fault during processing")]
    CustomFault,
    #[cfg(unix)]
    #[error(transparent)]
    Hosted(#[from] HostedInsertError),
    #[error("{location} cannot prepare rack: {source}")]
    Rack {
        location: String,
        #[source]
        source: ndms_racks::RackError,
    },
}

type Frame = [f32; 2];
const MIX_FRAMES: usize = 256;

/// Readback handles that can be retained after the prepared renderer moves to audio.
pub struct ModulatorObservers {
    pub node: NodeId,
    pub id: i32,
    pub value: ValueObserver,
    pub scope: Option<ScopeObserver>,
}

/// Readback from an active compressor in a Rhythm voice effect slot.
pub struct RhythmObserver {
    pub track: usize,
    pub voice: usize,
    pub slot: usize,
    pub compressor: ndms_effects::CompressorObserver,
}

/// A prepared arrangement renderer. Build and drop it on the control thread.
pub struct Renderer {
    sample_rate: u32,
    position: u64,
    duration: u64,
    tracks: Vec<TrackSource>,
    mixer: Mixer,
    effects: Effects,
    midi_cc: Vec<Vec<midi_effects::CcRoute>>,
    modulation: Option<Modulation>,
    metronome: Option<metronome::Metronome>,
    tempo: ndms_transport::TempoMap,
    midi: Option<MidiRender>,
    faulted: bool,
    custom_fault: bool,
    loop_window: Option<Range<u64>>,
    loop_armed: bool,
    arrangement_running: bool,
    session_audio: Option<Vec<Vec<SessionClip>>>,
    blocked_audio_session: bool,
    session_clock_conflict: bool,
    streams: Option<streaming::Streams>,
    streaming_observer: StreamingObserver,
}

impl fmt::Debug for Renderer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Renderer")
            .field("sample_rate", &self.sample_rate)
            .field("position", &self.position)
            .field("duration", &self.duration)
            .field("faulted", &self.faulted)
            .finish_non_exhaustive()
    }
}

impl Renderer {
    /// Resolve assets, decode PCM and validate the arrangement before processing starts.
    pub fn prepare(doc: &ProjectDocument, sample_rate: u32) -> Result<Self, RenderError> {
        Self::prepare_with_custom(doc, sample_rate, &CustomPrograms::default())
    }

    /// Resolve custom device identities against programs independently approved by the host.
    pub fn prepare_with_custom(
        doc: &ProjectDocument,
        sample_rate: u32,
        custom: &CustomPrograms,
    ) -> Result<Self, RenderError> {
        prepare::renderer(
            doc,
            sample_rate,
            BTreeMap::new(),
            HostedInserts::default(),
            custom,
            StreamConfig::default(),
        )
    }

    /// Prepare an arrangement graph with an explicit sample storage policy.
    pub fn prepare_with_streaming(
        doc: &ProjectDocument,
        sample_rate: u32,
        policy: StreamingPolicy,
    ) -> Result<Self, RenderError> {
        prepare::renderer(
            doc,
            sample_rate,
            BTreeMap::new(),
            HostedInserts::default(),
            &CustomPrograms::default(),
            StreamConfig {
                default: policy,
                overrides: None,
            },
        )
    }

    /// Resolve individual storage choices before applying the fallback policy.
    /// Keys are paths returned by `ProjectDocument::resolve_sample`.
    pub fn prepare_with_streaming_overrides(
        doc: &ProjectDocument,
        sample_rate: u32,
        fallback: StreamingPolicy,
        overrides: &BTreeMap<PathBuf, StreamingPolicy>,
    ) -> Result<Self, RenderError> {
        Self::prepare_with_sources(
            doc,
            sample_rate,
            [],
            &CustomPrograms::default(),
            fallback,
            overrides,
        )
    }

    /// Compose per-path storage, frozen PCM and independently authorized custom programs.
    /// Frozen captures are anchored at zero with cumulative latency in render-rate frames.
    pub fn prepare_with_sources(
        doc: &ProjectDocument,
        sample_rate: u32,
        frozen: impl IntoIterator<Item = (usize, Arc<Audio>, usize)>,
        custom: &CustomPrograms,
        fallback: StreamingPolicy,
        overrides: &BTreeMap<PathBuf, StreamingPolicy>,
    ) -> Result<Self, RenderError> {
        let mut tracks = BTreeMap::new();
        for (track, audio, latency) in frozen {
            if tracks.insert(track, (audio, latency)).is_some() {
                return Err(RenderError::InvalidSetting(format!(
                    "duplicate frozen track index {track}"
                )));
            }
        }
        prepare::renderer(
            doc,
            sample_rate,
            tracks,
            HostedInserts::default(),
            custom,
            StreamConfig {
                default: fallback,
                overrides: Some(overrides),
            },
        )
    }

    /// Build a live graph using only the explicitly supplied, already-opened endpoints.
    #[cfg(unix)]
    pub fn prepare_with_hosted_inserts(
        doc: &ProjectDocument,
        rate: u32,
        inserts: Vec<PreparedHostedInsert>,
    ) -> Result<Self, RenderError> {
        Self::prepare_with_hosted_inserts_and_custom(doc, rate, inserts, &CustomPrograms::default())
    }

    /// Assemble a realtime graph from already-opened hosts and independently approved programs.
    #[cfg(unix)]
    pub fn prepare_with_hosted_inserts_and_custom(
        doc: &ProjectDocument,
        rate: u32,
        inserts: Vec<PreparedHostedInsert>,
        custom: &CustomPrograms,
    ) -> Result<Self, RenderError> {
        let hosted = HostedInserts::bind(doc, rate, inserts)?;
        Self::prepare_hosted(doc, rate, hosted, custom)
    }

    #[cfg(unix)]
    pub(crate) fn prepare_hosted(
        doc: &ProjectDocument,
        rate: u32,
        hosted: HostedInserts,
        custom: &CustomPrograms,
    ) -> Result<Self, RenderError> {
        prepare::renderer(
            doc,
            rate,
            BTreeMap::new(),
            hosted,
            custom,
            StreamConfig::default(),
        )
    }

    #[cfg(unix)]
    pub fn hosted_telemetry(&self) -> HostedTelemetry {
        self.effects.hosted_telemetry()
    }

    #[cfg(unix)]
    pub(crate) fn take_hosted_error(&mut self) -> Option<ndms_plugins::PluginError> {
        self.effects.take_hosted_error()
    }

    /// Replace a track's pre-fader signal with frozen PCM beginning at frame zero.
    pub fn prepare_frozen(
        doc: &ProjectDocument,
        sample_rate: u32,
        track: usize,
        audio: Arc<Audio>,
    ) -> Result<Self, RenderError> {
        Self::prepare_frozen_tracks(doc, sample_rate, [(track, audio)])
    }

    /// Replace the selected tracks' post-insert, pre-fader signals with PCM from frame zero.
    pub fn prepare_frozen_tracks(
        doc: &ProjectDocument,
        sample_rate: u32,
        frozen: impl IntoIterator<Item = (usize, Arc<Audio>)>,
    ) -> Result<Self, RenderError> {
        Self::prepare_frozen_tracks_with_latency(
            doc,
            sample_rate,
            frozen.into_iter().map(|(track, audio)| (track, audio, 0)),
        )
    }

    /// Replay PCM whose cumulative latency is already baked into the capture.
    /// Supply latency in frames at the renderer sample rate.
    pub fn prepare_frozen_tracks_with_latency(
        doc: &ProjectDocument,
        sample_rate: u32,
        frozen: impl IntoIterator<Item = (usize, Arc<Audio>, usize)>,
    ) -> Result<Self, RenderError> {
        Self::prepare_with_sources(
            doc,
            sample_rate,
            frozen,
            &CustomPrograms::default(),
            StreamingPolicy::Memory,
            &BTreeMap::new(),
        )
    }

    /// Overwrite the output and advance the playhead without allocating or performing I/O.
    pub fn process(&mut self, output: &mut [[f32; 2]]) {
        self.process_outputs(output, None, (|_, _, _| {}, |_, _, _| {}), |_| {});
    }

    pub fn process_with_cue(
        &mut self,
        main: &mut [[f32; 2]],
        cue: &mut [[f32; 2]],
    ) -> Result<(), RenderError> {
        if main.len() != cue.len() {
            return Err(RenderError::InvalidSetting(
                "Main and Cue lengths must match".into(),
            ));
        }
        self.process_outputs(main, Some(cue), (|_, _, _| {}, |_, _, _| {}), |_| {});
        self.check_fault()
    }

    /// Advance the same renderer and capture a track after its inserts, before its volume/pan.
    pub fn process_track_tap(
        &mut self,
        output: &mut [[f32; 2]],
        track: usize,
        tap: &mut [[f32; 2]],
    ) -> Result<(), RenderError> {
        if track >= self.tracks.len() || output.len() != tap.len() {
            return Err(RenderError::InvalidSetting(
                "invalid track or tap buffer length".into(),
            ));
        }
        let mut written = 0;
        self.process_outputs(
            output,
            None,
            (
                |node, _, block: &[Frame]| {
                    if node == NodeId::Track(track) {
                        tap[written..][..block.len()].copy_from_slice(block);
                        written += block.len();
                    }
                },
                |_, _, _| {},
            ),
            |_| {},
        );
        if self.faulted() {
            tap.fill([0.0; 2]);
        }
        self.check_fault()
    }

    /// A capacity fault silences output until the next seek or prepared graph.
    pub fn faulted(&self) -> bool {
        self.faulted
    }

    fn check_fault(&self) -> Result<(), RenderError> {
        if self.custom_fault {
            Err(RenderError::CustomFault)
        } else if self.faulted {
            Err(RenderError::MidiCapacity)
        } else {
            Ok(())
        }
    }

    /// Render Main and report playhead-absolute Session slot changes.
    pub fn process_with_session_changes(
        &mut self,
        output: &mut [[f32; 2]],
        emit: impl FnMut(SessionTransition),
    ) {
        self.process_outputs(output, None, (|_, _, _| {}, |_, _, _| {}), emit);
    }

    fn process_outputs(
        &mut self,
        output: &mut [Frame],
        cue: Option<&mut [Frame]>,
        observers: (
            impl FnMut(NodeId, u64, &[Frame]),
            impl FnMut(NodeId, u64, &[Frame]),
        ),
        emit: impl FnMut(SessionTransition),
    ) {
        self.process_segments(output, cue, observers, emit, false);
    }

    fn process_block(
        &mut self,
        output: &mut [Frame],
        cue: Option<&mut [Frame]>,
        observers: (
            impl FnMut(NodeId, u64, &[Frame]),
            impl FnMut(NodeId, u64, &[Frame]),
        ),
        preview: bool,
    ) {
        self.process_segments(output, cue, observers, |_| {}, preview);
    }

    fn process_segments(
        &mut self,
        output: &mut [Frame],
        mut cue: Option<&mut [Frame]>,
        (mut tap, mut meter): (
            impl FnMut(NodeId, u64, &[Frame]),
            impl FnMut(NodeId, u64, &[Frame]),
        ),
        mut emit: impl FnMut(SessionTransition),
        preview: bool,
    ) {
        self.custom_fault = false;
        let player = !preview && self.midi.as_ref().is_some_and(MidiRender::uses_player);
        if self.modulation.is_none()
            && (preview || (self.metronome.is_none() && !self.loop_armed && !player))
        {
            self.render_span(output, cue, (tap, meter), preview);
            return;
        }
        self.mixer.begin_callback(output.len());
        let mut cursor = 0;
        while cursor < output.len() {
            let remaining = (output.len() - cursor).min(MIX_FRAMES);
            let mut frames = if !preview
                && let Some(window) = &self.loop_window
                && self.loop_armed
            {
                remaining.min((window.end - self.position).min(usize::MAX as u64) as usize)
            } else {
                remaining
            };
            if let Some(modulation) = &mut self.modulation {
                frames = modulation.begin(
                    self.position,
                    frames,
                    &self.tempo,
                    self.sample_rate,
                    &mut self.effects,
                    &mut self.tracks,
                );
            }
            if !preview
                && !self.faulted()
                && let Some(midi) = &mut self.midi
            {
                self.faulted |= !midi.schedule(self.position, frames as u32, &mut emit);
            }
            let end = cursor + frames;
            self.render_span(
                &mut output[cursor..end],
                cue.as_deref_mut().map(|cue| &mut cue[cursor..end]),
                (&mut tap, &mut meter),
                preview,
            );
            if !preview && let Some(midi) = &mut self.midi {
                midi.finish_block();
            }
            if !preview
                && let Some(window) = &self.loop_window
                && self.loop_armed
                && self.position == window.end
            {
                let start = window.start;
                self.reset_instruments(start);
                if let Some(modulation) = &mut self.modulation {
                    modulation.chase();
                }
                if let Some(metronome) = &mut self.metronome {
                    metronome.reset_pulse(self.tempo.frame_to_beat(start, self.sample_rate), None);
                }
                self.position = start;
            }
            cursor = end;
        }
        if let Some(modulation) = &mut self.modulation
            && let Some(level) = modulation.level[self.tracks.len()].as_mut()
            && !output.is_empty()
        {
            *level = modulation::rms(output);
        }
    }

    fn render_span(
        &mut self,
        output: &mut [Frame],
        mut cue: Option<&mut [Frame]>,
        (tap, mut meter): (
            impl FnMut(NodeId, u64, &[Frame]),
            impl FnMut(NodeId, u64, &[Frame]),
        ),
        preview: bool,
    ) {
        let start = self.position;
        self.position = start.saturating_add(output.len() as u64);
        if let Some(midi) = &mut self.midi {
            midi.live.begin_block(start, preview);
        }
        if !self.faulted() {
            let Self {
                mixer,
                effects,
                midi_cc,
                modulation,
                metronome,
                tracks,
                tempo,
                midi,
                sample_rate,
                faulted,
                custom_fault,
                arrangement_running,
                session_audio,
                ..
            } = self;
            let mut insert_fault = false;
            let (mut levels, mut midi_signals) =
                modulation.as_mut().map_or((None, None), |modulation| {
                    (Some(&mut modulation.level), Some(&mut modulation.midi))
                });
            let clocks = if preview {
                &[][..]
            } else {
                midi.as_ref().map_or(&[][..], MidiRender::clocks)
            };
            let session_meter = midi.as_ref().and_then(|midi| midi.player.scene_meter());
            effects.set_session_meter(start, session_meter, clocks);
            let click = (!preview)
                .then_some(metronome.as_mut())
                .flatten()
                .map(|metronome| {
                    metronome.render(start, output.len(), tempo, clocks, session_meter)
                });
            mixer.process_inserts_with_aux(
                start,
                output,
                (cue.as_deref_mut(), click),
                |index, start, frames| match &mut tracks[index] {
                    TrackSource::Instrument(instrument) => {
                        if let Some(midi) = midi.as_mut() {
                            midi_effects::update_cc(&midi_cc[index], instrument, true);
                            let events =
                                midi.process(instrument, tempo, *sample_rate, index, start, frames);
                            *faulted |= events.is_none();
                            *custom_fault |= instrument.custom_faulted();
                            midi_effects::update_cc(&midi_cc[index], instrument, false);
                            if let Some(events) = events
                                && let Some(signals) = midi_signals.as_deref_mut()
                                && let Some(signal) = signals[index].as_mut()
                            {
                                signal.update(events);
                            }
                        }
                    }
                    TrackSource::Clips(clips)
                        if !preview
                            && session_audio.is_some()
                            && midi.as_ref().is_some_and(MidiRender::uses_player) =>
                    {
                        if let Some(midi) = midi.as_ref()
                            && let Some(slots) = session_audio.as_ref()
                        {
                            midi.render_audio(index, start, frames, clips, &slots[index]);
                        }
                    }
                    source if !preview && *arrangement_running => {
                        source.process_audio(start, frames)
                    }
                    _ => {}
                },
                |id, start, frames, key, params| {
                    let routes = match id.node {
                        NodeId::Track(track) => midi_cc[track].as_slice(),
                        NodeId::Master => &[],
                    };
                    insert_fault |= effects.process(id, start, frames, key, params, routes);
                },
                (tap, |node, start, frames| {
                    if let NodeId::Track(index) = node
                        && let Some(levels) = levels.as_deref_mut()
                        && let Some(level) = levels[index].as_mut()
                    {
                        *level = modulation::rms(frames);
                    }
                    meter(node, start, frames);
                }),
            );
            *custom_fault |= insert_fault;
        }
        if let Some(midi) = &mut self.midi {
            midi.live.finish_block(output.len());
        }
        if self.faulted() {
            output.fill([0.0; 2]);
            if let Some(cue) = cue {
                cue.fill([0.0; 2]);
            }
        }
    }

    /// Render stereo Main/Cue and report post-fader Main and track PCM.
    pub fn process_with_meters(
        &mut self,
        output: &mut [[f32; 2]],
        cue: &mut [[f32; 2]],
        emit: impl FnMut(NodeId, u64, &[[f32; 2]]),
    ) -> Result<(), RenderError> {
        self.process_with_meters_and_session_changes(output, cue, emit, |_| {})
    }

    /// Report post-fader PCM and sample-positioned Session transitions from one pass.
    pub fn process_with_meters_and_session_changes(
        &mut self,
        output: &mut [[f32; 2]],
        cue: &mut [[f32; 2]],
        emit_meter: impl FnMut(NodeId, u64, &[[f32; 2]]),
        emit_session: impl FnMut(SessionTransition),
    ) -> Result<(), RenderError> {
        if output.len() != cue.len() {
            return Err(RenderError::InvalidSetting(
                "Main and Cue lengths must match".into(),
            ));
        }
        self.process_outputs(output, Some(cue), (|_, _, _| {}, emit_meter), emit_session);
        self.check_fault()
    }

    /// Collect readback handles on the control thread, before running this graph.
    pub fn modulator_observers(&self) -> Vec<ModulatorObservers> {
        self.modulation
            .as_ref()
            .map_or_else(Vec::new, |modulation| {
                modulation.observers(self.tracks.len())
            })
    }

    /// Opt in to Rhythm telemetry on the control thread before moving this graph to audio.
    pub fn enable_rhythm_observers(&mut self) -> Vec<RhythmObserver> {
        let mut observers = Vec::new();
        for (track, source) in self.tracks.iter_mut().enumerate() {
            if let TrackSource::Instrument(source) = source
                && let rack::TrackInstrument::Leaf(instrument) = &mut source.instrument
            {
                instrument.enable_rhythm_observation(|voice, slot, compressor| {
                    observers.push(RhythmObserver {
                        track,
                        voice,
                        slot,
                        compressor,
                    });
                });
            }
        }
        observers
    }

    pub fn rhythm_compressor(
        &self,
        track: usize,
        voice: usize,
        slot: usize,
    ) -> Option<&ndms_effects::CompressorObserver> {
        let TrackSource::Instrument(source) = self.tracks.get(track)? else {
            return None;
        };
        let rack::TrackInstrument::Leaf(instrument) = &source.instrument else {
            return None;
        };
        instrument.rhythm_compressor(voice, slot)
    }

    pub fn modulator_value(&self, node: NodeId, id: i32) -> Option<f32> {
        let index = match node {
            NodeId::Track(index) if index < self.tracks.len() => index,
            NodeId::Master => self.tracks.len(),
            _ => return None,
        };
        self.modulation.as_ref()?.value(index, id)
    }

    pub fn read_modulator_scope(&self, node: NodeId, id: i32, out: &mut [ScopeSample]) -> usize {
        let index = match node {
            NodeId::Track(index) if index < self.tracks.len() => index,
            NodeId::Master => self.tracks.len(),
            _ => return 0,
        };
        self.modulation
            .as_ref()
            .map_or(0, |modulation| modulation.scope(index, id, out))
    }

    /// Apply runtime click preferences to the prepared metronome.
    pub fn set_click_output(&mut self, destination: ClickDestination, gain: f32) -> bool {
        if !gain.is_finite() {
            return false;
        }
        if let Some(metronome) = &mut self.metronome {
            metronome.set_output(destination, gain);
            true
        } else {
            false
        }
    }

    pub fn set_pan_law(&mut self, law: PanLaw, checkpoint: bool) {
        self.mixer.set_pan_law(law, checkpoint);
    }

    pub fn pan_law(&self) -> PanLaw {
        self.mixer.pan_law()
    }

    /// Pan and volume most recently applied to Main.
    pub fn master_controls(&self) -> [f32; 2] {
        self.mixer.master_controls()
    }

    pub fn main_latency(&self) -> usize {
        self.mixer.main_latency()
    }

    pub fn cue_latency(&self) -> usize {
        self.mixer.cue_latency()
    }

    pub fn set_mix_override(
        &mut self,
        target: MixTarget,
        value: f32,
    ) -> Result<(), AutomationError> {
        self.mixer.set_override(target, value)
    }

    pub fn resume_mix_automation(&mut self, target: MixTarget) -> Result<(), AutomationError> {
        self.mixer.resume_automation(target)
    }

    pub fn seek(&mut self, frame: u64) {
        self.seek_with_session_changes(frame, |_| {});
    }

    pub fn seek_with_session_changes(&mut self, frame: u64, emit: impl FnMut(SessionTransition)) {
        if let Some(midi) = &mut self.midi {
            midi.emit_stops(self.position, self.tracks.len(), emit);
        }
        self.mixer.reset();
        self.effects.reset();
        self.reset_instruments(frame);
        if let Some(modulation) = &mut self.modulation {
            modulation.reset();
        }
        if let Some(metronome) = &mut self.metronome {
            metronome.seek(
                self.tempo.frame_to_beat(frame, self.sample_rate),
                self.midi
                    .as_ref()
                    .and_then(|midi| midi.player.scene_meter()),
            );
        }
        self.loop_armed = self
            .loop_window
            .as_ref()
            .is_some_and(|window| frame < window.end);
        self.faulted = false;
        self.custom_fault = false;
        self.arrangement_running = true;
        self.position = frame;
        if self.streams.is_some() {
            for clip in self.arrangement_audio_clips() {
                if let Some((pages, window)) =
                    clip.stream_window(frame..frame.saturating_add(MIX_FRAMES as u64))
                {
                    pages.request(window, false);
                }
            }
        }
    }

    fn reset_instruments(&mut self, frame: u64) {
        for track in &mut self.tracks {
            if let TrackSource::Instrument(source) = track {
                source.reset();
            }
        }
        if let Some(midi) = &mut self.midi {
            midi.seek(frame);
        }
    }

    pub fn position(&self) -> u64 {
        self.position
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// The arrangement end, including inactive clips and muted tracks.
    /// Cumulative latency already present in samples from `process_track_tap`.
    pub fn track_tap_latency(&self, track: usize) -> Option<usize> {
        self.mixer.track_latency(track)
    }

    /// Own instrument and insert latency, excluding routing and compensation.
    pub fn strip_latency(&self, node: NodeId) -> Option<usize> {
        let source = match node {
            NodeId::Track(index) => match self.tracks.get(index)? {
                TrackSource::Instrument(source) => source.instrument.latency_frames(),
                TrackSource::Frozen { latency, .. } => return Some(*latency),
                _ => 0,
            },
            NodeId::Master => 0,
        };
        Some(source.saturating_add(self.effects.strip_latency(node)))
    }

    pub fn duration_frames(&self) -> u64 {
        self.duration
    }

    fn arrangement_audio_clips(&self) -> impl Iterator<Item = &Clip> {
        self.tracks
            .iter()
            .filter_map(|track| {
                if let TrackSource::Clips(clips) = track {
                    Some(clips)
                } else {
                    None
                }
            })
            .flatten()
    }

    fn prime_streaming(&self) -> Result<(), RenderError> {
        if let Some(streams) = &self.streams {
            for clip in self.arrangement_audio_clips() {
                let frame = clip.start_frame();
                if let Some((pages, window)) =
                    clip.stream_window(frame..frame.saturating_add(MIX_FRAMES as u64))
                {
                    streams.wait(pages, pages.preroll_window(window))?;
                    pages.request(window, false);
                }
            }
        }
        Ok(())
    }

    /// Block on the control thread until the next internal block's exact pages
    /// are resident. For a guaranteed warm seek call this before starting playback.
    pub fn preload_streaming_at(&self, frame: u64) -> Result<(), RenderError> {
        self.preload_streaming(frame, MIX_FRAMES)
    }

    fn preload_streaming(&self, frame: u64, frames: usize) -> Result<(), RenderError> {
        if let Some(streams) = &self.streams {
            streams.check_status()?;
            for clip in self.arrangement_audio_clips() {
                if let Some((pages, window)) =
                    clip.stream_window(frame..frame.saturating_add(frames as u64))
                {
                    streams.wait(pages, window)?;
                }
            }
        }
        Ok(())
    }

    /// Independent cancellation handle for the graph's WAV worker.
    pub fn stream_cancellation(&self) -> Option<StreamingCancellation> {
        self.streams.as_ref().map(streaming::Streams::cancellation)
    }

    pub fn is_sample_streaming(&self, resolved_path: &Path) -> bool {
        self.streaming_observer.contains(resolved_path)
    }

    pub fn streaming_stats(&self) -> StreamingStats {
        self.streaming_observer.stats()
    }

    /// Clone readback before moving the renderer to the audio thread.
    pub fn streaming_observer(&self) -> StreamingObserver {
        self.streaming_observer.clone()
    }

    fn check_offline_hosting(&self) -> Result<(), RenderError> {
        #[cfg(unix)]
        if self.effects.has_realtime_hosted() {
            return Err(RenderError::Unsupported {
                location: "Offline output".into(),
                feature: "a live hosted insert; prepare an isolated offline instance".into(),
            });
        }
        Ok(())
    }

    /// Render synchronously with checked processor faults and WAV preloading.
    /// This control-thread method can wait for disk. Use `process` in realtime.
    pub fn process_offline(&mut self, output: &mut [Frame]) -> Result<(), RenderError> {
        self.process_offline_outputs(output, None, (|_, _, _| {}, |_, _, _| {}), |_| {})
    }

    pub fn process_offline_track_tap(
        &mut self,
        output: &mut [Frame],
        track: usize,
        tap: &mut [Frame],
    ) -> Result<(), RenderError> {
        if track >= self.tracks.len() || output.len() != tap.len() {
            return Err(RenderError::InvalidSetting(
                "invalid track or tap buffer length".into(),
            ));
        }
        let mut written = 0;
        let result = self.process_offline_outputs(
            output,
            None,
            (
                |node, _, block: &[Frame]| {
                    if node == NodeId::Track(track) {
                        tap[written..][..block.len()].copy_from_slice(block);
                        written += block.len();
                    }
                },
                |_, _, _| {},
            ),
            |_| {},
        );
        if result.is_err() {
            tap.fill([0.0; 2]);
        }
        result
    }

    /// Report the same meters and transitions as realtime processing while
    /// synchronously ensuring the exact WAV pages are ready for every span.
    pub fn process_offline_with_meters_and_session_changes(
        &mut self,
        output: &mut [Frame],
        cue: &mut [Frame],
        emit_meter: impl FnMut(NodeId, u64, &[Frame]),
        emit_session: impl FnMut(SessionTransition),
    ) -> Result<(), RenderError> {
        if output.len() != cue.len() {
            return Err(RenderError::InvalidSetting(
                "Main and Cue lengths must match".into(),
            ));
        }
        self.process_offline_outputs(output, Some(cue), (|_, _, _| {}, emit_meter), emit_session)
    }

    fn process_offline_outputs(
        &mut self,
        mut output: &mut [Frame],
        mut cue: Option<&mut [Frame]>,
        (mut tap, mut emit_meter): (
            impl FnMut(NodeId, u64, &[Frame]),
            impl FnMut(NodeId, u64, &[Frame]),
        ),
        mut emit_session: impl FnMut(SessionTransition),
    ) -> Result<(), RenderError> {
        self.check_offline_hosting()?;
        if self.streams.is_none() {
            self.process_outputs(output, cue, (tap, emit_meter), emit_session);
            return self.check_fault();
        }
        let underruns = self.streaming_stats().rt_underruns;
        while !output.is_empty() {
            let mut frames = output.len().min(MIX_FRAMES);
            if self.loop_armed
                && let Some(window) = &self.loop_window
            {
                frames = frames.min((window.end - self.position) as usize);
            }
            self.preload_streaming(self.position, frames)?;
            let (block, rest) = output.split_at_mut(frames);
            let (block_cue, rest_cue) = match cue {
                Some(cue) => {
                    let (block, rest) = cue.split_at_mut(frames);
                    (Some(block), Some(rest))
                }
                None => (None, None),
            };
            self.process_outputs(
                block,
                block_cue,
                (&mut tap, &mut emit_meter),
                &mut emit_session,
            );
            self.check_fault()?;
            if self.streaming_stats().rt_underruns != underruns {
                return Err(RenderError::Streaming("offline WAV page unavailable"));
            }
            output = rest;
            cue = rest_cue;
        }
        Ok(())
    }

    /// Render a fixed number of frames from the current playhead position.
    pub fn render(&mut self, frames: usize, block_size: usize) -> Result<Audio, RenderError> {
        self.check_offline_hosting()?;
        if block_size == 0 {
            return Err(RenderError::InvalidBlockSize);
        }
        let mut output = Vec::new();
        output
            .try_reserve_exact(frames)
            .map_err(RenderError::OutputAllocation)?;
        output.resize(frames, [0.0; 2]);
        for block in output.chunks_mut(block_size) {
            self.process_offline(block)?;
        }
        Ok(Audio {
            sample_rate: self.sample_rate,
            frames: output,
        })
    }
}

enum TrackSource {
    Clips(Vec<Clip>),
    Frozen { audio: Arc<Audio>, latency: usize },
    Instrument(Box<PlayedInstrument>),
    Silent,
}

impl TrackSource {
    fn process_audio(&self, start: u64, frames: &mut [Frame]) {
        match self {
            Self::Clips(clips) => {
                let end = start.saturating_add(frames.len() as u64);
                for clip in clips {
                    clip.mix(frames, start..end);
                }
            }
            Self::Frozen { audio, .. } => {
                if let Ok(start) = usize::try_from(start)
                    && let Some(source) = audio.frames.get(start..)
                {
                    let len = source.len().min(frames.len());
                    frames[..len].copy_from_slice(&source[..len]);
                }
            }
            Self::Instrument(_) | Self::Silent => {}
        }
    }
}
