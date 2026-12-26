// SPDX-License-Identifier: AGPL-3.0-only
// Render pool limits follow Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use super::{Block, Job, ParallelCancellation, ParallelRenderError, Renderer, TrackSource, Worker};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// Reusable synchronous workers for the engine's offline and simulated-device
/// calls. The hardware callback uses the separate, nonblocking hybrid path.
#[derive(Default)]
pub struct RenderWorkers {
    lanes: Vec<Worker>,
}

impl RenderWorkers {
    pub fn new(count: i32) -> Result<Self, ParallelRenderError> {
        let count = if count < 0 {
            crate::thread_clock::default_workers()
        } else {
            (count as usize).min(64)
        };
        let cancel = ParallelCancellation(Arc::new(AtomicBool::new(false)));
        let lanes = (0..count)
            .map(|i| Worker::start(i, Vec::new(), cancel.clone()))
            .collect::<Result<_, _>>()?;
        Ok(Self { lanes })
    }

    pub fn cpu_seconds(&self) -> impl ExactSizeIterator<Item = f64> + '_ {
        self.lanes.iter().map(
            |lane| match lane.progress.cpu_nanos.load(Ordering::Relaxed) {
                u64::MAX => f64::NAN,
                nanos => nanos as f64 * 1e-9,
            },
        )
    }

    /// Render independent, resident arrangement sources before the ordinary
    /// mixer pull. Only ordered graph operations remain on the caller.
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
        if self.lanes.is_empty()
            || frames == 0
            || !renderer.arrangement_running
            || renderer.loop_armed
            || renderer.session_audio.is_some()
            || renderer.streams.is_some()
        {
            return mix(renderer);
        }
        let mut sources = renderer
            .tracks
            .iter_mut()
            .enumerate()
            .filter(|(_, source)| {
                matches!(source, TrackSource::Clips(clips) if !clips.is_empty())
                    || matches!(source, TrackSource::Frozen { .. })
            })
            .peekable();
        let Some(first) = sources.next() else {
            return mix(renderer);
        };
        if sources.peek().is_none() {
            return mix(renderer);
        }
        // The mixer cannot pull its first track until all dispatches complete.
        // Render that track concurrently with its peers instead of after the join.
        let mut next = 0;
        for (index, source) in std::iter::once(first).chain(sources) {
            let width = self.lanes.len();
            let lane = &mut self.lanes[next % width];
            let jobs = lane.scratch.as_mut().expect("synchronous render lane");
            let row = next / width;
            if row == jobs.len() {
                jobs.push(Job {
                    track: index,
                    source: TrackSource::ParallelAudio(Block::zeroed(frames)),
                    block: Block::zeroed(frames),
                });
            }
            let job = &mut jobs[row];
            job.track = index;
            if job.block.pcm.len() < frames {
                job.block = Block::zeroed(frames);
            }
            std::mem::swap(&mut job.source, source);
            next += 1;
        }
        let width = self.lanes.len();
        let active = &mut self.lanes[..next.min(width)];
        let start = renderer.position();
        let ready = active
            .iter_mut()
            .enumerate()
            .try_for_each(|(i, lane)| {
                let count = (next - i).div_ceil(width);
                lane.scratch
                    .as_mut()
                    .expect("idle render lane")
                    .truncate(count);
                lane.dispatch(start, frames)
            })
            .and_then(|()| {
                active
                    .iter_mut()
                    .try_for_each(|lane| lane.collect(&mut renderer.tracks))
            });
        if let Err(error) = ready {
            // A disconnected worker can own the only copy of a source.
            renderer.faulted = true;
            self.lanes.clear();
            return Err(error.into());
        }
        let batch = Active {
            renderer,
            lanes: active,
        };
        mix(batch.renderer)
    }
}

// Even a panicking meter observer must return every source to the graph.
struct Active<'a> {
    renderer: &'a mut Renderer,
    lanes: &'a mut [Worker],
}

impl Drop for Active<'_> {
    fn drop(&mut self) {
        for lane in &mut *self.lanes {
            for job in lane.scratch.as_mut().expect("completed render lane") {
                std::mem::swap(&mut job.source, &mut self.renderer.tracks[job.track]);
            }
        }
    }
}
