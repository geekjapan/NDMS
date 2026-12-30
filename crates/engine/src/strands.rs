// SPDX-License-Identifier: AGPL-3.0-only
// Whole-track render waves adapted from Nota's RenderGraphWaves.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use ndms_instruments::Helpers;
use ndms_mixer::{
    EffectId, InstrumentKey, Mixer, NodeId, ParameterBlock, Processors, RackKeyBlock, RackKeyPart,
    Sidechain, Wave,
};
use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;

use crate::{
    Frame, InstrumentKeys, MonitorSource, RenderError, TrackSource,
    ahead::Ahead,
    effects::{EffectBlock, Effects},
    instrument::{MidiRender, MidiScratch, SessionClip, offline::OfflinePool},
    midi_effects::CcRoute,
    modulation::MidiSignals,
    parallel::HybridLease,
    parallel_schedule::{Schedule, Timing},
    routing_activity::ActivityBlock,
    track_cell::TrackCell,
    worker_pool::WorkerPool,
};

/// The track sources of one graph while a block renders.
#[derive(Clone, Copy)]
pub(crate) struct Tracks<'a>(&'a [TrackCell<TrackSource>]);

impl<'a> Tracks<'a> {
    pub fn new(tracks: &'a mut [TrackSource]) -> Self {
        Self(TrackCell::slice(tracks))
    }

    /// # Safety
    /// Nothing else may refer to this track while the result is in use.
    pub unsafe fn source(self, track: usize) -> &'a mut TrackSource {
        // SAFETY: guaranteed by the caller.
        unsafe { self.0[track].write() }
    }

    /// # Safety
    /// Nothing else may refer to any track while the result is in use.
    pub unsafe fn all(self) -> &'a mut [TrackSource] {
        // SAFETY: guaranteed by the caller. The cell is transparent.
        unsafe { std::slice::from_raw_parts_mut(self.0.as_ptr().cast_mut().cast(), self.0.len()) }
    }

    /// # Safety
    /// The track must have rendered this block, with no writer while the
    /// result is in use. Other threads may only read plain data from it.
    pub unsafe fn rendered(self, track: usize) -> &'a TrackSource {
        // SAFETY: guaranteed by the caller.
        unsafe { self.0[track].read() }
    }

    /// The part another track feeds to target. A track cannot tap itself.
    ///
    /// # Safety
    /// As for part.
    pub unsafe fn part_for(self, target: usize, part: RackKeyPart) -> Option<&'a [Frame]> {
        // SAFETY: guaranteed by the caller.
        (part.track != target).then(|| unsafe { self.part(part) })?
    }

    /// # Safety
    /// The keying track must have rendered this block, with no writer while the
    /// result is in use.
    pub unsafe fn part(self, part: RackKeyPart) -> Option<&'a [Frame]> {
        if !part.audible || part.track >= self.0.len() {
            return None;
        }
        // SAFETY: guaranteed by the caller. Part taps are plain buffers.
        match unsafe { self.rendered(part.track) } {
            TrackSource::Instrument(source) => source.key_part_output(part.part, part.pre),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(crate) struct Faults {
    pub render: AtomicBool,
    pub custom: AtomicBool,
}

impl Faults {
    fn raise(flag: &AtomicBool, fault: bool) {
        if fault {
            flag.store(true, Relaxed);
        }
    }
}

/// What the strands of one span share. Each strand writes only its own track.
#[derive(Clone, Copy)]
pub(crate) struct Song<'a> {
    pub tracks: Tracks<'a>,
    pub effects: EffectBlock<'a>,
    pub midi: Option<&'a MidiRender>,
    pub midi_cc: &'a [Vec<CcRoute>],
    pub signals: Option<&'a [TrackCell<Option<MidiSignals>>]>,
    pub tempo: &'a TempoMap,
    pub rate: f64,
    pub hybrid: Option<&'a HybridLease>,
    pub ahead: Option<&'a Ahead>,
    pub session_audio: Option<&'a [Vec<SessionClip>]>,
    pub silent_monitor_inputs: &'a [usize],
    pub activity: Option<ActivityBlock<'a>>,
    pub preview: bool,
    pub arrangement_running: bool,
    pub faults: &'a Faults,
}

