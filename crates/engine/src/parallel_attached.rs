// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use ndms_project::ProjectDocument;

use crate::{Frame, MIX_FRAMES, RenderError, Renderer, TrackSource};

use super::{
    AnticipativeControl, AnticipativeMissPolicy, CacheSource, LOOKAHEAD, PreparedTrack, Readiness,
    Shared, start_cache_lanes,
};

/// Device-lifetime counters survive graph exchanges and mode changes. Read them
/// on the control side. The callback only increments atomics.
#[derive(Clone, Default)]
pub struct HybridCounters(Arc<Counts>);

#[derive(Default)]
struct Counts {
    hits: AtomicU64,
    misses: AtomicU64,
    invalidations: AtomicU64,
    drops: AtomicU64,
}

impl HybridCounters {
    pub fn stats(&self) -> HybridStatistics {
        HybridStatistics {
            cache_hits: self.0.hits.load(Ordering::Relaxed),
            cache_misses: self.0.misses.load(Ordering::Relaxed),
            invalidations: self.0.invalidations.load(Ordering::Relaxed),
            drop_ticks: self.0.drops.load(Ordering::Relaxed),
            ..HybridStatistics::default()
        }
    }

    pub fn invalidate(&self) {
        self.0.invalidations.fetch_add(1, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HybridStatistics {
    pub active: bool,
    pub live_tracks: usize,
    pub anticipative_tracks: usize,
    pub lookahead_frames: usize,
    pub chunk_frames: usize,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub invalidations: u64,
    pub drop_ticks: u64,
}

impl Default for HybridStatistics {
    fn default() -> Self {
        Self {
            active: false,
            live_tracks: 0,
            anticipative_tracks: 0,
            lookahead_frames: LOOKAHEAD,
            chunk_frames: MIX_FRAMES,
            cache_hits: 0,
            cache_misses: 0,
            invalidations: 0,
            drop_ticks: 0,
        }
    }
}

/// Control-side readback. Retaining it does not keep PCM pages or workers alive.
#[derive(Clone)]
pub struct HybridObserver {
    shared: Arc<Shared>,
    counters: HybridCounters,
    tracks: usize,
    total: usize,
    inserts: Option<Arc<crate::effects::waves::Statistics>>,
    insert_capacity: usize,
}

impl HybridObserver {
    /// Built-in insert results consumed in their originating device span.
    pub fn callback_worker_inserts(&self) -> u64 {
        self.inserts
            .as_ref()
            .map_or(0, |s| s.completed.load(Ordering::Relaxed))
    }

    /// Helpers prepared for independent inserts, excluding the caller.
    pub fn insert_capacity(&self) -> usize {
        self.insert_capacity
    }

    /// Most helpers selected for any wave of the last completed callback.
    pub fn insert_helpers(&self) -> usize {
        self.inserts
            .as_ref()
            .map_or(0, |s| s.helpers.load(Ordering::Relaxed) as usize)
    }

    pub fn late_inserts(&self) -> u64 {
        self.inserts
            .as_ref()
            .map_or(0, |s| s.late.load(Ordering::Relaxed))
    }

    /// Pages published by workers for current device spans, excluding background lookahead.
    pub fn callback_worker_pages(&self) -> u64 {
        self.shared.callback_worker_pages.load(Ordering::Relaxed)
    }

    /// Worker failures stop future cache reads. The mixer can still use its live sources.
    pub fn failed_workers(&self) -> u64 {
        self.shared.failed_workers.load(Ordering::Acquire)
    }

    pub fn stats(&self, playing: bool) -> HybridStatistics {
        let active = playing
            && !self.shared.stopped.load(Ordering::Acquire)
            && self.shared.active_workers.load(Ordering::Acquire) > 0;
        let treated = if active {
            self.tracks - self.shared.suspended_tracks.load(Ordering::Relaxed)
        } else {
            0
        };
        HybridStatistics {
            active,
            live_tracks: self.total - treated,
            anticipative_tracks: treated,
            ..self.counters.stats()
        }
    }
}

/// Owned by the prepared renderer and retired with its graph. The device
/// endpoint returns retired graphs to control before their destructors run.
pub(crate) struct HybridLease {
    control: AnticipativeControl,
    counters: HybridCounters,
    sources: Vec<Option<CachedSource>>,
    recording: Option<usize>,
}

struct CachedSource {
    slot: usize,
    preview: bool,
}

impl HybridLease {
    pub(crate) fn running(&self) -> bool {
        let shared = &self.control.shared;
        !shared.stopped.load(Ordering::Acquire)
            && shared.callback.0.load(Ordering::Relaxed) != super::CallbackPages::INACTIVE
    }

    pub(crate) fn seek(&self, frame: u64) {
        if self.control.shared.request.swap(frame, Ordering::AcqRel) != frame {
            self.counters.invalidate();
        }
    }

    pub(crate) fn swap_clip_preview(&mut self, index: usize, preview: &mut bool) {
        if let Some(source) = &mut self.sources[index] {
            std::mem::swap(&mut source.preview, preview);
        }
    }

    pub(crate) fn begin_span(
        &self,
        renderer: &Renderer,
        frames: usize,
        preview: bool,
    ) -> Option<super::CallbackSpan<'_>> {
        let shared = &self.control.shared;
        let live = preview
            || renderer.faulted()
            || !renderer.arrangement_running
            || renderer.tempo.sample_phase() != 0.0;
        let midi = renderer.midi.as_ref();
        let player = midi.filter(|midi| midi.uses_player());
        let mut suspended = 0;
        for track in &self.control.tracks {
            let index = track.index;
            let bypass = live
                || self.recording == Some(index)
                || match &renderer.tracks[index] {
                    TrackSource::Clips(_) => {
                        self.sources[index].as_ref().is_some_and(|s| s.preview)
                            || player.is_some_and(|midi| !midi.player.arrangement_source(index))
                    }
                    TrackSource::Instrument(instrument) => {
                        instrument.bypassed
                            || renderer.midi_preview
                            || player.is_some()
                            || midi.is_some_and(|midi| midi.live.has_engaged_input())
                    }
                    _ => true,
                };
            if track.suspended.load(Ordering::Relaxed) != bypass {
                track.suspended.store(bypass, Ordering::Relaxed);
            }
            suspended += usize::from(bypass);
        }
        shared.suspended_tracks.store(suspended, Ordering::Relaxed);
        shared.request.store(renderer.position, Ordering::Release);
        let active = self.control.tracks.len() - suspended;
        shared
            .callback
            .request(renderer.position, if active > 1 { frames } else { 0 })
    }

    fn source(&self, index: usize) -> Option<&PreparedTrack> {
        let source = self.sources[index].as_ref()?;
        let track = &self.control.tracks[source.slot];
        (!track.suspended.load(Ordering::Relaxed)
            && !self.control.shared.stopped.load(Ordering::Acquire))
        .then_some(track)
    }

    pub(crate) fn read_instrument(&self, index: usize, frame: u64, output: &mut [Frame]) {
        let Some(source) = self.source(index) else {
            return;
        };
        let shared = &self.control.shared;
        let mut scratch = [[0.0; 2]; MIX_FRAMES];
        let scratch = &mut scratch[..output.len()];
        if matches!(
            source.read_span(frame, scratch, AnticipativeMissPolicy::Silence, shared),
            Readiness::Cached
        ) && output
            .iter()
            .zip(scratch.iter())
            .all(|(live, ahead)| live.map(f32::to_bits) == ahead.map(f32::to_bits))
        {
            output.copy_from_slice(scratch);
            self.counters.0.hits.fetch_add(1, Ordering::Relaxed);
        } else {
            self.counters.0.misses.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) fn read_clips(&self, index: usize, frame: u64, output: &mut [Frame]) -> bool {
        let Some(track) = self.source(index) else {
            return false;
        };
        let shared = &self.control.shared;
        let policy = if track.disk {
            let end = frame.saturating_add(output.len() as u64);
            for clip in &track.clips {
                if let Some((pages, window)) = clip.stream_window(frame..end) {
                    pages.request(window, false);
                }
            }
            AnticipativeMissPolicy::Silence
        } else {
            AnticipativeMissPolicy::RenderAvailable
        };
        let result = track.read_span(frame, output, policy, shared);
        match result {
            Readiness::Cached => {
                self.counters.0.hits.fetch_add(1, Ordering::Relaxed);
            }
            Readiness::Rendered => {
                self.counters.0.misses.fetch_add(1, Ordering::Relaxed);
            }
            Readiness::Missing => {
                output.fill([0.0; 2]);
                self.counters.0.misses.fetch_add(1, Ordering::Relaxed);
                return false;
            }
        }
        true
    }
}

impl Renderer {
    /// Activate Auto hybrid mode on a candidate device graph before publication.
    /// Unsupported or empty graphs retain their complete serial graph and return
    /// `None`. Discard the candidate if worker startup fails.
    pub fn enable_device_hybrid(
        &mut self,
        project: &ProjectDocument,
        frame: u64,
        counters: HybridCounters,
    ) -> Result<Option<HybridObserver>, RenderError> {
        self.enable_device_workers(project, frame, Some(counters), None)
    }

    /// Start device workers without waiting for the first cache page. The
    /// simulator uses the ordinary realtime source on a cache miss.
    pub fn enable_simulated_device_hybrid(
        &mut self,
        project: &ProjectDocument,
        frame: u64,
        counters: HybridCounters,
    ) -> Result<Option<HybridObserver>, RenderError> {
        self.attach_device_hybrid(project, frame, Some(counters), None, false)
    }

    /// Prepare the device pool independently of clip buffering. None selects
    /// the machine default. A zero limit disables both uses of the pool.
    pub fn enable_device_workers(
        &mut self,
        project: &ProjectDocument,
        frame: u64,
        lookahead: Option<HybridCounters>,
        limit: Option<usize>,
    ) -> Result<Option<HybridObserver>, RenderError> {
        self.attach_device_hybrid(project, frame, lookahead, limit, true)
    }

    fn attach_device_hybrid(
        &mut self,
        project: &ProjectDocument,
        frame: u64,
        lookahead: Option<HybridCounters>,
        limit: Option<usize>,
        preload: bool,
    ) -> Result<Option<HybridObserver>, RenderError> {
        if self.hybrid.is_some() {
            return Err(RenderError::InvalidSetting(
                "hybrid graph already prepared".into(),
            ));
        }
        let tracks = project.manifest()["tracks"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        if limit == Some(0) || tracks.len() != self.tracks.len() {
            return Ok(None);
        }
        let limit = limit.map(|count| count.min(64));
        let waves = crate::effects::waves::Waves::prepare(
            &mut self.mixer,
            &self.effects,
            &self.tracks,
            limit.unwrap_or_else(crate::thread_clock::default_workers),
        );
        if waves.is_none() && lookahead.is_none() {
            return Ok(None);
        }
        let fixed_instrument_clock = self.loop_window.is_none()
            && self.session_audio.is_none()
            && !self.session_clock_conflict
            && !self.tempo.has_tempo_lane()
            && self.modulation.is_none();
        let mut receives = vec![false; tracks.len()];
        for &(_, index) in &self.hardware_monitor_routes {
            if let Some(live) = receives.get_mut(index) {
                *live = true;
            }
        }
        for track in tracks {
            if let Some(target) = track["mainOutput"]
                .as_u64()
                .and_then(|index| receives.get_mut(index as usize))
            {
                *target = true;
            }
        }
        // Cache source audio only so the mixer retains ownership of every insert.
        let eligible = self
            .tracks
            .iter()
            .zip(tracks)
            .enumerate()
            .filter(|&(index, (source, track))| {
                lookahead.is_some()
                    && !receives[index]
                    && track["armed"].as_bool() != Some(true)
                    && track["monitor"].as_bool() != Some(true)
                    && self.silent_monitor_inputs.binary_search(&index).is_err()
                    && (matches!(source, TrackSource::Clips(clips) if !clips.is_empty()
                        && clips.iter().all(ndms_clip::Clip::supports_lookahead))
                        // Keep MIDI route sources live so the receiver follows current events.
                        // Moving expression is read where the host's calls begin.
                        || (fixed_instrument_clock && instrument_eligible(source, track)
                            && !self.midi.as_ref().is_some_and(|midi| {
                                midi.timeline.has_moves(index) || midi.feeds(index, |_| true)
                            })))
            })
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        let counters = lookahead.unwrap_or_default();
        let inserts = waves.as_ref().map(|w| w.mailboxes()).unwrap_or_default();
        if eligible.is_empty() && inserts.is_empty() {
            return Ok(None);
        }

        let preferred = std::thread::available_parallelism()
            .map_or(1, |count| count.get())
            .min(4)
            .min(limit.unwrap_or(4));
        let workers = preferred.min(eligible.len());
        let mut lanes = (0..workers).map(|_| Vec::new()).collect::<Vec<_>>();
        for (selected, &index) in eligible.iter().enumerate() {
            let source = match &self.tracks[index] {
                TrackSource::Clips(clips) => CacheSource::Clips(index, clips.clone()),
                TrackSource::Instrument(_) => {
                    let Ok(renderer) = Renderer::prepare(project, self.sample_rate) else {
                        continue;
                    };
                    CacheSource::Instrument(index, Box::new(renderer))
                }
                _ => unreachable!("validated hybrid source"),
            };
            lanes[selected % workers].push(source);
        }
        lanes.retain(|lane| !lane.is_empty());
        lanes.resize_with(lanes.len().max(inserts.len()), Vec::new);
        if lanes.is_empty() {
            return Ok(None);
        }
        let control = start_cache_lanes(lanes, frame, &inserts)?;
        if preload {
            let ready_frames = LOOKAHEAD - (frame % MIX_FRAMES as u64) as usize;
            control.wait_until_ready(frame, ready_frames, Duration::from_secs(5))?;
        }
        let mut sources = (0..tracks.len()).map(|_| None).collect::<Vec<_>>();
        for (slot, track) in control.tracks.iter().enumerate() {
            sources[track.index] = Some(CachedSource {
                slot,
                preview: false,
            });
        }
        let observer = HybridObserver {
            shared: Arc::clone(&control.shared),
            counters: counters.clone(),
            tracks: control.tracks.len(),
            total: self.tracks.len(),
            inserts: waves.as_ref().map(|w| w.statistics()),
            insert_capacity: inserts.len(),
        };
        self.insert_waves = waves;
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if let Some(waves) = &mut self.insert_waves {
            waves.hosted = self.hosted_clock.clone();
        }
        self.hybrid = Some(HybridLease {
            control,
            counters,
            sources,
            recording: None,
        });
        Ok(Some(observer))
    }
}

impl Renderer {
    pub fn has_device_hybrid(&self) -> bool {
        self.hybrid.is_some()
    }

    /// A bus take can start on an ordinary unarmed track during playback.
    /// Keep its source current without suspending unrelated cache lanes.
    #[doc(hidden)]
    pub fn set_device_recording_source(&mut self, source: Option<crate::NodeId>) {
        if let Some(hybrid) = &mut self.hybrid {
            hybrid.recording = match source {
                Some(crate::NodeId::Track(track)) => Some(track),
                _ => None,
            };
        }
    }

    /// Bind the prepared graph before handing it to the audio callback.
    pub fn bind_device_workgroup(&self, device: &crate::workgroup::DeviceWorkgroup) {
        if let Some(hybrid) = &self.hybrid {
            hybrid
                .control
                .shared
                .workgroup
                .get_or_init(|| device.clone());
        }
    }

    /// Bracket a complete audio-device callback, which can contain several mix spans.
    #[doc(hidden)]
    pub fn begin_device_hybrid_callback(&self) -> Option<Instant> {
        let hybrid = self.hybrid.as_ref()?;
        hybrid.control.shared.grant_device_time(Duration::ZERO);
        hybrid.control.shared.callback.begin();
        Some(Instant::now())
    }

    #[doc(hidden)]
    pub fn finish_device_hybrid_callback(&self, frames: usize, began: Instant) {
        if let Some(hybrid) = &self.hybrid {
            let period = Duration::from_secs_f64(frames as f64 / self.sample_rate);
            let shared = &hybrid.control.shared;
            shared.callback.end();
            shared.request.store(self.position, Ordering::Release);
            shared.grant_device_time(lookahead_time(period, began.elapsed()));
        }
    }

    /// Render a simulated device span through the prepared realtime graph.
    pub fn process_device_observed(
        &mut self,
        output: &mut [Frame],
        cue: Option<&mut [Frame]>,
        emit_meter: impl FnMut(crate::NodeId, u64, &[Frame]),
        emit_session: impl crate::SessionObserver,
    ) -> Result<(), RenderError> {
        self.process_device_with_track_monitor(output, cue, emit_meter, emit_session, None)
    }

    /// Replace the selected raw track spans before inserts and routing.
    pub fn process_device_with_track_monitor(
        &mut self,
        output: &mut [Frame],
        cue: Option<&mut [Frame]>,
        emit_meter: impl FnMut(crate::NodeId, u64, &[Frame]),
        emit_session: impl crate::SessionObserver,
        monitor: Option<&mut crate::MonitorSource<'_>>,
    ) -> Result<(), RenderError> {
        if cue.as_ref().is_some_and(|cue| cue.len() != output.len()) {
            return Err(RenderError::InvalidSetting(
                "invalid simulated device output".into(),
            ));
        }
        self.process_segments(
            output,
            cue,
            (|_, _, _| {}, emit_meter),
            emit_session,
            None,
            (monitor, false),
        );
        self.check_fault()
    }

    pub fn disable_device_hybrid(&mut self) {
        self.hybrid = None;
        if let Some(mut waves) = self.insert_waves.take() {
            waves.reclaim(&mut self.effects);
            self.mixer.prepare_insert_waves(|_| false);
        }
    }

    pub(super) fn render_hybrid_instrument(
        &mut self,
        index: usize,
        frame: u64,
        output: &mut [Frame],
    ) {
        if self.position != frame {
            self.seek(frame);
        }
        let (source, keys) =
            crate::keyed_source(&mut self.tracks, index, None, Default::default(), frame);
        let TrackSource::Instrument(instrument) = source else {
            unreachable!("prepared worker instrument");
        };
        let midi = self.midi.as_mut().expect("instrument MIDI renderer");
        let block = (frame, output.len() as u32);
        assert!(
            midi.schedule(block, &self.tempo, self.sample_rate, &mut |_| {}),
            "prepared instrument worker schedule"
        );
        let events = midi.process(
            instrument,
            &self.tempo,
            self.sample_rate,
            index,
            (frame, self.arrangement_running),
            (output, keys, None, &self.midi_cc[index]),
        );
        assert!(events.is_some(), "prepared instrument worker MIDI capacity");
        midi.finish_block();
        self.position = frame.saturating_add(output.len() as u64);
    }
}

// RenderGraphExecutor::beginParallelSegment targets half the available time
// per lane, with a quarter-period floor. Never poll past the actual deadline.
pub(crate) fn worker_time_left(
    period: Duration,
    serial: Duration,
    elapsed: Duration,
    spent: Duration,
) -> Duration {
    let target = (period / 4).max(period.saturating_sub(serial)) / 2;
    target
        .saturating_sub(spent)
        .min(period.saturating_sub(elapsed))
}

fn lookahead_time(period: Duration, foreground: Duration) -> Duration {
    worker_time_left(period, foreground, foreground, Duration::ZERO)
}

fn instrument_eligible(source: &TrackSource, track: &serde_json::Value) -> bool {
    let empty = |key: &str| track[key].as_array().is_none_or(Vec::is_empty);
    matches!(source, TrackSource::Instrument(_))
        && track["instrument"]["kind"].as_i64() == Some(6)
        && track["instrument"]["sidechainSource"]
            .as_i64()
            .is_none_or(|source| source < 0)
        && track["midiFrom"].as_i64().is_none_or(|source| source < 0)
        && !empty("midiClips")
        && empty("midiEffects")
        && empty("midiFromTracks")
        && empty("automation")
        && empty("sessionSlots")
}

#[cfg(test)]
mod tests {
    use super::super::{CACHE_PAGES, IDLE, LaneBudget, page_at, tests::fixture};
    use super::*;
    use std::thread;

    #[test]
    fn device_grants_leave_half_of_the_remaining_callback_time_to_playback() {
        let shared = Shared::default();
        let mut lane = LaneBudget::default();
        let time = Duration::from_micros;
        assert!(lane.can_start_page(shared.device_grant.load(Ordering::Relaxed)));

        let period = time(1000);
        shared.grant_device_time(lookahead_time(period, time(400)));
        let grant = shared.device_grant.load(Ordering::Relaxed);
        assert!(lane.can_start_page(grant));
        lane.spent += time(299);
        assert!(lane.can_start_page(grant));
        lane.spent += time(1);
        assert!(!lane.can_start_page(grant));

        // At 80% serial load the quarter-period floor leaves 125 µs per lane.
        shared.grant_device_time(lookahead_time(period, time(800)));
        let grant = shared.device_grant.load(Ordering::Relaxed);
        assert!(lane.can_start_page(grant));
        lane.spent += time(124);
        assert!(lane.can_start_page(grant));
        lane.spent += time(1);
        assert!(!lane.can_start_page(grant));

        shared.grant_device_time(lookahead_time(period, time(1200)));
        assert!(!lane.can_start_page(shared.device_grant.load(Ordering::Relaxed)));
        shared.grant_device_time(lookahead_time(period, time(400)));
        assert!(lane.can_start_page(shared.device_grant.load(Ordering::Relaxed)));
    }

    #[test]
    fn hosted_inserts_share_the_grant_and_respect_the_device_deadline() {
        let time = Duration::from_micros;
        let remaining = |elapsed, spent| {
            worker_time_left(
                time(1000),
                time(elapsed - spent),
                time(elapsed),
                time(spent),
            )
        };
        // 400 µs serial work and 200 µs spent on earlier hosted replies.
        assert_eq!(remaining(600, 200), time(100));
        assert_eq!(remaining(700, 300), time(0));
        assert_eq!(remaining(800, 0), time(125));
        assert_eq!(remaining(960, 20), time(40));
        assert_eq!(remaining(1200, 0), time(0));
    }

    #[test]
    fn foreground_workers_only_publish_pages_for_the_current_span_without_a_grant() {
        let doc = fixture();
        let mut renderer = Renderer::prepare(&doc, 48_000).unwrap();
        let observer = renderer
            .enable_device_hybrid(&doc, 0, Default::default())
            .unwrap()
            .unwrap();
        let began = renderer.begin_device_hybrid_callback().unwrap();
        let frame = (2 * CACHE_PAGES * MIX_FRAMES) as u64 + 231;
        renderer.seek(frame);
        let hybrid = renderer.hybrid.as_ref().unwrap();
        let request = hybrid.begin_span(&renderer, 64, false).unwrap();
        hybrid
            .control
            .wait_until_ready(frame, 64, Duration::from_secs(2))
            .unwrap();
        let next = page_at(frame) + 2;
        assert!(
            hybrid
                .control
                .tracks
                .iter()
                .all(|t| !t.slot(next).ready(next))
        );
        let mut pcm = [[0.; 2]; 64];
        drop(request);
        renderer
            .process_device_observed(&mut pcm, None, |_, _, _| {}, |_| {})
            .unwrap();
        renderer.finish_device_hybrid_callback(64, began);
        assert_eq!(observer.stats(true).cache_hits, 2);
        assert_eq!(observer.stats(true).cache_misses, 0);
    }

    /// `EngineRuntime::noteExprEvents` reads a moving curve where the host's call begins
    /// (RenderLiveMidi.cpp:83-111), which a worker cannot know in advance.
    #[test]
    fn a_volt_whose_notes_move_is_rendered_in_the_host_s_calls() {
        let volt = |bend: serde_json::Value| {
            serde_json::json!({"type":1, "instrument":{"kind":6}, "midiClips":[{
                "startBeat":0, "lengthBeats":4,
                "notes":[{"pitch":57, "start":0, "length":4, "mpe":{"bend":bend}}]
            }]})
        };
        let still = volt(serde_json::json!([0, 7]));
        let moving = volt(serde_json::json!([0, 0, 1, 12]));
        for (tracks, ahead) in [(vec![still.clone(), moving.clone()], 1), (vec![moving], 0)] {
            let mut manifest = ProjectDocument::new().manifest().clone();
            manifest["tracks"] = tracks.into();
            let doc = ProjectDocument::new().with_manifest(manifest).unwrap();
            let mut renderer = Renderer::prepare(&doc, 48_000).unwrap();
            let observer = renderer
                .enable_device_hybrid(&doc, 0, Default::default())
                .unwrap();
            let count = observer.map_or(0, |observer| observer.stats(true).anticipative_tracks);
            assert_eq!(count, ahead);
            let mut plain = Renderer::prepare(&doc, 48_000).unwrap();
            for call in 0..20 {
                let mut expected = [[0.; 2]; 480];
                plain.process(&mut expected);
                if let Some(hybrid) = &renderer.hybrid {
                    let request = hybrid.begin_span(&renderer, 480, false);
                    (hybrid.control)
                        .wait_until_ready(call * 480, 480, Duration::from_secs(2))
                        .unwrap();
                    drop(request);
                }
                let mut pcm = [[0.; 2]; 480];
                renderer
                    .process_device_observed(&mut pcm, None, |_, _, _| {}, |_| {})
                    .unwrap();
                assert!(expected.iter().any(|frame| frame[0].abs() > 1e-4));
                assert_eq!(pcm, expected, "call {call}");
            }
        }
    }

    #[test]
    fn unwinding_a_monitor_retires_the_current_worker_request() {
        let doc = fixture();
        let mut renderer = Renderer::prepare(&doc, 48_000).unwrap();
        renderer
            .enable_device_hybrid(&doc, 0, Default::default())
            .unwrap()
            .unwrap();
        let began = renderer.begin_device_hybrid_callback().unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            renderer.process_device_with_track_monitor(
                &mut [[0.0; 2]; 128],
                None,
                |_, _, _| {},
                |_| {},
                Some(&mut |_, _, _| panic!("monitor failed")),
            )
        }));
        assert!(result.is_err());
        let shared = &renderer.hybrid.as_ref().unwrap().control.shared;
        assert_eq!(
            shared.callback.0.load(Ordering::Acquire),
            super::super::CallbackPages::EMPTY
        );
        renderer.finish_device_hybrid_callback(0, began);
        assert!(!renderer.hybrid.as_ref().unwrap().running());
        assert_eq!(shared.device_grant.load(Ordering::Acquire) as u32, 0);
    }

    #[test]
    fn a_busy_page_falls_back_to_the_entire_source_span_once() {
        let doc = fixture();
        let mut manifest = doc.manifest().clone();
        let clips = manifest["tracks"][0]["audioClips"].as_array_mut().unwrap();
        let mut early = clips[0].clone();
        early["sourceOffsetFrames"] = 16.into();
        clips.push(early);
        let doc = doc.with_manifest(manifest).unwrap();
        let mut renderer = Renderer::prepare(&doc, 48_000).unwrap();
        let observer = renderer
            .enable_device_hybrid(&doc, 0, Default::default())
            .unwrap()
            .unwrap();
        let track = renderer.hybrid.as_ref().unwrap().control.tracks[0].clone();
        let mut serial = Renderer::prepare(&doc, 48_000).unwrap();
        let mut expected = [[0.; 2]; 64];
        let mut actual = expected;
        serial.seek(230);
        serial.process(&mut expected);
        let began = renderer.begin_device_hybrid_callback().unwrap();
        renderer.seek(230);
        let replacement = CACHE_PAGES as u64 + 1;
        assert!(track.slot(replacement).try_publish(replacement, |pcm| {
            renderer
                .process_device_observed(&mut actual, None, |_, _, _| {}, |_| {})
                .unwrap();
            pcm.fill([0.75; 2]);
        }));
        renderer.finish_device_hybrid_callback(64, began);
        assert_ne!(expected[11], [0.0; 2]);
        assert_ne!(expected[27], [0.0; 2]);
        assert_eq!(actual, expected);
        assert_eq!(renderer.position(), serial.position());
        assert_eq!(observer.stats(true).cache_misses, 1);
        assert_eq!(observer.stats(true).drop_ticks, 0);
        assert_eq!(observer.failed_workers(), 0);
    }

    #[test]
    fn a_saturated_device_defers_a_cold_seek_until_the_next_worker_grant() {
        let doc = fixture();
        let mut renderer = Renderer::prepare(&doc, 48_000).unwrap();
        renderer
            .enable_device_hybrid(&doc, 0, Default::default())
            .unwrap()
            .unwrap();
        let began = renderer.begin_device_hybrid_callback().unwrap();
        let frame = (2 * CACHE_PAGES * MIX_FRAMES) as u64;
        let start_page = page_at(frame);
        renderer.seek(frame);
        let hybrid = renderer.hybrid.as_ref().unwrap();
        let control = &hybrid.control;
        let shared = &control.shared;

        let start = Instant::now();
        while shared.deferred_passes.load(Ordering::Relaxed) == 0 {
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::sleep(IDLE);
        }
        assert!(
            control
                .tracks
                .iter()
                .all(|track| !track.slot(start_page).ready(start_page))
        );
        renderer.finish_device_hybrid_callback(512, began - Duration::from_millis(20));
        assert_eq!(shared.device_grant.load(Ordering::Relaxed) as u32, 0);

        let began = renderer.begin_device_hybrid_callback().unwrap();
        renderer.finish_device_hybrid_callback(48_000, began);
        control
            .wait_until_ready(frame, MIX_FRAMES, Duration::from_secs(5))
            .unwrap();
        assert!(
            control
                .tracks
                .iter()
                .all(|track| track.slot(start_page).ready(start_page))
        );

        let mut output = [[0.0; 2]; 512];
        assert!(matches!(
            renderer.process_offline(&mut output),
            Err(RenderError::Unsupported { .. })
        ));
        renderer.disable_device_hybrid();
        renderer.seek(0);
        renderer.process_offline(&mut output).unwrap();
        assert!(output.iter().any(|frame| *frame != [0.0; 2]));
    }
}
