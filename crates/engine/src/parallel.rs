// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    thread::{self, JoinHandle, ThreadId},
};

use ndms_clip::Clip;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use thiserror::Error;

use crate::{Frame, MIX_FRAMES, RenderError, Renderer, TrackSource};

#[path = "render_workers.rs"]
mod render_workers;
pub use render_workers::RenderWorkers;

#[path = "parallel_rt.rs"]
pub(crate) mod realtime;
pub(crate) use realtime::attached::HybridLease;
pub use realtime::attached::{HybridCounters, HybridObserver, HybridStatistics};
pub use realtime::{
    AnticipativeControl, AnticipativeMissPolicy, AnticipativeRenderStatus, AnticipativeRenderer,
    AnticipativeStats,
};

const MAX_WORKERS: usize = 32;

#[derive(Debug, Error)]
pub enum ParallelRenderError {
    #[error("parallel rendering requires between 2 and {MAX_WORKERS} requested workers")]
    InvalidWorkerCount,
    #[error("parallel rendering requires at least two tracks with active arrangement audio clips")]
    InsufficientTracks,
    #[error(
        "parallel rendering requires a fixed arrangement without transport looping or Session audio slots"
    )]
    UnsupportedArrangement,
    #[error("cannot start an offline render worker: {0}")]
    Spawn(#[source] std::io::Error),
    #[error("an offline render worker disconnected")]
    WorkerDisconnected,
    #[error("an offline render worker panicked")]
    WorkerPanicked,
    #[error("timed out waiting for anticipative audio")]
    PreloadTimeout,
    #[error("parallel offline rendering was cancelled")]
    Cancelled,
}

/// Readback from an actual worker, rather than a requested worker count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParallelWorkerStats {
    pub thread: ThreadId,
    pub finished_blocks: u64,
    pub finished_tracks: u64,
}

#[derive(Clone)]
pub struct ParallelCancellation(Arc<AtomicBool>);

impl ParallelCancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    fn cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Opt-in offline renderer. Only dry arrangement clip stages run on workers.
/// The prepared mixer still executes the dependent graph and sums in its normal order.
///
/// This type has no realtime callback entry point. Dispatch, receive and teardown
/// may block on the offline caller. A failed or cancelled render is terminal.
pub struct ParallelOfflineRenderer {
    cancellation: ParallelCancellation,
    workers: Vec<Worker>,
    renderer: Renderer,
}

impl ParallelOfflineRenderer {
    pub fn prepare(
        doc: &ProjectDocument,
        sample_rate: u32,
        workers: usize,
    ) -> Result<Self, RenderError> {
        let (renderer, lanes) = prepare_sources(doc, sample_rate, workers)?;
        let cancellation = ParallelCancellation(Arc::new(AtomicBool::new(false)));
        let workers = lanes
            .into_iter()
            .enumerate()
            .map(|(index, sources)| Worker::start(index, sources, cancellation.clone()))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            cancellation,
            workers,
            renderer,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.renderer
            .whole_sample_rate()
            .expect("parallel preparation requires a device rate")
    }

    pub fn position(&self) -> u64 {
        self.renderer.position()
    }

    pub fn duration_frames(&self) -> u64 {
        self.renderer.duration_frames()
    }

    /// See [`Renderer::damaged_devices`].
    pub fn damaged_devices(&self) -> &[String] {
        self.renderer.damaged_devices()
    }

    pub fn seek(&mut self, frame: u64) {
        self.renderer.seek(frame);
    }

    pub fn seek_with_phase(&mut self, frame: u64, phase: f64) {
        self.renderer.seek_with_phase(frame, phase, false);
    }

    pub fn cancellation(&self) -> ParallelCancellation {
        self.cancellation.clone()
    }

