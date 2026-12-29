// SPDX-License-Identifier: AGPL-3.0-only
// Anticipative buffer sizes and handoff policy adapted from Nota's HybridBufferController.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering, fence},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crate::effects::waves::Mailbox;
use ndms_clip::Clip;
use ndms_project::ProjectDocument;

use crate::{Frame, MIX_FRAMES, RenderError, Renderer, TrackSource};

use super::{ParallelRenderError, mix_clips, prepare_sources};

#[path = "parallel_attached.rs"]
pub(crate) mod attached;

const LOOKAHEAD: usize = 4096;
const LOOKAHEAD_PAGES: usize = LOOKAHEAD / MIX_FRAMES + 1;
const CACHE_PAGES: usize = 8192 / MIX_FRAMES;
const READY: u64 = 1;
const BUSY: u64 = 2;
const MODE: u64 = 3;
const IDLE: Duration = Duration::from_millis(1);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AnticipativeMissPolicy {
    /// Only use published worker buffers. A missing track is silent for the span.
    #[default]
    Silence,
    /// Synchronously render a missing dry page only if ownership can be claimed.
    /// A page still owned by a worker is silent for the span.
    RenderAvailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AnticipativeRenderStatus {
    Ready,
    Underrun,
    Stopped,
    Oversized,
    CueLengthMismatch,
    RenderFault,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AnticipativeStats {
    pub active_workers: u64,
    pub worker_pages: u64,
    pub synchronous_pages: u64,
    pub cache_hits: u64,
    pub track_underruns: u64,
    pub failed_workers: u64,
}

#[derive(Default)]
struct Shared {
    request: AtomicU64,
    stopped: AtomicBool,
    device_grant: AtomicU64,
    callback: CallbackPages,
    callback_worker_pages: AtomicU64,
    workgroup: std::sync::OnceLock<crate::workgroup::DeviceWorkgroup>,
    #[cfg(test)]
    deferred_passes: AtomicU64,
    suspended_tracks: AtomicUsize,
    active_workers: AtomicU64,
    worker_pages: AtomicU64,
    synchronous_pages: AtomicU64,
    cache_hits: AtomicU64,
    track_underruns: AtomicU64,
    failed_workers: AtomicU64,
}

impl Shared {
    fn grant_device_time(&self, available: Duration) {
        // One publication per callback boundary. The workers must read the grant
        // and its generation together when deciding whether to start another page.
        let generation = (self.device_grant.load(Ordering::Relaxed) >> 32) as u32;
        let generation = generation.wrapping_add(1).max(1);
        let nanos = available.as_nanos().min(u128::from(u32::MAX)) as u32;
        self.device_grant.store(
            (u64::from(generation) << 32) | u64::from(nanos),
            Ordering::Release,
        );
    }

    fn stats(&self) -> AnticipativeStats {
        AnticipativeStats {
            active_workers: self.active_workers.load(Ordering::Acquire),
            worker_pages: self.worker_pages.load(Ordering::Relaxed),
            synchronous_pages: self.synchronous_pages.load(Ordering::Relaxed),
            cache_hits: self.cache_hits.load(Ordering::Relaxed),
            track_underruns: self.track_underruns.load(Ordering::Relaxed),
            failed_workers: self.failed_workers.load(Ordering::Acquire),
        }
    }
}

/// Joins and destroys workers on the control thread. Dropping this handle stops
/// playback; the callback renderer carries no channel, handle or join operation.
pub struct AnticipativeControl {
    shared: Arc<Shared>,
    tracks: Vec<Arc<PreparedTrack>>,
    workers: Vec<JoinHandle<()>>,
}

impl AnticipativeControl {
    pub fn stats(&self) -> AnticipativeStats {
        self.shared.stats()
    }

    /// Wait on the control side for a span requested by preparation or seek.
    pub fn wait_until_ready(
        &self,
        start: u64,
        frames: usize,
        timeout: Duration,
    ) -> Result<(), RenderError> {
        if frames > LOOKAHEAD {
            return Err(RenderError::InvalidSetting(
                "anticipative preload exceeds 4096 frames".into(),
            ));
        }
        let began = Instant::now();
        loop {
            if self.shared.failed_workers.load(Ordering::Acquire) != 0 {
                return Err(ParallelRenderError::WorkerPanicked.into());
            }
            if self.shared.stopped.load(Ordering::Acquire) {
                return Err(ParallelRenderError::Cancelled.into());
            }
            if self.shared.active_workers.load(Ordering::Acquire) == self.workers.len() as u64
                && (frames == 0
                    || self.tracks.iter().all(|track| {
                        let start_page = page_at(start);
                        let end_page = page_at(start.saturating_add((frames - 1) as u64));
                        (start_page..=end_page).all(|page| track.slot(page).ready(page))
                    }))
            {
                return Ok(());
            }
            if began.elapsed() >= timeout {
                return Err(ParallelRenderError::PreloadTimeout.into());
            }
            thread::sleep(IDLE);
        }
    }

    pub fn stop(&mut self) {
        self.shared.stopped.store(true, Ordering::Release);
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

impl Drop for AnticipativeControl {
    fn drop(&mut self) {
        self.stop();
    }
}

enum CacheSource {
    Clips(usize, Vec<Clip>),
    Instrument(usize, Box<Renderer>),
}

fn start_lanes(
    lanes: Vec<super::WorkerLane>,
    frame: u64,
) -> Result<AnticipativeControl, RenderError> {
    let control = start_cache_lanes(
        lanes
            .into_iter()
            .map(|lane| {
                lane.into_iter()
                    .map(|(track, source)| {
                        let TrackSource::Clips(clips) = source else {
                            unreachable!("anticipative lanes take arrangement clips");
                        };
                        CacheSource::Clips(track, clips)
                    })
                    .collect()
            })
            .collect(),
        frame,
        &[],
    )?;
    control.wait_until_ready(frame, LOOKAHEAD, Duration::from_secs(5))?;
    Ok(control)
}

fn start_cache_lanes(
    lanes: Vec<Vec<CacheSource>>,
    frame: u64,
    inserts: &[Arc<Mailbox>],
) -> Result<AnticipativeControl, RenderError> {
    let shared = Arc::new(Shared::default());
    shared.request.store(frame, Ordering::Relaxed);
    let mut control = AnticipativeControl {
        shared: Arc::clone(&shared),
        tracks: Vec::new(),
        workers: Vec::with_capacity(lanes.len()),
    };
    for (index, lane) in lanes.into_iter().enumerate() {
        let mut instruments = Vec::with_capacity(lane.len());
        let tracks = lane
            .into_iter()
            .map(|source| {
                let (track, clips, instrument) = match source {
                    CacheSource::Clips(track, clips) => (track, clips, None),
                    CacheSource::Instrument(track, renderer) => (track, Vec::new(), Some(renderer)),
                };
                instruments.push(instrument);
                Arc::new(PreparedTrack::new(track, clips))
            })
            .collect::<Vec<_>>();
        control.tracks.extend(tracks.iter().cloned());
        let state = Arc::clone(&shared);
        let mailbox = inserts.get(index).cloned();
        let worker = thread::Builder::new()
            .name(format!("ndms-anticipative-{index}"))
            .spawn(move || {
                run_worker_with_instruments(&state, &tracks, &mut instruments, mailbox.as_deref())
            })
            .map_err(ParallelRenderError::Spawn)?;
        if let Some(mail) = inserts.get(index) {
            mail.worker
                .set(worker.thread().clone())
                .expect("one worker per insert mailbox");
        }
        control.workers.push(worker);
    }
    Ok(control)
}

/// Opt-in realtime playback with anticipative decoded arrangement audio.
/// Workers only render immutable clip material. The callback applies all
/// routing, inserts and level controls in the original mixer.
pub struct AnticipativeRenderer {
    renderer: Renderer,
    tracks: Vec<Arc<PreparedTrack>>,
    shared: Arc<Shared>,
    miss_policy: AnticipativeMissPolicy,
}

impl AnticipativeRenderer {
    pub fn prepare(
        doc: &ProjectDocument,
        sample_rate: u32,
        workers: usize,
        miss_policy: AnticipativeMissPolicy,
    ) -> Result<(Self, AnticipativeControl), RenderError> {
        let (renderer, lanes) = prepare_sources(doc, sample_rate, workers)?;
        let control = start_lanes(lanes, 0)?;
        let shared = Arc::clone(&control.shared);
        let playback = Self {
            renderer,
            tracks: control.tracks.clone(),
            shared,
            miss_policy,
        };
        Ok((playback, control))
    }

    pub fn position(&self) -> u64 {
        self.renderer.position()
    }

    pub fn sample_rate(&self) -> u32 {
        self.renderer
            .whole_sample_rate()
            .expect("parallel preparation requires a device rate")
    }

    /// Requests a new cache window immediately. A cold seek follows the configured miss policy.
    pub fn seek(&mut self, frame: u64) {
        self.shared.request.store(frame, Ordering::Release);
        self.renderer.seek(frame);
    }

    pub fn stats(&self) -> AnticipativeStats {
        self.shared.stats()
    }

    pub fn process(&mut self, output: &mut [Frame]) -> AnticipativeRenderStatus {
        self.process_outputs(output, None)
    }

    pub fn process_with_cue(
        &mut self,
        output: &mut [Frame],
        cue: &mut [Frame],
    ) -> AnticipativeRenderStatus {
        if output.len() != cue.len() {
            output.fill([0.0; 2]);
            cue.fill([0.0; 2]);
            return AnticipativeRenderStatus::CueLengthMismatch;
        }
        self.process_outputs(output, Some(cue))
    }

    fn process_outputs(
        &mut self,
        output: &mut [Frame],
        mut cue: Option<&mut [Frame]>,
    ) -> AnticipativeRenderStatus {
        if self.shared.stopped.load(Ordering::Acquire) || output.len() > LOOKAHEAD {
            output.fill([0.0; 2]);
            if let Some(cue) = cue {
                cue.fill([0.0; 2]);
            }
            return if self.shared.stopped.load(Ordering::Acquire) {
                AnticipativeRenderStatus::Stopped
            } else {
                AnticipativeRenderStatus::Oversized
            };
        }
        let mut ready = true;
        self.renderer.callback_left = output.len();
        for (index, block) in output.chunks_mut(MIX_FRAMES).enumerate() {
            let start = self.renderer.position();
            self.shared.request.store(start, Ordering::Release);
            for track in &self.tracks {
                let TrackSource::ParallelAudio(staging) = &mut self.renderer.tracks[track.index]
                else {
                    unreachable!("anticipative source owns its staged track");
                };
                staging.start = start;
                staging.len = block.len();
                match track.read_span(
                    start,
                    &mut staging.pcm[..staging.len],
                    self.miss_policy,
                    &self.shared,
                ) {
                    Readiness::Cached => {
                        self.shared.cache_hits.fetch_add(1, Ordering::Relaxed);
                    }
                    Readiness::Rendered => {}
                    Readiness::Missing => {
                        staging.pcm[..staging.len].fill([0.0; 2]);
                        self.shared.track_underruns.fetch_add(1, Ordering::Relaxed);
                        ready = false;
                    }
                }
            }
            let faulted = if let Some(cue) = cue.as_deref_mut() {
                let start = index * MIX_FRAMES;
                self.renderer
                    .process_with_cue(block, &mut cue[start..][..block.len()])
                    .is_err()
            } else {
                self.renderer.process(block);
                self.renderer.faulted()
            };
            if faulted {
                output.fill([0.0; 2]);
                if let Some(cue) = cue {
                    cue.fill([0.0; 2]);
                }
                return AnticipativeRenderStatus::RenderFault;
            }
        }
        self.shared
            .request
            .store(self.renderer.position(), Ordering::Release);
        if ready {
            AnticipativeRenderStatus::Ready
        } else {
            AnticipativeRenderStatus::Underrun
        }
    }
}

enum Readiness {
    Cached,
    Rendered,
    Missing,
}

struct PreparedTrack {
    index: usize,
    clips: Vec<Clip>,
    disk: bool,
    suspended: AtomicBool,
    pages: Box<[Page]>,
}

impl PreparedTrack {
    fn new(index: usize, clips: Vec<Clip>) -> Self {
        Self {
            index,
            disk: clips.iter().any(Clip::has_disk_pages),
            suspended: AtomicBool::new(false),
            clips,
            pages: (0..CACHE_PAGES).map(|_| Page::default()).collect(),
        }
    }

    fn slot(&self, block: u64) -> &Page {
        &self.pages[(block % CACHE_PAGES as u64) as usize]
    }

    fn render_page(&self, number: u64) -> bool {
        self.slot(number).try_publish(number, |pcm| {
            mix_clips(&self.clips, number.saturating_mul(MIX_FRAMES as u64), pcm);
        })
    }

    fn render_page_ahead(
        &self,
        number: u64,
        scratch: &mut Vec<Frame>,
    ) -> Result<bool, ndms_clip::ClipError> {
        let mut outcome = Ok(());
        let served = self.slot(number).try_publish_checked(number, |pcm| {
            let start = number.saturating_mul(MIX_FRAMES as u64);
            let end = start.saturating_add(pcm.len() as u64);
            outcome = self
                .clips
                .iter()
                .try_for_each(|clip| clip.mix_ahead(pcm, start..end, scratch));
            outcome.is_ok()
        });
        outcome.map(|()| served)
    }

    fn read_span(
        &self,
        mut start: u64,
        mut output: &mut [Frame],
        policy: AnticipativeMissPolicy,
        shared: &Shared,
    ) -> Readiness {
        let mut readiness = Readiness::Cached;
        while !output.is_empty() {
            let number = page_at(start);
            let offset = (start % MIX_FRAMES as u64) as usize;
            let len = (MIX_FRAMES - offset).min(output.len());
            let page = self.slot(number);
            let (head, rest) = output.split_at_mut(len);
            if !page.try_copy(number, offset, head) {
                let rendered =
                    policy == AnticipativeMissPolicy::RenderAvailable && self.render_page(number);
                if rendered {
                    shared.synchronous_pages.fetch_add(1, Ordering::Relaxed);
                    readiness = Readiness::Rendered;
                }
                if !page.try_copy(number, offset, head) {
                    return Readiness::Missing;
                }
            }
            output = rest;
            start = start.saturating_add(len as u64);
        }
        readiness
    }
}

fn page_at(frame: u64) -> u64 {
    frame / MIX_FRAMES as u64
}

struct Page {
    state: AtomicU64,
    version: AtomicU64,
    samples: Box<[AtomicU64; MIX_FRAMES]>,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            state: AtomicU64::new(0),
            version: AtomicU64::new(0),
            samples: Box::new(std::array::from_fn(|_| AtomicU64::new(0))),
        }
    }
}

impl Page {
    fn tagged(page: u64, state: u64) -> u64 {
        (page << 2) | state
    }

    fn ready(&self, page: u64) -> bool {
        self.state.load(Ordering::Acquire) == Self::tagged(page, READY)
    }

    fn try_publish(&self, page: u64, render: impl FnOnce(&mut [Frame])) -> bool {
        self.try_publish_checked(page, |pcm| {
            render(pcm);
            true
        })
    }

    fn try_publish_checked(&self, page: u64, render: impl FnOnce(&mut [Frame]) -> bool) -> bool {
        let state = self.state.load(Ordering::Acquire);
        if state == Self::tagged(page, READY)
            || state & MODE == BUSY
            || self
                .state
                .compare_exchange(
                    state,
                    Self::tagged(page, BUSY),
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
        {
            return false;
        }
        self.version.fetch_add(1, Ordering::AcqRel);
        let mut guard = Publication {
            page: self,
            result: 0,
        };
        let mut pcm = [[0.0; 2]; MIX_FRAMES];
        if !render(&mut pcm) {
            return false;
        }
        // Pair with try_copy's acquire fence if it observes any replaced sample.
        fence(Ordering::Release);
        for (sample, [left, right]) in self.samples.iter().zip(pcm) {
            sample.store(
                u64::from(left.to_bits()) | (u64::from(right.to_bits()) << 32),
                Ordering::Relaxed,
            );
        }
        guard.result = Self::tagged(page, READY);
        true
    }

    fn try_copy(&self, page: u64, offset: usize, output: &mut [Frame]) -> bool {
        let version = self.version.load(Ordering::Acquire);
        if version & 1 != 0 || !self.ready(page) {
            return false;
        }
        for (source, target) in self.samples[offset..].iter().zip(output) {
            let stereo = source.load(Ordering::Relaxed);
            *target = [
                f32::from_bits(stereo as u32),
                f32::from_bits((stereo >> 32) as u32),
            ];
        }
        fence(Ordering::Acquire);
        self.version.load(Ordering::Relaxed) == version
    }
}

struct Publication<'a> {
    page: &'a Page,
    result: u64,
}

impl Drop for Publication<'_> {
    fn drop(&mut self) {
        self.page.version.fetch_add(1, Ordering::Release);
        self.page.state.store(self.result, Ordering::Release);
    }
}

#[derive(Default)]
struct CallbackPages(AtomicU64);

pub(crate) struct CallbackSpan<'a>(&'a AtomicU64);

