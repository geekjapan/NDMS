// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Capture and monitor separation follows Nota ea4778c2.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ndms_midi::MidiEvent;
use rtrb::{Consumer, Producer, RingBuffer};

use crate::preview::TakePreview;
use crate::spool::{AudioFrame, Event, LockedJournal, Spool, Stop, write_parameter_checkpoint};
use crate::{
    CaptureStats, InputTime, LoopClock, ProjectLoop, Recording, RecordingConfig, RecordingError,
};

const STOPPED: u64 = 1 << 63;

/// Timeline placement resolved when the rolling renderer acknowledges the first sample.
#[derive(Clone, Copy)]
pub struct RecordingSpan {
    pub start: u64,
    pub punch_in: Option<u64>,
    pub punch_out: Option<u64>,
    pub loop_frames: Option<u64>,
    pub project_loop: Option<ProjectLoop>,
}

struct RollingBounds {
    begin: u64,
    midi_laps: Option<LoopClock>,
}

fn configured_laps(config: &RecordingConfig) -> Option<LoopClock> {
    (config.loop_frames.is_some() && !config.midi.is_empty())
        .then(|| LoopClock::new(config.midi_passes(), config.sample_rate))
}

type ResolveSpan = dyn Fn() -> Option<Result<RecordingSpan, RecordingError>> + Send;

struct Shared {
    generation: u64,
    begin: u64,
    /// The exclusive end of the accepted frames. A tempo edit can move the end of a take.
    end: AtomicU64,
    arrangement_pickups: bool,
    rolling: OnceLock<RollingBounds>,
    active: AtomicU64,
    failed: AtomicBool,
    stale: AtomicU64,
    overflow: AtomicU64,
    overrun_end: AtomicU64,
    midi_loss: AtomicU64,
    session_loss: AtomicU64,
    invalid: AtomicU64,
    audio_end: Box<[AtomicU64]>,
    audio_stop: Box<[AtomicU64]>,
}

impl Shared {
    fn new(config: &RecordingConfig) -> Self {
        Self {
            generation: config.generation,
            begin: config.begin(),
            end: AtomicU64::new(config.punch_out.unwrap_or(u64::MAX)),
            arrangement_pickups: config.arrangement_pickups(),
            rolling: OnceLock::new(),
            active: AtomicU64::new(0),
            failed: AtomicBool::new(false),
            stale: AtomicU64::new(0),
            overflow: AtomicU64::new(0),
            overrun_end: AtomicU64::new(0),
            midi_loss: AtomicU64::new(0),
            session_loss: AtomicU64::new(0),
            invalid: AtomicU64::new(0),
            audio_end: (0..config.audio.len())
                .map(|_| AtomicU64::new(config.start_frame))
                .collect(),
            audio_stop: (0..config.audio.len())
                .map(|_| AtomicU64::new(u64::MAX))
                .collect(),
        }
    }

    fn enter(&self, generation: u64) -> Option<Callback<'_>> {
        let state = self.active.fetch_add(1, Ordering::AcqRel);
        let callback = Callback(&self.active);
        if state & STOPPED != 0 || self.failed.load(Ordering::Relaxed) {
            return None;
        }
        if generation != self.generation {
            self.stale.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        Some(callback)
    }

    fn stats(&self) -> CaptureStats {
        CaptureStats {
            stale_callbacks: self.stale.load(Ordering::Relaxed),
            dropped_audio_frames: self.overflow.load(Ordering::Acquire),
            dropped_midi_events: self.midi_loss.load(Ordering::Relaxed),
            dropped_session_events: self.session_loss.load(Ordering::Relaxed),
            invalid_callbacks: self.invalid.load(Ordering::Relaxed),
        }
    }

    fn bounds(&self) -> std::ops::Range<u64> {
        let begin = self
            .rolling
            .get()
            .map_or(self.begin, |rolling| rolling.begin);
        begin..self.end()
    }

    fn end(&self) -> u64 {
        self.end.load(Ordering::Acquire)
    }

    fn accepts(&self, frame: u64) -> bool {
        self.bounds().contains(&frame)
    }
}

struct Callback<'a>(&'a AtomicU64);

impl Drop for Callback<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

pub struct CaptureStream {
    pub audio: Vec<AudioInput>,
    pub midi: MidiInput,
    pub session: SessionInput,
}

pub struct AudioInput {
    shared: Arc<Shared>,
    producer: Producer<AudioFrame>,
    route: usize,
    time: InputTime,
    delay: u64,
    next_frame: u64,
}

