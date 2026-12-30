// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{
    Arc,
    atomic::{
        AtomicU64,
        Ordering::{AcqRel, Acquire, Release},
    },
};

use ndms_engine::{NodeId, Renderer, SessionObserver, TrackMap};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::{GraphStamp, SessionRequestId, Shared};

const QUEUE_CAPACITY: usize = 4;
const MAX_CAPTURE_FRAMES: usize = 1_048_576;
const STATUS_SHIFT: u32 = 60;
const FRAMES_MASK: u64 = (1 << STATUS_SHIFT) - 1;
const SEALED: u64 = 1 << STATUS_SHIFT;

type Frame = [f32; 2];

const SILENCE: [Frame; 256] = [[0.0; 2]; 256];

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
    #[error("the Session recording identifier space is exhausted")]
    IdExhausted,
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
struct Publication {
    state: AtomicU64,
    // One more than the frames committed before the source was deleted, or zero while it exists.
    source_end: AtomicU64,
}

impl Publication {
    fn load(&self) -> u64 {
        self.state.load(Acquire)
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
            let _ = self.state.compare_exchange(current, next, AcqRel, Acquire);
        }
    }

    fn fail(&self, fault: BusCaptureFault) {
        self.publish(0, (fault as u64) << STATUS_SHIFT);
    }

    fn seal(&self, status: u64) {
        let _ = self.state.fetch_update(AcqRel, Acquire, |current| {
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

    /// Committed frames after the source track was deleted. They read as silence.
    pub fn silent_frames(&self) -> u64 {
        match self.publication.source_end.load(Acquire) {
            0 => 0,
            end => (self.publication.load() & FRAMES_MASK) + 1 - end,
        }
    }

    /// Number of dropped frames read as silence in this capture.
    pub fn dropped_frames(&self) -> u64 {
        self.dropped
    }

    /// Skip any leading dropped frames, then copy the next contiguous run of present frames.
    /// Returns `(dropped, present)`. Both are 0 when no published frames remain.
    pub fn read_run(&mut self, dst: &mut [Frame]) -> (usize, usize) {
        let available = self.available_frames();
        if available == 0 {
            return (0, 0);
        }
        let end = self.consumed + available as u64;
        let slots = self.samples.slots().min(available);
        if slots == 0 {
            self.consumed = end;
            self.dropped += available as u64;
            return (available, 0);
        }
        let chunk = self.samples.read_chunk(slots).expect("available bus slots");
        let (first, second) = chunk.as_slices();
        let mut iter = first.iter().chain(second);
        let Some(head) = iter.next().filter(|sample| sample.index < end) else {
            chunk.commit(0);
            self.consumed = end;
            self.dropped += available as u64;
            return (available, 0);
        };
        let dropped = (head.index - self.consumed) as usize;
        let head_index = head.index;
        if dst.is_empty() {
            chunk.commit(0);
            self.consumed = head_index;
            self.dropped += dropped as u64;
            return (dropped, 0);
        }
        dst[0] = head.pcm;
        let mut copied = 1;
        let mut expected = head_index + 1;
        for sample in iter {
            if copied == dst.len() || sample.index >= end || sample.index != expected {
                break;
            }
            dst[copied] = sample.pcm;
            copied += 1;
            expected += 1;
        }
        chunk.commit(copied);
        self.consumed = expected;
        self.dropped += dropped as u64;
        (dropped, copied)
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
    pending: Producer<Request>,
    retired: Consumer<Request>,
    active: Option<Arc<Publication>>,
}

impl Commands {
    pub(super) fn has_active_capture(&self) -> bool {
        self.active.as_ref().is_some_and(|active| active.open())
    }

    pub(super) fn start(
        &mut self,
        endpoint: &Arc<Shared>,
        stamp: GraphStamp,
        source: Option<(NodeId, usize)>,
        rolling: Option<RollingStart>,
    ) -> Result<Option<BusCapture>, BusCaptureStartError> {
        self.reclaim();
        if source.is_some_and(|(_, capacity)| !(1..=MAX_CAPTURE_FRAMES).contains(&capacity)) {
            return Err(BusCaptureStartError::InvalidCapacity);
        }
        if self.has_active_capture() {
            return Err(BusCaptureStartError::Busy);
        }
        let slot = self
            .pending
            .write_chunk_uninit(1)
            .map_err(|_| BusCaptureStartError::Busy)?;
        let (writer, capture) = source.map_or((None, None), |(node, capacity)| {
            let (producer, samples) = RingBuffer::new(capacity);
            let publication = Arc::new(Publication::default());
            self.active = Some(Arc::clone(&publication));
            (
                Some(Writer {
                    node,
                    producer,
                    publication: Arc::clone(&publication),
                }),
                Some(BusCapture {
                    samples,
                    publication,
                    endpoint: Arc::clone(endpoint),
                    consumed: 0,
                    dropped: 0,
                }),
            )
        });
        slot.fill_from_iter([Request {
            stamp,
            writer,
            rolling,
        }]);
        Ok(capture)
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
    pending: Consumer<Request>,
    retired: Producer<Request>,
    active: Option<Request>,
    began: bool,
}

pub(super) struct RollingStart {
    pub(super) session: Option<(GraphStamp, SessionRequestId)>,
    pub(super) seek_version: u64,
    pub(super) acknowledge: Box<dyn Fn(Option<u64>) -> bool + Send>,
    pub(super) state: RollingState,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RollingState {
    Pending,
    Ready,
    Started,
    Rejected,
}

struct Request {
    stamp: GraphStamp,
    writer: Option<Writer>,
    rolling: Option<RollingStart>,
}

impl Request {
    fn blocks_graph_attach(&self) -> bool {
        self.writer
            .as_ref()
            .is_some_and(|writer| writer.publication.open())
            || self.rolling.as_ref().is_some_and(|rolling| {
                matches!(rolling.state, RollingState::Pending | RollingState::Ready)
            })
    }

    fn fail(&mut self, fault: BusCaptureFault) {
        if let Some(rolling) = &mut self.rolling {
            if matches!(rolling.state, RollingState::Pending | RollingState::Ready) {
                (rolling.acknowledge)(None);
            }
            rolling.state = RollingState::Rejected;
        }
        if let Some(writer) = &self.writer {
            writer.publication.fail(fault);
        }
    }
}

impl Audio {
    pub(super) fn blocks_graph_attach(&mut self) -> bool {
        if self
            .active
            .as_ref()
            .is_some_and(Request::blocks_graph_attach)
        {
            return true;
        }
        // A sealed request can precede a new open take. Inspect the queue without consuming it.
        let count = self.pending.slots();
        let pending = self.pending.read_chunk(count).expect("single bus consumer");
        let (head, tail) = pending.as_slices();
        head.iter().chain(tail).any(Request::blocks_graph_attach)
    }

    fn retire(&mut self) -> bool {
        if self.retired.slots() <= 1 {
            return false;
        }
        self.retired
            .write_chunk_uninit(1)
            .expect("reserved bus retirement slot")
            .fill_from_iter(self.active.take());
        true
    }

    pub(super) fn refresh(&mut self, stamp: GraphStamp, intent: crate::Intent, playing: bool) {
        for _ in 0..QUEUE_CAPACITY {
            if self.active.is_none() {
                self.active = self.pending.pop().ok();
            }
            let Some(active) = &mut self.active else {
                return;
            };
            let valid = if let Some(rolling) = &mut active.rolling {
                // A seek and its take can arrive after this block read intent.
                if rolling.state == RollingState::Pending
                    && intent.keeps_take(active.stamp)
                    && intent.seek_version < rolling.seek_version
                {
                    return;
                }
                let valid = rolling.state != RollingState::Rejected
                    && stamp == active.stamp
                    // A running take ends with its graph, not with the publication of the next.
                    && (rolling.state == RollingState::Started
                        || intent.keeps_take(active.stamp))
                    && intent.seek_version == rolling.seek_version
                    && playing;
                if valid && rolling.state == RollingState::Pending {
                    rolling.state = RollingState::Ready;
                }
                valid
            } else {
                stamp <= active.stamp
            };
            if !valid {
                active.fail(BusCaptureFault::GraphChanged);
            }
            let open = valid
                && active.writer.as_ref().map_or_else(
                    || {
                        active
                            .rolling
                            .as_ref()
                            .is_some_and(|rolling| rolling.state == RollingState::Ready)
                    },
                    |writer| writer.publication.open(),
                );
            if open || !self.retire() {
                return;
            }
        }
    }

    /// Continue the running take on the graph that replaces its own, on the same source track.
    /// `source` finds that track again after it was deleted and restored.
    /// A take armed just before that graph was published may still be queued.
    pub(super) fn carry(
        &mut self,
        from: GraphStamp,
        to: GraphStamp,
        tracks: Option<&TrackMap>,
        source: Option<usize>,
    ) {
        for _ in 0..QUEUE_CAPACITY {
            if self.active.is_none() {
                self.active = self.pending.pop().ok();
            }
            let Some(active) = &mut self.active else {
                return;
            };
            let finished = match &active.writer {
                Some(writer) => !writer.publication.open(),
                None => active.rolling.as_ref().is_none_or(|rolling| {
                    matches!(
                        rolling.state,
                        RollingState::Started | RollingState::Rejected
                    )
                }),
            };
            if !finished || !self.retire() {
                break;
            }
        }
        let Some(active) = self.active.as_mut().filter(|active| active.stamp == from) else {
            return;
        };
        active.stamp = to;
        if let Some(tracks) = tracks
            && let Some(writer) = &mut active.writer
            && let NodeId::Track(track) = writer.node
        {
            let deleted = writer.publication.source_end.load(Acquire) != 0;
            let next = (!deleted).then(|| tracks.next(track)).flatten().or(source);
            if let Some(track) = next {
                writer.node = NodeId::Track(track);
                writer.publication.source_end.store(0, Release);
            } else if !deleted {
                let frames = writer.publication.load() & FRAMES_MASK;
                writer.publication.source_end.store(frames + 1, Release);
            }
        }
    }

    pub(super) fn writer(
        &mut self,
        stamp: GraphStamp,
        position: u64,
        faulted: bool,
        start_session: impl FnOnce((GraphStamp, SessionRequestId)),
    ) -> Option<&mut Writer> {
        let request = self
            .active
            .as_mut()
            .filter(|request| request.stamp == stamp)?;
        if let Some(rolling) = &mut request.rolling {
            if rolling.state == RollingState::Ready {
                if (rolling.acknowledge)((!faulted).then_some(position)) {
                    rolling.state = RollingState::Started;
                    self.began = true;
                    if let Some(pass) = rolling.session {
                        start_session(pass);
                    }
                } else {
                    rolling.state = RollingState::Rejected;
                    if let Some(writer) = &request.writer {
                        writer.publication.seal(SEALED);
                    }
                }
            }
            if rolling.state != RollingState::Started {
                return None;
            }
        }
        request
            .writer
            .as_mut()
            .filter(|writer| writer.publication.open())
    }

    /// Whether a rolling take has begun since the last call.
    pub(super) fn take_began(&mut self) -> bool {
        std::mem::take(&mut self.began)
    }

    pub(super) fn fail(&mut self, fault: BusCaptureFault) {
        if let Some(active) = &mut self.active {
            active.fail(fault);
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
            began: false,
        },
    )
}

pub(super) struct Writer {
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
        monitor: Option<&mut ndms_engine::MonitorSource<'_>>,
    ) -> bool {
        let source = (self.publication.source_end.load(Acquire) == 0).then_some(self.node);
        let start = self.publication.load() & FRAMES_MASK;
        let mut received = 0;
        let mut written = 0;
        renderer.set_device_recording_source(source);
        let result = renderer.process_device_with_track_monitor(
            frames,
            cue,
            |node, _, samples| {
                if source == Some(node) && node != NodeId::Master {
                    if written == received {
                        written += self.stage(start + received as u64, samples);
                    }
                    received += samples.len();
                }
            },
            emit,
            monitor,
        );
        renderer.set_device_recording_source(None);
        if result.is_err() {
            self.publication.fail(BusCaptureFault::RenderFailed);
            return false;
        }
        match source {
            Some(NodeId::Master) => {
                received = frames.len();
                self.stage(start, frames);
            }
            Some(_) => {}
            None => {
                for block in frames.chunks(SILENCE.len()) {
                    self.stage(start + received as u64, &SILENCE[..block.len()]);
                    received += block.len();
                }
            }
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
    fn only_open_queued_takes_block_a_graph_attach() {
        let stamp = GraphStamp {
            generation: 1,
            revision: 0,
        };
        let (control, _endpoint) = crate::connect(
            Renderer::prepare(&ProjectDocument::new(), 48_000).unwrap(),
            stamp,
        );
        let (mut commands, mut audio) = connect();
        let mut start = || {
            commands
                .start(&control.shared, stamp, Some((NodeId::Master, 1)), None)
                .unwrap()
                .unwrap()
        };
        drop(start());
        assert!(!audio.blocks_graph_attach());
        let capture = start();
        assert!(audio.blocks_graph_attach());
        audio.refresh(stamp, control.intent, true);
        assert!(audio.blocks_graph_attach());
        drop(capture);
        assert!(!audio.blocks_graph_attach());
    }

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
            .start(&control.shared, stamp, Some((NodeId::Master, 1)), None)
            .unwrap()
            .unwrap();
        audio.refresh(stamp, control.intent, true);
        let writer = audio.writer(stamp, 0, false, |_| unreachable!()).unwrap();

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
            .start(&control.shared, stamp, Some((NodeId::Master, 8)), None)
            .unwrap()
            .unwrap();
        audio.refresh(stamp, control.intent, true);
        let writer = audio.writer(stamp, 0, false, |_| unreachable!()).unwrap();
        writer.stage(0, &[[0.25, -0.25]]);
        writer.publication.publish(1, 0);
        assert!(!writer.render(&mut renderer, &mut rejected, Some(&mut []), |_| {}, None));
        assert_eq!(capture.fault(), Some(BusCaptureFault::RenderFailed));
        assert_eq!(capture.available_frames(), 1);
        assert_eq!(capture.read(&mut rejected), 1);
        assert_eq!(rejected, [[0.25, -0.25]]);

        let mut capture = commands
            .start(&control.shared, stamp, Some((NodeId::Master, 8)), None)
            .unwrap()
            .unwrap();
        audio.refresh(stamp, control.intent, true);
        let writer = audio.writer(stamp, 0, false, |_| unreachable!()).unwrap();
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

    #[test]
    fn read_run_reports_dropped_spans_separately_from_present_frames() {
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
            .start(&control.shared, stamp, Some((NodeId::Master, 4)), None)
            .unwrap()
            .unwrap();
        audio.refresh(stamp, control.intent, true);
        let writer = audio.writer(stamp, 0, false, |_| unreachable!()).unwrap();

        writer.stage(0, &[[0.25; 2]]);
        writer.stage(3, &[[0.5; 2], [0.75; 2]]);
        writer.publication.publish(6, 0);

        let mut pcm = [[0.0; 2]; 4];
        assert_eq!(capture.read_run(&mut pcm), (0, 1));
        assert_eq!(pcm[..1], [[0.25; 2]]);
        assert_eq!(capture.read_run(&mut pcm), (2, 2));
        assert_eq!(pcm[..2], [[0.5; 2], [0.75; 2]]);
        assert_eq!(capture.read_run(&mut pcm), (1, 0));
        assert_eq!(capture.read_run(&mut pcm), (0, 0));
        assert_eq!(capture.dropped_frames(), 3);
    }
}