impl Drop for CallbackSpan<'_> {
    fn drop(&mut self) {
        self.0.store(CallbackPages::EMPTY, Ordering::Release);
    }
}

impl CallbackPages {
    const INACTIVE: u64 = 0;
    const EMPTY: u64 = 1;

    fn begin(&self) {
        self.0.store(Self::EMPTY, Ordering::Release);
    }

    fn end(&self) {
        self.0.store(Self::INACTIVE, Ordering::Release);
    }

    fn request(&self, start: u64, frames: usize) -> Option<CallbackSpan<'_>> {
        if frames == 0 || self.0.load(Ordering::Relaxed) == Self::INACTIVE {
            return None;
        }
        let first = page_at(start);
        let last = page_at(start.saturating_add((frames - 1) as u64));
        let request = ((first + 1) << 1) | u64::from(last != first);
        self.0.store(request, Ordering::Release);
        Some(CallbackSpan(&self.0))
    }

    fn assist(&self, shared: &Shared, tracks: &[Arc<PreparedTrack>]) -> bool {
        let request = self.0.load(Ordering::Acquire);
        if request <= Self::EMPTY {
            return false;
        }
        let first = (request >> 1) - 1;
        let last = first + (request & 1);
        let mut worked = false;
        for page in first..=last {
            for track in tracks.iter().rev() {
                if shared.stopped.load(Ordering::Relaxed)
                    || self.0.load(Ordering::Acquire) != request
                {
                    return worked;
                }
                if !track.clips.is_empty()
                    && !track.disk
                    && !track.suspended.load(Ordering::Relaxed)
                    && track.render_page(page)
                {
                    shared.callback_worker_pages.fetch_add(1, Ordering::Relaxed);
                    shared.worker_pages.fetch_add(1, Ordering::Relaxed);
                    worked = true;
                }
            }
        }
        worked
    }
}

