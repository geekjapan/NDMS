// SPDX-License-Identifier: AGPL-3.0-only
// Same-block insert waves adapted from Nota's RenderGraphWaves.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use ndms_mixer::{InsertBatch, Mixer, Sidechain as MixerSidechain};

use super::{
    Effect, EffectId, Effects, Frame, Insert, MIX_FRAMES, NodeId, ProcessContext, Sidechain, Tail,
};
use crate::{
    TrackSource,
    midi_effects::CcRoute,
    parallel::realtime::attached::worker_time_left,
    parallel_schedule::{Schedule, Timing},
};

#[derive(Default)]
pub(crate) struct Statistics {
    pub completed: AtomicU64,
    pub late: AtomicU64,
    pub helpers: AtomicU64,
}

// Each mailbox has one producer. Both the worker and the caller can take an
// unstarted job, but only the winner of the swap acquires its Box.
#[derive(Default)]
struct Transfer(AtomicPtr<Job>);

// AtomicPtr alone would also accept a processor that was not Send.
const _: () = {
    const fn require_send<T: Send>() {}
    require_send::<Job>();
};

impl Transfer {
    fn put(&self, job: Box<Job>) {
        debug_assert!(self.0.load(Ordering::Relaxed).is_null());
        self.0.store(Box::into_raw(job), Ordering::Release);
    }

    fn take(&self) -> Option<Box<Job>> {
        if self.0.load(Ordering::Acquire).is_null() {
            return None;
        }
        let job = self.0.swap(ptr::null_mut(), Ordering::AcqRel);
        // SAFETY: put only publishes Box::into_raw pointers. Each non-null
        // pointer removed by swap transfers ownership exactly once.
        (!job.is_null()).then(|| unsafe { Box::from_raw(job) })
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        drop(self.take());
    }
}

#[derive(Default)]
struct Slot {
    request: Transfer,
    response: Transfer,
}

pub(crate) struct Mailbox {
    slots: Box<[Slot]>,
    listening: AtomicBool,
    pub(crate) worker: std::sync::OnceLock<std::thread::Thread>,
}

impl Mailbox {
    pub(crate) fn listening(&self) -> bool {
        self.listening.load(Ordering::Relaxed)
    }

    pub(crate) fn assist(&self, last: &mut Option<Instant>, stopped: &AtomicBool) -> bool {
        let mut requests = self
            .slots
            .iter()
            .take_while(|_| !stopped.load(Ordering::Acquire))
            .filter_map(|slot| slot.request.take().map(|job| (slot, job)))
            .peekable();
        if requests.peek().is_none() {
            return false;
        }
        // AudioThreadPool.h:127-138,200-201. Only the worker lingers, and
        // only between closely spaced jobs. Device callbacks can be far apart.
        let linger = last
            .map(|end| end.elapsed())
            .filter(|&gap| gap < Duration::from_micros(200))
            .map_or(Duration::ZERO, |gap| {
                (2 * gap).min(Duration::from_micros(40))
            });
        for (slot, mut job) in requests {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.run()));
            job.failed = result.is_err();
            slot.response.put(job);
            if let Err(payload) = result {
                std::panic::resume_unwind(payload);
            }
        }
        let end = Instant::now();
        *last = Some(end);
        // AudioThreadPool.cpp:291-351 checks the clock every 16 pauses.
        let mut pauses = 0;
        while self.listening() && self.slots[0].request.0.load(Ordering::Relaxed).is_null() {
            if pauses >= 64 && pauses % 16 == 0 && end.elapsed() >= linger {
                break;
            }
            std::hint::spin_loop();
            pauses += 1;
        }
        true
    }
}

// No reference into the graph or callback can outlive the wait deadline.
struct Job {
    effect: Option<Effect>,
    audio: [Frame; MIX_FRAMES],
    key: [Frame; MIX_FRAMES],
    detector: Option<(f32, f32)>,
    frames: usize,
    clock: ProcessContext<'static>,
    elapsed: Duration,
    failed: bool,
}

impl Job {
    fn new() -> Box<Self> {
        Box::new(Self {
            effect: None,
            audio: [[0.0; 2]; MIX_FRAMES],
            key: [[0.0; 2]; MIX_FRAMES],
            detector: None,
            frames: 0,
            clock: ProcessContext {
                start_frame: 0,
                beat: 0.0,
                bpm: 0.0,
                playing: true,
                beats_per_bar: 0.0,
                sidechain: None,
            },
            elapsed: Duration::ZERO,
            failed: false,
        })
    }

