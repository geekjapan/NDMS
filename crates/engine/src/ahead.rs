// SPDX-License-Identifier: AGPL-3.0-only
// Anticipative track rendering adapted from Nota's HybridBufferController.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

//! One worker renders whole tracks ahead of the playhead, with the processors the
//! callback would use itself. A strip has one owner at a time. The callback takes a
//! strip back before anything can change it. The worker's output up to the strip's
//! position stays valid then, and plays before the strip renders live again.

use std::{
    cell::UnsafeCell,
    mem::{replace, swap, take},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{
            AtomicBool, AtomicU8, AtomicU64, AtomicUsize,
            Ordering::{AcqRel, Acquire, Relaxed, Release},
        },
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use ndms_clip::Clip;
use ndms_midi::MidiTimeline;
use ndms_mixer::{
    EffectId, NodeId, ParameterBlock, RackKeyBlock, Sidechain, modulation::CONTROL_FRAMES,
};
use ndms_transport::TempoMap;

use crate::{
    Frame, HybridCounters, InstrumentReadback, MIX_FRAMES, RenderError, Renderer, TrackSource,
    effects::{Effects, InsertStrip},
    instrument::{MidiRender, MidiScratch},
    live_midi::SoundingTrack,
    midi_effects::CcRoute,
    parallel::ParallelRenderError,
    routing_activity::{ActivityBlock, RoutingActivityReadback, RoutingRenderActivity},
    strands::{Aid, Faults, Song, Tracks},
    workgroup,
};

const RING_FRAMES: usize = 8192;
const LOOKAHEAD: u64 = 4096;
const CHUNK: usize = 1024;
// The first chunk after a handoff is due one callback later.
const PRIMING_CHUNK: usize = 256;
const COOLDOWN: u32 = 8;
// A ring holds one callback, the look-ahead and the chunk that passes it.
const MAX_CALLBACK: usize = (RING_FRAMES - LOOKAHEAD as usize) / 2;
/// Playback time before a graph that replaced another one hands strips over. An
/// edit that follows soon then finds every strip at the playhead.
const REST: f64 = 0.25;

const IDLE_NAP: Duration = Duration::from_millis(10);

const HOME: u8 = 0;
const PARKED: u8 = 1;
const BUSY: u8 = 2;

/// Stereo samples by song frame.
struct Ring(Box<[AtomicU64]>);

impl Ring {
    fn new() -> Self {
        Self((0..RING_FRAMES).map(|_| AtomicU64::new(0)).collect())
    }

    fn at(&self, frame: u64) -> &AtomicU64 {
        &self.0[frame as usize % RING_FRAMES]
    }

    fn write(&self, start: u64, frames: &[Frame]) {
        for (frame, [left, right]) in (start..).zip(frames) {
            let sample = u64::from(left.to_bits()) | u64::from(right.to_bits()) << 32;
            self.at(frame).store(sample, Relaxed);
        }
    }

    fn read(&self, start: u64, frames: &mut [Frame]) {
        for (frame, output) in (start..).zip(frames) {
            let sample = self.at(frame).load(Relaxed);
            *output = [
                f32::from_bits(sample as u32),
                f32::from_bits((sample >> 32) as u32),
            ];
        }
    }
}

/// What the worker needs to go on where the callback stopped.
#[derive(Default)]
struct Strip {
    /// The instrument. Clips stay with the graph, and the worker has its own copy.
    source: Option<TrackSource>,
    inserts: InsertStrip,
    timeline: Option<Arc<MidiTimeline>>,
    sounding: SoundingTrack,
    readback: Option<Arc<InstrumentReadback>>,
    sleep_inhibited: Option<Arc<AtomicBool>>,
    articulation: bool,
    phase: f64,
    /// Frames left in the control interval, in a graph with modulators.
    control: Option<usize>,
}

impl Strip {
    fn has_pending_action(&self) -> bool {
        matches!(&self.source, Some(TrackSource::Instrument(source))
            if source.instrument.has_pending_action())
            || self.inserts.has_pending_action()
    }
}

struct Slot {
    track: usize,
    ring: Ring,
    state: AtomicU8,
    /// The ring holds the output up to this frame, where the strip continues.
    filled: AtomicU64,
    /// Where the playhead was at the handoff.
    start: AtomicU64,
    callback: AtomicUsize,
    loop_end: AtomicU64,
    /// An editor action waits for one of the devices.
    action: AtomicBool,
    /// Clip audio could not be read. The track stays live.
    unreadable: AtomicBool,
    strip: UnsafeCell<Strip>,
}

// SAFETY: the callback uses the strip while the state is HOME, and the worker
// while it is BUSY. A PARKED strip belongs to whoever changes the state first.
unsafe impl Sync for Slot where Strip: Send {}

impl Slot {
    /// The length of the chunk that starts at `filled`. The callback's blocks begin
    /// at its first frame, and it stops at the loop's end.
    fn chunk(&self, filled: u64) -> usize {
        let frames = if filled == self.start.load(Relaxed) {
            PRIMING_CHUNK
        } else {
            CHUNK
        };
        let left = self.loop_end.load(Relaxed).saturating_sub(filled);
        frames
            .next_multiple_of(self.callback.load(Relaxed))
            .min(usize::try_from(left).unwrap_or(usize::MAX))
    }
}

struct Shared {
    slots: Vec<Slot>,
    origin: Instant,
    /// The next callback, its first frame and its earliest start.
    cursor: AtomicU64,
    due: AtomicU64,
    period: AtomicU64,
    /// Callbacks that can come at once.
    burst: AtomicU64,
    /// A change waits for a strip that is still being rendered.
    hold: AtomicBool,
    /// How long the worker sleeps when it finds nothing to do.
    nap: AtomicU64,
    stopped: AtomicBool,
    failed: AtomicBool,
    faulted: AtomicBool,
    eligible: AtomicUsize,
    workgroup: OnceLock<workgroup::DeviceWorkgroup>,
    /// Where the worker reports activity. The callback never takes the lock.
    activity: Mutex<Option<Arc<RoutingActivityReadback>>>,
    /// Somebody looks at the activity.
    observed: AtomicBool,
}

impl Shared {
    fn time(&self, at: Instant) -> u64 {
        at.saturating_duration_since(self.origin).as_nanos() as u64
    }
}

/// The parts of a graph that lend a strip.
pub(crate) struct Home<'a> {
    pub tracks: &'a mut [TrackSource],
    pub effects: &'a mut Effects,
    pub midi: Option<&'a mut MidiRender>,
}

