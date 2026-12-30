// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind, SlotCapture};
use ndms_session::ParameterCheckpoint;
use rtrb::Consumer;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::preview::TakePreview;
use crate::stream::{self, AudioWriter, wav_header};
use crate::{CaptureStats, InputTime, LoopClock, RecordingConfig, RecordingError};

const AUDIO_BYTES: usize = 16;
pub(crate) const MAX_TAKES: usize = 4096;
const MAX_EVENTS: usize = 1_048_576;
const PARAMETER_CHECKPOINT: &str = "parameters.json";
const JOURNAL_PREFIX: &str = "recording-";
const MAX_PARAMETER_CHECKPOINT_BYTES: u64 = 16 * 1024 * 1024;

pub(crate) struct AudioFrame {
    pub frame: u64,
    pub samples: [f32; 2],
}

#[derive(Clone)]
pub(crate) enum Event {
    CountInComplete {
        frame: u64,
    },
    LoopMode {
        frame: u64,
        replace: bool,
    },
    Tempo {
        frame: u64,
        beat: f64,
        bpm: f64,
        initial: bool,
    },
    ProjectTempo(crate::ProjectTempo),
    Midi {
        frame: u64,
        pickup_frames: Option<u64>,
        event: MidiEvent,
    },
    Slot {
        frame: u64,
        track: usize,
        scene: Option<usize>,
        capture: Option<SlotCapture>,
    },
    SessionWrap(crate::SessionWrap),
}

pub(crate) fn valid_slot_capture(scene: Option<usize>, capture: Option<SlotCapture>) -> bool {
    capture.is_none_or(|capture| {
        scene.is_some()
            && capture.phase().is_finite()
            && capture.phase() >= 0.0
            && (0.0..=1.0).contains(&capture.gain())
    })
}

pub(crate) fn valid_session_tempo(beat: f64, bpm: f64) -> bool {
    (0.0..=1e8).contains(&beat) && (1.0..=999.0).contains(&bpm)
}

impl Event {
    pub(crate) fn frame(&self) -> u64 {
        match self {
            Self::CountInComplete { frame }
            | Self::Midi { frame, .. }
            | Self::Slot { frame, .. }
            | Self::LoopMode { frame, .. }
            | Self::Tempo { frame, .. } => *frame,
            Self::ProjectTempo(change) => change.frame,
            Self::SessionWrap(wrap) => wrap.frame,
        }
    }
}

#[derive(Deserialize, Serialize)]
enum WireEvent {
    CountInComplete {
        frame: u64,
    },
    EventLoss {
        #[serde(flatten)]
        stats: CaptureStats,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio_end: Option<u64>,
    },
    SessionWrap {
        frame: u64,
        landing: u64,
    },
    LoopMode {
        frame: u64,
        replace: bool,
    },
    Tempo {
        frame: u64,
        beat: f64,
        bpm: f64,
        initial: bool,
    },
    ProjectTempo(crate::ProjectTempo),
    Midi {
        frame: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pickup_frames: Option<u64>,
        track: usize,
        role: u16,
        channel: u8,
        kind: WireKind,
    },
    Slot {
        frame: u64,
        track: usize,
        scene: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capture: Option<WireSlotCapture>,
    },
}

#[derive(Deserialize, Serialize)]
struct WireSlotCapture {
    phase: f64,
    gain: f32,
}

#[derive(Deserialize, Serialize)]
enum WireKind {
    /// Read from journals written before note velocity was kept as a float.
    On(u64, u8, u8),
    NoteOn(u64, u8, f32),
    Off(u64, u8, u8),
    Cc(u8, u8),
    Controller(u8, f32),
    PolyPressure(u8, u8),
    Pressure(u8),
    Bend(u16),
    Program(u8),
    Expression(u64, u8, u8, f32),
    Articulation(u16),
    AllNotesOff,
}

impl TryFrom<Event> for WireEvent {
    type Error = RecordingError;

    fn try_from(value: Event) -> Result<Self, Self::Error> {
        Ok(match value {
            Event::CountInComplete { frame } => Self::CountInComplete { frame },
            Event::SessionWrap(wrap) => Self::SessionWrap {
                frame: wrap.frame,
                landing: wrap.landing,
            },
            Event::LoopMode { frame, replace } => Self::LoopMode { frame, replace },
            Event::ProjectTempo(change) => Self::ProjectTempo(change),
            Event::Tempo {
                frame,
                beat,
                bpm,
                initial,
            } => Self::Tempo {
                frame,
                beat,
                bpm,
                initial,
            },
            Event::Midi {
                frame,
                pickup_frames,
                event,
            } => {
                use MidiEventKind::*;
                let kind = match event.kind {
                    NoteOn {
                        note_id,
                        pitch,
                        velocity,
                    } => WireKind::NoteOn(note_id, pitch, velocity),
                    NoteOff {
                        note_id,
                        pitch,
                        velocity,
                    } => WireKind::Off(note_id, pitch, velocity),
                    Controller {
                        controller, value, ..
                    } => WireKind::Controller(controller, value),
                    ControlChange { controller, value } | AddressedPedal { controller, value } => {
                        WireKind::Cc(controller, value)
                    }
                    PolyPressure { pitch, value } => WireKind::PolyPressure(pitch, value),
                    ChannelPressure { value } => WireKind::Pressure(value),
                    PitchBend { value } => WireKind::Bend(value),
                    ProgramChange { program } => WireKind::Program(program),
                    Expression {
                        note_id,
                        pitch,
                        dimension,
                        value,
                    } => WireKind::Expression(
                        note_id,
                        pitch,
                        match dimension {
                            ExpressionDimension::Pitch => 0,
                            ExpressionDimension::Pressure => 1,
                            ExpressionDimension::Timbre => 2,
                        },
                        value,
                    ),
                    ArticulationAction { .. } => {
                        return Err(RecordingError::Data("generated articulation event"));
                    }
                    Articulation { index } => WireKind::Articulation(index),
                    AllNotesOff => WireKind::AllNotesOff,
                };
                Self::Midi {
                    frame,
                    pickup_frames,
                    track: event.track,
                    role: event.role,
                    channel: event.channel,
                    kind,
                }
            }
            Event::Slot {
                frame,
                track,
                scene,
                capture,
            } => Self::Slot {
                frame,
                track,
                scene,
                capture: capture.map(|capture| WireSlotCapture {
                    phase: capture.phase(),
                    gain: capture.gain(),
                }),
            },
        })
    }
}

