// SPDX-License-Identifier: AGPL-3.0-only
// Render pool limits follow Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use std::time::Instant;

use super::{Block, Job, ParallelRenderError, Renderer, TrackSource};
use crate::instrument::offline::OfflinePool;
use rayon_core::ThreadPoolBuilder;

/// One private pool for synchronous renders. The hardware callback uses the
/// separate, nonblocking hybrid path.
#[derive(Default)]
pub struct RenderWorkers {
    pool: Option<Box<OfflinePool>>,
    jobs: Vec<Job>,
    device_schedule: DeviceSchedule,
}

impl RenderWorkers {
    pub fn new(count: i32) -> Result<Self, ParallelRenderError> {
        let count = if count < 0 {
            crate::thread_clock::default_workers()
        } else {
            (count as usize).min(64)
        };
        if count == 0 {
            return Ok(Self::default());
        }
        let pool = ThreadPoolBuilder::new()
            .num_threads(count)
            .thread_name(|i| format!("ndms-render-{i}"))
            .build()
            .map_err(|error| ParallelRenderError::Spawn(std::io::Error::other(error)))?;
        Ok(Self {
            pool: Some(Box::new(OfflinePool::new(pool))),
            ..Self::default()
        })
    }

    pub fn thread_count(&self) -> usize {
        self.pool
            .as_ref()
            .map_or(0, |pool| pool.threads.current_num_threads())
    }

    pub fn cpu_seconds(&self) -> impl ExactSizeIterator<Item = f64> {
        self.pool
            .as_ref()
            .map(|pool| {
                pool.threads.broadcast(|_| {
                    crate::thread_cpu_nanos().map_or(f64::NAN, |nanos| nanos as f64 * 1e-9)
                })
            })
            .unwrap_or_default()
            .into_iter()
    }

    /// Simulated device rendering can reuse the synchronous pool when solo work
    /// repeatedly exceeds its deadline. Hardware callbacks never use this pool.
    pub fn process_simulated_device_observed(
        &mut self,
        renderer: &mut Renderer,
        main: &mut [crate::Frame],
        cue: Option<&mut [crate::Frame]>,
        meter: impl FnMut(crate::NodeId, u64, &[crate::Frame]),
        session: impl FnMut(crate::SessionTransition),
    ) -> Result<(), crate::RenderError> {
        if !self.can_use_pool(renderer, main.len()) {
            self.device_schedule = DeviceSchedule::default();
            return renderer.process_offline_observed(main, cue, meter, session);
        }
        let period = main.len() as f64 / renderer.sample_rate();
        if self.device_schedule.use_helpers(period) {
            return self.process_offline_observed(renderer, main, cue, meter, session);
        }

        let wall = Instant::now();
        let cpu = crate::thread_cpu_nanos();
        let result = renderer.process_offline_observed(main, cue, meter, session);
        if result.is_ok() {
            // Solo caller CPU excludes stalls from host scheduling and preemption.
            let elapsed = cpu.zip(crate::thread_cpu_nanos()).map_or_else(
                || wall.elapsed().as_secs_f64(),
                |(start, end)| end.saturating_sub(start) as f64 * 1e-9,
            );
            self.device_schedule.observe_solo(period, elapsed);
        }
        result
    }

    fn can_use_pool(&self, renderer: &Renderer, frames: usize) -> bool {
        self.pool.is_some()
            && frames != 0
            && renderer.arrangement_running
            && !renderer.loop_armed
            && !renderer.has_audio_slots()
            // A slot that records silences its track's Arrangement clips.
            && !(renderer.session_audio.is_some()
                && renderer.midi.as_ref().is_some_and(|midi| midi.uses_player()))
            && renderer.streams.is_none()
    }

    pub fn process_offline_observed(
        &mut self,
        renderer: &mut Renderer,
        main: &mut [crate::Frame],
        cue: Option<&mut [crate::Frame]>,
        meter: impl FnMut(crate::NodeId, u64, &[crate::Frame]),
        session: impl FnMut(crate::SessionTransition),
    ) -> Result<(), crate::RenderError> {
        let frames = main.len();
        let mix = |r: &mut Renderer| r.process_offline_observed(main, cue, meter, session);
        if !self.can_use_pool(renderer, frames) {
            return mix(renderer);
        }
        let start = renderer.position();
        let mut active = Active {
            renderer,
            workers: self,
            count: 0,
        };
        std::mem::swap(&mut active.renderer.offline_pool, &mut active.workers.pool);
        let pool = active
            .renderer
            .offline_pool
            .as_ref()
            .expect("attached pool");
        let sources = active
            .renderer
            .tracks
            .iter_mut()
            .enumerate()
            .filter(|(_, source)| {
                matches!(source, TrackSource::Clips(clips) if !clips.is_empty())
                    || matches!(source, TrackSource::Frozen { .. })
            });
        let mut sources = sources.peekable();
        if let Some(first) = sources.next()
            && sources.peek().is_some()
        {
            let jobs = &mut active.workers.jobs;
            for (track, source) in std::iter::once(first).chain(sources) {
                if active.count == jobs.len() {
                    jobs.push(Job {
                        track,
                        source: TrackSource::ParallelAudio(Block::new()),
                        block: Block::zeroed(frames),
                    });
                }
                let job = &mut jobs[active.count];
                job.track = track;
                if job.block.pcm.len() < frames {
                    job.block = Block::zeroed(frames);
                }
                std::mem::swap(&mut job.source, source);
                active.count += 1;
            }
            let jobs = &mut jobs[..active.count];
            pool.threads.install(|| render_audio(jobs, start, frames));
            for job in jobs {
                let TrackSource::ParallelAudio(output) = &mut active.renderer.tracks[job.track]
                else {
                    unreachable!("prepared output")
                };
                std::mem::swap(output, &mut job.block);
            }
        }
        mix(active.renderer)
    }
}