/// What a handoff needs to know about the transport.
pub(crate) struct Transport {
    pub position: u64,
    pub phase: f64,
    pub rate: f64,
    pub loop_end: u64,
    pub control: Option<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Service {
    Live,
    Ring,
    Silent,
}

struct Lane {
    /// The worker owns the strip.
    away: bool,
    /// The strip is home but continues at this frame. The ring plays until then.
    lead: u64,
    callback: usize,
    cooldown: u32,
    /// The song position moved while the strip was away.
    stale: bool,
    /// The graph plays an edited copy of the track's clip.
    clip_preview: bool,
    service: Service,
    /// The worker missed a block and has not returned the strip yet.
    late: bool,
    /// The strip was silent up to this frame.
    silent_until: u64,
    // What the current callback counts for the track.
    served: bool,
    missed: bool,
    dropped: bool,
}

/// The rhythm of the callbacks. A device can deliver several of them at once and
/// then pause, and the worker needs the pauses.
struct Pace {
    began: Option<Instant>,
    /// Callbacks since the last pause, and in the longest recent burst.
    run: u32,
    burst: u32,
    /// The last times from the final callback of a burst to the next one.
    pauses: [Duration; 8],
    seen: usize,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            began: None,
            run: 1,
            burst: 1,
            pauses: [Duration::MAX; 8],
            seen: 0,
        }
    }
}

impl Pace {
    fn begin(&mut self, now: Instant, period: Duration) {
        let Some(began) = self.began.replace(now) else {
            return;
        };
        let elapsed = now.saturating_duration_since(began);
        if elapsed < period / 4 {
            self.run = self.run.saturating_add(1);
            return;
        }
        // Follow a longer burst at once and a shorter one slowly.
        self.burst = self.run.max(self.burst - 1).max(1);
        self.run = 1;
        self.pauses[self.seen % self.pauses.len()] = elapsed;
        self.seen = self.seen.wrapping_add(1);
    }

    /// Whether another callback of the same burst is about to start.
    fn is_inside_burst(&self) -> bool {
        self.run < self.burst
    }

    /// Time from the start of the last callback to the next one.
    fn next(&self, period: Duration) -> Duration {
        if self.is_inside_burst() {
            Duration::ZERO
        } else {
            let shortest = self.pauses.iter().min().copied().unwrap_or_default();
            shortest.min(period.saturating_mul(self.burst))
        }
    }

    /// Whether the stream leaves the worker time. One that runs far ahead of its
    /// clock, or drains the look-ahead in one burst, does not.
    fn is_steady(&self, callback: usize) -> bool {
        let burst = self.run.max(self.burst) as usize;
        let known = self.pauses[2] != Duration::MAX;
        known && callback > 0 && burst.saturating_mul(callback) <= MAX_CALLBACK
    }
}

/// The callback's side of the look-ahead of one graph.
pub(crate) struct Ahead {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
    lanes: Vec<Lane>,
    slots: Vec<Option<usize>>,
    counters: HybridCounters,
    recording: Option<usize>,
    pace: Pace,
    rest: u64,
    /// A change waits for the next callback.
    waiting: bool,
    /// A test lets the worker finish between callbacks.
    settled: bool,
}

impl Drop for Ahead {
    // The endpoint returns retired graphs to the control thread first.
    fn drop(&mut self) {
        self.shared.stopped.store(true, Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
        if let Ok(Some(activity)) = self.shared.activity.lock().as_deref() {
            for slot in &self.shared.slots {
                activity.set_ahead(slot.track, false);
            }
        }
    }
}

impl Ahead {
    /// Start the worker for instruments (None) and clip tracks with inserts.
    pub fn prepare(
        tracks: Vec<(usize, Option<Vec<Clip>>)>,
        (effects, midi, tempo): (&Effects, Option<&MidiRender>, &TempoMap),
        rate: f64,
        total: usize,
        counters: HybridCounters,
    ) -> Result<Option<Self>, RenderError> {
        if tracks.is_empty() {
            return Ok(None);
        }
        let mut slots = vec![None; total];
        for (slot, (track, _)) in tracks.iter().enumerate() {
            slots[*track] = Some(slot);
        }
        let shared = Arc::new(Shared {
            slots: tracks
                .iter()
                .map(|&(track, _)| Slot {
                    track,
                    ring: Ring::new(),
                    state: AtomicU8::new(HOME),
                    filled: AtomicU64::new(0),
                    start: AtomicU64::new(0),
                    callback: AtomicUsize::new(1),
                    loop_end: AtomicU64::new(u64::MAX),
                    action: AtomicBool::new(false),
                    unreadable: AtomicBool::new(false),
                    strip: UnsafeCell::default(),
                })
                .collect(),
            origin: Instant::now(),
            cursor: AtomicU64::new(0),
            due: AtomicU64::new(0),
            period: AtomicU64::new(0),
            burst: AtomicU64::new(1),
            hold: AtomicBool::new(false),
            nap: AtomicU64::new(IDLE_NAP.as_nanos() as u64),
            stopped: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            faulted: AtomicBool::new(false),
            eligible: AtomicUsize::new(0),
            workgroup: OnceLock::new(),
            activity: Mutex::default(),
            observed: AtomicBool::new(false),
        });
        let lanes = tracks
            .iter()
            .map(|_| Lane {
                away: false,
                lead: 0,
                callback: 0,
                cooldown: 0,
                stale: false,
                clip_preview: false,
                service: Service::Live,
                late: false,
                silent_until: 0,
                served: false,
                missed: false,
                dropped: false,
            })
            .collect();
        let mut worker = Worker {
            tracks: (0..total).map(|_| TrackSource::Silent).collect(),
            effects: effects.ahead(),
            midi: midi.map(|midi| midi.ahead(tempo, rate)).transpose()?,
            midi_cc: (0..total).map(|_| Vec::new()).collect(),
            scratch: MidiScratch::default(),
            tempo: tempo.clone(),
            rate,
            costs: tracks.iter().map(|_| Cost::default()).collect(),
            clips: tracks.into_iter().map(|(_, clips)| clips).collect(),
            pcm: Vec::new(),
            source: Vec::new(),
        };
        if let Some(midi) = &mut worker.midi {
            worker.scratch = midi.take_scratch();
        }
        let state = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("ndms-ahead".into())
            .spawn(move || {
                if catch_unwind(AssertUnwindSafe(|| worker.run(&state))).is_err() {
                    state.failed.store(true, Release);
                }
            })
            .map_err(ParallelRenderError::Spawn)?;
        Ok(Some(Self {
            shared,
            worker: Some(thread),
            lanes,
            slots,
            counters,
            recording: None,
            pace: Pace::default(),
            rest: 0,
            waiting: false,
            settled: false,
        }))
    }