impl TryFrom<WireEvent> for Event {
    type Error = RecordingError;

    fn try_from(value: WireEvent) -> Result<Self, Self::Error> {
        match value {
            WireEvent::EventLoss { stats, .. } => Err(RecordingError::EventLoss(stats)),
            WireEvent::CountInComplete { frame } => Ok(Self::CountInComplete { frame }),
            WireEvent::SessionWrap { frame, landing } if landing < frame => {
                Ok(Self::SessionWrap(crate::SessionWrap { frame, landing }))
            }
            WireEvent::SessionWrap { .. } => Err(RecordingError::Data("Session loop boundary")),
            WireEvent::LoopMode { frame, replace } => Ok(Self::LoopMode { frame, replace }),
            WireEvent::ProjectTempo(change) if change.valid() => Ok(Self::ProjectTempo(change)),
            WireEvent::ProjectTempo(_) => Err(RecordingError::Data("project tempo event")),
            WireEvent::Tempo {
                frame,
                beat,
                bpm,
                initial,
            } => {
                if !valid_session_tempo(beat, bpm) {
                    return Err(RecordingError::Data("Session tempo event"));
                }
                Ok(Self::Tempo {
                    frame,
                    beat,
                    bpm,
                    initial,
                })
            }
            WireEvent::Midi {
                frame,
                pickup_frames,
                track,
                role,
                channel,
                kind,
            } => {
                let kind = match kind {
                    WireKind::On(note_id, pitch, velocity) => MidiEventKind::NoteOn {
                        note_id,
                        pitch,
                        velocity: ndms_midi::normalized_velocity(velocity),
                    },
                    WireKind::NoteOn(note_id, pitch, velocity) => MidiEventKind::NoteOn {
                        note_id,
                        pitch,
                        velocity,
                    },
                    WireKind::Off(note_id, pitch, velocity) => MidiEventKind::NoteOff {
                        note_id,
                        pitch,
                        velocity,
                    },
                    WireKind::Controller(controller, value) => {
                        MidiEventKind::controller(controller, value)
                    }
                    WireKind::Cc(controller, value) => {
                        MidiEventKind::ControlChange { controller, value }
                    }
                    WireKind::PolyPressure(pitch, value) => {
                        MidiEventKind::PolyPressure { pitch, value }
                    }
                    WireKind::Pressure(value) => MidiEventKind::ChannelPressure { value },
                    WireKind::Bend(value) => MidiEventKind::PitchBend { value },
                    WireKind::Program(program) => MidiEventKind::ProgramChange { program },
                    WireKind::Expression(note_id, pitch, dimension, value) => {
                        MidiEventKind::Expression {
                            note_id,
                            pitch,
                            dimension: match dimension {
                                0 => ExpressionDimension::Pitch,
                                1 => ExpressionDimension::Pressure,
                                2 => ExpressionDimension::Timbre,
                                _ => return Err(RecordingError::Data("MIDI expression dimension")),
                            },
                            value,
                        }
                    }
                    WireKind::Articulation(index) => MidiEventKind::Articulation { index },
                    WireKind::AllNotesOff => MidiEventKind::AllNotesOff,
                };
                let event = MidiEvent {
                    frame_offset: 0,
                    track,
                    role,
                    channel,
                    kind,
                };
                if !valid_midi(event) {
                    return Err(RecordingError::Data("MIDI event range"));
                }
                Ok(Self::Midi {
                    frame,
                    pickup_frames,
                    event,
                })
            }
            WireEvent::Slot {
                frame,
                track,
                scene,
                capture,
            } => {
                let capture = capture.map(|capture| SlotCapture::new(capture.phase, capture.gain));
                if !valid_slot_capture(scene, capture) {
                    return Err(RecordingError::Data("Session capture state"));
                }
                Ok(Self::Slot {
                    frame,
                    track,
                    scene,
                    capture,
                })
            }
        }
    }
}