impl AudioInput {
    /// Current queue space. Producers may use it to pace synthetic or offline input.
    pub fn available_frames(&self) -> usize {
        self.producer.slots()
    }

    /// Time is on the caller's common capture clock before physical latency compensation.
    /// An input at another rate counts that clock in its own frames, as `InputTime` maps them.
    /// Returns the number of frames accepted for disk capture.
    pub fn push(&mut self, generation: u64, start_frame: u64, frames: &[[f32; 2]]) -> usize {
        self.push_frames(generation, start_frame, frames.len(), |index| frames[index])
    }

    /// Reads only frames admitted to the queue. Use this to map native sample formats and
    /// channels directly from the device buffer without allocating conversion storage.
    pub fn push_frames(
        &mut self,
        generation: u64,
        start_frame: u64,
        frame_count: usize,
        mut samples_at: impl FnMut(usize) -> [f32; 2],
    ) -> usize {
        let Some(_callback) = self.shared.enter(generation) else {
            return 0;
        };
        let Some(end) = start_frame.checked_add(frame_count as u64) else {
            self.shared.invalid.fetch_add(1, Ordering::Relaxed);
            return 0;
        };
        if frame_count == 0 {
            return 0;
        }
        if start_frame < self.next_frame {
            self.shared.invalid.fetch_add(1, Ordering::Relaxed);
        }
        let bounds = self.time.input_range(&self.shared.bounds());
        let raw_begin = start_frame
            .max(self.next_frame)
            .max(bounds.start.saturating_add(self.delay));
        self.next_frame = self.next_frame.max(end);
        let lane_stop = self.shared.audio_stop[self.route].load(Ordering::Acquire);
        let raw_end = end.min(bounds.end.min(lane_stop).saturating_add(self.delay));
        let start = raw_begin
            .saturating_sub(start_frame)
            .min(frame_count as u64) as usize;
        let len = raw_end.saturating_sub(raw_begin) as usize;
        let accepted = len.min(self.producer.slots());
        for index in 0..accepted {
            let samples = samples_at(start + index)
                .map(|sample| if sample.is_finite() { sample } else { 0.0 });
            let packet = AudioFrame {
                frame: raw_begin - self.delay + index as u64,
                samples,
            };
            debug_assert!(self.producer.slots() > 0);
            let _ = self.producer.push(packet);
        }
        if accepted < len {
            // Publish the corrected end even when no later packet can reveal the gap.
            self.shared
                .overrun_end
                .fetch_max(self.time.clock_end(raw_end - self.delay), Ordering::Relaxed);
            self.shared
                .overflow
                .fetch_add((len - accepted) as u64, Ordering::Release);
        }
        self.shared.audio_end[self.route].store(
            self.time
                .clock_frame(self.next_frame.saturating_sub(self.delay)),
            Ordering::Release,
        );
        accepted
    }
}

pub struct MidiInput {
    shared: Arc<Shared>,
    producer: Producer<Event>,
    tracks: Box<[usize]>,
}

impl MidiInput {
    pub fn push(&mut self, generation: u64, start_frame: u64, events: &[MidiEvent]) -> usize {
        self.push_events(generation, start_frame, None, events)
    }

    /// Queue MIDI played before an Arrangement take's first frame. Pickups do not extend
    /// the captured audio span or create a take when stopped before playback starts.
    pub fn push_pickup(
        &mut self,
        generation: u64,
        frames_before: u64,
        events: &[MidiEvent],
    ) -> usize {
        if !self.shared.arrangement_pickups || frames_before == 0 {
            return 0;
        }
        self.push_events(
            generation,
            self.shared.bounds().start,
            Some(frames_before),
            events,
        )
    }

    fn push_events(
        &mut self,
        generation: u64,
        start_frame: u64,
        pickup_frames: Option<u64>,
        events: &[MidiEvent],
    ) -> usize {
        let Some(_callback) = self.shared.enter(generation) else {
            return 0;
        };
        let mut accepted = 0;
        let mut dropped = 0;
        for &event in events {
            if self.tracks.binary_search(&event.track).is_err()
                || matches!(
                    event.kind,
                    ndms_midi::MidiEventKind::ArticulationAction { .. }
                )
            {
                continue;
            }
            let Some(frame) = start_frame.checked_add(u64::from(event.frame_offset)) else {
                self.shared.invalid.fetch_add(1, Ordering::Relaxed);
                continue;
            };
            if !self.shared.accepts(frame) {
                continue;
            }
            if !crate::spool::valid_midi(event)
                || pickup_frames.is_some() && event.frame_offset != 0
            {
                self.shared.invalid.fetch_add(1, Ordering::Relaxed);
                dropped += 1;
            } else if self
                .producer
                .push(Event::Midi {
                    frame,
                    pickup_frames,
                    event,
                })
                .is_ok()
            {
                accepted += 1;
            } else {
                dropped += 1;
            }
        }
        if dropped > 0 {
            self.shared.midi_loss.fetch_add(dropped, Ordering::Relaxed);
        }
        accepted
    }
}