    pub fn worker_stats(&self) -> impl ExactSizeIterator<Item = ParallelWorkerStats> + '_ {
        self.workers.iter().map(Worker::stats)
    }

    pub fn stop(&mut self) -> Result<(), RenderError> {
        self.cancellation.cancel();
        let mut panicked = false;
        for worker in &mut self.workers {
            panicked |= !worker.join();
        }
        if panicked {
            return Err(ParallelRenderError::WorkerPanicked.into());
        }
        Ok(())
    }

    pub fn process(&mut self, output: &mut [Frame]) -> Result<(), RenderError> {
        self.process_outputs(output, None)
    }

    pub fn process_with_cue(
        &mut self,
        output: &mut [Frame],
        cue: &mut [Frame],
    ) -> Result<(), RenderError> {
        if output.len() != cue.len() {
            return Err(RenderError::InvalidSetting(
                "Main and Cue lengths must match".into(),
            ));
        }
        self.process_outputs(output, Some(cue))
    }

    fn process_outputs(
        &mut self,
        output: &mut [Frame],
        mut cue: Option<&mut [Frame]>,
    ) -> Result<(), RenderError> {
        let mut result = self.process_blocks(output, cue.as_deref_mut());
        if result.is_err() {
            let cancelled = self.cancellation.cancelled();
            let panicked = self.stop().is_err();
            if panicked {
                result = Err(ParallelRenderError::WorkerPanicked.into());
            } else if cancelled
                && matches!(
                    result,
                    Err(RenderError::Parallel(
                        ParallelRenderError::WorkerDisconnected
                    ))
                )
            {
                result = Err(ParallelRenderError::Cancelled.into());
            }
            output.fill([0.0; 2]);
            if let Some(cue) = cue {
                cue.fill([0.0; 2]);
            }
        }
        result
    }

    fn process_blocks(
        &mut self,
        output: &mut [Frame],
        mut cue: Option<&mut [Frame]>,
    ) -> Result<(), RenderError> {
        self.check_cancelled()?;
        if self.renderer.callback_left == 0 {
            self.renderer.begin_call(output.len());
        }
        self.renderer.callback_left = self.renderer.callback_left.max(output.len());
        for (index, block) in output.chunks_mut(MIX_FRAMES).enumerate() {
            let start = self.renderer.position();
            for worker in &mut self.workers {
                worker.dispatch(start, block.len())?;
            }
            for worker in &mut self.workers {
                worker.collect(&mut self.renderer.tracks)?;
            }
            self.check_cancelled()?;
            if let Some(cue) = cue.as_deref_mut() {
                let offset = index * MIX_FRAMES;
                self.renderer
                    .process_offline_with_meters_and_session_changes(
                        block,
                        &mut cue[offset..][..block.len()],
                        |_, _, _| {},
                        |_| {},
                    )?;
            } else {
                self.renderer.process_offline(block)?;
            }
            self.check_cancelled()?;
        }
        Ok(())
    }

    fn check_cancelled(&self) -> Result<(), ParallelRenderError> {
        if self.cancellation.cancelled() {
            return Err(ParallelRenderError::Cancelled);
        }
        Ok(())
    }

    pub fn render(&mut self, frames: usize, block_size: usize) -> Result<Audio, RenderError> {
        if block_size == 0 {
            return Err(RenderError::InvalidBlockSize);
        }
        self.check_cancelled()?;
        let mut output = Vec::new();
        output
            .try_reserve_exact(frames)
            .map_err(RenderError::OutputAllocation)?;
        output.resize(frames, [0.0; 2]);
        for block in output.chunks_mut(block_size) {
            self.process(block)?;
        }
        Ok(Audio {
            sample_rate: self.sample_rate(),
            frames: output,
        })
    }
}

type WorkerLane = Vec<(usize, TrackSource)>;