pub(crate) fn valid_midi(event: MidiEvent) -> bool {
    use MidiEventKind::*;
    event.channel < 16
        && match event.kind {
            NoteOn {
                pitch, velocity, ..
            } => pitch < 128 && (0.0..=1.0).contains(&velocity),
            NoteOff {
                pitch, velocity, ..
            } => pitch < 128 && velocity < 128,
            Controller {
                controller, value, ..
            } => ndms_midi::valid_controller_value(controller, value),
            ControlChange { controller, value } | AddressedPedal { controller, value } => {
                controller < 128 && value < 128
            }
            PolyPressure { pitch, value } => pitch < 128 && value < 128,
            ChannelPressure { value } => value < 128,
            PitchBend { value } => value < 16384,
            ProgramChange { program } => program < 128,
            Expression {
                pitch,
                dimension,
                value,
                ..
            } => {
                pitch < 128
                    && match dimension {
                        ExpressionDimension::Pitch => (-96.0..=96.0).contains(&value),
                        ExpressionDimension::Pressure | ExpressionDimension::Timbre => {
                            (0.0..=1.0).contains(&value)
                        }
                    }
            }
            Articulation { .. } | AllNotesOff => true,
            ArticulationAction { .. } => false,
        }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub(crate) struct Stop {
    pub frame: u64,
    pub stats: CaptureStats,
}

#[derive(Deserialize, Serialize)]
struct JournalConfig {
    #[serde(flatten)]
    capture: RecordingConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manual_bpm: Option<f64>,
}

fn validate_manual_bpm(bpm: Option<f64>) -> Result<(), RecordingError> {
    if bpm.is_some_and(|bpm| !(1.0..=999.0).contains(&bpm)) {
        return Err(RecordingError::Config);
    }
    Ok(())
}

pub struct Recording {
    pub(crate) config: RecordingConfig,
    pub(crate) manual_bpm: Option<f64>,
    pub(crate) events: Vec<Event>,
    pub(crate) parameters: Option<ParameterCheckpoint>,
    parameter_recovery_issue: Option<String>,
    directory: PathBuf,
    pub(crate) assets: PathBuf,
    pub(crate) takes: Vec<Take>,
    pub(crate) explicit_take: Option<usize>,
    stats: CaptureStats,
    interrupted: bool,
    // The project's index of every take track, once the project was edited during the take.
    pub(crate) tracks: Option<Vec<Option<usize>>>,
    // Where the internal lanes end if their source was deleted during the take.
    pub(crate) internal_end: Option<u64>,
}

#[derive(Clone)]
pub struct Take {
    pub start_frame: u64,
    pub frame_count: u64,
    pub audio: Vec<AudioTake>,
    pub(crate) capture_start: u64,
}

#[derive(Clone)]
pub struct AudioTake {
    pub track: usize,
    pub path: PathBuf,
    /// Length and losses at the sample rate of the file.
    pub frame_count: u64,
    pub missing_frames: u64,
    pub(crate) time: InputTime,
    /// Where the missing frames are in the take. The file holds silence there.
    pub gaps: Vec<Range<u64>>,
}

impl Recording {
    pub fn directory(&self) -> &Path {
        &self.directory
    }
    pub fn takes(&self) -> &[Take] {
        &self.takes
    }
    pub fn sample_rate(&self) -> u32 {
        self.config.sample_rate
    }
    pub fn selected_take(&self) -> Option<usize> {
        self.explicit_take
            .or_else(|| self.takes.len().checked_sub(1))
    }
    pub fn stats(&self) -> CaptureStats {
        self.stats
    }
    pub fn parameter_recovery_issue(&self) -> Option<&str> {
        self.parameter_recovery_issue.as_deref()
    }

    pub fn interrupted(&self) -> bool {
        self.interrupted
    }

    pub fn select_take(&mut self, index: usize) -> Result<(), RecordingError> {
        if index >= self.takes.len() {
            return Err(RecordingError::Data("take index"));
        }
        self.explicit_take = Some(index);
        Ok(())
    }

    /// Land on a project whose tracks changed during the take. `tracks` holds the current
    /// index of every track of the take, or nothing for a deleted track.
    pub fn follow_tracks(&mut self, tracks: Vec<Option<usize>>) {
        self.tracks = Some(tracks);
    }

    /// End every internal lane at this capture frame, where its source was deleted.
    pub fn end_internal_audio(&mut self, frame: u64) {
        self.internal_end = Some(frame);
    }

    /// The same material in the project's track order, without the lanes of deleted tracks.
    pub(crate) fn on_project_tracks(&self) -> Option<Self> {
        let tracks = self.tracks.as_ref()?;
        let place = |track: usize| tracks.get(track).copied().flatten();
        let lanes = self
            .config
            .audio
            .iter()
            .map(|route| place(route.track))
            .collect::<Vec<_>>();
        let mut config = self.config.clone();
        config.audio = (config.audio.into_iter().zip(&lanes))
            .filter_map(|(route, &track)| track.map(|track| crate::AudioRoute { track, ..route }))
            .collect();
        config.midi = (config.midi.into_iter())
            .filter_map(|route| place(route.track).map(|track| crate::MidiRoute { track, ..route }))
            .collect();
        let takes = (self.takes.iter().cloned())
            .map(|mut take| {
                take.audio = (take.audio.into_iter().zip(&lanes))
                    .filter_map(|(audio, &track)| track.map(|track| AudioTake { track, ..audio }))
                    .collect();
                take
            })
            .collect();
        let events = (self.events.iter().cloned())
            .filter_map(|event| match event {
                Event::Midi {
                    frame,
                    pickup_frames,
                    event,
                } => place(event.track).map(|track| Event::Midi {
                    frame,
                    pickup_frames,
                    event: MidiEvent { track, ..event },
                }),
                Event::Slot {
                    frame,
                    track,
                    scene,
                    capture,
                } => place(track).map(|track| Event::Slot {
                    frame,
                    track,
                    scene,
                    capture,
                }),
                event => Some(event),
            })
            .collect();
        Some(Self {
            config,
            events,
            takes,
            manual_bpm: self.manual_bpm,
            parameters: None,
            parameter_recovery_issue: None,
            directory: self.directory.clone(),
            assets: self.assets.clone(),
            explicit_take: self.explicit_take,
            stats: self.stats,
            interrupted: self.interrupted,
            tracks: None,
            internal_end: self.internal_end,
        })
    }

    /// Leave out the audio routes that no input ever reached, so that their tracks keep what they
    /// hold. Returns the tracks. A recording that would be left with nothing stays as it is.
    pub fn leave_out_unheard_audio(&mut self) -> Vec<usize> {
        let heard: Vec<bool> = (0..self.config.audio.len())
            .map(|lane| {
                (self.takes.iter()).any(|take| take.audio[lane].missing_frames < take.frame_count)
            })
            .collect();
        if self.takes.is_empty() || self.config.midi.is_empty() && !heard.contains(&true) {
            return Vec::new();
        }
        let tracks = (self.config.audio.iter().zip(&heard))
            .filter_map(|(route, heard)| (!heard).then_some(route.track))
            .collect();
        for take in &mut self.takes {
            let mut lanes = heard.iter();
            take.audio
                .retain(|_| *lanes.next().expect("one lane per route"));
        }
        let mut lanes = heard.iter();
        (self.config.audio).retain(|_| *lanes.next().expect("one lane per route"));
        tracks
    }

    /// Exclude audio lanes that were already landed when their tracks were disarmed mid-take.
    pub fn drop_audio_lanes(&mut self, lanes: &[usize]) {
        if lanes.is_empty() {
            return;
        }
        let mut keep = vec![true; self.config.audio.len()];
        for &lane in lanes {
            if let Some(slot) = keep.get_mut(lane) {
                *slot = false;
            }
        }
        for take in &mut self.takes {
            let mut flags = keep.iter();
            take.audio
                .retain(|_| *flags.next().expect("one lane per route"));
        }
        let mut flags = keep.iter();
        self.config
            .audio
            .retain(|_| *flags.next().expect("one lane per route"));
        if self.config.audio.is_empty() && self.config.midi.is_empty() && self.events.is_empty() {
            self.takes.clear();
        }
    }

    /// Discards the most recent pass from this candidate, retaining recovery files.
    pub fn discard_latest_take(&mut self) -> bool {
        let removed = self.takes.pop().is_some();
        if removed && let Some(parameters) = &mut self.parameters {
            parameters.discard(self.takes.len());
        }
        if let Some(index) = self.explicit_take {
            self.explicit_take = self.takes.len().checked_sub(1).map(|last| index.min(last));
        }
        removed
    }
}

pub(crate) struct Spool {
    audio: Vec<AudioWriter>,
    events: BufWriter<File>,
    journal: LockedJournal,
}

pub(crate) struct LockedJournal {
    directory: PathBuf,
    lock: File,
}

impl Drop for LockedJournal {
    fn drop(&mut self) {
        // Closing our file alone can leave a flock held by a copy briefly
        // inherited by a concurrently starting child process.
        let _ = self.lock.unlock();
    }
}

impl Spool {
    pub fn open(
        recovery_parent: &Path,
        config: &RecordingConfig,
        manual_bpm: Option<f64>,
    ) -> Result<Self, RecordingError> {
        validate_manual_bpm(manual_bpm)?;
        let parent = at(recovery_parent, recovery_parent.canonicalize())?;
        let directory = parent.join(format!("{JOURNAL_PREFIX}{}", Uuid::new_v4()));
        at(&directory, fs::create_dir(&directory))?;
        let lock_path = directory.join("lock");
        let lock = new_file(&lock_path)?;
        at(&lock_path, lock.lock())?;
        write_json(
            &directory.join("config.json"),
            &JournalConfig {
                capture: config.clone(),
                manual_bpm,
            },
        )?;
        let audio_dir = stream::audio_dir(&directory);
        at(&audio_dir, fs::create_dir(&audio_dir))?;
        let audio = (0..config.audio.len())
            .map(|lane| AudioWriter::new(&audio_dir, config, lane))
            .collect();
        let events = BufWriter::new(new_file(&directory.join("events.jsonl"))?);
        Ok(Self {
            audio,
            events,
            journal: LockedJournal { directory, lock },
        })
    }

    pub fn directory(&self) -> &Path {
        &self.journal.directory
    }

    pub fn anchor(
        &mut self,
        config: &RecordingConfig,
        manual_bpm: Option<f64>,
    ) -> Result<(), RecordingError> {
        let path = self.directory().join("config.json");
        atomic_json(
            &path,
            &JournalConfig {
                capture: config.clone(),
                manual_bpm,
            },
            true,
        )?;
        let audio = stream::audio_dir(self.directory());
        self.audio = (0..config.audio.len())
            .map(|lane| AudioWriter::new(&audio, config, lane))
            .collect();
        Ok(())
    }

    fn write_event(&mut self, path: &Path, event: WireEvent) -> Result<(), RecordingError> {
        serde_json::to_writer(&mut self.events, &event).map_err(|source| {
            RecordingError::Journal {
                path: path.to_owned(),
                source,
            }
        })?;
        at(path, self.events.write_all(b"\n"))
    }

    pub fn checkpoint_loss(
        &mut self,
        stats: CaptureStats,
        audio_end: Option<u64>,
        new_event_loss: bool,
    ) -> Result<(), RecordingError> {
        let path = self.directory().join("events.jsonl");
        self.write_event(&path, WireEvent::EventLoss { stats, audio_end })?;
        at(&path, self.events.flush())?;
        // A missing MIDI or Session event invalidates edits. Audio gaps can occur on
        // every drain, so flush those like PCM and sync them together at finish.
        if new_event_loss {
            at(&path, self.events.get_ref().sync_all())?;
        }
        Ok(())
    }

    pub fn drain(
        &mut self,
        audio: &mut [VecDeque<AudioFrame>],
        event_queues: [&mut Consumer<Event>; 3],
        rolling_bounds: Option<Range<u64>>,
        previews: &mut [TakePreview],
    ) -> Result<(bool, bool), RecordingError> {
        let mut wrote = false;
        let mut preview_changed = false;
        for (queue, writer) in audio.iter_mut().zip(&mut self.audio) {
            let mut audio_preview = previews
                .iter_mut()
                .find(|preview| preview.is_audio() && preview.track() == writer.track);
            let incoming = queue.len();
            let bounds = rolling_bounds
                .as_ref()
                .map(|bounds| writer.input_range(bounds));
            for packet in queue.drain(..) {
                if bounds
                    .as_ref()
                    .is_none_or(|bounds| bounds.contains(&packet.frame))
                {
                    if let Some(preview) = &mut audio_preview {
                        preview_changed |= preview.audio(&packet);
                    }
                    writer.write(packet)?;
                }
            }
            if incoming != 0 {
                writer.checkpoint()?;
                wrote = true;
            }
        }
        let path = self.directory().join("events.jsonl");
        let mut events_written = false;
        for queue in event_queues {
            for _ in 0..queue.slots() {
                let event = queue.pop().map_err(|_| RecordingError::Worker)?;
                if rolling_bounds.as_ref().is_none_or(|bounds| {
                    event.frame() < bounds.end
                        && (event.frame() >= bounds.start
                            || matches!(
                                event,
                                Event::Slot { .. }
                                    | Event::Tempo { .. }
                                    | Event::ProjectTempo(_)
                                    | Event::SessionWrap(_)
                            ))
                }) {
                    if !previews.is_empty()
                        && let Event::Midi { event: midi, .. } = event
                        && let Ok(index) =
                            previews.binary_search_by_key(&midi.track, TakePreview::track)
                    {
                        preview_changed |= previews[index].midi(&event);
                    }
                    self.write_event(&path, WireEvent::try_from(event)?)?;
                    events_written = true;
                }
            }
        }
        if events_written {
            at(&path, self.events.flush())?;
        }
        Ok((wrote || events_written, preview_changed))
    }

    pub fn finish(mut self) -> Result<LockedJournal, RecordingError> {
        for writer in &mut self.audio {
            writer.finish()?;
        }
        let path = self.directory().join("events.jsonl");
        at(&path, self.events.flush())?;
        at(&path, self.events.get_ref().sync_all())?;
        // Transfer ownership of the lock to the control thread with no gap
        // for external recovery between draining and writing the stop marker.
        Ok(self.journal)
    }
}

impl LockedJournal {
    pub fn recover_stopped(self, stop: Stop) -> Result<Recording, RecordingError> {
        ensure_regular_file(&self.directory.join("lock"))?;
        write_json(&self.directory.join("stop.json"), &stop)?;
        recover_locked(&self.directory, Some(stop))
    }
}

/// Finalizes an interrupted journal once its writer has released the directory lock.
/// Uses the last observed corrected frame when there is no durable stop marker.
pub fn recover(directory: &Path) -> Result<Recording, RecordingError> {
    let directory = at(directory, directory.canonicalize())?;
    let _lock = lock_existing(&directory)?;
    let stop_path = directory.join("stop.json");
    let stop = match fs::symlink_metadata(&stop_path) {
        Ok(_) => Some(read_json(&stop_path)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(source) => {
            return Err(RecordingError::Io {
                path: stop_path,
                source,
            });
        }
    };
    recover_locked(&directory, stop)
}

/// The bytes that one recovery journal takes on the disk.
pub fn journal_size(directory: &Path) -> Result<u64, RecordingError> {
    let mut size = 0;
    for entry in at(directory, fs::read_dir(directory))? {
        let entry = at(directory, entry)?;
        let path = entry.path();
        let info = at(&path, fs::symlink_metadata(&path))?;
        size += if info.is_dir() {
            journal_size(&path)?
        } else {
            info.len()
        };
    }
    Ok(size)
}

/// Deletes one recovery journal for good. A journal that still has a writer is left alone.
pub fn delete_journal(directory: &Path) -> Result<(), RecordingError> {
    let info = at(directory, fs::symlink_metadata(directory))?;
    let named = directory
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(JOURNAL_PREFIX))
        .is_some_and(|id| Uuid::parse_str(id).is_ok());
    if !info.is_dir() || !named {
        return Err(RecordingError::Data("not a recovery journal"));
    }
    // Windows does not remove a folder while a file in it is open.
    drop(lock_existing(directory)?);
    at(directory, fs::remove_dir_all(directory))
}

pub(crate) fn write_parameter_checkpoint(
    directory: &Path,
    parameters: &ParameterCheckpoint,
) -> Result<(), RecordingError> {
    let path = directory.join(PARAMETER_CHECKPOINT);
    let bytes = serde_json::to_vec(parameters).map_err(|source| RecordingError::Journal {
        path: path.clone(),
        source,
    })?;
    if bytes.len() as u64 > MAX_PARAMETER_CHECKPOINT_BYTES {
        return Err(RecordingError::Data("automation checkpoint too large"));
    }
    atomic_bytes(&path, &bytes, false)
}

fn read_parameter_checkpoint(
    directory: &Path,
) -> Result<Option<ParameterCheckpoint>, RecordingError> {
    let path = directory.join(PARAMETER_CHECKPOINT);
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Ok(info) if info.is_file() && info.len() <= MAX_PARAMETER_CHECKPOINT_BYTES => {
            read_json(&path).map(Some)
        }
        Ok(_) => Err(RecordingError::Data("invalid automation checkpoint file")),
        Err(source) => Err(RecordingError::Io { path, source }),
    }
}