    fn run(&mut self) {
        let began = Instant::now();
        let sidechain = self.detector.map(|(gain_db, mix)| Sidechain {
            frames: &self.key[..self.frames],
            gain_db,
            mix,
        });
        self.effect.as_mut().expect("dispatched insert").process(
            &mut self.audio[..self.frames],
            ProcessContext {
                sidechain,
                ..self.clock
            },
        );
        self.elapsed = began.elapsed();
    }
}

struct Lane {
    mail: Arc<Mailbox>,
    states: Box<[State]>,
}

enum State {
    Idle(Box<Job>),
    Pending { id: EffectId, output: usize },
}

// The dry path advances even when a wet result arrives. Its delay belongs to
// this insert only, after the mixer's upstream and key compensation.
#[derive(Default)]
struct Dry {
    ring: Vec<Frame>,
    cursor: usize,
    warming: usize,
    eligible: bool,
}

impl Dry {
    fn advance(&mut self, frames: &mut [Frame], bypass: bool) {
        if self.ring.is_empty() {
            return;
        }
        let delay = self.ring.len();
        if !bypass && frames.len() >= delay {
            self.ring.copy_from_slice(&frames[frames.len() - delay..]);
            self.cursor = 0;
            return;
        }
        let mut rest = frames;
        while !rest.is_empty() {
            let count = rest.len().min(delay - self.cursor);
            let (chunk, next) = rest.split_at_mut(count);
            let history = &mut self.ring[self.cursor..self.cursor + count];
            if bypass {
                history.swap_with_slice(chunk);
            } else {
                history.copy_from_slice(chunk);
            }
            self.cursor += count;
            if self.cursor == delay {
                self.cursor = 0;
            }
            rest = next;
        }
    }
}

pub(crate) struct Waves {
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub(crate) hosted: Option<Arc<crate::hosted::HostedClock>>,
    lanes: Vec<Lane>,
    dry: Vec<Vec<Dry>>,
    bridge: Box<[Frame; MIX_FRAMES]>,
    schedule: Schedule,
    stats: Arc<Statistics>,
    timing: Timing,
    start: Instant,
    period: Duration,
    remaining: usize,
    waited: Duration,
    cooldown: u8,
}

impl Waves {
    pub(crate) fn prepare(
        mixer: &mut Mixer,
        effects: &Effects,
        tracks: &[TrackSource],
        limit: usize,
    ) -> Option<Self> {
        if limit == 0
            || effects
                .tracks
                .iter()
                .filter(|strip| {
                    strip
                        .iter()
                        .any(|insert| matches!(insert, Some(Insert::Leaf(_))))
                })
                .take(2)
                .count()
                < 2
        {
            return None;
        }
        let eligible = |id: EffectId| {
            let NodeId::Track(track) = id.node else {
                return false;
            };
            !matches!(tracks[track], TrackSource::Instrument(_))
                && effects.leaf_effect(id).is_some_and(|e| e.id().is_some())
                && !effects.midi_keys.connected(id)
        };
        let width = mixer.prepare_insert_waves(eligible);
        if width < 2 {
            return None;
        }
        let lanes = (0..limit.min(width - 1))
            .map(|i| {
                // Lane i first participates with i + 1 helpers, its deepest queue.
                let count = Schedule::queue_depth(width, i + 1);
                Lane {
                    mail: Arc::new(Mailbox {
                        slots: (0..count).map(|_| Slot::default()).collect(),
                        listening: AtomicBool::new(false),
                        worker: Default::default(),
                    }),
                    states: (0..count).map(|_| State::Idle(Job::new())).collect(),
                }
            })
            .collect();
        let dry = effects
            .tracks
            .iter()
            .enumerate()
            .map(|(track, strip)| {
                strip
                    .iter()
                    .enumerate()
                    .map(|(slot, _)| {
                        let id = EffectId {
                            node: NodeId::Track(track),
                            slot: Some(slot),
                        };
                        let eligible = eligible(id);
                        let delay = if eligible { effects.latency(id) } else { 0 };
                        Dry {
                            ring: vec![[0.0; 2]; delay],
                            eligible,
                            ..Dry::default()
                        }
                    })
                    .collect()
            })
            .collect();
        Some(Self {
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            hosted: None,
            lanes,
            dry,
            bridge: Box::new([[0.0; 2]; MIX_FRAMES]),
            schedule: Schedule::default(),
            stats: Arc::default(),
            timing: Timing::default(),
            start: Instant::now(),
            period: Duration::ZERO,
            remaining: 0,
            waited: Duration::ZERO,
            cooldown: 0,
        })
    }