impl Song<'_> {
    /// Whether device input can replace the track's own source.
    fn accepts_monitor(&self, track: usize) -> bool {
        // SAFETY: only the caller asks, while no strand is running.
        let frozen = matches!(
            unsafe { self.tracks.rendered(track) },
            TrackSource::Frozen { .. }
        );
        !frozen
            && !self.is_ahead(track)
            && self.silent_monitor_inputs.binary_search(&track).is_err()
    }

    /// Whether the look-ahead worker rendered the whole strip for this span.
    fn is_ahead(&self, track: usize) -> bool {
        self.ahead.is_some_and(|ahead| ahead.serves(track))
    }

    /// # Safety
    /// This thread must hold the track alone, and its keys must have rendered.
    pub unsafe fn source(
        &self,
        scratch: &mut MidiScratch,
        track: usize,
        start: u64,
        frames: &mut [Frame],
        (key, rack_keys): (Option<InstrumentKey<'_>>, RackKeyBlock<'_>),
        aid: Aid<'_>,
    ) {
        if let Some(ahead) = self.ahead.filter(|ahead| ahead.serves(track)) {
            ahead.read(track, start, frames);
            return;
        }
        // SAFETY: the caller holds this track alone. A track never keys its own
        // source, so the keys only read others.
        let source = unsafe { self.tracks.source(track) };
        if self.silent_monitor_inputs.binary_search(&track).is_ok()
            && !matches!(source, TrackSource::Frozen { .. })
        {
            return;
        }
        match source {
            TrackSource::Instrument(instrument) => {
                let Some(midi) = self.midi else { return };
                // SAFETY: the caller guarantees finished keying tracks.
                let mut keys =
                    unsafe { InstrumentKeys::new(self.tracks, track, key, rack_keys, start) };
                keys.offline = self.effects.offline;
                match aid {
                    Aid::None => {}
                    Aid::Idle(helpers) => keys.helpers = Some(helpers),
                    Aid::Offline(pool) if keys.direct.is_none() && rack_keys.is_empty() => {
                        keys.helpers = Some(&pool.threads);
                        keys.prepared = pool.prepared(track, start);
                    }
                    Aid::Offline(_) => {}
                }
                // SAFETY: the caller holds this track alone and keeps captured
                // receivers on one thread.
                let events = unsafe {
                    midi.process(
                        scratch,
                        instrument,
                        (self.tempo, self.rate),
                        track,
                        (start, self.arrangement_running),
                        (frames, keys, self.activity, &self.midi_cc[track]),
                    )
                };
                Faults::raise(&self.faults.render, events.is_none());
                Faults::raise(&self.faults.custom, instrument.custom_faulted());
                if let Some(events) = events
                    && let Some(signals) = self.signals
                    // SAFETY: the caller holds this track alone.
                    && let Some(signal) = unsafe { signals[track].write() }
                {
                    signal.update(events);
                }
            }
            TrackSource::Clips(clips) if !self.preview => {
                let origin = start as f64 + self.tempo.sample_phase();
                let arrangement = |offset: usize, output: &mut [Frame]| {
                    let frame = start.saturating_add(offset as u64);
                    if !self
                        .hybrid
                        .is_some_and(|cache| cache.read_clips(track, frame, output))
                    {
                        for clip in clips.iter() {
                            clip.mix_at(output, origin + offset as f64);
                        }
                    }
                };
                if let Some(midi) = self.midi.filter(|midi| midi.uses_player())
                    && let Some(slots) = self.session_audio
                {
                    midi.render_audio(track, frames, &slots[track], arrangement);
                } else if self.arrangement_running {
                    arrangement(0, frames);
                }
            }
            source if !self.preview && self.arrangement_running => {
                source.process_audio(start, frames);
            }
            _ => {}
        }
    }

    /// # Safety
    /// This thread must hold the strip alone. Its source and keys must have rendered.
    pub unsafe fn effect(
        &self,
        id: EffectId,
        start: u64,
        frames: &mut [Frame],
        key: Sidechain<'_>,
        (params, aid): (ParameterBlock<'_>, Aid<'_>),
    ) {
        let routes = match id.node {
            NodeId::Track(track) if self.is_ahead(track) => return,
            NodeId::Track(track) => self.midi_cc[track].as_slice(),
            NodeId::Master => &[],
        };
        // SAFETY: guaranteed by the caller.
        let fault = unsafe {
            self.effects.process(
                id,
                start,
                frames,
                key,
                params,
                (self.tracks, routes, aid.helpers()),
            )
        };
        Faults::raise(&self.faults.custom, fault);
        if let Some(activity) = self.activity
            && let Some(slot) = id.slot
        {
            activity.audio_effect(id.node, slot, frames, key.connected.then_some(key.frames));
            // SAFETY: guaranteed by the caller.
            unsafe { self.effects.report_midi_keys(id, activity) };
        }
    }

    pub fn boundary(&self, node: NodeId, frames: &[Frame]) {
        if let Some(activity) = self.activity
            && let NodeId::Track(track) = node
            && !self.is_ahead(track)
        {
            activity.audio_boundary(node, frames);
        }
    }
}