// Use audio time for the hold/probe windows, as in Nota's leaf scheduler.
// A solo probe measures the full Rust render, since this pool does not time leaf FX.
const HOLD_SECONDS: f64 = 2.0;
const MAX_HOLD_SECONDS: f64 = 32.0;
const PROBE_SECONDS: f64 = 0.5;

struct DeviceSchedule {
    hold: f64,
    assisted_left: f64,
    probe_left: f64,
    misses: u8,
}

impl Default for DeviceSchedule {
    fn default() -> Self {
        Self {
            hold: HOLD_SECONDS,
            assisted_left: 0.0,
            probe_left: 0.0,
            misses: 0,
        }
    }
}

impl DeviceSchedule {
    fn use_helpers(&mut self, period: f64) -> bool {
        if self.assisted_left <= 0.0 {
            return false;
        }
        self.assisted_left -= period;
        if self.assisted_left <= 0.0 {
            self.probe_left = PROBE_SECONDS;
        }
        true
    }

    fn observe_solo(&mut self, period: f64, elapsed: f64) {
        self.misses = if elapsed > period { self.misses + 1 } else { 0 };
        let probing = self.probe_left > 0.0;
        let miss_limit = if probing { 2 } else { 4 };
        if self.misses >= miss_limit {
            if probing {
                self.hold = (self.hold * 2.0).min(MAX_HOLD_SECONDS);
            }
            self.assisted_left = self.hold;
            self.probe_left = 0.0;
            self.misses = 0;
        } else if probing {
            self.probe_left -= period;
            if self.probe_left <= 0.0 {
                self.hold = HOLD_SECONDS;
            }
        }
    }
}

fn render_audio(jobs: &mut [Job], start: u64, frames: usize) {
    if let [job] = jobs {
        job.render(start, frames);
    } else {
        let (left, right) = jobs.split_at_mut(jobs.len() / 2);
        rayon_core::join(
            || render_audio(left, start, frames),
            || render_audio(right, start, frames),
        );
    }
}

// A panicking worker or meter observer must leave the graph usable.
struct Active<'a> {
    renderer: &'a mut Renderer,
    workers: &'a mut RenderWorkers,
    count: usize,
}

impl Drop for Active<'_> {
    fn drop(&mut self) {
        std::mem::swap(&mut self.renderer.offline_pool, &mut self.workers.pool);
        for job in &mut self.workers.jobs[..self.count] {
            std::mem::swap(&mut job.source, &mut self.renderer.tracks[job.track]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simulated_helpers_ignore_isolated_misses_and_retry_solo_after_overload() {
        let mut schedule = DeviceSchedule::default();
        let period = 0.125;
        for elapsed in [1.0, 1.0, 1.0, 0.01, 1.0, 0.01] {
            assert!(!schedule.use_helpers(period));
            schedule.observe_solo(period, elapsed);
        }
        for _ in 0..4 {
            assert!(!schedule.use_helpers(period));
            schedule.observe_solo(period, 0.15);
        }
        for _ in 0..16 {
            assert!(schedule.use_helpers(period));
        }
        for _ in 0..64 {
            assert!(!schedule.use_helpers(period));
            schedule.observe_solo(period, 0.01);
        }
    }

    #[test]
    fn missed_solo_probe_increases_the_assisted_window() {
        let mut schedule = DeviceSchedule::default();
        let period = 0.125;
        for _ in 0..4 {
            schedule.observe_solo(period, 0.15);
        }
        for _ in 0..16 {
            assert!(schedule.use_helpers(period));
        }
        for _ in 0..2 {
            assert!(!schedule.use_helpers(period));
            schedule.observe_solo(period, 0.15);
        }
        for _ in 0..32 {
            assert!(schedule.use_helpers(period));
        }
        assert!(!schedule.use_helpers(period));
    }
}