    pub fn observer(&self) -> AheadObserver {
        AheadObserver(Arc::clone(&self.shared))
    }

    /// Whether the worker ended with a strip that nobody can play any more.
    pub fn failed(&self) -> bool {
        self.shared.failed.load(Acquire)
    }

    pub fn bind(&self, device: &workgroup::DeviceWorkgroup) {
        self.shared.workgroup.get_or_init(|| device.clone());
    }

    /// Report the activity of the tracks that render ahead to this readback.
    pub fn share_activity(&self, activity: &Arc<RoutingActivityReadback>) {
        *self.shared.activity.lock().unwrap() = Some(Arc::clone(activity));
    }

    /// Tell the readback which strips the last callback played from their rings.
    pub fn publish_activity(&self, activity: &RoutingRenderActivity) {
        let active = activity.is_active();
        self.shared.observed.store(active, Relaxed);
        if active {
            for (lane, slot) in self.lanes.iter().zip(&self.shared.slots) {
                let ahead = lane.service == Service::Ring;
                activity.readback().set_ahead(slot.track, ahead);
            }
        }
    }

    /// Keep a track live while a take records it.
    pub fn record(&mut self, track: Option<usize>) {
        self.recording = track;
    }

    /// Exchange whether a clip of the track plays an edited copy.
    pub fn swap_clip_preview(&mut self, track: usize, preview: &mut bool) {
        if let Some(slot) = self.slots[track] {
            swap(&mut self.lanes[slot].clip_preview, preview);
        }
    }

    /// Stay live for a while after replacing a playing graph.
    pub fn rest(&mut self, rate: f64) {
        self.rest = (REST * rate) as u64;
    }

    /// The worker panicked or a prepared event buffer overflowed, as when the
    /// callback's own render fails.
    pub fn faulted(&self) -> bool {
        self.shared.failed.load(Acquire) || self.shared.faulted.load(Relaxed)
    }

    pub fn begin(&mut self, now: Instant) {
        let period = Duration::from_nanos(self.shared.period.load(Relaxed));
        self.pace.begin(now, period);
    }

    /// Take back the strips a block cannot render in advance, before it reads any
    /// input. A queued launch only stops the worker, so the strip is at the playhead
    /// again when the launch arrives.
    pub fn start(
        &mut self,
        home: &mut Home<'_>,
        (position, callback): (u64, usize),
        preview: bool,
    ) {
        let (mut invalid, mut busy) = (false, false);
        for (index, lane) in self.lanes.iter_mut().enumerate() {
            let slot = &self.shared.slots[index];
            let track = slot.track;
            let interrupted = preview
                || slot.action.load(Relaxed)
                || home.effects.previews_track(track)
                || home
                    .midi
                    .as_ref()
                    .is_some_and(|midi| midi.live.has_pending(track));
            let changed = lane.callback != callback
                || self.recording == Some(track)
                || home
                    .midi
                    .as_ref()
                    .is_some_and(|midi| !midi.follows_timeline(track));
            if !(interrupted || changed) {
                continue;
            }
            if !lane.recall(slot, home) {
                busy = true;
            } else if interrupted {
                invalid |= lane.abandon(track, position, home, false);
                lane.cooldown = COOLDOWN;
            }
        }
        if busy {
            self.wait();
        }
        if invalid {
            self.counters.invalidate();
        }
    }

    /// Whether the worker has the strip. Input for the track waits then.
    pub fn is_away(&self, track: usize) -> bool {
        self.lane(track).is_some_and(|(lane, _)| lane.away)
    }