/// Who can take over parts of the device that renders now.
#[derive(Clone, Copy)]
pub(crate) enum Aid<'a> {
    None,
    Idle(&'a dyn Helpers),
    Offline(&'a OfflinePool),
}

impl<'a> Aid<'a> {
    fn helpers(self) -> Option<&'a dyn Helpers> {
        match self {
            Self::None => None,
            Self::Idle(helpers) => Some(helpers),
            Self::Offline(pool) => Some(&pool.threads),
        }
    }
}

/// The workers, while no wave has them. RenderGraphWaves.cpp:126, 292, 308, 530 and
/// 668 give them to a rack or an instrument that renders alone.
struct Idle<'a>(&'a Waves);

// SAFETY: the pool runs every task once and waits for all of them.
unsafe impl Helpers for Idle<'_> {
    fn run(&self, count: usize, task: &(dyn Fn(usize) + Sync)) {
        let pool = &self.0.pool;
        let waited = pool.run(count, pool.workers(), &|lane, index| {
            task(index);
            if lane < pool.workers() {
                self.0.stats.parts.fetch_add(1, Relaxed);
            }
        });
        self.0.charge(waited);
    }
}

/// Renders one strand on whichever thread took it.
struct Strand<'a, 's> {
    song: &'s Song<'a>,
    scratch: &'s mut MidiScratch,
    aid: Aid<'s>,
}

// SAFETY of both implementations: the mixer runs each strip on one thread and
// only after the stages it reads. Waves::run keeps captured receivers together.
impl Processors for Strand<'_, '_> {
    fn source(
        &mut self,
        track: usize,
        start: u64,
        frames: &mut [Frame],
        key: Option<InstrumentKey<'_>>,
        rack_keys: RackKeyBlock<'_>,
    ) {
        // SAFETY: see above.
        unsafe {
            self.song.source(
                self.scratch,
                track,
                start,
                frames,
                (key, rack_keys),
                self.aid,
            );
        }
    }

    fn effect(
        &mut self,
        id: EffectId,
        start: u64,
        frames: &mut [Frame],
        key: Sidechain<'_>,
        params: ParameterBlock<'_>,
    ) {
        // SAFETY: see above.
        unsafe {
            self.song.effect(id, start, frames, key, (params, self.aid));
        };
    }

    fn boundary(&mut self, node: NodeId, frames: &[Frame]) {
        self.song.boundary(node, frames);
    }
}

/// Renders everything outside the waves, and hands the waves to the pool.
pub(crate) struct Caller<'a, 'm, 'f> {
    pub song: Song<'a>,
    pub scratch: &'a mut MidiScratch,
    pub monitor: Option<&'m mut MonitorSource<'f>>,
    pub offline: Option<&'a mut OfflinePool>,
    pub waves: Option<&'a mut Waves>,
}

impl Caller<'_, '_, '_> {
    /// Call `render` with whoever is free while the calling thread renders one device.
    fn aided(&mut self, render: impl FnOnce(&Song<'_>, &mut MidiScratch, Aid<'_>)) {
        let idle = self.waves.as_deref().and_then(Waves::idle);
        let aid = match (self.offline.as_deref(), &idle) {
            (Some(pool), _) => Aid::Offline(pool),
            (None, Some(idle)) => Aid::Idle(idle),
            (None, None) => Aid::None,
        };
        render(&self.song, self.scratch, aid);
    }
}

