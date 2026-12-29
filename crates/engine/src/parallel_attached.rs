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
}

impl HybridObserver {
    pub fn stats(&self, playing: bool) -> HybridStatistics {
        let active = playing
            && !self.shared.stopped.load(Ordering::Acquire)
            && self.shared.active_workers.load(Ordering::Acquire) > 0;
        let treated = if active { self.tracks } else { 0 };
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
    instrument_pages: Vec<Option<HybridClip>>,
}

impl HybridLease {
    pub(crate) fn seek(&self, frame: u64) {
        if self.control.shared.request.swap(frame, Ordering::AcqRel) != frame {
            self.counters.invalidate();
        }
    }
    pub(crate) fn read_instrument(&self, index: usize, frame: u64, output: &mut [Frame]) {
        let Some(Some(source)) = self.instrument_pages.get(index) else {
            return;
        };
        source.shared.request.store(frame, Ordering::Release);
        let mut scratch = [[0.0; 2]; MIX_FRAMES];
        let scratch = &mut scratch[..output.len()];
        if matches!(
            source.track.read_span(
                frame,
                scratch,
                AnticipativeMissPolicy::Silence,
                &source.shared
            ),
            Readiness::Cached
        ) && output
            .iter()
            .zip(scratch.iter())
            .all(|(live, ahead)| live.map(f32::to_bits) == ahead.map(f32::to_bits))
        {
            output.copy_from_slice(scratch);
            source.counters.0.hits.fetch_add(1, Ordering::Relaxed);
        } else {
            source.counters.0.misses.fetch_add(1, Ordering::Relaxed);
        }
    }
}

pub(crate) struct HybridClip {
    track: Arc<PreparedTrack>,
    shared: Arc<Shared>,
    counters: HybridCounters,
}

impl HybridClip {
    pub(crate) fn clips(&self) -> &[ndms_clip::Clip] {
        &self.track.clips
    }

    pub(crate) fn render(&self, frame: u64, output: &mut [Frame]) {
        self.shared.request.store(frame, Ordering::Release);
        let policy = if self.track.disk {
            let end = frame.saturating_add(output.len() as u64);
            for clip in &self.track.clips {
                if let Some((pages, window)) = clip.stream_window(frame..end) {
                    pages.request(window, false);
                }
            }
            AnticipativeMissPolicy::Silence
        } else {
            AnticipativeMissPolicy::RenderAvailable
        };
        let result = self.track.read_span(frame, output, policy, &self.shared);
        match result {
            Readiness::Cached => {
                self.counters.0.hits.fetch_add(1, Ordering::Relaxed);
            }
            Readiness::Rendered => {
                self.counters.0.misses.fetch_add(1, Ordering::Relaxed);
            }
            Readiness::Missing => {
                output.fill([0.0; 2]);
                super::mix_clips(&self.track.clips, frame, output);
                self.counters.0.misses.fetch_add(1, Ordering::Relaxed);
            }
        }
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
        self.attach_device_hybrid(project, frame, counters, true)
    }

    /// Start device workers without waiting for the first cache page. The
    /// simulator uses the ordinary realtime source on a cache miss.
    pub fn enable_simulated_device_hybrid(
        &mut self,
        project: &ProjectDocument,
        frame: u64,
        counters: HybridCounters,
    ) -> Result<Option<HybridObserver>, RenderError> {
        self.attach_device_hybrid(project, frame, counters, false)
    }

    fn attach_device_hybrid(
        &mut self,
        project: &ProjectDocument,
        frame: u64,
        counters: HybridCounters,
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
        if tracks.len() != self.tracks.len()
            || self.loop_window.is_some()
            || self.session_audio.is_some()
            || self.session_clock_conflict
            || self.tempo.has_tempo_lane()
            || self.modulation.is_some()
            || tracks
                .iter()
                .any(|track| track["monitor"].as_bool() == Some(true))
        {
            return Ok(None);
        }

        let mut receives = vec![false; tracks.len()];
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
                !receives[index]
                    && track["armed"].as_bool() != Some(true)
                    && (matches!(source, TrackSource::Clips(clips) if !clips.is_empty()
                        && clips.iter().all(ndms_clip::Clip::supports_lookahead))
                        // Keep MIDI route sources live so the receiver follows current events.
                        || (instrument_eligible(source, track)
                            && !self
                                .midi
                                .as_ref()
                                .is_some_and(|midi| midi.feeds(index, |_| true))))
            })
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        if eligible.is_empty() {
            return Ok(None);
        }

        let preferred = std::thread::available_parallelism()
            .map_or(1, |count| count.get())
            .min(4);
        let workers = preferred.min(eligible.len());
        let mut lanes = (0..workers).map(|_| Vec::new()).collect::<Vec<_>>();
        for (selected, &index) in eligible.iter().enumerate() {
            let source = match &mut self.tracks[index] {
                TrackSource::Clips(clips) => CacheSource::Clips(index, std::mem::take(clips)),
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
        if lanes.is_empty() {
            return Ok(None);
        }
        let control = start_cache_lanes(lanes, frame)?;
        if preload {
            let ready_frames = LOOKAHEAD - (frame % MIX_FRAMES as u64) as usize;
            control.wait_until_ready(frame, ready_frames, Duration::from_secs(5))?;
        }
        let mut instrument_pages = (0..tracks.len()).map(|_| None).collect::<Vec<_>>();
        for track in &control.tracks {
            let pages = HybridClip {
                track: Arc::clone(track),
                shared: Arc::clone(&control.shared),
                counters: counters.clone(),
            };
            if matches!(self.tracks[track.index], TrackSource::Instrument(_)) {
                instrument_pages[track.index] = Some(pages);
            } else {
                self.tracks[track.index] = TrackSource::HybridClip(pages);
            }
        }
        let observer = HybridObserver {
            shared: Arc::clone(&control.shared),
            counters: counters.clone(),
            tracks: control.tracks.len(),
            total: self.tracks.len(),
        };
        self.hybrid = Some(HybridLease {
            control,
            counters,
            instrument_pages,
        });
        Ok(Some(observer))
    }
}

impl Renderer {
    pub fn has_device_hybrid(&self) -> bool {
        self.hybrid.is_some()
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
        Some(Instant::now())
    }

    #[doc(hidden)]
    pub fn finish_device_hybrid_callback(&self, frames: usize, began: Instant) {
        if let Some(hybrid) = &self.hybrid {
            let period = Duration::from_secs_f64(frames as f64 / self.sample_rate);
            let shared = &hybrid.control.shared;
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
        let Some(lease) = self.hybrid.take() else {
            return;
        };
        drop(lease);
        for track in &mut self.tracks {
            if matches!(track, TrackSource::HybridClip(_)) {
                let TrackSource::HybridClip(audio) = std::mem::replace(track, TrackSource::Silent)
                else {
                    unreachable!("attached audio source");
                };
                let Ok(prepared) = Arc::try_unwrap(audio.track) else {
                    unreachable!("the retired workers no longer own the audio source");
                };
                *track = TrackSource::Clips(prepared.clips);
            }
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
        assert!(
            midi.schedule(frame, output.len() as u32, &mut |_| {}),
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