fn prepare_sources(
    doc: &ProjectDocument,
    sample_rate: u32,
    workers: usize,
) -> Result<(Renderer, Vec<WorkerLane>), RenderError> {
    if !(2..=MAX_WORKERS).contains(&workers) {
        return Err(ParallelRenderError::InvalidWorkerCount.into());
    }
    let mut renderer = Renderer::prepare(doc, sample_rate)?;
    if renderer.loop_window.is_some() || renderer.session_audio.is_some() {
        return Err(ParallelRenderError::UnsupportedArrangement.into());
    }
    let eligible = renderer
        .tracks
        .iter()
        .filter(|source| matches!(source, TrackSource::Clips(clips) if !clips.is_empty()))
        .count();
    if eligible < 2 {
        return Err(ParallelRenderError::InsufficientTracks.into());
    }

    let lane_count = workers.min(eligible);
    let mut lanes = (0..lane_count).map(|_| Vec::new()).collect::<Vec<_>>();
    let mut next_lane = 0;
    for (index, track) in renderer.tracks.iter_mut().enumerate() {
        if matches!(track, TrackSource::Clips(clips) if !clips.is_empty()) {
            let source = std::mem::replace(track, TrackSource::ParallelAudio(Block::new()));
            lanes[next_lane].push((index, source));
            next_lane = (next_lane + 1) % lane_count;
        }
    }
    Ok((renderer, lanes))
}

#[inline]
pub(crate) fn mix_clips(clips: &[Clip], start: u64, frames: &mut [Frame]) {
    let end = start.saturating_add(frames.len() as u64);
    for clip in clips {
        clip.mix(frames, start..end);
    }
}

impl Drop for ParallelOfflineRenderer {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

pub(crate) struct Block {
    start: u64,
    len: usize,
    pcm: Box<[Frame]>,
}

impl Block {
    fn new() -> Self {
        Self::zeroed(MIX_FRAMES)
    }

    fn zeroed(capacity: usize) -> Self {
        Self {
            start: 0,
            len: 0,
            pcm: vec![[0.0; 2]; capacity].into_boxed_slice(),
        }
    }

    pub(crate) fn copy_to(&self, start: u64, output: &mut [Frame]) {
        let Some(offset) = start
            .checked_sub(self.start)
            .and_then(|at| usize::try_from(at).ok())
        else {
            return;
        };
        if let Some(pcm) = self.pcm[..self.len].get(offset..offset.saturating_add(output.len())) {
            output.copy_from_slice(pcm);
        }
    }
}

struct Job {
    track: usize,
    source: TrackSource,
    block: Block,
}

impl Job {
    fn render(&mut self, start: u64, frames: usize) {
        let pcm = &mut self.block.pcm[..frames];
        pcm.fill([0.0; 2]);
        self.source.process_audio(start, pcm);
        self.block.start = start;
        self.block.len = frames;
    }
}

type TrackBlocks = Vec<Job>;

struct Batch {
    start: u64,
    frames: usize,
    blocks: TrackBlocks,
}

#[derive(Default)]
struct Progress {
    blocks: AtomicU64,
    tracks: AtomicU64,
}

struct Worker {
    requests: Option<SyncSender<Batch>>,
    replies: Receiver<TrackBlocks>,
    join_handle: Option<JoinHandle<()>>,
    scratch: Option<TrackBlocks>,
    thread: ThreadId,
    progress: Arc<Progress>,
}

impl Worker {
    fn start(
        index: usize,
        sources: Vec<(usize, TrackSource)>,
        cancellation: ParallelCancellation,
    ) -> Result<Self, ParallelRenderError> {
        let (send_request, receive_requests) = sync_channel::<Batch>(1);
        let (send_reply, receive_replies) = sync_channel::<TrackBlocks>(1);
        let progress = Arc::new(Progress::default());
        let worker_progress = Arc::clone(&progress);
        let scratch = sources
            .into_iter()
            .map(|(track, source)| Job {
                track,
                source,
                block: Block::new(),
            })
            .collect();
        let handle = thread::Builder::new()
            .name(format!("ndms-offline-render-{index}"))
            .spawn(move || {
                while let Ok(mut batch) = receive_requests.recv() {
                    if cancellation.cancelled() {
                        break;
                    }
                    for job in &mut batch.blocks {
                        if cancellation.cancelled() {
                            return;
                        }
                        job.render(batch.start, batch.frames);
                        worker_progress.tracks.fetch_add(1, Ordering::Relaxed);
                    }
                    worker_progress.blocks.fetch_add(1, Ordering::Relaxed);
                    if send_reply.send(batch.blocks).is_err() {
                        break;
                    }
                }
            })
            .map_err(ParallelRenderError::Spawn)?;
        Ok(Self {
            requests: Some(send_request),
            replies: receive_replies,
            thread: handle.thread().id(),
            join_handle: Some(handle),
            scratch: Some(scratch),
            progress,
        })
    }