    /// Choose what renders each strip in the next span, and shorten the span to
    /// where a strip turns live.
    pub fn span(
        &mut self,
        home: &mut Home<'_>,
        (start, mut frames): (u64, usize),
        preview: bool,
    ) -> usize {
        for (index, lane) in self.lanes.iter_mut().enumerate() {
            let slot = &self.shared.slots[index];
            let end = if lane.away {
                slot.filled.load(Acquire)
            } else {
                lane.lead
            };
            let mut ready = usize::try_from(end.saturating_sub(start)).unwrap_or(usize::MAX);
            if lane.away && (preview || lane.stale || lane.late || ready < frames) {
                if !preview && !lane.stale && !lane.late {
                    lane.late = true;
                    lane.missed = true;
                    lane.cooldown = COOLDOWN;
                    self.counters.miss();
                }
                if lane.recall(slot, home) {
                    if preview {
                        lane.abandon(slot.track, start, home, false);
                    }
                    ready = usize::try_from(lane.lead.saturating_sub(start)).unwrap_or(usize::MAX);
                } else if preview || lane.stale {
                    ready = 0;
                }
            }
            lane.service = if ready > 0 {
                frames = frames.min(ready);
                lane.served = true;
                Service::Ring
            } else if lane.away {
                // RenderGraphExecutor.cpp:722-731. Never enter a strip that is still
                // being rendered.
                lane.drop_tick(&self.counters);
                Service::Silent
            } else {
                Service::Live
            };
        }
        for lane in &mut self.lanes {
            if lane.service == Service::Silent {
                lane.silent_until = start.saturating_add(frames as u64);
            }
        }
        frames
    }

    /// Render the tracks live that Session has just taken from the timeline.
    pub fn leave(&mut self, home: &mut Home<'_>, start: u64) {
        for (index, lane) in self.lanes.iter_mut().enumerate() {
            let slot = &self.shared.slots[index];
            let left = home
                .midi
                .as_ref()
                .and_then(|midi| midi.left_timeline(slot.track));
            let Some(release) = left else { continue };
            if lane.recall(slot, home) {
                lane.abandon(slot.track, start, home, release);
                lane.service = Service::Live;
            } else {
                lane.drop_tick(&self.counters);
                lane.service = Service::Silent;
                lane.silent_until = lane.silent_until.max(start + 1);
            }
        }
    }

    /// Whether a ring runs out within the next frames.
    pub fn divides(&self, start: u64, frames: usize) -> bool {
        let end = start.saturating_add(frames as u64);
        self.lanes
            .iter()
            .zip(&self.shared.slots)
            .any(|(lane, slot)| {
                let ready = if lane.away {
                    slot.filled.load(Acquire)
                } else {
                    lane.lead
                };
                (lane.away && lane.late) || ready < end && (lane.away || ready > start)
            })
    }

    fn lane(&self, track: usize) -> Option<(&Lane, &Slot)> {
        let slot = self.slots[track]?;
        Some((&self.lanes[slot], &self.shared.slots[slot]))
    }

    /// Whether the track's strip stays untouched in this span.
    pub fn serves(&self, track: usize) -> bool {
        self.lane(track)
            .is_some_and(|(lane, _)| lane.service != Service::Live)
    }

    /// The track's output after its inserts.
    pub fn read(&self, track: usize, start: u64, frames: &mut [Frame]) {
        match self.lane(track) {
            Some((lane, slot)) if lane.service == Service::Ring => slot.ring.read(start, frames),
            _ => frames.fill([0.0; 2]),
        }
    }

    /// Take every strip back so that a change can be applied. False while the
    /// worker still renders one. Then the change waits for the next callback.
    pub fn recall(&mut self, home: &mut Home<'_>) -> bool {
        let mut all = true;
        for (index, lane) in self.lanes.iter_mut().enumerate() {
            all &= lane.recall(&self.shared.slots[index], home);
        }
        if !all && !self.shared.failed.load(Acquire) {
            self.wait();
            return false;
        }
        true
    }

    /// Like recall, but every strip also has to be at the playhead. During playback
    /// that includes strips that play live and have been further on.
    pub fn release(&mut self, home: &mut Home<'_>, position: u64, playing: bool) -> bool {
        let ready = self.recall(home)
            && self.lanes.iter().all(|lane| lane.lead <= position)
            && !(playing
                && self.shared.slots.iter().any(|slot| {
                    matches!(&home.tracks[slot.track], TrackSource::Instrument(source)
                        if source.played_until > position)
                }));
        if !ready {
            self.wait();
        }
        ready
    }

    fn wait(&mut self) {
        self.waiting = true;
        self.shared.hold.store(true, Relaxed);
    }

    /// Forget what the rings hold after the playhead.
    pub fn abandon(&mut self, home: &mut Home<'_>, position: u64) {
        let mut invalid = false;
        for (index, lane) in self.lanes.iter_mut().enumerate() {
            invalid |= lane.abandon(self.shared.slots[index].track, position, home, false);
        }
        if invalid {
            self.counters.invalidate();
        }
    }

    /// The song position moves. The worker stopped at a loop's end, so a strip that
    /// is still away then is late, and starts afresh when it returns. As in the pinned
    /// engine, whatever a strip has rendered ahead of the old position is a miss.
    pub fn jump(&mut self, home: &mut Home<'_>, position: u64) {
        for (index, lane) in self.lanes.iter_mut().enumerate() {
            if lane.away || lane.lead > position {
                self.counters.miss();
                lane.cooldown = COOLDOWN;
            }
            lane.stale = !lane.recall(&self.shared.slots[index], home);
            lane.lead = 0;
            lane.service = if lane.stale {
                Service::Silent
            } else {
                Service::Live
            };
        }
    }