fn recover_locked(directory: &Path, stop: Option<Stop>) -> Result<Recording, RecordingError> {
    let JournalConfig {
        capture: mut config,
        manual_bpm,
    } = read_json(&directory.join("config.json"))?;
    config.validate()?;
    validate_manual_bpm(manual_bpm)?;
    let (parameters, parameter_recovery_issue) = match read_parameter_checkpoint(directory) {
        Ok(parameters) => (parameters, None),
        Err(error) => (
            None,
            Some(format!("Automation could not be recovered. {error}")),
        ),
    };
    let mut stats = stop.map_or(CaptureStats::default(), |stop| stop.stats);
    let partial = stop.is_none();
    let (mut events, overrun_end) =
        read_events(&directory.join("events.jsonl"), partial, &mut stats)?;
    // Incomplete transitions cannot define replacement ranges for the Arrangement.
    let session_lost = stats.dropped_session_events > 0;
    if stats.dropped_midi_events > 0
        || (session_lost && config.audio.is_empty() && config.midi.is_empty())
    {
        return Err(RecordingError::EventLoss(stats));
    }
    if session_lost {
        // A consistent tempo prefix can still map retained inputs.
        events.retain(|event| !matches!(event, Event::Slot { .. } | Event::SessionWrap(_)));
    }
    // A Session-only pass starts when the callback acknowledges it, after journal creation.
    if config.session_slots
        && config.audio.is_empty()
        && config.midi.is_empty()
        && config.punch_in.is_none()
        && config.punch_out.is_none()
        && config.loop_frames.is_none()
        && let Some(Event::Tempo {
            frame,
            initial: true,
            ..
        }) = events.first()
    {
        if *frame < config.start_frame {
            return Err(RecordingError::Data(
                "Session pass starts before its journal",
            ));
        }
        config.start_frame = *frame;
    }
    let begin = config.begin();
    if events.iter().any(|event| {
        let valid = |frame| frame == begin && config.arrangement_pickups();
        match *event {
            Event::Midi {
                frame,
                pickup_frames: Some(frames),
                ..
            } => frames == 0 || !valid(frame),
            Event::CountInComplete { frame } => !valid(frame),
            _ => false,
        }
    }) {
        return Err(RecordingError::Data("MIDI count-in timing"));
    }
    if events.iter().any(|event| {
        matches!(event, Event::ProjectTempo(change)
            if change.count_in.is_some() && change.frame != begin)
    }) {
        return Err(RecordingError::Data("count-in tempo timing"));
    }
    let audio_dir = stream::audio_dir(directory);
    let streaming = match fs::symlink_metadata(&audio_dir) {
        Ok(info) if info.is_dir() => true,
        Ok(_) => return Err(RecordingError::Data("audio journal directory")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(source) => {
            return Err(RecordingError::Io {
                path: audio_dir,
                source,
            });
        }
    };
    let mut legacy = if streaming {
        Vec::new()
    } else {
        (0..config.audio.len())
            .map(|index| AudioReader::open(audio_path(directory, index), partial))
            .collect::<Result<Vec<_>, _>>()?
    };
    let mut observed = events
        .iter()
        .rfind(|event| {
            !matches!(
                event,
                Event::LoopMode { .. }
                    | Event::Midi {
                        pickup_frames: Some(_),
                        ..
                    }
            )
        })
        .map_or(begin, |event| event.frame().saturating_add(1));
    if partial {
        if streaming {
            observed = observed
                .max(overrun_end)
                .max(stream::observed_end(&audio_dir, &config)?);
        }
        for reader in &mut legacy {
            observed = observed.max(reader.end()?);
        }
    }
    if (events.iter()).any(|event| matches!(event, Event::ProjectTempo(_))) {
        // The edit moved the end of the take. The journal keeps the one it started with.
        config.punch_out = None;
    }
    let end = config.end(stop.map_or(observed, |stop| stop.frame));
    // A tempo edited but not played before the stop still moves the finished take.
    events.retain(|event| match event {
        Event::ProjectTempo(change) => change.frame <= end,
        event => event.frame() < end,
    });
    if begin == end
        || config.audio.is_empty()
            && parameters
                .as_ref()
                .is_none_or(ParameterCheckpoint::is_empty)
            && !events.iter().any(|event| match event {
                Event::Midi { frame, .. } => *frame >= begin,
                Event::Tempo { frame, initial, .. } => {
                    !session_lost && manual_bpm.is_none() && !initial && *frame >= begin
                }
                Event::Slot { scene, .. } => scene.is_some(),
                Event::LoopMode { .. }
                | Event::CountInComplete { .. }
                | Event::ProjectTempo(_)
                | Event::SessionWrap(_) => false,
            })
    {
        return Ok(Recording {
            config,
            manual_bpm,
            events,
            parameters,
            parameter_recovery_issue,
            directory: directory.to_owned(),
            assets: directory.to_owned(),
            takes: Vec::new(),
            explicit_take: None,
            stats,
            interrupted: partial,
            tracks: None,
            internal_end: None,
        });
    }

    // Audio laps keep the frames that they started with. The transport's follow every edit.
    let clock = if config.project_loop.is_some() && config.audio.is_empty() {
        let changes = events.iter().filter_map(|event| match event {
            Event::ProjectTempo(change) => Some(change),
            _ => None,
        });
        LoopClock::from_journal(&config, changes)?
    } else {
        LoopClock::new(config.capture_passes(), config.sample_rate)
    };
    let laps = clock.laps(end)?;
    let largest_take = laps
        .iter()
        .map(|lap| lap.end - lap.start)
        .max()
        .unwrap_or(0);
    if laps.is_empty()
        || config.audio.iter().any(|route| {
            let time = route.time(config.sample_rate);
            let frames = time.input_frame(largest_take) + time.frames_per_clock();
            frames > u64::from(u32::MAX - 36) / (4 * u64::from(route.channels))
        })
    {
        return Err(RecordingError::TakeSize);
    }
    if !streaming
        && config
            .audio
            .iter()
            .any(|route| !route.time(config.sample_rate).is_shared())
    {
        return Err(RecordingError::Data("audio journal rate"));
    }
    let assets = if streaming {
        audio_dir
    } else {
        let assets = directory.join(format!("takes-{}", Uuid::new_v4()));
        at(&assets, fs::create_dir(&assets))?;
        assets
    };

    let mut takes = Vec::with_capacity(laps.len());
    for (range, index) in laps.into_iter().zip(0..) {
        let capture_start = range.start;
        let frame_count = range.end - range.start;
        let mut takes_audio = Vec::with_capacity(config.audio.len());
        for (route_index, route) in config.audio.iter().enumerate() {
            let audio = if streaming {
                stream::seal(&assets, index, route_index, range.end, &config, partial)?
            } else {
                let path = assets.join(format!("{index}-{route_index}.wav"));
                let gaps = legacy[route_index].render(
                    &path,
                    config.sample_rate,
                    route.channels,
                    range.clone(),
                )?;
                AudioTake {
                    track: route.track,
                    path,
                    frame_count,
                    missing_frames: gaps.iter().map(|gap| gap.end - gap.start).sum(),
                    time: route.time(config.sample_rate),
                    gaps,
                }
            };
            takes_audio.push(audio);
        }
        takes.push(Take {
            start_frame: clock.lap_position(index).ok_or(RecordingError::TakeSize)?,
            frame_count,
            audio: takes_audio,
            capture_start,
        });
    }

    Ok(Recording {
        config,
        manual_bpm,
        events,
        parameters,
        parameter_recovery_issue,
        directory: directory.to_owned(),
        assets,
        takes,
        explicit_take: None,
        stats,
        interrupted: partial,
        tracks: None,
        internal_end: None,
    })
}

/// Snapshot a single audio lane from an active journal up to `stop_frame` so it can land
/// immediately when its track is disarmed while the rest of the take continues
/// (Nota ea4778c2 recording/EngineRecordingAudio.cpp 126-170).
pub(crate) fn snapshot_audio_lane(
    directory: &Path,
    lane: usize,
    stop_frame: u64,
    mut stats: CaptureStats,
) -> Result<Recording, RecordingError> {
    let JournalConfig {
        capture: mut config,
        manual_bpm,
    } = read_json(&directory.join("config.json"))?;
    config.validate()?;
    validate_manual_bpm(manual_bpm)?;
    let Some(route) = config.audio.get(lane).copied() else {
        return Err(RecordingError::Data("disarmed audio lane out of range"));
    };
    let (mut events, _) = read_events(&directory.join("events.jsonl"), true, &mut stats)?;
    events.retain(|event| {
        matches!(event, Event::Tempo { .. } | Event::ProjectTempo(_)) && event.frame() <= stop_frame
    });
    if events
        .iter()
        .any(|event| matches!(event, Event::ProjectTempo(_)))
    {
        config.punch_out = None;
    }
    let begin = config.begin();
    let end = config.end(stop_frame);
    let audio_dir = stream::audio_dir(directory);
    let mut single_config = config.clone();
    single_config.audio = vec![route];
    single_config.midi.clear();
    single_config.session_slots = false;
    if begin >= end {
        return Ok(Recording {
            config: single_config,
            manual_bpm,
            events,
            parameters: None,
            parameter_recovery_issue: None,
            directory: directory.to_owned(),
            assets: audio_dir,
            takes: Vec::new(),
            explicit_take: None,
            stats,
            interrupted: false,
            tracks: None,
            internal_end: None,
        });
    }
    let clock = LoopClock::new(config.capture_passes(), config.sample_rate);
    let laps = clock.laps(end)?;
    let mut takes = Vec::with_capacity(laps.len());
    for (range, index) in laps.into_iter().zip(0..) {
        let capture_start = range.start;
        let frame_count = range.end - range.start;
        let audio = stream::snapshot_lane(&audio_dir, index, lane, range.end, &config)?;
        takes.push(Take {
            start_frame: clock.lap_position(index).ok_or(RecordingError::TakeSize)?,
            frame_count,
            audio: vec![audio],
            capture_start,
        });
    }
    Ok(Recording {
        config: single_config,
        manual_bpm,
        events,
        parameters: None,
        parameter_recovery_issue: None,
        directory: directory.to_owned(),
        assets: audio_dir,
        takes,
        explicit_take: None,
        stats,
        interrupted: false,
        tracks: None,
        internal_end: None,
    })
}

/// A tempo edit carries every point of the Tempo lane that it wrote.
const MAX_EVENT_BYTES: u64 = 1 << 20;

fn read_events(
    path: &Path,
    partial: bool,
    stats: &mut CaptureStats,
) -> Result<(Vec<Event>, u64), RecordingError> {
    let mut events: Vec<Event> = Vec::new();
    let mut overrun_end = 0;
    let mut reader = BufReader::new(existing_file(path)?);
    let mut line = Vec::new();
    while at(
        path,
        reader
            .by_ref()
            .take(MAX_EVENT_BYTES)
            .read_until(b'\n', &mut line),
    )? != 0
    {
        if events.len() == MAX_EVENTS || line.len() as u64 == MAX_EVENT_BYTES {
            return Err(RecordingError::TakeSize);
        }
        if !line.ends_with(b"\n") {
            if partial {
                break;
            }
            return Err(RecordingError::Data("truncated event journal"));
        }
        let wire: WireEvent =
            serde_json::from_slice(&line).map_err(|source| RecordingError::Journal {
                path: path.to_owned(),
                source,
            })?;
        match wire {
            WireEvent::EventLoss {
                stats: loss,
                audio_end,
            } => {
                if loss.dropped_audio_frames > 0 {
                    overrun_end = overrun_end.max(audio_end.unwrap_or_default());
                    stats.dropped_audio_frames =
                        stats.dropped_audio_frames.max(loss.dropped_audio_frames);
                }
                stats.dropped_session_events = stats
                    .dropped_session_events
                    .max(loss.dropped_session_events);
                stats.dropped_midi_events = stats.dropped_midi_events.max(loss.dropped_midi_events);
            }
            event => events.push(event.try_into()?),
        }
        line.clear();
    }
    events.sort_by_key(|event| event.frame());
    Ok((events, overrun_end))
}

struct AudioReader {
    path: PathBuf,
    reader: BufReader<File>,
    remaining: u64,
    next: Option<AudioFrame>,
}

impl AudioReader {
    fn open(path: PathBuf, partial: bool) -> Result<Self, RecordingError> {
        let file = existing_file(&path)?;
        let len = at(&path, file.metadata())?.len();
        if !partial && len % AUDIO_BYTES as u64 != 0 {
            return Err(RecordingError::Data("truncated audio journal"));
        }
        let mut reader = Self {
            path,
            reader: BufReader::with_capacity(64 * 1024, file),
            remaining: len / AUDIO_BYTES as u64,
            next: None,
        };
        reader.advance()?;
        Ok(reader)
    }

    fn end(&mut self) -> Result<u64, RecordingError> {
        if self.remaining == 0 {
            return Ok(self
                .next
                .as_ref()
                .map_or(0, |next| next.frame.saturating_add(1)));
        }
        let at_frame = self.remaining * AUDIO_BYTES as u64;
        at(&self.path, self.reader.seek(SeekFrom::Start(at_frame)))?;
        let frame = read_frame(&mut self.reader, &self.path)?.frame;
        at(
            &self.path,
            self.reader.seek(SeekFrom::Start(AUDIO_BYTES as u64)),
        )?;
        Ok(frame.saturating_add(1))
    }

    fn advance(&mut self) -> Result<(), RecordingError> {
        if self.remaining == 0 {
            self.next = None;
            return Ok(());
        }
        let next = read_frame(&mut self.reader, &self.path)?;
        if self
            .next
            .as_ref()
            .is_some_and(|current| current.frame >= next.frame)
        {
            return Err(RecordingError::Data("audio journal frame order"));
        }
        self.next = Some(next);
        self.remaining -= 1;
        Ok(())
    }

    fn render(
        &mut self,
        path: &Path,
        rate: u32,
        channels: u16,
        range: Range<u64>,
    ) -> Result<Vec<Range<u64>>, RecordingError> {
        let mut out = BufWriter::with_capacity(64 * 1024, new_file(path)?);
        let width = usize::from(channels) * 4;
        let bytes = ((range.end - range.start) * width as u64) as u32;
        at(path, out.write_all(&wav_header(rate, channels, bytes)))?;

        let mut cursor = range.start;
        let mut missing = Vec::new();
        while let Some(packet) = &self.next {
            if packet.frame >= range.end {
                break;
            }
            if packet.frame >= cursor {
                let gap = packet.frame - cursor;
                at(path, write_silence(&mut out, gap * width as u64))?;
                let from = cursor - range.start;
                stream::push_gap(&mut missing, from..from + gap);
                let mut samples = [0; 8];
                samples[..4].copy_from_slice(&packet.samples[0].to_le_bytes());
                samples[4..].copy_from_slice(&packet.samples[1].to_le_bytes());
                at(path, out.write_all(&samples[..width]))?;
                cursor = packet.frame + 1;
            }
            self.advance()?;
        }
        let gap = range.end - cursor;
        at(path, write_silence(&mut out, gap * width as u64))?;
        at(path, out.flush())?;
        at(path, out.get_ref().sync_all())?;
        let from = cursor - range.start;
        stream::push_gap(&mut missing, from..from + gap);
        Ok(missing)
    }
}

fn read_frame(reader: &mut BufReader<File>, path: &Path) -> Result<AudioFrame, RecordingError> {
    let mut bytes = [0; AUDIO_BYTES];
    at(path, reader.read_exact(&mut bytes))?;
    let frame = u64::from_le_bytes(bytes[..8].try_into().expect("fixed frame field"));
    let samples = [
        f32::from_le_bytes(bytes[8..12].try_into().expect("fixed left sample field")),
        f32::from_le_bytes(bytes[12..16].try_into().expect("fixed right sample field")),
    ];
    if samples.iter().any(|sample| !sample.is_finite()) {
        return Err(RecordingError::Data("nonfinite journal sample"));
    }
    Ok(AudioFrame { frame, samples })
}

fn write_silence(writer: &mut BufWriter<File>, mut bytes: u64) -> io::Result<()> {
    const ZEROS: [u8; 8192] = [0; 8192];
    while bytes > 0 {
        let count = bytes.min(ZEROS.len() as u64);
        writer.write_all(&ZEROS[..count as usize])?;
        bytes -= count;
    }
    Ok(())
}

fn audio_path(directory: &Path, index: usize) -> PathBuf {
    directory.join(format!("audio-{index}.raw"))
}

fn lock_existing(directory: &Path) -> Result<LockedJournal, RecordingError> {
    let path = directory.join("lock");
    ensure_regular_file(&path)?;
    let lock = at(&path, OpenOptions::new().read(true).write(true).open(&path))?;
    lock.try_lock().map_err(|error| RecordingError::Io {
        path,
        source: error.into(),
    })?;
    Ok(LockedJournal {
        directory: directory.to_owned(),
        lock,
    })
}

pub(crate) fn new_file(path: &Path) -> Result<File, RecordingError> {
    at(
        path,
        OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path),
    )
}