impl Processors for Caller<'_, '_, '_> {
    fn source(
        &mut self,
        track: usize,
        start: u64,
        frames: &mut [Frame],
        key: Option<InstrumentKey<'_>>,
        rack_keys: RackKeyBlock<'_>,
    ) {
        let song = &self.song;
        if let (Some(pool), Some(midi)) = (self.offline.as_deref_mut(), song.midi) {
            // SAFETY: offline graphs run no waves, so this thread holds every track.
            let staged = unsafe {
                pool.stage(
                    song.tracks,
                    (midi, &mut *self.scratch),
                    song.tempo,
                    song.rate,
                    start,
                    (frames.len(), song.activity),
                )
            };
            Faults::raise(&song.faults.render, !staged);
        }
        if let Some(replace) = &mut self.monitor
            && song.accepts_monitor(track)
            && replace(track, start, frames)
        {
            return;
        }
        self.aided(|song, scratch, aid| {
            // SAFETY: see above.
            unsafe { song.source(scratch, track, start, frames, (key, rack_keys), aid) };
        });
    }

    fn effect(
        &mut self,
        id: EffectId,
        start: u64,
        frames: &mut [Frame],
        key: Sidechain<'_>,
        params: ParameterBlock<'_>,
    ) {
        self.aided(|song, _, aid| {
            let aid = if id.node == NodeId::Master {
                Aid::None
            } else {
                aid
            };
            // SAFETY: see above.
            unsafe { song.effect(id, start, frames, key, (params, aid)) };
        });
    }

    fn boundary(&mut self, node: NodeId, frames: &[Frame]) {
        self.song.boundary(node, frames);
    }

    fn wave(&mut self, start: u64, mut wave: Wave<'_>) {
        if let Some(waves) = &mut self.waves {
            waves.run(
                &self.song,
                self.scratch,
                self.monitor.as_deref_mut(),
                start,
                wave,
            );
            return;
        }
        for index in 0..wave.len() {
            wave.run(index, start, false, self);
        }
    }
}

#[derive(Default)]
pub(crate) struct Statistics {
    /// Strands rendered by workers.
    pub completed: AtomicU64,
    /// Chains and voice groups of a track rendering alone that workers took.
    pub parts: AtomicU64,
    pub helpers: AtomicU64,
}

#[derive(Clone, Copy)]
struct Task {
    strand: usize,
    // Device input already replaced the source.
    filled: bool,
}

/// The parallel schedule of one graph. The threads outlive it.
pub(crate) struct Waves {
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub(crate) hosted: Option<Arc<crate::hosted::HostedClock>>,
    pub(crate) pool: WorkerPool,
    capacity: usize,
    // RenderGraphExecutor.cpp:504-511. An armed track that receives another
    // track's MIDI stays on the audio thread.
    armed: Vec<bool>,
    // One per worker and one for the caller.
    lanes: Vec<TrackCell<MidiScratch>>,
    tasks: Vec<Task>,
    costs: Vec<AtomicU64>,
    schedule: Schedule,
    stats: Arc<Statistics>,
    timing: Timing,
    start: Instant,
    period: Duration,
    remaining: usize,
}

impl Waves {
    /// Schedule the strips that can leave the audio thread. A strip with any
    /// hosted processor stays there as a whole, as in canProcessTrackParallel.
    /// `parts` is how many workers and the caller can share the busiest device.
    pub(crate) fn prepare(
        mixer: &mut Mixer,
        (tracks, effects, midi): (&[TrackSource], &Effects, Option<&MidiRender>),
        (project, parts): (&ProjectDocument, usize),
        pool: impl FnOnce(usize) -> Result<WorkerPool, RenderError>,
    ) -> Result<Option<Self>, RenderError> {
        let parallel: Vec<bool> = tracks
            .iter()
            .enumerate()
            .map(|(index, source)| {
                let hosted = matches!(source, TrackSource::Instrument(source)
                    if source.instrument.renders_on_audio_thread());
                !hosted && !effects.renders_on_audio_thread(index)
            })
            .collect();
        let width = mixer.prepare_waves(
            |track| parallel[track],
            |id| matches!(id.node, NodeId::Track(track) if parallel[track]),
            if parts > 1 { 1 } else { 2 },
        );
        if width == 0 || width.max(parts) < 2 {
            return Ok(None);
        }
        let pool = pool(width.max(parts) - 1)?;
        if pool.workers() == 0 {
            mixer.prepare_waves(|_| false, |_| false, 2);
            return Ok(None);
        }
        let rows = project.manifest()["tracks"].as_array();
        let lanes = (0..=pool.workers())
            .map(|_| {
                let scratch = midi.map(MidiRender::another_scratch).transpose()?;
                Ok(TrackCell::new(scratch.unwrap_or_default()))
            })
            .collect::<Result<_, RenderError>>()?;
        Ok(Some(Self {
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            hosted: None,
            capacity: pool.workers().min(width - 1),
            pool,
            armed: (0..tracks.len())
                .map(|track| rows.is_some_and(|rows| rows[track]["armed"] == true))
                .collect(),
            lanes,
            tasks: Vec::with_capacity(width),
            costs: (0..width).map(|_| AtomicU64::new(0)).collect(),
            schedule: Schedule::default(),
            stats: Arc::default(),
            timing: Timing::default(),
            start: Instant::now(),
            period: Duration::ZERO,
            remaining: 0,
        }))
    }

    /// Workers the widest wave can use.
    pub(crate) fn capacity(&self) -> usize {
        self.capacity
    }