    pub(crate) fn mailboxes(&self) -> Vec<Arc<Mailbox>> {
        self.lanes.iter().map(|lane| lane.mail.clone()).collect()
    }

    pub(crate) fn statistics(&self) -> Arc<Statistics> {
        self.stats.clone()
    }

    pub(crate) fn begin(&mut self, frames: usize, rate: f64) {
        self.start = Instant::now();
        self.period = Duration::from_secs_f64(frames as f64 / rate);
        self.remaining = frames;
        self.timing = Timing::default();
        self.waited = Duration::ZERO;
        self.cooldown = self.cooldown.saturating_sub(1);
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
            self.stats.helpers.store(
                self.timing.lanes.saturating_sub(1) as u64,
                Ordering::Relaxed,
            );
        }
    }

    pub(crate) fn reset(&mut self) {
        for dry in self.dry.iter_mut().flatten() {
            dry.ring.fill([0.0; 2]);
            dry.cursor = 0;
            dry.warming = 0;
        }
    }

    // Only called for sample-aligned edits that keep the insert layout.
    // The old graph keeps its mailboxes, including any reply still in flight.
    // `insert_before` finds an insert of this graph in the old one.
    pub(crate) fn continue_from(
        &mut self,
        old: &mut Self,
        effects: &Effects,
        insert_before: impl Fn(EffectId) -> Option<EffectId>,
    ) {
        if self.dry.len() == old.dry.len() {
            std::mem::swap(&mut self.schedule, &mut old.schedule);
        }
        self.cooldown = old.cooldown;
        for (track, strip) in self.dry.iter_mut().enumerate() {
            for (slot, dry) in strip.iter_mut().enumerate() {
                let id = EffectId {
                    node: NodeId::Track(track),
                    slot: Some(slot),
                };
                let Some((old, insert)) = insert_before(id).and_then(|id| {
                    let (NodeId::Track(track), Some(slot)) = (id.node, id.slot) else {
                        return None;
                    };
                    let insert = effects.tracks.get(track)?.get(slot)?;
                    Some((old.dry.get_mut(track)?.get_mut(slot)?, insert))
                }) else {
                    continue;
                };
                if dry.eligible && old.eligible && dry.ring.len() == old.ring.len() {
                    std::mem::swap(dry, old);
                    if matches!(insert, Some(Insert::OnWorker { .. })) {
                        dry.warming = dry.ring.len();
                    }
                }
            }
        }
    }

    fn left(&self) -> Duration {
        let left = worker_time_left(
            self.period,
            self.schedule.serial_time(self.period),
            self.start.elapsed(),
            self.waited,
        );
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if let Some(hosted) = &self.hosted {
            return left.min(hosted.insert_wait_left());
        }
        left
    }

    // An overdue result can restore its processor but never its PCM. If any
    // input was missed in between, discard the discontinuous history too.
    pub(crate) fn reclaim(&mut self, effects: &mut Effects) {
        for lane in &mut self.lanes {
            for (state, slot) in lane.states.iter_mut().zip(&lane.mail.slots) {
                if let State::Pending { id, .. } = *state
                    && let Some(job) = slot.response.take().or_else(|| slot.request.take())
                {
                    if job.failed
                        && let NodeId::Track(track) = id.node
                    {
                        let dry = &mut self.dry[track][id.slot.unwrap()];
                        dry.warming = dry.ring.len();
                    }
                    state.restore(effects, id, job);
                }
            }
        }
    }

    fn wait(&mut self, index: usize, offset: usize) -> Option<Box<Job>> {
        let began = Instant::now();
        let left = self.left();
        let response = &self.lanes[index].mail.slots[offset].response;
        let result = loop {
            if let Some(job) = response.take() {
                break Some(job);
            }
            if began.elapsed() >= left {
                break None;
            }
            std::hint::spin_loop();
        };
        let waited = began.elapsed();
        self.waited += waited;
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if let Some(hosted) = &self.hosted {
            hosted.charge_insert_wait(waited);
        }
        result
    }

    fn collect(
        &mut self,
        index: usize,
        offset: usize,
        effects: &mut Effects,
        batch: &mut InsertBatch<'_>,
    ) {
        let lane = &mut self.lanes[index];
        let State::Pending { id, output } = lane.states[offset] else {
            return;
        };
        let slot = &lane.mail.slots[offset];
        let job = if let Some(mut job) = slot.request.take() {
            if let Err(payload) =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.run()))
            {
                lane.states[offset].restore(effects, id, job);
                std::panic::resume_unwind(payload);
            }
            job
        } else if let Some(job) = slot.response.take().or_else(|| self.wait(index, offset)) {
            if !job.failed {
                self.stats.completed.fetch_add(1, Ordering::Relaxed);
            }
            job
        } else {
            self.stats.late.fetch_add(1, Ordering::Relaxed);
            self.cooldown = 8;
            return;
        };
        if job.failed {
            if let NodeId::Track(track) = id.node {
                let dry = &mut self.dry[track][id.slot.unwrap()];
                dry.warming = dry.ring.len();
            }
            self.stats.late.fetch_add(1, Ordering::Relaxed);
        } else {
            self.timing.task(job.elapsed);
            batch
                .get(output)
                .1
                .copy_from_slice(&job.audio[..job.frames]);
        }
        self.lanes[index].states[offset].restore(effects, id, job);
    }

    pub(crate) fn process(
        &mut self,
        effects: &mut Effects,
        start: u64,
        batch: &mut InsertBatch<'_>,
        inputs: (&[TrackSource], &[Vec<CcRoute>]),
        active: bool,
    ) -> bool {
        let (tracks, routes) = inputs;
        let mut fault = false;
        // The last level of a key chain may have a single task. Its cost
        // still contributes to total work and the longest task estimate.
        let phase = match batch.get(0).0 {
            EffectId {
                node: NodeId::Track(track),
                slot: Some(slot),
            } if active && self.dry[track][slot].eligible => Some(Instant::now()),
            _ => None,
        };
        let helpers = if self.cooldown == 0 && phase.is_some() {
            self.schedule.helpers(self.lanes.len(), batch.len())
        } else {
            0
        };
        self.timing.lanes = self.timing.lanes.max(helpers + 1);
        if phase.is_some() {
            for (index, lane) in self.lanes.iter().enumerate() {
                lane.mail
                    .listening
                    .store(index < helpers, Ordering::Relaxed);
            }
        }
        let chunk = if helpers == 0 {
            batch.len()
        } else {
            Schedule::queue_depth(batch.len(), helpers) * (helpers + 1)
        };
        for first in (0..batch.len()).step_by(chunk) {
            let end = (first + chunk).min(batch.len());
            let mut offered = 0;
            let caller_start = end - (end - first).div_ceil(helpers + 1);
            let mut can_offer = helpers != 0 && self.cooldown == 0 && !self.left().is_zero();
            for index in first..end {
                let (id, frames, key, params) = batch.get(index);
                let NodeId::Track(track) = id.node else {
                    fault |= effects.process(id, start, frames, key, params, (tracks, &[]));
                    continue;
                };
                let slot = id.slot.expect("track insert");
                let dry = &mut self.dry[track][slot];
                if let Some(Insert::OnWorker { reset, .. }) = &mut effects.tracks[track][slot] {
                    *reset = true;
                    dry.advance(frames, true);
                    dry.warming = dry.ring.len();
                    self.stats.late.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                if can_offer
                    && index < caller_start
                    && dry.warming == 0
                    && let lane = &mut self.lanes[offered % helpers]
                    && matches!(lane.states[offered / helpers], State::Idle(_))
                    && key.part.is_none()
                    && params.addressed_lanes().next().is_none()
                    && routes[track].is_empty()
                    && !effects.cv_writes.iter().any(|write| write.effect == id)
                    && !effects.active_parameter_previews.iter().any(|&index| {
                        effects.parameter_previews[index].effect == crate::EffectTarget::Insert(id)
                    })
                    && effects.clock.limit_span(start, frames.len()) == frames.len()
                    && effects.clock.session_meters.is_empty()
                    && let Some(Insert::Leaf(leaf)) = &effects.tracks[track][slot]
                    && leaf.action_sender().is_none()
                {
                    lane.dispatch(offered / helpers, effects, id, index, start, (frames, key));
                    dry.advance(frames, true);
                    offered += 1;
                } else {
                    // After a missed input, refill the processor's own delay
                    // while continuing to emit the matching delayed input.
                    let warm = dry.warming.min(frames.len());
                    let bridge = &mut self.bridge[..warm];
                    bridge.copy_from_slice(&frames[..warm]);
                    dry.advance(bridge, true);
                    dry.warming -= warm;
                    dry.advance(&mut frames[warm..], false);
                    let began = phase.map(|_| Instant::now());
                    fault |=
                        effects.process(id, start, frames, key, params, (tracks, &routes[track]));
                    if let Some(began) = began {
                        self.timing.task(began.elapsed());
                    }
                    frames[..warm].copy_from_slice(bridge);
                    if can_offer && index + 1 < caller_start {
                        can_offer = !self.left().is_zero();
                    }
                }
            }
            for index in 0..offered {
                self.collect(index % helpers, index / helpers, effects, batch);
            }
        }
        if let Some(phase) = phase {
            self.timing.phase += phase.elapsed();
        }
        fault
    }
}