#[derive(Default)]
struct LaneBudget {
    grant: u64,
    spent: Duration,
}

impl LaneBudget {
    fn can_start_page(&mut self, grant: u64) -> bool {
        if grant != self.grant {
            self.grant = grant;
            self.spent = Duration::ZERO;
        }
        // Before the first device callback (and in standalone playback), workers
        // can prime the full cache. A started page cannot be interrupted safely.
        grant == 0 || self.spent < Duration::from_nanos(u64::from(grant as u32))
    }

    fn page_clock(&self) -> Option<Instant> {
        (self.grant != 0).then(Instant::now)
    }
}

fn run_worker_with_instruments(
    shared: &Shared,
    tracks: &[Arc<PreparedTrack>],
    instruments: &mut [Option<Box<Renderer>>],
    mailbox: Option<&Mailbox>,
) {
    shared.active_workers.fetch_add(1, Ordering::Release);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut scratch = Vec::new();
        let mut budget = LaneBudget::default();
        let mut last_insert = None;
        let reads_disk = tracks.iter().any(|track| track.disk);
        let mut worker = crate::workgroup::Worker::default();
        'running: while !shared.stopped.load(Ordering::Acquire) {
            if !reads_disk
                && shared.device_grant.load(Ordering::Acquire) != 0
                && let Some(device) = shared.workgroup.get()
            {
                worker.follow(device);
            }
            if mailbox.is_some_and(|mail| mail.assist(&mut last_insert, &shared.stopped)) {
                continue;
            }
            let mut worked = shared.callback.assist(shared, tracks);
            let first = page_at(shared.request.load(Ordering::Acquire));
            'pages: for relative in 0..LOOKAHEAD_PAGES {
                let page = first + relative as u64;
                for (track, instrument) in tracks.iter().zip(instruments.iter_mut()) {
                    if shared.stopped.load(Ordering::Relaxed)
                        || first != page_at(shared.request.load(Ordering::Acquire))
                    {
                        continue 'running;
                    }
                    if track.suspended.load(Ordering::Relaxed) || track.slot(page).ready(page) {
                        continue;
                    }
                    if !budget.can_start_page(shared.device_grant.load(Ordering::Acquire)) {
                        #[cfg(test)]
                        shared.deferred_passes.fetch_add(1, Ordering::Relaxed);
                        break 'pages;
                    }
                    let began = budget.page_clock();
                    let rendered = if let Some(instrument) = instrument {
                        track.slot(page).try_publish(page, |pcm| {
                            instrument.render_hybrid_instrument(
                                track.index,
                                page.saturating_mul(MIX_FRAMES as u64),
                                pcm,
                            );
                        })
                    } else if track.disk {
                        match track.render_page_ahead(page, &mut scratch) {
                            Ok(rendered) => rendered,
                            Err(_) => {
                                shared.failed_workers.fetch_add(1, Ordering::Release);
                                shared.stopped.store(true, Ordering::Release);
                                break 'running;
                            }
                        }
                    } else {
                        track.render_page(page)
                    };
                    if let Some(began) = began {
                        budget.spent += began.elapsed();
                    }
                    if rendered {
                        worked = true;
                        shared.worker_pages.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            if !worked {
                if let Some(mail) = mailbox {
                    let active = mail.listening()
                        && shared.callback.0.load(Ordering::Relaxed) != CallbackPages::INACTIVE;
                    thread::park_timeout(if active {
                        Duration::from_micros(40)
                    } else {
                        IDLE
                    });
                } else {
                    thread::sleep(IDLE);
                }
            }
        }
    }));
    if result.is_err() {
        shared.failed_workers.fetch_add(1, Ordering::Release);
        shared.stopped.store(true, Ordering::Release);
    }
    shared.active_workers.fetch_sub(1, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{path::Path, sync::Barrier};

    pub(super) fn fixture() -> ProjectDocument {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/source.nota");
        let doc = ProjectDocument::open(&path).unwrap();
        let mut manifest = doc.manifest().clone();
        let track = manifest["tracks"][0].clone();
        manifest["tracks"] = json!([track, track]);
        doc.with_manifest(manifest).unwrap()
    }

    #[test]
    fn unwinding_a_page_publication_leaves_the_slot_reusable() {
        let slot = Page::default();
        let panic = std::panic::catch_unwind(|| {
            slot.try_publish(3, |_| panic!("source render unwound"));
        });
        assert!(panic.is_err());
        assert!(!slot.ready(3));
        assert!(slot.try_publish(3, |pcm| pcm.fill([0.25, -0.375])));
        let mut samples = [[0.0; 2]; 31];
        assert!(slot.try_copy(3, 63, &mut samples));
        assert_eq!(samples, [[0.25, -0.375]; 31]);
    }

    #[test]
    fn callback_claims_only_unowned_pages_while_a_worker_holds_the_other_track() {
        let doc = fixture();
        let (renderer, sources) = prepare_sources(&doc, 48_000, 2).unwrap();
        let shared = Arc::new(Shared::default());
        let tracks = sources
            .into_iter()
            .flatten()
            .map(|(index, source)| {
                let TrackSource::Clips(clips) = source else {
                    panic!()
                };
                Arc::new(PreparedTrack::new(index, clips))
            })
            .collect::<Vec<_>>();
        let held_track = Arc::clone(&tracks[0]);
        let mut playback = AnticipativeRenderer {
            renderer,
            tracks,
            shared,
            miss_policy: AnticipativeMissPolicy::RenderAvailable,
        };
        const POSITION: u64 = 256;
        let page = page_at(POSITION);
        let entered = Barrier::new(2);
        let (release, await_release) = std::sync::mpsc::sync_channel(1);
        let mut underflow = [[0.0; 2]; 128];
        let status = thread::scope(|scope| {
            let wait = &entered;
            scope.spawn(move || {
                held_track.slot(page).try_publish(page, |pcm| {
                    wait.wait();
                    let _ = await_release.recv_timeout(Duration::from_secs(2));
                    mix_clips(&held_track.clips, POSITION, pcm);
                })
            });
            entered.wait();
            playback.seek(POSITION);
            let status = playback.process(&mut underflow);
            let _ = release.send(());
            status
        });
        assert_eq!(status, AnticipativeRenderStatus::Underrun);
        assert_eq!(playback.stats().synchronous_pages, 1);
        assert_eq!(playback.stats().track_underruns, 1);
        assert!(underflow[1][0] > 0.0);

        playback.seek(POSITION);
        let mut ready = [[0.0; 2]; 128];
        assert_eq!(
            playback.process(&mut ready),
            AnticipativeRenderStatus::Ready
        );
        let mut serial = Renderer::prepare(&doc, 48_000).unwrap();
        serial.seek(POSITION);
        assert_eq!(ready, serial.render(128, 128).unwrap().frames.as_slice());
        assert_eq!(ready[1][0], underflow[1][0] * 2.0);
        assert_eq!(playback.stats().synchronous_pages, 1);
    }
}