    /// Hand eligible strips to the worker after a callback.
    pub fn finish(&mut self, home: &mut Home<'_>, transport: &Transport, callback: usize) {
        for lane in &mut self.lanes {
            let missed = take(&mut lane.missed);
            if take(&mut lane.served) && !missed {
                self.counters.hit();
            }
            lane.dropped = false;
        }
        let waiting = take(&mut self.waiting);
        self.shared.hold.store(waiting, Relaxed);
        let resting = self.rest > 0;
        self.rest = self.rest.saturating_sub(callback as u64);
        let period = Duration::from_secs_f64(callback as f64 / transport.rate);
        if self.settled {
            self.pace = Pace {
                began: self.pace.began,
                pauses: [period; 8],
                ..Pace::default()
            };
        }
        let began = self.pace.began.unwrap_or(self.shared.origin);
        let shared = &*self.shared;
        shared.period.store(period.as_nanos() as u64, Relaxed);
        shared.cursor.store(transport.position, Relaxed);
        let due = shared.time(began + self.pace.next(period));
        shared.due.store(due, Relaxed);
        let burst = u64::from(self.pace.burst);
        shared.burst.store(burst, Relaxed);
        let steady = self.pace.is_steady(callback);
        let inside = self.pace.is_inside_burst();
        let mut eligible = 0;
        let (mut expecting, mut away) = (false, false);
        for (index, lane) in self.lanes.iter_mut().enumerate() {
            let slot = &shared.slots[index];
            let track = slot.track;
            away |= lane.away;
            if !steady
                || self.recording == Some(track)
                || lane.clip_preview
                || slot.unreadable.load(Relaxed)
                || !can_leave(home, track, transport.phase)
            {
                continue;
            }
            eligible += 1;
            if lane.away {
                continue;
            }
            expecting = true;
            if resting {
                continue;
            }
            if lane.cooldown > 0 {
                lane.cooldown -= 1;
                continue;
            }
            // The worker's blocks have to begin where the callbacks do.
            let lead = lane.lead.saturating_sub(transport.position);
            if !(waiting || inside)
                && transport.position < transport.loop_end
                && lead.is_multiple_of(callback as u64)
            {
                lane.hand_over(slot, home, transport, callback);
            }
        }
        shared.eligible.store(eligible, Relaxed);
        // The callback never wakes the worker, which would cost it a system call.
        let nap = if expecting {
            (period / 8).clamp(Duration::from_micros(50), Duration::from_micros(500))
        } else if away || !steady {
            (period / 2).clamp(Duration::from_micros(250), Duration::from_millis(4))
        } else {
            IDLE_NAP
        };
        shared.nap.store(nap.as_nanos() as u64, Release);
    }

    /// Wait on the control thread until every strip is home.
    pub fn fence(&mut self, home: &mut Home<'_>) {
        while !self.recall(home) {
            thread::yield_now();
        }
    }

    /// Let the worker fill every ring, whatever time that takes, and then rest. Tests
    /// use this between callbacks that follow no clock.
    pub fn settle(&mut self) {
        self.settled = true;
        let shared = &*self.shared;
        shared.due.store(u64::MAX, Release);
        let target = shared.cursor.load(Relaxed) + LOOKAHEAD;
        let filling = |slot: &Slot| {
            slot.state.load(Acquire) == PARKED
                && slot.filled.load(Acquire) < target.min(slot.loop_end.load(Relaxed))
                && !slot.action.load(Relaxed)
                && !slot.unreadable.load(Relaxed)
                && !shared.hold.load(Relaxed)
        };
        let busy = |slot: &Slot| slot.state.load(Acquire) == BUSY;
        self.wait_until(|| !shared.slots.iter().any(|slot| busy(slot) || filling(slot)));
        shared.hold.store(true, Release);
        self.wait_until(|| !shared.slots.iter().any(busy));
    }

    fn wait_until(&self, done: impl Fn() -> bool) {
        while !done() {
            assert!(
                !self.shared.failed.load(Acquire),
                "the look-ahead worker failed"
            );
            if let Some(worker) = &self.worker {
                worker.thread().unpark();
            }
            thread::sleep(Duration::from_micros(50));
        }
    }
}

/// Whether the prepared song alone decides the track's next blocks.
fn can_leave(home: &Home<'_>, track: usize, phase: f64) -> bool {
    !home.effects.previews_track(track)
        && match (&home.tracks[track], &home.midi) {
            (TrackSource::Instrument(source), Some(midi)) => {
                !source.has_bypass_fade() && midi.follows_timeline(track)
            }
            (TrackSource::Clips(_), Some(midi)) => phase == 0.0 && midi.follows_timeline(track),
            (TrackSource::Clips(_), None) => phase == 0.0,
            // The strip is away and was checked before it left.
            (TrackSource::Silent, _) => true,
            _ => false,
        }
}

impl Lane {
    /// Take the strip back unless the worker is rendering it.
    fn recall(&mut self, slot: &Slot, home: &mut Home<'_>) -> bool {
        if !self.away {
            return true;
        }
        if slot
            .state
            .compare_exchange(PARKED, HOME, AcqRel, Acquire)
            .is_err()
        {
            return false;
        }
        let track = slot.track;
        // SAFETY: the exchange took the parked strip.
        let strip = unsafe { &mut *slot.strip.get() };
        home.effects.swap_strip(track, &mut strip.inserts);
        if let Some(source) = strip.source.take() {
            home.tracks[track] = source;
        }
        strip.timeline = None;
        if let Some(midi) = &mut home.midi {
            midi.live.swap_sounding(track, &mut strip.sounding);
        }
        slot.action.store(false, Relaxed);
        self.away = false;
        self.late = false;
        self.service = Service::Live;
        self.lead = slot.filled.load(Acquire);
        let missed = take(&mut self.silent_until) > self.lead;
        let stale = take(&mut self.stale);
        if let TrackSource::Instrument(source) = &mut home.tracks[track] {
            if stale {
                source.reset_at_loop_boundary();
                source.release_ahead = true;
            } else if missed {
                source.missed_from = Some(self.lead);
            }
        }
        if stale {
            self.lead = 0;
        }
        true
    }