pub struct SessionInput {
    shared: Arc<Shared>,
    producer: Producer<Event>,
    enabled: bool,
}

impl SessionInput {
    /// Upstream losses must survive finalization and recovery even if this queue never filled.
    pub fn invalidate(&self) {
        self.shared.session_loss.fetch_max(1, Ordering::Relaxed);
    }

    /// An initial slot may be supplied before punch-in so it lands at the punch boundary.
    pub fn change(
        &mut self,
        generation: u64,
        frame: u64,
        track: usize,
        scene: Option<usize>,
    ) -> bool {
        self.change_with_capture(generation, frame, track, scene, None)
    }

    /// Queue a transition and the exact source state observed when the slot launched.
    pub fn change_with_capture(
        &mut self,
        generation: u64,
        frame: u64,
        track: usize,
        scene: Option<usize>,
        capture: Option<ndms_midi::SlotCapture>,
    ) -> bool {
        if !crate::spool::valid_slot_capture(scene, capture) {
            return false;
        }
        let Some(_callback) = self.shared.enter(generation) else {
            return false;
        };
        if !self.enabled || frame >= self.shared.end() {
            return false;
        }
        Self::push(
            &mut self.producer,
            &self.shared,
            Event::Slot {
                frame,
                track,
                scene,
                capture,
            },
        )
    }

    /// Queue the actual loop seam before any transitions from its next lap.
    pub fn wrapped(&mut self, generation: u64, wrap: crate::SessionWrap) -> bool {
        let Some(_callback) = self.shared.enter(generation) else {
            return false;
        };
        if !self.enabled || wrap.frame >= self.shared.end() || wrap.landing >= wrap.frame {
            return false;
        }
        Self::push(&mut self.producer, &self.shared, Event::SessionWrap(wrap))
    }