pub(crate) fn existing_file(path: &Path) -> Result<File, RecordingError> {
    ensure_regular_file(path)?;
    at(path, File::open(path))
}

pub(crate) fn ensure_regular_file(path: &Path) -> Result<(), RecordingError> {
    if !at(path, fs::symlink_metadata(path))?.is_file() {
        return Err(RecordingError::Data("journal entry is not a regular file"));
    }
    Ok(())
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<(), RecordingError> {
    atomic_json(path, value, false)
}

fn atomic_json(path: &Path, value: &impl Serialize, replace: bool) -> Result<(), RecordingError> {
    let bytes = serde_json::to_vec(value).map_err(|source| RecordingError::Journal {
        path: path.to_owned(),
        source,
    })?;
    atomic_bytes(path, &bytes, replace)
}

fn atomic_bytes(path: &Path, bytes: &[u8], replace: bool) -> Result<(), RecordingError> {
    let mut file = at(
        path,
        tempfile::NamedTempFile::new_in(path.parent().expect("journal file has a directory")),
    )?;
    at(path, file.write_all(bytes))?;
    at(path, file.as_file().sync_all())?;
    let persisted = if replace {
        file.persist(path)
    } else {
        file.persist_noclobber(path)
    };
    persisted.map_err(|error| RecordingError::Io {
        path: path.to_owned(),
        source: error.error,
    })?;
    Ok(())
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, RecordingError> {
    serde_json::from_reader(BufReader::new(existing_file(path)?)).map_err(|source| {
        RecordingError::Journal {
            path: path.to_owned(),
            source,
        }
    })
}

pub(crate) fn at<T>(path: &Path, result: io::Result<T>) -> Result<T, RecordingError> {
    result.map_err(|source| RecordingError::Io {
        path: path.to_owned(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_journal_is_deleted_alone_and_only_after_its_writer_is_done() {
        let root = tempfile::tempdir().unwrap();
        let config = || RecordingConfig {
            generation: 1,
            sample_rate: 48_000,
            start_frame: 0,
            punch_in: None,
            punch_out: None,
            loop_frames: None,
            project_loop: None,
            audio: vec![],
            midi: vec![],
            session_slots: false,
            audio_queue_frames: 0,
            event_queue_capacity: 8,
        };
        let open = || Spool::open(root.path(), &config(), None).unwrap();
        let (spool, other) = (open(), open());
        let journal = spool.directory().to_owned();
        assert!(matches!(
            delete_journal(&journal),
            Err(RecordingError::Io { .. })
        ));
        assert!(journal.join("config.json").is_file());

        drop(spool);
        let bytes = fs::metadata(journal.join("config.json")).unwrap().len();
        assert_eq!(journal_size(&journal).unwrap(), bytes);
        fs::write(stream::audio_dir(&journal).join("block"), [0; 40]).unwrap();
        assert_eq!(journal_size(&journal).unwrap(), bytes + 40);
        delete_journal(&journal).unwrap();
        assert!(!journal.exists());
        assert!(other.directory().join("config.json").is_file());

        let project = root.path().join("song.nota");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("lock"), "").unwrap();
        for path in [&project, root.path()] {
            assert!(matches!(
                delete_journal(path),
                Err(RecordingError::Data("not a recovery journal"))
            ));
        }
        assert!(project.join("lock").is_file());
    }

    #[test]
    fn note_velocity_round_trips_and_older_journals_still_open() {
        let velocity = |line: &str| {
            let Event::Midi { event, .. } =
                Event::try_from(serde_json::from_str::<WireEvent>(line).unwrap()).unwrap()
            else {
                panic!("{line}");
            };
            let MidiEventKind::NoteOn { velocity, .. } = event.kind else {
                panic!("{line}");
            };
            velocity
        };
        for byte in [1, 64, 100, 127] {
            let line = format!(
                r#"{{"Midi":{{"frame":9,"track":0,"role":0,"channel":2,"kind":{{"On":[1,60,{byte}]}}}}}}"#
            );
            assert_eq!(velocity(&line), ndms_midi::normalized_velocity(byte));
        }
        let steps = (1..=20_000).map(|step| step as f32 / 20_000.0);
        for value in steps.chain([f32::MIN_POSITIVE, f32::EPSILON, 1.0 - f32::EPSILON / 2.0]) {
            let event = Event::Midi {
                frame: 9,
                pickup_frames: None,
                event: MidiEvent {
                    frame_offset: 0,
                    track: 0,
                    role: 0,
                    channel: 2,
                    kind: MidiEventKind::NoteOn {
                        note_id: 1,
                        pitch: 60,
                        velocity: value,
                    },
                },
            };
            let line = serde_json::to_string(&WireEvent::try_from(event).unwrap()).unwrap();
            assert_eq!(velocity(&line).to_bits(), value.to_bits(), "{line}");
        }
    }

    #[test]
    fn drained_journal_stays_exclusive_until_the_control_thread_finishes() {
        let scratch = tempfile::tempdir().unwrap();
        let directory = scratch.path();
        new_file(&directory.join("lock")).unwrap();
        let spool = Spool {
            audio: vec![],
            events: BufWriter::new(new_file(&directory.join("events.jsonl")).unwrap()),
            journal: lock_existing(directory).unwrap(),
        };
        let journal = std::thread::spawn(move || spool.finish().unwrap())
            .join()
            .unwrap();
        assert!(lock_existing(directory).is_err());
        drop(journal);
        lock_existing(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn completed_journal_unlocks_even_when_a_child_still_has_a_descriptor() {
        let scratch = tempfile::tempdir().unwrap();
        let directory = scratch.path();
        new_file(&directory.join("lock")).unwrap();
        let guard = lock_existing(directory).unwrap();
        // A duplicate models the open file description shared between fork and exec.
        let inherited = guard.lock.try_clone().unwrap();
        assert!(lock_existing(directory).is_err());
        drop(guard);
        let _next = lock_existing(directory).unwrap();
        drop(inherited);
    }
}