    /// Render from the playhead with a strip that is already further on, as the pinned
    /// engine does after an invalidation. Events it has played stay played.
    fn abandon(&mut self, track: usize, position: u64, home: &mut Home<'_>, release: bool) -> bool {
        let lead = take(&mut self.lead);
        if let TrackSource::Instrument(source) = &mut home.tracks[track] {
            // A strip that was taken back before can have been even further on.
            source.played_until = source.played_until.max(lead);
            if release && source.played_until > position {
                source.played_until = 0;
                source.release_ahead = true;
            }
        }
        lead > position
    }

    fn drop_tick(&mut self, counters: &HybridCounters) {
        if !replace(&mut self.dropped, true) {
            counters.drop_tick();
        }
    }

    fn hand_over(
        &mut self,
        slot: &Slot,
        home: &mut Home<'_>,
        transport: &Transport,
        callback: usize,
    ) {
        let track = slot.track;
        // SAFETY: a strip that is home belongs to the callback.
        let strip = unsafe { &mut *slot.strip.get() };
        home.effects.swap_strip(track, &mut strip.inserts);
        strip
            .sleep_inhibited
            .clone_from(&home.effects.sleep_inhibited);
        if let Some(midi) = &mut home.midi {
            strip.articulation = midi.articulation_enabled(track);
            strip.timeline = Some(Arc::clone(&midi.timeline));
            let readback = midi.live.swap_sounding(track, &mut strip.sounding);
            strip.readback = readback.cloned();
        }
        if matches!(home.tracks[track], TrackSource::Instrument(_)) {
            strip.source = Some(replace(&mut home.tracks[track], TrackSource::Silent));
        }
        strip.phase = transport.phase;
        // A strip with a lead goes on where the worker left its control interval.
        if self.lead <= transport.position {
            strip.control = transport.control;
        }
        let filled = replace(&mut self.lead, 0).max(transport.position);
        self.callback = callback;
        self.away = true;
        slot.filled.store(filled, Relaxed);
        slot.start.store(transport.position, Relaxed);
        slot.callback.store(callback, Relaxed);
        slot.loop_end.store(transport.loop_end, Relaxed);
        slot.state.store(PARKED, Release);
    }
}

/// Control-side readback of the worker.
#[derive(Clone)]
pub(crate) struct AheadObserver(Arc<Shared>);

impl AheadObserver {
    pub fn eligible_tracks(&self) -> usize {
        self.0.eligible.load(Relaxed)
    }

    pub fn failed(&self) -> bool {
        self.0.failed.load(Acquire)
    }
}

/// What a frame of one track costs the worker, in nanoseconds.
#[derive(Default)]
struct Cost(Option<f64>);

impl Cost {
    /// A slower chunk counts at once, and faster ones bring the cost down slowly.
    fn learn(&mut self, spent: Duration, frames: usize) {
        let cost = spent.as_nanos() as f64 / frames as f64;
        let known = self.0.get_or_insert(cost);
        *known = cost.max(*known + (cost - *known) / 8.0);
    }

    /// Whether a chunk takes at most half of the time that remains. The machine can
    /// hold up a single chunk, so every refusal takes back a part of the cost.
    fn fits(&mut self, frames: usize, left: u64, period: u64) -> bool {
        let Some(cost) = &mut self.0 else {
            return period / 8 < left;
        };
        let fits = *cost * frames as f64 * 2.0 < left as f64;
        if !fits {
            *cost -= *cost / 16.0;
        }
        fits
    }
}

struct Worker {
    tracks: Vec<TrackSource>,
    effects: Effects,
    midi: Option<MidiRender>,
    midi_cc: Vec<Vec<CcRoute>>,
    scratch: MidiScratch,
    tempo: TempoMap,
    rate: f64,
    /// Nanoseconds per frame of each slot.
    costs: Vec<Cost>,
    clips: Vec<Option<Vec<Clip>>>,
    pcm: Vec<Frame>,
    source: Vec<Frame>,
}

impl Worker {
    fn run(&mut self, shared: &Shared) {
        let reads_disk = self
            .clips
            .iter()
            .flatten()
            .flatten()
            .any(Clip::has_disk_pages);
        let mut device = workgroup::Worker::default();
        while !shared.stopped.load(Acquire) {
            if !reads_disk && let Some(group) = shared.workgroup.get() {
                device.follow(group);
            }
            let worked = self
                .next(shared)
                .is_some_and(|(index, filled)| self.advance(shared, index, filled));
            if !worked {
                thread::park_timeout(Duration::from_nanos(shared.nap.load(Acquire)));
            }
        }
    }

    /// The slot whose output runs out first, among those there is time for.
    fn next(&mut self, shared: &Shared) -> Option<(usize, u64)> {
        if shared.hold.load(Relaxed) {
            return None;
        }
        let cursor = shared.cursor.load(Relaxed);
        let period = shared.period.load(Relaxed);
        let now = shared.time(Instant::now());
        let due = shared.due.load(Acquire);
        let burst = shared.burst.load(Relaxed);
        let mut next = None;
        for (index, slot) in shared.slots.iter().enumerate() {
            if slot.state.load(Acquire) != PARKED
                || slot.action.load(Relaxed)
                || slot.unreadable.load(Relaxed)
            {
                continue;
            }
            let filled = slot.filled.load(Relaxed);
            if filled < cursor || filled >= slot.loop_end.load(Relaxed) {
                continue;
            }
            let ahead = filled - cursor;
            if ahead >= LOOKAHEAD {
                self.watch(slot);
                continue;
            }
            // HybridBufferController.cpp:575-582 hands a late track back.
            let blocks = ahead / slot.callback.load(Relaxed) as u64;
            let blocks = blocks.saturating_sub(burst - 1);
            let left = due.saturating_add(blocks * period).saturating_sub(now);
            if next.is_none_or(|(_, first)| filled < first)
                && self.costs[index].fits(slot.chunk(filled), left, period)
            {
                next = Some((index, filled));
            }
        }
        next
    }

