// SPDX-License-Identifier: AGPL-3.0-only
// Audio mixing, pan gains and clip playback adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod effects;
mod instrument;
mod prepare;
mod session_playback;

use std::{collections::TryReserveError, fmt, ops::Range, sync::Arc};

use crate::effects::Effects;
use ndms_clip::Clip;
pub use ndms_mixer::{AutomationError, MixTarget, NodeId};
use ndms_mixer::{Mixer, MixerError};

use instrument::{MidiRender, PlayedInstrument, SessionClip};
use ndms_instruments::InstrumentError;
use ndms_media::{Audio, MediaError};
use ndms_midi::MidiError;
use ndms_midi_effects::MidiEffectError;
use ndms_project::{ProjectDocument, ProjectError};
use ndms_transport::TimeError;
use thiserror::Error;

pub use session_playback::{SceneError, SessionTransition};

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
}

type Frame = [f32; 2];
const MIX_FRAMES: usize = 256;

/// A prepared arrangement renderer. Build and drop it on the control thread.
pub struct Renderer {
    sample_rate: u32,
    position: u64,
    duration: u64,
    tracks: Vec<TrackSource>,
    mixer: Mixer,
    effects: Effects,
    tempo: ndms_transport::TempoMap,
    midi: Option<MidiRender>,
    faulted: bool,
    loop_window: Option<Range<u64>>,
    loop_armed: bool,
    arrangement_running: bool,
    session_audio: Option<Vec<Vec<SessionClip>>>,
    blocked_audio_session: bool,
    session_clock_conflict: bool,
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
        prepare::renderer(doc, sample_rate, None)
    }

    /// Replace a track's pre-fader signal with frozen PCM beginning at frame zero.
    pub fn prepare_frozen(
        doc: &ProjectDocument,
        sample_rate: u32,
        track: usize,
        audio: Arc<Audio>,
    ) -> Result<Self, RenderError> {
        prepare::renderer(doc, sample_rate, Some((track, audio)))
    }

    /// Overwrite the output and advance the playhead without allocating or performing I/O.
    pub fn process(&mut self, output: &mut [[f32; 2]]) {
        self.process_outputs(output, None, |_, _, _| {}, |_| {});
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
        self.process_outputs(main, Some(cue), |_, _, _| {}, |_| {});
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
            |node, _, block| {
                if node == NodeId::Track(track) {
                    tap[written..][..block.len()].copy_from_slice(block);
                    written += block.len();
                }
            },
            |_| {},
        );
        if self.faulted {
            tap.fill([0.0; 2]);
        }
        self.check_fault()
    }

    /// A capacity fault silences output until the next seek or prepared graph.
    pub fn faulted(&self) -> bool {
        self.faulted
    }

    fn check_fault(&self) -> Result<(), RenderError> {
        if self.faulted {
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
        self.process_outputs(output, None, |_, _, _| {}, emit);
    }

    fn process_outputs(
        &mut self,
        output: &mut [Frame],
        mut cue: Option<&mut [Frame]>,
        mut tap: impl FnMut(NodeId, u64, &[Frame]),
        mut emit: impl FnMut(SessionTransition),
    ) {
        if !self.loop_armed && !self.midi.as_ref().is_some_and(MidiRender::uses_player) {
            self.process_block(output, cue, tap);
            return;
        }
        let mut cursor = 0;
        while cursor < output.len() {
            let remaining = (output.len() - cursor).min(MIX_FRAMES);
            let frames = if let Some(window) = &self.loop_window
                && self.loop_armed
            {
                remaining.min((window.end - self.position).min(usize::MAX as u64) as usize)
            } else {
                remaining
            };
            if !self.faulted
                && let Some(midi) = &mut self.midi
            {
                self.faulted |= !midi.schedule(self.position, frames as u32, &mut emit);
            }
            let end = cursor + frames;
            self.process_block(
                &mut output[cursor..end],
                cue.as_deref_mut().map(|cue| &mut cue[cursor..end]),
                &mut tap,
            );
            if let Some(midi) = &mut self.midi {
                midi.finish_block();
            }
            if let Some(window) = &self.loop_window
                && self.loop_armed
                && self.position == window.end
            {
                let start = window.start;
                self.reset_instruments(start);
                self.position = start;
            }
            cursor = end;
        }
    }

    fn process_block(
        &mut self,
        output: &mut [Frame],
        mut cue: Option<&mut [Frame]>,
        tap: impl FnMut(NodeId, u64, &[Frame]),
    ) {
        let start = self.position;
        self.position = start.saturating_add(output.len() as u64);
        if !self.faulted {
            let Self {
                mixer,
                effects,
                tracks,
                tempo,
                midi,
                sample_rate,
                faulted,
                arrangement_running,
                session_audio,
                ..
            } = self;
            mixer.process_inserts_tapped(
                start,
                output,
                cue.as_deref_mut(),
                |index, start, frames| match &mut tracks[index] {
                    TrackSource::Instrument(instrument) => {
                        if let Some(midi) = midi.as_mut() {
                            *faulted |= !midi.process(
                                instrument,
                                tempo,
                                *sample_rate,
                                index,
                                start,
                                frames,
                            );
                        }
                    }
                    TrackSource::Clips(clips)
                        if session_audio.is_some()
                            && midi.as_ref().is_some_and(MidiRender::uses_player) =>
                    {
                        if let Some(midi) = midi.as_ref()
                            && let Some(slots) = session_audio.as_ref()
                        {
                            midi.render_audio(index, start, frames, clips, &slots[index]);
                        }
                    }
                    source if *arrangement_running => source.process_audio(start, frames),
                    _ => {}
                },
                |id, start, frames, key, params| effects.process(id, start, frames, key, params),
                tap,
            );
        }
        if self.faulted {
            output.fill([0.0; 2]);
            if let Some(cue) = cue {
                cue.fill([0.0; 2]);
            }
        }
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
        self.loop_armed = self
            .loop_window
            .as_ref()
            .is_some_and(|window| frame < window.end);
        self.faulted = false;
        self.arrangement_running = true;
        self.position = frame;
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
    pub fn duration_frames(&self) -> u64 {
        self.duration
    }

    /// Render a fixed number of frames from the current playhead position.
    pub fn render(&mut self, frames: usize, block_size: usize) -> Result<Audio, RenderError> {
        if block_size == 0 {
            return Err(RenderError::InvalidBlockSize);
        }
        let mut output = Vec::new();
        output
            .try_reserve_exact(frames)
            .map_err(RenderError::OutputAllocation)?;
        output.resize(frames, [0.0; 2]);
        for block in output.chunks_mut(block_size) {
            self.process(block);
            self.check_fault()?;
        }
        Ok(Audio {
            sample_rate: self.sample_rate,
            frames: output,
        })
    }
}

enum TrackSource {
    Clips(Vec<Clip>),
    Frozen(Arc<Audio>),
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
            Self::Frozen(audio) => {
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