    pub(crate) fn statistics(&self) -> Arc<Statistics> {
        self.stats.clone()
    }

    pub(crate) fn begin(&mut self, frames: usize, rate: f64) {
        self.start = Instant::now();
        self.period = Duration::from_secs_f64(frames as f64 / rate);
        self.remaining = frames;
        self.timing = Timing::default();
    }

    pub(crate) fn span(&mut self, frames: usize, rate: f64) {
        if self.remaining < frames {
            self.begin(frames, rate);
        }
    }

    pub(crate) fn finish(&mut self, frames: usize) {
        self.remaining -= frames;
        if self.remaining == 0 {
            self.schedule.observe(
                self.period.as_secs_f64(),
                self.start.elapsed(),
                &self.timing,
            );
            self.stats
                .helpers
                .store(self.timing.lanes.saturating_sub(1) as u64, Relaxed);
        }
    }

    /// The workers, for one device that renders alone, once the caller needs them.
    fn idle(&self) -> Option<Idle<'_>> {
        self.schedule.is_assisted().then_some(Idle(self))
    }

    /// A hosted reply cannot spend the time that the caller waited for a worker.
    fn charge(&self, waited: Duration) {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if let Some(hosted) = &self.hosted {
            hosted.charge_insert_wait(waited);
        }
        #[cfg(not(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        )))]
        let _ = waited;
    }

    /// Keep the measured load across a graph edit.
    pub(crate) fn continue_from(&mut self, old: &mut Self) {
        std::mem::swap(&mut self.schedule, &mut old.schedule);
    }

    fn run(
        &mut self,
        song: &Song<'_>,
        scratch: &mut MidiScratch,
        mut monitor: Option<&mut MonitorSource<'_>>,
        start: u64,
        mut wave: Wave<'_>,
    ) {
        let mut fill = |wave: &mut Wave<'_>, index: usize| {
            wave.source(index)
                .filter(|&track| song.accepts_monitor(track))
                .zip(monitor.as_deref_mut())
                .is_some_and(|(track, replace)| {
                    wave.fill_source(index, |frames| replace(track, start, frames))
                })
        };
        let capturing = song.midi.is_some_and(MidiRender::captures_routes);
        let stays = |armed: &[bool], wave: &Wave<'_>, index: usize| {
            matches!(wave.node(index), NodeId::Track(track)
                if (capturing || armed[track])
                    && song.midi.is_some_and(|midi| midi.is_receiver(track)))
        };
        self.tasks.clear();
        for strand in 0..wave.len() {
            if !stays(&self.armed, &wave, strand) {
                let filled = fill(&mut wave, strand);
                self.tasks.push(Task { strand, filled });
            }
        }
        if !self.tasks.is_empty() {
            let phase = Instant::now();
            let helpers = self.schedule.helpers(self.pool.workers(), self.tasks.len());
            self.timing.lanes = self.timing.lanes.max(helpers + 1);
            let Self {
                tasks,
                lanes,
                costs,
                pool,
                stats,
                ..
            } = &*self;
            let shared = &wave;
            let idle = self.idle().filter(|_| tasks.len() == 1);
            let aid = idle.as_ref().map_or(Aid::None, |idle| Aid::Idle(idle));
            let waited = pool.run(tasks.len(), helpers, &|lane, at| {
                let began = Instant::now();
                let Task { strand, filled } = tasks[at];
                // SAFETY: a lane is one thread.
                let scratch = unsafe { lanes[lane].write() };
                let mut strip = Strand { song, scratch, aid };
                // SAFETY: the pool runs each task once.
                unsafe { shared.run_shared(strand, start, filled, &mut strip) };
                costs[at].store(began.elapsed().as_nanos() as u64, Relaxed);
                if lane + 1 < lanes.len() {
                    stats.completed.fetch_add(1, Relaxed);
                }
            });
            for cost in &self.costs[..self.tasks.len()] {
                self.timing.task(Duration::from_nanos(cost.load(Relaxed)));
            }
            self.timing.phase += phase.elapsed();
            self.charge(waited);
        }
        // RenderGraphWaves.cpp:153-176 renders the rest of the level afterwards.
        let idle = self.idle();
        let aid = idle.as_ref().map_or(Aid::None, |idle| Aid::Idle(idle));
        for strand in 0..wave.len() {
            if stays(&self.armed, &wave, strand) {
                let filled = fill(&mut wave, strand);
                let mut strip = Strand {
                    song,
                    scratch: &mut *scratch,
                    aid,
                };
                wave.run(strand, start, filled, &mut strip);
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