impl Lane {
    fn dispatch(
        &mut self,
        offset: usize,
        effects: &mut Effects,
        id: EffectId,
        output: usize,
        start: u64,
        (frames, key): (&[Frame], MixerSidechain<'_>),
    ) {
        let NodeId::Track(track) = id.node else {
            unreachable!()
        };
        let slot = id.slot.unwrap();
        let clock = &effects.clock;
        let beat = clock.tempo.frame_to_beat(start, clock.sample_rate);
        let context = clock.context(start, beat, (frames.len(), true), None, None);
        let ramp = clock.host_span(effects.segment(id.node), start, frames.len());
        let latency = effects.latency(id);
        let State::Idle(mut job) =
            std::mem::replace(&mut self.states[offset], State::Pending { id, output })
        else {
            unreachable!("one job per slot")
        };
        let Some(Insert::Leaf(mut effect)) =
            effects.tracks[track][slot].replace(Insert::OnWorker {
                latency,
                reset: false,
            })
        else {
            unreachable!()
        };
        let tail = &mut effects.tails[track][slot];
        if !matches!(tail, Tail::Untracked) && frames.iter().any(|f| *f != [0.0; 2]) {
            *tail = Tail::Fed;
        }
        effect.set_ramp_frames(ramp);
        job.effect = Some(effect);
        job.frames = frames.len();
        job.audio[..frames.len()].copy_from_slice(frames);
        job.detector = key.connected.then_some((key.gain_db, key.mix));
        if key.connected {
            job.key[..frames.len()].copy_from_slice(key.frames);
        }
        job.clock = context;
        self.mail.slots[offset].request.put(job);
        if offset == 0
            && let Some(worker) = self.mail.worker.get()
        {
            worker.unpark();
        }
    }
}

impl State {
    fn restore(&mut self, effects: &mut Effects, id: EffectId, mut job: Box<Job>) {
        let Some(&mut Insert::OnWorker { reset, .. }) = effects.insert_mut(id) else {
            unreachable!("exclusive processor")
        };
        let mut effect = job.effect.take().unwrap();
        if reset || job.failed {
            effect.reset();
            job.failed = false;
        }
        for &index in &effects.active_parameter_previews {
            let preview = &effects.parameter_previews[index];
            if preview.effect == crate::EffectTarget::Insert(id) {
                effect.preview_parameter(preview.parameter, preview.value);
            }
        }
        *effects.insert_mut(id).expect("prepared insert") = Insert::Leaf(effect);
        *self = State::Idle(job);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Renderer;
    use ndms_project::ProjectDocument;
    use serde_json::json;

    #[test]
    fn dry_fallback_preserves_every_sample_across_partial_blocks_and_wraps() {
        for delay in [0, 1, 48, 96, 257] {
            let mut dry = Dry {
                ring: vec![[0.0; 2]; delay],
                ..Dry::default()
            };
            let mut history = vec![[0.0; 2]; delay];
            for (len, bypass) in [
                (17, false),
                (256, true),
                (3, true),
                (256, false),
                (256, true),
                (1, true),
            ] {
                let mut frames: Vec<_> = (0..len)
                    .map(|i| {
                        let sample = (history.len() + i + 1) as f32;
                        [sample, -sample]
                    })
                    .collect();
                let offset = history.len() - if bypass { delay } else { 0 };
                history.extend_from_slice(&frames);
                dry.advance(&mut frames, bypass);
                assert_eq!(frames, history[offset..offset + len]);
            }
        }
    }

    fn graph() -> ProjectDocument {
        let mut tracks = vec![];
        for track in 0..6 {
            let mut insert = json!({"builtinKind":1, "params":[-30,6,0.1,20,0,0,100,1]});
            if track > 1 {
                insert["sidechainSource"] = json!(track - 2);
            }
            tracks.push(json!({
                "armed":true, "volume":0.2, "cue":track == 4,
                "devices":[insert], "mainOutput":6, "sends":[0.25], "sendPre":[track == 3]
            }));
        }
        tracks.push(json!({"type":3, "volume":0.5}));
        tracks.push(json!({"type":2, "returnIndex":0}));
        ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tracks":tracks}))
            .unwrap()
    }

    fn render(renderer: &mut Renderer, level: f32) -> Vec<u32> {
        let mut main = [[0.0; 2]; 8192];
        let mut cue = main;
        let mut taps = Vec::new();
        renderer.begin_device_output_callback(main.len());
        let began = renderer.begin_device_hybrid_callback();
        // The device converts its callback in shorter spans.
        for (main, cue) in main.chunks_mut(128).zip(cue.chunks_mut(128)) {
            renderer
                .process_device_with_track_monitor(
                    main,
                    Some(cue),
                    |_, _, frames| taps.extend(frames.as_flattened().iter().map(|v| v.to_bits())),
                    |_| {},
                    Some(&mut |track, start, frames| {
                        for (i, frame) in frames.iter_mut().enumerate() {
                            let t = (start as usize + i) % 213;
                            let signal = if track < 2 { level } else { 0.25 };
                            *frame = if t < 129 {
                                [signal, -signal * 0.5]
                            } else {
                                [0.0; 2]
                            };
                        }
                        true
                    }),
                )
                .unwrap();
        }
        if let Some(began) = began {
            renderer.finish_device_hybrid_callback(main.len(), began);
        }
        assert!(cue.iter().any(|frame| frame[0] != 0.0));
        assert!(main.iter().any(|frame| frame[0] != 0.0));
        taps.extend(main.into_iter().chain(cue).flatten().map(f32::to_bits));
        taps
    }

    #[test]
    fn same_cycle_workers_match_three_key_levels_and_resume_after_seek_and_detach() {
        let doc = graph();
        let prepare = || Renderer::prepare(&doc, 48_000).unwrap();
        let mut serial = prepare();
        let mut parallel = prepare();
        let observer = parallel
            .enable_device_workers(&doc, 0, None, Some(1))
            .unwrap()
            .unwrap();
        assert_eq!(parallel.main_latency(), 3 * 48);
        assert_eq!(parallel.cue_latency(), 3 * 48);
        let expected = render(&mut serial, 0.8);
        let quiet = render(&mut prepare(), 0.0);
        assert_ne!(expected, quiet);
        let waves = parallel.insert_waves.as_mut().unwrap();
        // Supply four measured-cost samples without depending on machine load.
        let pressure = Timing {
            work: Duration::from_millis(12),
            peak: Duration::from_millis(3),
            phase: Duration::from_millis(12),
            lanes: 1,
        };
        for _ in 0..4 {
            waves.schedule.observe(0.01, pressure.phase, &pressure);
        }
        assert_eq!(render(&mut parallel, 0.8), expected);
        for level in [0.0, 0.5, 0.1] {
            // Makeup gain ramps once per callback, not once per span.
            for renderer in [&mut serial, &mut parallel] {
                for strip in &mut renderer.effects.tracks[..6] {
                    let Some(Insert::Leaf(effect)) = &mut strip[0] else {
                        unreachable!()
                    };
                    effect.set_parameter(4, 12.0 * level);
                }
            }
            assert_eq!(render(&mut parallel, level), render(&mut serial, level));
        }
        assert_eq!(observer.stats(true).anticipative_tracks, 0);
        assert_eq!(observer.insert_helpers(), 1);
        assert!(observer.callback_worker_inserts() > 0);
        assert_eq!(observer.late_inserts(), 0);
        assert_eq!(observer.failed_workers(), 0);
        for renderer in [&mut serial, &mut parallel] {
            renderer.seek(177);
        }
        assert_eq!(render(&mut parallel, 0.2), render(&mut serial, 0.2));
        parallel.disable_device_hybrid();
        assert!(!observer.stats(true).active);
        assert_eq!(render(&mut parallel, 0.1), render(&mut serial, 0.1));
    }

    #[test]
    fn replacing_a_busy_graph_keeps_its_delayed_dry_until_the_new_insert_is_ready() {
        let doc = ProjectDocument::new().with_manifest(json!({
            "formatVersion":39,"tracks":[
                {"cue":true,"mainOutput":-1,"devices":[{"builtinKind":1,"params":[-25,8,0.1,20,0,0,100,1]}]},
                {"devices":[{"builtinKind":1}]}
            ]
        })).unwrap();
        let prepare = || {
            let mut renderer = Renderer::prepare(&doc, 48_000).unwrap();
            renderer
                .enable_device_workers(&doc, 0, None, Some(1))
                .unwrap()
                .unwrap();
            renderer
        };
        let mut old = prepare();
        let mut next = prepare();
        old.process_device_with_track_monitor(
            &mut [[0.0; 2]; 64],
            None,
            |_, _, _| {},
            |_| {},
            Some(&mut |track, _, frames| {
                if track == 0 {
                    frames[60] = [0.5; 2];
                }
                true
            }),
        )
        .unwrap();
        // The worker still owns the old processor. A graph handoff cannot
        // wait for it, re-enter it, or copy its future wet reply.
        let _held = old.effects.tracks[0][0].replace(Insert::OnWorker {
            latency: 48,
            reset: false,
        });
        assert!(next.continue_hosted_attach_from(&mut old, true));
        assert_eq!(next.position(), 64);
        let mut cue = [[0.0; 2]; 64];
        for block in cue.chunks_mut(17) {
            next.process_device_observed(
                &mut [[0.0; 2]; 17][..block.len()],
                Some(block),
                |_, _, _| {},
                |_| {},
            )
            .unwrap();
        }
        assert_eq!(cue[44], [0.5; 2]);
        assert_eq!(cue.iter().filter(|s| **s != [0.0; 2]).count(), 1);
    }

    fn queued_inserts() -> ProjectDocument {
        let mut tracks = vec![
            json!({
                "devices":[{"builtinKind":1,"params":[-25,8,0.1,20,0,0,100,2]}]
            });
            8
        ];
        tracks[0] = json!({
            "cue":true, "mainOutput":-1,
            "devices":[{"builtinKind":1,"params":[-25,8,0.1,20,0,0,100,1]}]
        });
        ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tracks":tracks}))
            .unwrap()
    }

    #[test]
    fn stopping_discards_unread_pcm_and_recovers_unstarted_processors() {
        let doc = queued_inserts();
        let mut renderer = Renderer::prepare(&doc, 48_000).unwrap();
        let mut waves =
            Waves::prepare(&mut renderer.mixer, &renderer.effects, &renderer.tracks, 1).unwrap();
        let lane = &mut waves.lanes[0];
        let mail = Arc::downgrade(&lane.mail);
        renderer.mixer.process_insert_waves(
            0,
            &mut [[0.0; 2]; 128],
            (None, None),
            (&mut (), |_, _, _, frames, _, _| frames.fill([0.5; 2])),
            |_, start, mut batch| {
                for index in 0..2 {
                    let (id, frames, key, _) = batch.get(index);
                    lane.dispatch(
                        index,
                        &mut renderer.effects,
                        id,
                        index,
                        start,
                        (frames, key),
                    );
                }
                let first = &lane.mail.slots[0];
                let mut done = first.request.take().unwrap();
                done.run();
                first.response.put(done);
                assert!(!lane.mail.assist(&mut None, &AtomicBool::new(true)));
            },
            (|_, _, _| {}, |_, _, _| {}, |_, _| {}),
        );
        let stats = waves.statistics();
        renderer.insert_waves = Some(waves);
        renderer.disable_device_hybrid();
        assert!(mail.upgrade().is_none());
        assert_eq!(stats.completed.load(Ordering::Relaxed), 0);
        renderer.seek(0);
        let mut fresh = Renderer::prepare(&doc, 48_000).unwrap();
        assert_eq!(render(&mut renderer, 0.2), render(&mut fresh, 0.2));
    }

    #[test]
    fn late_wet_is_discarded_and_only_the_busy_insert_uses_its_own_dry_delay() {
        let doc = queued_inserts();
        let mut renderer = Renderer::prepare(&doc, 48_000).unwrap();
        let mut waves =
            Waves::prepare(&mut renderer.mixer, &renderer.effects, &renderer.tracks, 1).unwrap();
        assert_eq!(renderer.cue_latency(), 48);
        assert_eq!(renderer.main_latency(), 96);
        let mut held = None;
        let mut main = [[0.0; 2]; 128];
        let mut cue = main;
        let mut expected = Renderer::prepare(&doc, 48_000).unwrap();
        let input = |track: usize, start: u64, frames: &mut [Frame]| {
            frames.fill([0.0; 2]);
            if start == 0 && track < 2 {
                frames[3] = [0.5; 2];
                frames[112] = [-0.25; 2];
            }
        };
        waves.begin(128, 48_000.0);
        renderer.mixer.process_insert_waves(
            0,
            &mut main,
            (Some(&mut cue), None),
            (&mut (), |_, track, start, frames, _, _| {
                input(track, start, frames)
            }),
            |_, start, mut batch| {
                for index in 0..2 {
                    let (id, frames, key, _) = batch.get(index);
                    waves.lanes[0].dispatch(
                        index,
                        &mut renderer.effects,
                        id,
                        index,
                        start,
                        (frames, key),
                    );
                    waves.dry[index][0].advance(frames, true);
                }
                held = waves.lanes[0].mail.slots[0].request.take();
                for index in 2..batch.len() {
                    let (id, frames, key, params) = batch.get(index);
                    renderer.effects.process(
                        id,
                        start,
                        frames,
                        key,
                        params,
                        (&renderer.tracks, &[]),
                    );
                }
                // Simulate a preempted owner and an already spent callback grant.
                waves.waited = waves.period;
                assert!(waves.left().is_zero());
                waves.collect(0, 0, &mut renderer.effects, &mut batch);
                waves.collect(0, 1, &mut renderer.effects, &mut batch);
            },
            (|_, _, _| {}, |_, _, _| {}, |_, _| {}),
        );
        assert_eq!(cue[51], [0.5; 2]);
        assert_eq!(cue.iter().filter(|s| **s != [0.0; 2]).count(), 1);
        assert_eq!(renderer.strip_latency(NodeId::Track(0)), Some(48));
        let mut expected_main = [[0.0; 2]; 128];
        let mut expected_cue = expected_main;
        let mut monitor = |track, start, frames: &mut [Frame]| {
            input(track, start, frames);
            true
        };
        expected
            .process_device_with_track_monitor(
                &mut expected_main,
                Some(&mut expected_cue),
                |_, _, _| {},
                |_| {},
                Some(&mut monitor),
            )
            .unwrap();
        assert_ne!(cue, expected_cue);
        assert_eq!(main, expected_main);
        assert_ne!(main[99], [0.0; 2]);
        let mut returned = held.unwrap();
        returned.run();
        waves.lanes[0].mail.slots[0].response.put(returned);
        renderer.insert_waves = Some(waves);
        renderer.position = 128;
        for (graph, output, cue) in [
            (&mut renderer, &mut main, &mut cue),
            (&mut expected, &mut expected_main, &mut expected_cue),
        ] {
            graph
                .process_device_with_track_monitor(
                    output,
                    Some(cue),
                    |_, _, _| {},
                    |_| {},
                    Some(&mut monitor),
                )
                .unwrap();
        }
        assert_ne!(cue[32], [0.0; 2]);
        assert_eq!(cue, expected_cue);
        assert_eq!(main, expected_main);
        let waves = renderer.insert_waves.as_ref().unwrap();
        assert_eq!(waves.stats.late.load(Ordering::Relaxed), 1);
        assert_eq!(waves.stats.completed.load(Ordering::Relaxed), 0);
    }
}
