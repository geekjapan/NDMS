// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{
    Arc,
    atomic::{
        AtomicU64,
        Ordering::{AcqRel, Acquire},
    },
};

use ndms_engine::{NodeId, Renderer, SessionObserver};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::{GraphStamp, Shared};

const QUEUE_CAPACITY: usize = 4;
const MAX_CAPTURE_FRAMES: usize = 1_048_576;
const STATUS_SHIFT: u32 = 60;
const FRAMES_MASK: u64 = (1 << STATUS_SHIFT) - 1;
const SEALED: u64 = 1 << STATUS_SHIFT;

type Frame = [f32; 2];

struct Sample {
    index: u64,
    pcm: Frame,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BusCaptureStartError {
    #[error("the audio endpoint is closed")]
    Closed,
    #[error("the audio graph stamp is stale")]
    Stale,
    #[error("a bus capture is active or its command queue is full")]
    Busy,
    #[error("the bus capture capacity is out of range")]
    InvalidCapacity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum BusCaptureFault {
    GraphChanged = 2,
    RenderFailed = 3,
    Overflow = 4,
    SourceUnavailable = 5,
    OutputClosed = 6,
}

#[derive(Default)]
struct Publication(AtomicU64);

impl Publication {
    fn load(&self) -> u64 {
        self.0.load(Acquire)
    }

    fn open(&self) -> bool {
        self.load() <= FRAMES_MASK
    }

    fn publish(&self, frames: usize, status: u64) {
        let current = self.load();
        if current <= FRAMES_MASK {
            let end = current.saturating_add(frames as u64);
            let next = if end > FRAMES_MASK {
                FRAMES_MASK | ((BusCaptureFault::Overflow as u64) << STATUS_SHIFT)
            } else {
                end | status
            };
            // The control thread can only win by sealing this prefix, so no retry is needed.
            let _ = self.0.compare_exchange(current, next, AcqRel, Acquire);
        }
    }

    fn fail(&self, fault: BusCaptureFault) {
        self.publish(0, (fault as u64) << STATUS_SHIFT);
    }

    fn seal(&self, status: u64) {
        let _ = self.0.fetch_update(AcqRel, Acquire, |current| {
            (current <= FRAMES_MASK).then_some(current | status)
        });
    }
}

/// The single control-thread consumer for a selected post-fader bus.
pub struct BusCapture {
    samples: Consumer<Sample>,
    publication: Arc<Publication>,
    endpoint: Arc<Shared>,
    consumed: u64,
    dropped: u64,
}

impl BusCapture {
    /// Frames committed by successful renders and still available to read.
    pub fn available_frames(&self) -> usize {
        let end = self.publication.load() & FRAMES_MASK;
        usize::try_from(end - self.consumed).unwrap_or(usize::MAX)
    }

    /// Number of dropped frames read as silence in this capture.
    pub fn dropped_frames(&self) -> u64 {
        self.dropped
    }

    /// Copy the available prefix, filling dropped frames with silence. The rest of `dst` is unchanged.
    pub fn read(&mut self, dst: &mut [Frame]) -> usize {
        let count = self.available_frames().min(dst.len());
        if count == 0 {
            return 0;
        }
        let end = self.consumed + count as u64;
        let slots = self.samples.slots().min(count);
        let chunk = self.samples.read_chunk(slots).expect("available bus slots");
        let (first, second) = chunk.as_slices();
        let mut offset = 0;
        let mut copied = 0;
        for sample in first.iter().chain(second) {
            // The queue also contains staged PCM from renders that have yet to publish.
            if sample.index >= end {
                break;
            }
            let index = (sample.index - self.consumed) as usize;
            dst[offset..index].fill([0.0; 2]);
            dst[index] = sample.pcm;
            offset = index + 1;
            copied += 1;
        }
        dst[offset..count].fill([0.0; 2]);
        chunk.commit(copied);
        self.consumed = end;
        self.dropped += (count - copied) as u64;
        count
    }

    /// Stop accepting PCM at the last published render. The committed frames remain readable.
    pub fn seal(&self) {
        let status = if self.endpoint.accepting_graphs.load(Acquire) {
            SEALED
        } else {
            (BusCaptureFault::OutputClosed as u64) << STATUS_SHIFT
        };
        self.publication.seal(status);
    }

    pub fn fault(&self) -> Option<BusCaptureFault> {
        match self.publication.load() >> STATUS_SHIFT {
            0 if !self.endpoint.accepting_graphs.load(Acquire) => {
                Some(BusCaptureFault::OutputClosed)
            }
            2 => Some(BusCaptureFault::GraphChanged),
            3 => Some(BusCaptureFault::RenderFailed),
            4 => Some(BusCaptureFault::Overflow),
            5 => Some(BusCaptureFault::SourceUnavailable),
            6 => Some(BusCaptureFault::OutputClosed),
            _ => None,
        }
    }
}

impl Drop for BusCapture {
    fn drop(&mut self) {
        self.seal();
    }
}

pub(super) struct Commands {
    pending: Producer<Writer>,
    retired: Consumer<Writer>,
    active: Option<Arc<Publication>>,
}

impl Commands {
    pub(super) fn start(
        &mut self,
        endpoint: &Arc<Shared>,
        stamp: GraphStamp,
        node: NodeId,
        capacity: usize,
    ) -> Result<BusCapture, BusCaptureStartError> {
        self.reclaim();
        if !(1..=MAX_CAPTURE_FRAMES).contains(&capacity) {
            return Err(BusCaptureStartError::InvalidCapacity);
        }
        if self.active.as_ref().is_some_and(|active| active.open()) {
            return Err(BusCaptureStartError::Busy);
        }
        let slot = self
            .pending
            .write_chunk_uninit(1)
            .map_err(|_| BusCaptureStartError::Busy)?;
        let (producer, samples) = RingBuffer::new(capacity);
        let publication = Arc::new(Publication::default());
        self.active = Some(Arc::clone(&publication));
        slot.fill_from_iter([Writer {
            stamp,
            node,
            producer,
            publication: Arc::clone(&publication),
        }]);
        Ok(BusCapture {
            samples,
            publication,
            endpoint: Arc::clone(endpoint),
            consumed: 0,
            dropped: 0,
        })
    }

    pub(super) fn reclaim(&mut self) {
        while self.retired.pop().is_ok() {}
    }

    pub(super) fn close(&self) {
        if let Some(active) = &self.active {
            active.seal((BusCaptureFault::OutputClosed as u64) << STATUS_SHIFT);
        }
    }
}

pub(super) struct Audio {
    pending: Consumer<Writer>,
    retired: Producer<Writer>,
    active: Option<Writer>,
}

impl Audio {
    pub(super) fn refresh(&mut self, stamp: GraphStamp) {
        for _ in 0..QUEUE_CAPACITY {
            if self.active.is_none() {
                self.active = self.pending.pop().ok();
            }
            let Some(active) = &self.active else { return };
            if active.stamp < stamp {
                active.publication.fail(BusCaptureFault::GraphChanged);
            }
            if active.publication.open() || self.retired.slots() <= 1 {
                return;
            }
            self.retired
                .write_chunk_uninit(1)
                .expect("reserved bus retirement slot")
                .fill_from_iter(self.active.take());
        }
    }

    pub(super) fn writer(&mut self, stamp: GraphStamp) -> Option<&mut Writer> {
        self.active
            .as_mut()
            .filter(|writer| writer.stamp == stamp && writer.publication.open())
    }

    pub(super) fn fail(&self, fault: BusCaptureFault) {
        if let Some(active) = &self.active {
            active.publication.fail(fault);
        }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.fail(BusCaptureFault::OutputClosed);
        self.retired
            .write_chunk_uninit(1)
            .expect("reserved bus teardown slot")
            .fill_from_iter(self.active.take());
    }
}

pub(super) fn connect() -> (Commands, Audio) {
    let (send, pending) = RingBuffer::new(QUEUE_CAPACITY);
    let (retired, receive) = RingBuffer::new(QUEUE_CAPACITY + 1);
    (
        Commands {
            pending: send,
            retired: receive,
            active: None,
        },
        Audio {
            pending,
            retired,
            active: None,
        },
    )
}

pub(super) struct Writer {
    stamp: GraphStamp,
    node: NodeId,
    producer: Producer<Sample>,
    publication: Arc<Publication>,
}

impl Writer {
    pub(super) fn render(
        &mut self,
        renderer: &mut Renderer,
        frames: &mut [Frame],
        cue: Option<&mut [Frame]>,
        emit: impl SessionObserver,
    ) -> bool {
        let source = self.node;
        let start = self.publication.load() & FRAMES_MASK;
        let mut received = 0;
        let mut written = 0;
        let result = renderer.process_device_observed(
            frames,
            cue,
            |node, _, samples| {
                if node == source && source != NodeId::Master {
                    if written == received {
                        written += self.stage(start + received as u64, samples);
                    }
                    received += samples.len();
                }
            },
            emit,
        );
        if result.is_err() {
            self.publication.fail(BusCaptureFault::RenderFailed);
            return false;
        }
        if source == NodeId::Master {
            received = frames.len();
            self.stage(start, frames);
        }
        if received != frames.len() {
            self.publication.fail(BusCaptureFault::SourceUnavailable);
        } else {
            self.publication.publish(received, 0);
        }
        true
    }

    fn stage(&mut self, start: u64, samples: &[Frame]) -> usize {
        let count = samples.len().min(self.producer.slots());
        if count != 0 {
            self.producer
                .write_chunk_uninit(count)
                .expect("available bus sample slots")
                .fill_from_iter(samples[..count].iter().enumerate().map(|(offset, frame)| {
                    Sample {
                        index: start + offset as u64,
                        pcm: frame.map(|sample| if sample.is_finite() { sample } else { 0.0 }),
                    }
                }));
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_project::ProjectDocument;

    #[test]
    fn recording_bus_reads_a_published_gap_without_consuming_staged_pcm() {
        let stamp = GraphStamp {
            generation: 1,
            revision: 0,
        };
        let (control, _endpoint) = crate::connect(
            Renderer::prepare(&ProjectDocument::new(), 48_000).unwrap(),
            stamp,
        );
        let (mut commands, mut audio) = connect();
        let mut capture = commands
            .start(&control.shared, stamp, NodeId::Master, 1)
            .unwrap();
        audio.refresh(stamp);
        let writer = audio.writer(stamp).unwrap();

        writer.stage(0, &[[0.25; 2]]);
        writer.publication.publish(2, 0);
        let mut pcm = [[1.0; 2]; 1];
        assert_eq!(capture.read(&mut pcm), 1);
        assert_eq!(pcm, [[0.25; 2]]);

        writer.stage(2, &[[0.5; 2]]);
        assert_eq!(capture.read(&mut pcm), 1);
        assert_eq!(pcm, [[0.0; 2]]);
        assert_eq!(capture.dropped_frames(), 1);
        assert_eq!(capture.read(&mut pcm), 0);

        writer.publication.publish(1, 0);
        assert_eq!(capture.read(&mut pcm), 1);
        assert_eq!(pcm, [[0.5; 2]]);
        assert_eq!(capture.dropped_frames(), 1);
    }

    #[test]
    fn recording_bus_failed_render_and_seal_leave_only_published_frames() {
        let stamp = GraphStamp {
            generation: 1,
            revision: 0,
        };
        let mut rejected = [[0.0; 2]; 1];
        let mut renderer = Renderer::prepare(&ProjectDocument::new(), 48_000).unwrap();
        let (control, _endpoint) = crate::connect(
            Renderer::prepare(&ProjectDocument::new(), 48_000).unwrap(),
            stamp,
        );
        let (mut commands, mut audio) = connect();

        let mut capture = commands
            .start(&control.shared, stamp, NodeId::Master, 8)
            .unwrap();
        audio.refresh(stamp);
        let writer = audio.writer(stamp).unwrap();
        writer.stage(0, &[[0.25, -0.25]]);
        writer.publication.publish(1, 0);
        assert!(!writer.render(&mut renderer, &mut rejected, Some(&mut []), |_| {}));
        assert_eq!(capture.fault(), Some(BusCaptureFault::RenderFailed));
        assert_eq!(capture.available_frames(), 1);
        assert_eq!(capture.read(&mut rejected), 1);
        assert_eq!(rejected, [[0.25, -0.25]]);

        let mut capture = commands
            .start(&control.shared, stamp, NodeId::Master, 8)
            .unwrap();
        audio.refresh(stamp);
        let writer = audio.writer(stamp).unwrap();
        writer.stage(0, &[[0.5; 2]]);
        writer.publication.publish(1, 0);
        writer.stage(1, &[[0.75; 2]]);
        capture.seal();
        writer.publication.publish(1, 0);
        assert_eq!(capture.fault(), None);
        assert_eq!(capture.available_frames(), 1);
        assert_eq!(capture.read(&mut rejected), 1);
        assert_eq!(rejected, [[0.5; 2]]);
        assert_eq!(capture.read(&mut rejected), 0);
    }
}