    fn dispatch(&mut self, start: u64, frames: usize) -> Result<(), ParallelRenderError> {
        let Some(requests) = &self.requests else {
            return Err(ParallelRenderError::WorkerDisconnected);
        };
        let blocks = self
            .scratch
            .take()
            .expect("collect every worker before sending another block");
        if requests
            .send(Batch {
                start,
                frames,
                blocks,
            })
            .is_err()
        {
            return Err(self.disconnect_error());
        }
        Ok(())
    }

    fn collect(&mut self, tracks: &mut [TrackSource]) -> Result<(), ParallelRenderError> {
        let Ok(mut blocks) = self.replies.recv() else {
            return Err(self.disconnect_error());
        };
        for Job { track, block, .. } in &mut blocks {
            let TrackSource::ParallelAudio(target) = &mut tracks[*track] else {
                unreachable!("the offline graph owns the worker's destination");
            };
            std::mem::swap(target, block);
        }
        self.scratch = Some(blocks);
        Ok(())
    }

    fn stats(&self) -> ParallelWorkerStats {
        ParallelWorkerStats {
            thread: self.thread,
            finished_blocks: self.progress.blocks.load(Ordering::Relaxed),
            finished_tracks: self.progress.tracks.load(Ordering::Relaxed),
        }
    }

    fn disconnect_error(&mut self) -> ParallelRenderError {
        if self.join() {
            ParallelRenderError::WorkerDisconnected
        } else {
            ParallelRenderError::WorkerPanicked
        }
    }

    fn join(&mut self) -> bool {
        // Each worker can have only one outstanding reply. Its one-slot reply
        // channel can take that reply even if the coordinator is unwinding.
        self.requests.take();
        let joined = self
            .join_handle
            .take()
            .is_none_or(|worker| worker.join().is_ok());
        self.scratch.take();
        let _ = self.replies.try_recv();
        joined
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_joins_a_worker_with_an_in_flight_request_and_releases_its_audio() {
        let audio = Arc::new(Audio {
            sample_rate: 48_000,
            frames: vec![[0.1; 2]; 256],
        });
        let witness = Arc::downgrade(&audio);
        let cancellation = ParallelCancellation(Arc::new(AtomicBool::new(false)));
        let mut worker = Worker::start(
            0,
            vec![(
                0,
                TrackSource::Frozen {
                    audio: audio.into(),
                    latency: ndms_mixer::SourceLatency::Frozen(Some(0)).into(),
                },
            )],
            cancellation.clone(),
        )
        .unwrap();
        assert!(witness.upgrade().is_some());
        worker.dispatch(0, MIX_FRAMES).unwrap();
        // Deliberately leave the mailbox reply unread while stopping the worker.
        cancellation.cancel();
        assert!(worker.join());
        assert!(witness.upgrade().is_none());
    }

    #[test]
    fn worker_panic_disconnects_and_is_joined_without_blocking_on_an_unread_reply() {
        let cancellation = ParallelCancellation(Arc::new(AtomicBool::new(false)));
        let mut worker =
            Worker::start(0, vec![(0, TrackSource::Clips(Vec::new()))], cancellation).unwrap();
        worker.dispatch(0, MIX_FRAMES + 1).unwrap();
        assert!(matches!(
            worker.collect(&mut [TrackSource::ParallelAudio(Block::new())]),
            Err(ParallelRenderError::WorkerPanicked)
        ));
        assert!(worker.join());
    }
}