    /// Look for editor actions on a track that needs no output yet.
    fn watch(&self, slot: &Slot) {
        if slot
            .state
            .compare_exchange(PARKED, BUSY, AcqRel, Relaxed)
            .is_ok()
        {
            // SAFETY: the exchange took the parked strip.
            let action = unsafe { &*slot.strip.get() }.has_pending_action();
            slot.action.store(action, Relaxed);
            slot.state.store(PARKED, Release);
        }
    }

    fn advance(&mut self, shared: &Shared, index: usize, filled: u64) -> bool {
        let slot = &shared.slots[index];
        // Clips are read before the claim, since a disk can take any time.
        if let Some(clips) = &self.clips[index] {
            let frames = slot.chunk(filled);
            self.source.clear();
            self.source.resize(frames, [0.0; 2]);
            let range = filled..filled + frames as u64;
            let read = clips.iter().try_for_each(|clip| {
                clip.mix_ahead(&mut self.source, range.clone(), &mut self.pcm)
            });
            if read.is_err() {
                slot.unreadable.store(true, Relaxed);
                return false;
            }
        }
        let claim = slot.state.compare_exchange(PARKED, BUSY, AcqRel, Relaxed);
        if claim.is_err() {
            return false;
        }
        // SAFETY: the exchange took the parked strip.
        let strip = unsafe { &mut *slot.strip.get() };
        let action = strip.has_pending_action();
        // A strip can return and leave again between the choice and the claim.
        let current = slot.filled.load(Relaxed) == filled;
        let frames = slot.chunk(filled);
        let ready = self.clips[index].is_none() || frames <= self.source.len();
        let render = current && ready && frames > 0 && !action;
        if render {
            let began = Instant::now();
            let callback = slot.callback.load(Relaxed);
            self.render(
                (index, slot.track),
                strip,
                (filled, frames, callback),
                shared,
            );
            slot.ring.write(filled, &self.pcm[..frames]);
            slot.filled.store(filled + frames as u64, Release);
            self.costs[index].learn(began.elapsed(), frames);
        }
        slot.action.store(action, Relaxed);
        slot.state.store(PARKED, Release);
        render
    }

    fn render(
        &mut self,
        (index, track): (usize, usize),
        strip: &mut Strip,
        (mut start, frames, callback): (u64, usize, usize),
        shared: &Shared,
    ) {
        self.pcm.clear();
        self.pcm.resize(frames, [0.0; 2]);
        self.tempo.set_sample_phase(strip.phase);
        self.effects.set_sample_phase(strip.phase);
        self.effects
            .sleep_inhibited
            .clone_from(&strip.sleep_inhibited);
        let inserts = strip.inserts.len();
        self.exchange(track, strip);
        let faults = Faults::default();
        let readback = shared.activity.lock().unwrap().clone();
        let observed = shared.observed.load(Relaxed);
        let activity = readback
            .as_deref()
            .map(|readback| ActivityBlock::ahead(readback, track, observed));
        let mut offset = 0;
        while offset < frames {
            // The callback's blocks begin here. A loop's end can cut the last one.
            let end = offset + callback.min(frames - offset);
            if let Some(midi) = &mut self.midi {
                midi.restart_segments();
            }
            while offset < end {
                let segment = end - offset;
                let mut span = segment.min(MIX_FRAMES);
                let mut control = segment;
                if let Some(left) = &mut strip.control {
                    if *left == 0 {
                        *left = CONTROL_FRAMES;
                    }
                    span = span.min(*left);
                    control = control.min(*left);
                    *left -= span;
                }
                self.effects.begin_segment(start, segment, control);
                let call = self.effects.track_segment();
                if let TrackSource::Instrument(source) = &mut self.tracks[track] {
                    source.segment = call;
                }
                if let Some(midi) = &mut self.midi {
                    midi.begin_segment(start, call.end);
                }
                let output = &mut self.pcm[offset..offset + span];
                let song = Song {
                    tracks: Tracks::new(&mut self.tracks),
                    effects: self.effects.block(),
                    midi: self.midi.as_ref(),
                    midi_cc: &self.midi_cc,
                    signals: None,
                    tempo: &self.tempo,
                    rate: self.rate,
                    hybrid: None,
                    ahead: None,
                    session_audio: None,
                    silent_monitor_inputs: &[],
                    activity,
                    preview: false,
                    arrangement_running: true,
                    faults: &faults,
                };
                if self.clips[index].is_some() {
                    output.copy_from_slice(&self.source[offset..offset + span]);
                } else {
                    let keys = (None, RackKeyBlock::default());
                    // SAFETY: only this thread uses the worker's tracks.
                    unsafe {
                        song.source(&mut self.scratch, track, start, output, keys, Aid::None);
                    }
                }
                song.boundary(NodeId::Track(track), output);
                for insert in 0..inserts {
                    let id = EffectId {
                        node: NodeId::Track(track),
                        slot: Some(insert),
                    };
                    let (key, parameters) =
                        (Sidechain::unconnected(&[]), ParameterBlock::default());
                    // SAFETY: as above, and the source has rendered.
                    unsafe { song.effect(id, start, output, key, (parameters, Aid::None)) };
                }
                offset += span;
                start += span as u64;
                if let Some(midi) = &mut self.midi {
                    midi.finish_segments(start, &self.tempo, self.rate);
                }
            }
        }
        self.exchange(track, strip);
        if faults.render.into_inner() {
            shared.faulted.store(true, Relaxed);
        }
    }