    /// Queue the observed Session BPM at its absolute transport frame and live beat.
    /// An initial snapshot anchors the take without adding a tempo step.
    pub fn tempo(
        &mut self,
        generation: u64,
        frame: u64,
        beat: f64,
        bpm: f64,
        initial: bool,
    ) -> bool {
        let Some(_callback) = self.shared.enter(generation) else {
            return false;
        };
        if !self.enabled || frame >= self.shared.end() {
            return false;
        }
        if !crate::spool::valid_session_tempo(beat, bpm) {
            self.shared.session_loss.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        Self::push(
            &mut self.producer,
            &self.shared,
            Event::Tempo {
                frame,
                beat,
                bpm,
                initial,
            },
        )
    }

    /// Queue a project tempo edit that the take continues through.
    pub fn project_tempo(&mut self, generation: u64, change: crate::ProjectTempo) -> bool {
        let Some(_callback) = self.shared.enter(generation) else {
            return false;
        };
        if !self.enabled || change.frame >= self.shared.end() || !change.valid() {
            return false;
        }
        Self::push(
            &mut self.producer,
            &self.shared,
            Event::ProjectTempo(change),
        )
    }

    fn push(producer: &mut Producer<Event>, shared: &Shared, event: Event) -> bool {
        if producer.push(event).is_err() {
            shared.session_loss.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        true
    }
}

pub struct Recorder {
    midi_laps: Option<LoopClock>,
    preview_modes: std::collections::BTreeMap<u64, bool>,
    control_events: Producer<Event>,
    directory: PathBuf,
    shared: Arc<Shared>,
    worker: Option<JoinHandle<Result<LockedJournal, RecordingError>>>,
    flush_requests: mpsc::Sender<mpsc::Sender<()>>,
    previews: Option<Arc<Mutex<Vec<TakePreview>>>>,
}

impl Recorder {
    /// Location of the interrupted-take journal and preserved audio.
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn stats(&self) -> CaptureStats {
        self.shared.stats()
    }

    pub fn take_preview(&self) -> Option<TakePreview> {
        self.previews.as_ref()?.try_lock().ok()?.first().cloned()
    }

    pub fn take_previews(&self) -> Option<Vec<TakePreview>> {
        Some(self.previews.as_ref()?.try_lock().ok()?.clone())
    }

    /// A stable playback snapshot. A missed UI poll leaves the current schedule playing.
    pub fn midi_replay(&self, now: u64) -> Option<crate::MidiReplay> {
        let laps = self.midi_laps()?;
        let previews = self.previews.as_ref()?.try_lock().ok()?;
        let lanes: Vec<_> = previews
            .iter()
            .filter_map(|p| p.replay.clone())
            .filter(|events| !events.is_empty())
            .collect();
        let latest = previews.iter().filter_map(|p| p.latest_midi(now)).max()?;
        let held = previews
            .iter()
            .flat_map(TakePreview::notes)
            .any(|n| n.start <= now && n.end.is_none_or(|end| end > now));
        let last = laps.lap_at(if held { now } else { latest });
        Some(crate::MidiReplay {
            lanes,
            laps: laps.clone(),
            last,
            latest,
            replace: self.preview_replace_start(&previews, now),
            tracks: None,
        })
    }

    /// A Replace pass only supersedes earlier passes once a key goes down on any armed lane.
    pub fn preview_replace_start(&self, previews: &[TakePreview], now: u64) -> Option<u64> {
        let laps = self.midi_laps()?;
        previews
            .iter()
            .flat_map(TakePreview::notes)
            .filter(|note| note.start <= now)
            .filter_map(|note| laps.lap_start(laps.lap_at(note.start)))
            .filter(|&frame| {
                frame > self.shared.bounds().start
                    && self
                        .preview_modes
                        .range(..=frame)
                        .next_back()
                        .is_some_and(|(_, replace)| *replace)
            })
            .max()
    }

    /// Persist callback acknowledgement so recovery can retain lead-in MIDI even if no
    /// regular MIDI followed. A stopped/canceled take still uses its explicit stop frame.
    pub fn complete_count_in(&mut self) -> Result<(), RecordingError> {
        if !self.shared.arrangement_pickups {
            return Ok(());
        }
        self.control_events
            .push(Event::CountInComplete {
                frame: self.shared.begin,
            })
            .map_err(|_| RecordingError::Worker)
    }

    /// Queue a mode for the first pass boundary after the capture clock position.
    pub fn set_loop_record_mode(
        &mut self,
        position: u64,
        replace: bool,
    ) -> Result<(), RecordingError> {
        let Some(laps) = self.midi_laps() else {
            return Ok(());
        };
        let begin = self.shared.bounds().start;
        let frame = if position < begin {
            begin
        } else {
            laps.lap_start(laps.lap_at(position).saturating_add(1))
                .ok_or(RecordingError::TakeSize)?
        };
        self.queue_loop_mode(frame, replace)
    }

    fn queue_loop_mode(&mut self, frame: u64, replace: bool) -> Result<(), RecordingError> {
        self.control_events
            .push(Event::LoopMode { frame, replace })
            .map_err(|_| RecordingError::Worker)?;
        self.preview_modes.insert(frame, replace);
        Ok(())
    }

    fn midi_laps(&self) -> Option<&LoopClock> {
        (self.midi_laps.as_ref()).or_else(|| self.shared.rolling.get()?.midi_laps.as_ref())
    }

    /// Wrap the recorded notes at the loop end of an edited project tempo. A mode that waits for
    /// the next lap waits for its new start.
    pub fn follow_loop(&mut self, change: &crate::ProjectTempo) -> Result<(), RecordingError> {
        let Some(mut laps) = self.midi_laps().cloned() else {
            return Ok(());
        };
        laps.edit(change)?;
        let waiting = self
            .preview_modes
            .split_off(&change.frame.saturating_add(1));
        let next = [
            Some(change.frame).filter(|&frame| laps.lap_start(laps.lap_at(frame)) == Some(frame)),
            laps.lap_start(laps.lap_at(change.frame).saturating_add(1)),
        ];
        self.midi_laps = Some(laps);
        if let (Some(replace), Some(frame)) = (
            waiting.into_values().next_back(),
            next.into_iter().flatten().next(),
        ) {
            self.queue_loop_mode(frame, replace)?;
        }
        Ok(())
    }

    /// Accept frames past the end that the take started with. `finish` cuts it at its stop frame.
    pub fn open_end(&self) {
        self.shared.end.store(u64::MAX, Ordering::Release);
    }

    /// Journal a project tempo edit that a take without a Session pass continues through.
    pub fn project_tempo(&mut self, change: crate::ProjectTempo) -> Result<(), RecordingError> {
        if !change.valid() {
            return Err(RecordingError::Data("project tempo event"));
        }
        self.control_events
            .push(Event::ProjectTempo(change))
            .map_err(|_| RecordingError::Worker)
    }

    pub fn rolling_ready(&self) -> bool {
        self.shared.rolling.get().is_some()
    }

    pub fn writer_failed(&self) -> bool {
        self.shared.failed.load(Ordering::Acquire)
    }

    /// Whether each audio callback has crossed the exclusive stop frame after latency
    /// compensation. Missing and overrun frames still advance this observed clock.
    pub fn audio_frames_ready(&self, stop_frame: u64) -> bool {
        let bounds = self.shared.bounds();
        let stop = stop_frame.min(bounds.end);
        stop <= bounds.start
            || self
                .shared
                .audio_end
                .iter()
                .zip(&self.shared.audio_stop)
                .all(|(end, cap)| {
                    let target = stop.min(cap.load(Ordering::Acquire));
                    target <= bounds.start || end.load(Ordering::Acquire) >= target
                })
    }

    /// Stop accepting new audio frames on one lane at `stop_frame` (lock-free, no allocation).
    pub fn stop_audio_lane(&self, lane: usize, stop_frame: u64) {
        if let Some(cap) = self.shared.audio_stop.get(lane) {
            cap.fetch_min(stop_frame, Ordering::AcqRel);
        }
    }

    /// Stop one audio lane at `stop_frame`, flush its journal data, and snapshot it as a
    /// standalone single-lane recording while the rest of the take continues.
    pub fn finish_audio_lane(
        &self,
        lane: usize,
        stop_frame: u64,
    ) -> Result<Recording, RecordingError> {
        self.stop_audio_lane(lane, stop_frame);
        if !self.flush() {
            return Err(RecordingError::Worker);
        }
        crate::spool::snapshot_audio_lane(&self.directory, lane, stop_frame, self.stats())
    }

    /// Wait on a control thread for completed pushes to reach the journal without
    /// stopping capture. This flushes user-space buffers and leaves disk sync to finish.
    /// Returns false for a pending rolling placement or a failed writer. Call
    /// `finish` to retrieve the writer error.
    #[must_use]
    pub fn flush(&self) -> bool {
        let (done, completion) = mpsc::channel();
        self.flush_requests.send(done).is_ok() && completion.recv().is_ok()
    }

    /// Record the parameter lanes before sealing the associated media take.
    pub fn checkpoint_parameters(
        &self,
        parameters: &ndms_session::ParameterCheckpoint,
    ) -> Result<(), RecordingError> {
        write_parameter_checkpoint(&self.directory, parameters)
    }

    /// Stops admitting input and drains accepted data up to the exclusive corrected frame.
    /// Call on a control or worker thread. For a physical punch-out, drain the calibrated
    /// input/output tail before calling so the last corrected frames can reach the queue.
    pub fn finish(mut self, stop_frame: u64) -> Result<Recording, RecordingError> {
        self.shared.active.fetch_or(STOPPED, Ordering::AcqRel);
        let worker = self.worker.take().ok_or(RecordingError::Worker)?;
        let journal = worker.join().map_err(|_| RecordingError::Worker)??;
        journal.recover_stopped(Stop {
            frame: stop_frame,
            stats: self.stats(),
        })
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.shared.active.fetch_or(STOPPED, Ordering::AcqRel);
    }
}

pub fn open(
    recovery_parent: &Path,
    config: RecordingConfig,
) -> Result<(CaptureStream, Recorder), RecordingError> {
    open_with_manual_tempo(recovery_parent, config, None)
}

/// Freeze a fixed manual playback tempo for frame-to-beat placement and recovery.
pub fn open_with_manual_tempo(
    recovery_parent: &Path,
    config: RecordingConfig,
    manual_bpm: Option<f64>,
) -> Result<(CaptureStream, Recorder), RecordingError> {
    open_with_span(recovery_parent, config, manual_bpm, None, Vec::new())
}

/// Gate the journal on callback placement while its sources can queue the first samples.
/// The resolver runs on the writer thread until it returns an anchor or the take stops.
pub fn open_rolling(
    recovery_parent: &Path,
    config: RecordingConfig,
    manual_bpm: Option<f64>,
    resolve: impl Fn() -> Option<Result<RecordingSpan, RecordingError>> + Send + 'static,
) -> Result<(CaptureStream, Recorder), RecordingError> {
    open_with_span(
        recovery_parent,
        config,
        manual_bpm,
        Some(Box::new(resolve)),
        Vec::new(),
    )
}

/// Open an Arrangement take with a preview for each recorded MIDI and audio track.
/// A rolling take resolves its placement before the writer admits input.
pub fn open_arrangement_with_midi_previews(
    recovery_parent: &Path,
    config: RecordingConfig,
    manual_bpm: Option<f64>,
    resolve: Option<Box<ResolveSpan>>,
) -> Result<(CaptureStream, Recorder), RecordingError> {
    let mut previews = config
        .midi
        .iter()
        .map(|route| {
            if config.loop_frames.is_some() || resolve.is_some() {
                TakePreview::loop_midi(route.track, config.begin())
            } else {
                TakePreview::new(route.track, config.begin(), None)
            }
        })
        .collect::<Vec<_>>();
    previews.extend(
        (config.audio.iter())
            .map(|route| TakePreview::wave(route.track, config.begin(), route.channels)),
    );
    previews.sort_unstable_by_key(TakePreview::track);
    open_with_span(recovery_parent, config, manual_bpm, resolve, previews)
}

/// Open a single-track linear take with a live, in-memory preview.
pub fn open_with_take_preview(
    recovery_parent: &Path,
    config: RecordingConfig,
    manual_bpm: Option<f64>,
) -> Result<(CaptureStream, Recorder), RecordingError> {
    open_single_take(recovery_parent, config, manual_bpm, None)
}

/// Open the input of a Session take before playback has chosen the frame where it starts.
/// The resolver returns that placement. Until then the writer keeps the input in memory, so
/// the wait is not limited by the audio queue. Input from before the start is dropped.
pub fn open_held_take(
    recovery_parent: &Path,
    config: RecordingConfig,
    manual_bpm: Option<f64>,
    resolve: impl Fn() -> Option<Result<RecordingSpan, RecordingError>> + Send + 'static,
) -> Result<(CaptureStream, Recorder), RecordingError> {
    open_single_take(recovery_parent, config, manual_bpm, Some(Box::new(resolve)))
}

fn open_single_take(
    recovery_parent: &Path,
    config: RecordingConfig,
    manual_bpm: Option<f64>,
    resolve: Option<Box<ResolveSpan>>,
) -> Result<(CaptureStream, Recorder), RecordingError> {
    if config.audio.len() + config.midi.len() != 1
        || config.loop_frames.is_some()
        || config.project_loop.is_some()
        || config.session_slots
    {
        return Err(RecordingError::Config);
    }
    let track = config
        .audio
        .first()
        .map(|route| route.track)
        .or_else(|| config.midi.first().map(|route| route.track))
        .ok_or(RecordingError::Config)?;
    let route = config.audio.first();
    let preview = TakePreview::new(
        track,
        route.map_or(config.begin(), |route| {
            route.time(config.sample_rate).input_frame(config.begin())
        }),
        route.map(|route| route.channels),
    );
    open_with_span(recovery_parent, config, manual_bpm, resolve, vec![preview])
}

fn open_with_span(
    recovery_parent: &Path,
    mut config: RecordingConfig,
    manual_bpm: Option<f64>,
    mut resolve: Option<Box<ResolveSpan>>,
    mut previews: Vec<TakePreview>,
) -> Result<(CaptureStream, Recorder), RecordingError> {
    if resolve.is_some()
        && (config.start_frame != 0
            || config.punch_in.is_some()
            || config.punch_out.is_some()
            || config.loop_frames.is_some()
            || config.project_loop.is_some())
    {
        return Err(RecordingError::Config);
    }
    config.validate()?;
    let mut spool = Spool::open(recovery_parent, &config, manual_bpm)?;
    let directory = spool.directory().to_owned();
    let shared = Arc::new(Shared::new(&config));
    let mut consumers = Vec::with_capacity(config.audio.len());
    let mut held: Vec<_> = config.audio.iter().map(|_| VecDeque::new()).collect();
    let mut audio = Vec::with_capacity(config.audio.len());
    for (index, route) in config.audio.iter().enumerate() {
        let (producer, consumer) = RingBuffer::new(config.audio_queue_frames);
        consumers.push(consumer);
        let time = route.time(config.sample_rate);
        audio.push(AudioInput {
            shared: shared.clone(),
            producer,
            route: index,
            time,
            delay: time.input_frame(route.source.delay()),
            next_frame: 0,
        });
    }

    let (midi_producer, mut midi_consumer) = RingBuffer::new(if config.midi.is_empty() {
        1
    } else {
        config.event_queue_capacity
    });
    let (slot_producer, mut slot_consumer) = RingBuffer::new(if config.session_slots {
        config.event_queue_capacity
    } else {
        1
    });
    let mut tracks: Vec<_> = config.midi.iter().map(|route| route.track).collect();
    tracks.sort_unstable();
    let stream = CaptureStream {
        audio,
        midi: MidiInput {
            shared: shared.clone(),
            producer: midi_producer,
            tracks: tracks.into_boxed_slice(),
        },
        session: SessionInput {
            shared: shared.clone(),
            producer: slot_producer,
            enabled: config.session_slots,
        },
    };
    let midi_laps = configured_laps(&config);
    let replace = config
        .midi
        .iter()
        .any(|route| matches!(route.mode, crate::MidiMode::Replace));
    let (control_events, mut control_consumer) = RingBuffer::new(64);
    let writer_state = shared.clone();
    let preview_state = (!previews.is_empty()).then(|| Arc::new(Mutex::new(previews.clone())));
    let summary = previews.iter().any(TakePreview::is_summary);
    let refresh_preview = Duration::from_millis(if summary { 250 } else { 16 });
    let writer_preview = preview_state.clone();
    let (flush_requests, requests) = mpsc::channel::<mpsc::Sender<()>>();
    let worker = thread::Builder::new()
        .name("ndms-recording".into())
        .spawn(move || {
            let result = (|| {
                let mut journaled_loss = (false, false);
                let mut journaled_overrun = 0;
                let mut preview_dirty = false;
                let mut preview_at = Instant::now();
                loop {
                    // Take the request before inspecting losses or draining any queue.
                    let flush = requests.try_recv().ok().filter(|_| resolve.is_none());
                    let stopped = writer_state.active.load(Ordering::Acquire) == STOPPED;
                    let stats = writer_state.stats();
                    let loss = (
                        stats.dropped_midi_events > 0,
                        stats.dropped_session_events > 0,
                    );
                    let new_event_loss = loss != journaled_loss;
                    let new_overrun =
                        resolve.is_none() && stats.dropped_audio_frames != journaled_overrun;
                    if new_event_loss || new_overrun {
                        let audio_end =
                            new_overrun.then(|| writer_state.overrun_end.load(Ordering::Relaxed));
                        spool.checkpoint_loss(stats, audio_end, new_event_loss)?;
                        journaled_loss = loss;
                        if new_overrun {
                            journaled_overrun = stats.dropped_audio_frames;
                        }
                    }
                    for (held, queue) in held.iter_mut().zip(&mut consumers) {
                        let incoming = queue.slots();
                        held.extend(std::iter::from_fn(|| queue.pop().ok()).take(incoming));
                    }
                    if let Some(anchor) = &resolve {
                        if let Some(span) = anchor() {
                            let span = span?;
                            config.start_frame = span.start;
                            config.punch_in = span.punch_in;
                            config.punch_out = span.punch_out;
                            config.loop_frames = span.loop_frames;
                            config.project_loop = span.project_loop;
                            config.validate()?;
                            spool.anchor(&config, manual_bpm)?;
                            let end = config.punch_out.unwrap_or(u64::MAX);
                            writer_state.end.store(end, Ordering::Release);
                            let _ = writer_state.rolling.set(RollingBounds {
                                begin: config.begin(),
                                midi_laps: configured_laps(&config),
                            });
                            for preview in &mut previews {
                                let start = config
                                    .audio
                                    .iter()
                                    .find(|route| {
                                        route.track == preview.track() && preview.is_audio()
                                    })
                                    .map_or(config.begin(), |route| {
                                        route.time(config.sample_rate).input_frame(config.begin())
                                    });
                                preview.place(start);
                            }
                            resolve = None;
                        } else if stopped {
                            return spool.finish();
                        } else {
                            thread::sleep(Duration::from_millis(1));
                            continue;
                        }
                    }
                    let (wrote, preview_changed) = spool.drain(
                        &mut held,
                        [
                            &mut midi_consumer,
                            &mut slot_consumer,
                            &mut control_consumer,
                        ],
                        writer_state.rolling.get().map(|_| writer_state.bounds()),
                        &mut previews,
                    )?;
                    if let Some(done) = flush {
                        let _ = done.send(());
                    }
                    preview_dirty |= preview_changed;
                    if preview_dirty
                        && preview_at.elapsed() >= refresh_preview
                        && let Some(shared) = &writer_preview
                        && let Ok(mut shared) = shared.try_lock()
                    {
                        shared.clone_from(&previews);
                        preview_dirty = false;
                        preview_at = Instant::now();
                    }
                    if stopped {
                        if !wrote {
                            return spool.finish();
                        }
                    } else if !wrote {
                        thread::sleep(Duration::from_millis(1));
                    }
                }
            })();
            if result.is_err() {
                writer_state.failed.store(true, Ordering::Release);
            }
            result
        })
        .map_err(|source| RecordingError::Io {
            path: directory.clone(),
            source,
        })?;
    let recorder = Recorder {
        midi_laps,
        preview_modes: [(0, replace)].into(),
        control_events,
        directory,
        shared,
        worker: Some(worker),
        flush_requests,
        previews: preview_state,
    };
    Ok((stream, recorder))
}

pub struct MonitorInput(Producer<(u64, [f32; 2])>);
pub struct MonitorOutput(Consumer<(u64, [f32; 2])>);

/// Independent monitor queue. A full monitor queue has no effect on disk recording.
pub fn monitor_pair(capacity: usize) -> Result<(MonitorInput, MonitorOutput), RecordingError> {
    if !(1..=1_048_576).contains(&capacity) {
        return Err(RecordingError::Config);
    }
    let (input, output) = RingBuffer::new(capacity);
    Ok((MonitorInput(input), MonitorOutput(output)))
}

impl MonitorInput {
    pub fn push(&mut self, generation: u64, frames: &[[f32; 2]]) -> usize {
        let count = frames.len().min(self.0.slots());
        for &frame in &frames[..count] {
            let _ = self.0.push((generation, frame));
        }
        count
    }
}

impl MonitorOutput {
    /// Discard buffered input while its authorized track route is unavailable.
    pub fn discard(&mut self) {
        let count = self.0.slots();
        self.0
            .read_chunk(count)
            .expect("monitor queue slots")
            .commit_all();
    }

    /// Return false when the stream is closed and its track should resume playback.
    pub fn mix_live(&mut self, generation: u64, output: &mut [[f32; 2]], gain: f32) -> bool {
        if self.0.is_abandoned() {
            return false;
        }
        self.mix(generation, output, gain);
        true
    }

    pub fn mix(&mut self, generation: u64, output: &mut [[f32; 2]], gain: f32) -> usize {
        let mut count = 0;
        for _ in 0..self.0.slots() {
            if count == output.len() {
                break;
            }
            let Ok((epoch, input)) = self.0.peek() else {
                break;
            };
            if *epoch > generation {
                break;
            }
            let input = *input;
            let current = *epoch == generation;
            let _ = self.0.pop();
            if current {
                if gain.is_finite() {
                    for (target, sample) in output[count].iter_mut().zip(input) {
                        if sample.is_finite() {
                            *target += sample * gain;
                        }
                    }
                }
                count += 1;
            }
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_tempo_uses_the_bounded_event_queue_and_reports_loss() {
        let shared = Arc::new(Shared::new(&RecordingConfig {
            generation: 7,
            sample_rate: 48_000,
            start_frame: 0,
            punch_in: None,
            punch_out: None,
            loop_frames: None,
            project_loop: None,
            audio: Vec::new(),
            midi: Vec::new(),
            session_slots: true,
            audio_queue_frames: 0,
            event_queue_capacity: 1,
        }));
        let (producer, mut receiver) = RingBuffer::new(1);
        let mut input = SessionInput {
            shared,
            producer,
            enabled: true,
        };
        assert!(!input.tempo(6, 0, 0., 90., false));
        assert!(input.tempo(7, 24_000, 1., 90., true));
        assert!(!input.tempo(7, 56_000, 2., 100., false));
        assert!(matches!(
            receiver.pop(),
            Ok(Event::Tempo {
                frame: 24_000,
                beat: 1.,
                bpm: 90.,
                initial: true
            })
        ));
        let stats = input.shared.stats();
        assert_eq!(stats.stale_callbacks, 1);
        assert_eq!(stats.dropped_session_events, 1);
    }
}