    /// Put the strip where the shared renderer looks for it, and back.
    fn exchange(&mut self, track: usize, strip: &mut Strip) {
        self.effects.swap_strip(track, &mut strip.inserts);
        if let Some(source) = &mut strip.source {
            swap(&mut self.tracks[track], source);
        }
        if let Some(midi) = &mut self.midi
            && let Some(timeline) = &mut strip.timeline
        {
            swap(&mut midi.timeline, timeline);
            midi.set_articulation_enabled(track, strip.articulation);
            midi.live.share_readback(strip.readback.as_ref());
            midi.live.swap_sounding(track, &mut strip.sounding);
        }
    }
}

impl Renderer {
    fn lend(&mut self) -> Option<(&mut Ahead, Home<'_>)> {
        let Self {
            ahead,
            tracks,
            effects,
            midi,
            ..
        } = self;
        let home = Home {
            tracks,
            effects,
            midi: midi.as_mut(),
        };
        Some((ahead.as_deref_mut()?, home))
    }

    /// HybridBufferController.cpp:239-283, for the conditions a graph fixes.
    pub(crate) fn supports_ahead(&self, track: usize, row: &serde_json::Value) -> bool {
        let empty = |key: &str| row[key].as_array().is_none_or(Vec::is_empty);
        !self.tempo.has_tempo_lane()
            && empty("midiEffects")
            && self.midi_cc[track].is_empty()
            && self.mixer.is_independent_strip(track)
            && self.effects.renders_ahead(track)
            && !self
                .modulation
                .as_ref()
                .is_some_and(|modulation| modulation.reaches(track))
            && match &self.tracks[track] {
                TrackSource::Instrument(source) => {
                    source.renders_ahead()
                        && self.midi.as_ref().is_some_and(|midi| {
                            !midi.is_receiver(track)
                                && !midi.feeds(track, |_| true)
                                && !midi.timeline.has_moves(track)
                                && !midi.timeline.has_lanes(track)
                        })
                }
                // Clips alone only need the page cache.
                TrackSource::Clips(clips) => {
                    self.effects.has_inserts(track) && clips.iter().all(Clip::supports_lookahead)
                }
                _ => false,
            }
    }

    /// Connect the worker and the activity readback, whichever was prepared last.
    pub(crate) fn share_activity_ahead(&self) {
        if let (Some(ahead), Some(activity)) = (&self.ahead, &self.routing_activity) {
            ahead.share_activity(activity.readback());
        }
    }

    pub(crate) fn start_ahead(&mut self, callback: usize, preview: bool) {
        let position = self.position;
        let Some((ahead, mut home)) = self.lend() else {
            return;
        };
        ahead.start(&mut home, (position, callback), preview);
        let faulted = ahead.faulted();
        self.faulted |= faulted;
    }

    /// Frames of the next span that every strip can render in one way.
    pub(crate) fn ahead_span(&mut self, frames: usize, preview: bool) -> usize {
        let position = self.position;
        match self.lend() {
            Some((ahead, mut home)) => ahead.span(&mut home, (position, frames), preview),
            None => frames,
        }
    }

    pub(crate) fn leave_ahead(&mut self) {
        let position = self.position;
        if let Some((ahead, mut home)) = self.lend() {
            ahead.leave(&mut home, position);
        }
    }

    pub(crate) fn finish_ahead(&mut self, callback: usize) {
        let transport = Transport {
            position: self.position,
            phase: self.tempo.sample_phase(),
            rate: self.sample_rate,
            loop_end: self
                .loop_window
                .as_ref()
                .filter(|_| self.loop_armed)
                .map_or(u64::MAX, |window| {
                    window.end_frame(self.tempo.sample_phase())
                }),
            control: self
                .modulation
                .as_ref()
                .and_then(|modulation| modulation.interval_after()),
        };
        if let (Some(ahead), Some(activity)) = (&self.ahead, &self.routing_activity) {
            ahead.publish_activity(activity);
        }
        let edited = self.midi_preview;
        if let Some((ahead, mut home)) = self.lend() {
            if edited {
                ahead.wait();
            }
            ahead.finish(&mut home, &transport, callback);
        }
    }

    /// Take the strips back from the look-ahead worker before a change. The callback
    /// keeps the change for its next block when this returns false.
    #[doc(hidden)]
    pub fn recall_ahead(&mut self) -> bool {
        self.lend()
            .is_none_or(|(ahead, mut home)| ahead.recall(&mut home))
    }

    /// Like recall_ahead, and every strip also continues at the playhead. A graph that
    /// takes over the sound needs this. During playback that lasts until the callback
    /// has played what the worker rendered, at most 4096 frames and a chunk.
    #[doc(hidden)]
    pub fn release_ahead(&mut self, playing: bool) -> bool {
        let position = self.position;
        let Some((ahead, mut home)) = self.lend() else {
            return true;
        };
        if !playing && ahead.recall(&mut home) {
            ahead.abandon(&mut home, position);
        }
        ahead.release(&mut home, position, playing)
    }

    /// Keep a graph that replaced a playing one live for a moment.
    #[doc(hidden)]
    pub fn rest_ahead(&mut self) {
        let rate = self.sample_rate;
        if let Some(ahead) = &mut self.ahead {
            ahead.rest(rate);
        }
    }

    /// Let the worker finish between callbacks that follow no clock.
    #[doc(hidden)]
    pub fn settle_ahead(&mut self) {
        if let Some(ahead) = &mut self.ahead {
            ahead.settle();
        }
    }

    /// Wait for every strip on the control thread. In a callback the endpoint has
    /// already taken them back.
    #[doc(hidden)]
    pub fn fence_ahead(&mut self) {
        if let Some((ahead, mut home)) = self.lend() {
            ahead.fence(&mut home);
        }
    }

    pub(crate) fn jump_ahead(&mut self) {
        let position = self.position;
        if let Some((ahead, mut home)) = self.lend() {
            ahead.jump(&mut home, position);
        }
    }
}

#[cfg(test)]
mod tests;
