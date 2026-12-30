// SPDX-License-Identifier: AGPL-3.0-only

use std::any::Any;
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};

use ndms_engine::TrackMap;
use rtrb::{Consumer, Producer, RingBuffer};

use crate::{GraphStamp, Mailbox, SessionRequestId};

const CAPACITY: usize = 4;
/// The tempo that a count-in starts with, and those that replace it.
const TEMPOS: usize = 256;

/// Render into zeroed Main and optional Cue slices on the audio callback thread.
/// The mixer must avoid blocking, allocation, and deallocation.
pub type CountInMixer = dyn FnMut(&mut [[f32; 2]], Option<&mut [[f32; 2]]>) + Send;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CountInError {
    #[error("the count-in queue is full")]
    Full,
    #[error("the audio endpoint is closed")]
    Closed,
    #[error("the recording graph changed")]
    Stale,
    #[error("no more Session request IDs")]
    IdExhausted,
}

/// The speed of a count-in from one of its frames on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CountInTempo {
    /// Frames since the first count-in sample.
    pub from: u64,
    /// What was left there, in frames of the tempo that the count-in started with.
    pub left: f64,
    /// The speed relative to that tempo.
    pub speed: f64,
}

struct Tempo {
    from: AtomicU64,
    left: AtomicU64,
    speed: AtomicU64,
}

struct Tempos {
    /// Only the audio callback appends. An entry never changes once `len` covers it.
    entries: Box<[Tempo]>,
    len: AtomicUsize,
    started: AtomicBool,
}

/// The clock of one count-in, shared by the output, the inputs and the readout. It keeps the beats
/// that are left when the tempo changes, as Nota does (RenderSessionAndMonitor.cpp 636-664 at
/// ea4778c2).
#[derive(Clone)]
pub struct CountInClock(Arc<Tempos>);

impl From<u64> for CountInClock {
    fn from(frames: u64) -> Self {
        Self::new(frames)
    }
}

impl CountInClock {
    /// How often one count-in can change its tempo.
    pub const CHANGES: usize = TEMPOS - 1;

    pub fn new(frames: u64) -> Self {
        let entries = std::iter::repeat_with(|| Tempo {
            from: AtomicU64::new(0),
            left: AtomicU64::new(0),
            speed: AtomicU64::new(1.0_f64.to_bits()),
        });
        let tempos = Tempos {
            entries: entries.take(TEMPOS).collect(),
            len: AtomicUsize::new(1),
            started: AtomicBool::new(false),
        };
        tempos.entries[0]
            .left
            .store((frames as f64).to_bits(), Relaxed);
        Self(Arc::new(tempos))
    }

    /// Whether the callback has picked the count-in up. Its tempo cannot change before.
    pub fn started(&self) -> bool {
        self.0.started.load(Acquire)
    }

    /// The tempo changes so far.
    pub fn changes(&self) -> usize {
        self.0.len.load(Acquire) - 1
    }

    pub fn change(&self, index: usize) -> Option<CountInTempo> {
        (index < self.changes()).then(|| self.tempo(index + 1))
    }

    /// The frames from the first count-in sample to the first sample after it.
    pub fn frames(&self) -> u64 {
        let CountInTempo { from, left, speed } = self.current();
        from + (left / speed).round() as u64
    }

    /// What was left at `frame`, in frames of the tempo that the count-in started with.
    pub fn left_at(&self, frame: u64) -> f64 {
        let CountInTempo { from, left, speed } = (0..self.0.len.load(Acquire))
            .rev()
            .map(|index| self.tempo(index))
            .find(|tempo| tempo.from <= frame)
            .expect("a count-in starts at frame 0");
        (left - (frame - from) as f64 * speed).max(0.0)
    }

    pub fn current(&self) -> CountInTempo {
        self.tempo(self.0.len.load(Acquire) - 1)
    }

    fn tempo(&self, index: usize) -> CountInTempo {
        let entry = &self.0.entries[index];
        CountInTempo {
            from: entry.from.load(Relaxed),
            left: f64::from_bits(entry.left.load(Relaxed)),
            speed: f64::from_bits(entry.speed.load(Relaxed)),
        }
    }

    /// Multiply the speed from `frame` on. `ended` leaves nothing of the count-in.
    fn change_speed(&self, frame: u64, ratio: f64, ended: bool) {
        let len = self.0.len.load(Relaxed);
        let Some(entry) = self.0.entries.get(len) else {
            return;
        };
        let left = if ended { 0.0 } else { self.left_at(frame) };
        let speed = self.current().speed * ratio;
        entry.from.store(frame, Relaxed);
        entry.left.store(left.to_bits(), Relaxed);
        entry.speed.store(speed.to_bits(), Relaxed);
        self.0.len.store(len + 1, Release);
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Start {
    Arrangement {
        /// The Session pass that opens with the take, and the frame that the take was armed on.
        pass: Option<((GraphStamp, SessionRequestId), u64)>,
        /// Whether the playhead was before the loop end at any tempo of the count-in. It then
        /// wraps there, even if it starts past it.
        loops: bool,
    },
    Slot(usize, usize),
}

#[derive(Clone, Copy)]
pub(crate) struct Boundary {
    pub(crate) stamp: GraphStamp,
    pub(crate) frame: u64,
    pub(crate) start: Start,
}

struct Request {
    version: u64,
    clock: CountInClock,
    mixer: Box<CountInMixer>,
    boundary: Option<Boundary>,
    prefix_done: bool,
}

pub(crate) struct Control {
    pending: Producer<Request>,
    retired: Consumer<Request>,
    outstanding: usize,
    progress: Arc<Mailbox<2>>,
    cached_progress: Cell<[u64; 2]>,
    /// The clock of the newest request, and the tempo graphs published for it.
    clock: Option<(CountInClock, usize)>,
}

pub(crate) struct Audio {
    pending: Consumer<Request>,
    /// Requests whose transport intent is not visible yet, oldest first and without gaps.
    waiting: [Option<Request>; CAPACITY],
    retired: Producer<Request>,
    active: Option<Request>,
    version: u64,
    elapsed: u64,
    remaining: u64,
    pub(crate) rejected: bool,
    progress: Arc<Mailbox<2>>,
    published_progress: [u64; 2],
}

pub(crate) fn connect() -> (Control, Audio) {
    let (pending_out, pending_in) = RingBuffer::new(CAPACITY);
    let (retired_out, retired_in) = RingBuffer::new(CAPACITY);
    let progress = Arc::new(Mailbox::new([0, 0]));
    (
        Control {
            pending: pending_out,
            retired: retired_in,
            outstanding: 0,
            progress: Arc::clone(&progress),
            cached_progress: Cell::new([0, 0]),
            clock: None,
        },
        Audio {
            pending: pending_in,
            waiting: [const { None }; CAPACITY],
            retired: retired_out,
            active: None,
            version: 0,
            elapsed: 0,
            remaining: 0,
            rejected: false,
            progress,
            published_progress: [0, 0],
        },
    )
}

impl Control {
    pub(crate) fn request(
        &mut self,
        version: u64,
        clock: CountInClock,
        mixer: Box<CountInMixer>,
        boundary: Option<Boundary>,
    ) -> Result<(), CountInError> {
        self.reclaim();
        if self.outstanding == CAPACITY {
            return Err(CountInError::Full);
        }
        self.clock = Some((clock.clone(), 0));
        self.pending
            .write_chunk_uninit(1)
            .expect("reserved count-in request slot")
            .fill_from_iter([Request {
                version,
                clock,
                mixer,
                boundary,
                prefix_done: false,
            }]);
        self.outstanding += 1;
        Ok(())
    }

    fn progress(&self) -> [u64; 2] {
        if let Some(progress) = self.progress.read() {
            self.cached_progress.set(progress);
        }
        self.cached_progress.get()
    }

    pub(crate) fn pending(&self, version: u64) -> bool {
        let [reported_version, remaining] = self.progress();
        reported_version != version || remaining != 0
    }

    /// Claim room for one more tempo of the running count-in.
    pub(crate) fn admit_tempo(&mut self) -> bool {
        let Some((clock, tempos)) = &mut self.clock else {
            return false;
        };
        let admitted = clock.started() && *tempos < CountInClock::CHANGES;
        *tempos += usize::from(admitted);
        admitted
    }

    pub(crate) fn remaining(&self, version: u64, frames: u64) -> u64 {
        let [reported_version, remaining] = self.progress();
        if reported_version == version {
            remaining
        } else {
            frames
        }
    }

    pub(crate) fn reclaim(&mut self) {
        while self.retired.pop().is_ok() {
            self.outstanding -= 1;
        }
    }
}

impl Audio {
    /// Whether sync keeps the running state.
    pub(crate) fn is_synced(&self, version: u64) -> bool {
        self.version == version
    }

    pub(crate) fn sync(&mut self, version: u64, enabled: bool) {
        if self.version != version || !enabled {
            self.cancel();
            self.rejected = false;
        }
        self.version = version;
        self.receive();
        // A request can reach the queue before its matching transport intent is visible.
        while let Some(request) =
            self.next_waiting(|r| version.wrapping_sub(r.version) < CAPACITY as u64)
        {
            if request.version == version && enabled {
                self.cancel();
                self.elapsed = 0;
                self.remaining = request.clock.frames();
                self.active = Some(request);
            } else {
                self.retire(request);
            }
        }
    }

    fn receive(&mut self) {
        // Control never has more than `CAPACITY` requests outstanding.
        for slot in self.waiting.iter_mut().filter(|slot| slot.is_none()) {
            *slot = self.pending.pop().ok();
        }
    }

    fn next_waiting(&mut self, ready: impl FnOnce(&Request) -> bool) -> Option<Request> {
        let request = self.waiting[0].take_if(|request| ready(request))?;
        self.waiting.rotate_left(1);
        Some(request)
    }

    /// Continue the count-in of a running take on the graph that replaces its own.
    pub(crate) fn carry(&mut self, from: GraphStamp, to: GraphStamp, tracks: &TrackMap) {
        self.receive();
        for request in self
            .active
            .iter_mut()
            .chain(self.waiting.iter_mut().flatten())
        {
            let Some(boundary) = (request.boundary.as_mut()).filter(|b| b.stamp == from) else {
                continue;
            };
            if let Start::Slot(track, _) = &mut boundary.start {
                let Some(next) = tracks.next(*track) else {
                    continue;
                };
                *track = next;
            }
            boundary.stamp = to;
        }
    }

    pub(crate) fn prefix_len(&self, frames: usize) -> usize {
        self.remaining.min(frames as u64) as usize
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub(crate) fn boundary(&self) -> Option<Boundary> {
        self.active.as_ref()?.boundary
    }

    /// Keep the beats that are left, and the start of the take, on a graph with another tempo.
    /// The take goes on counting from the frame that it was armed on.
    /// `loop_armed` tells whether the old graph would have wrapped at its loop end.
    /// A take whose track is gone stays on the old graph, and does not start.
    pub(crate) fn carry_tempo(
        &mut self,
        ratio: f64,
        (from, to): (GraphStamp, GraphStamp),
        frame: u64,
        loop_armed: bool,
    ) {
        let Some(request) = &mut self.active else {
            return;
        };
        let ended = self.remaining == 0;
        request.clock.change_speed(self.elapsed, ratio, ended);
        self.remaining = request.clock.frames().saturating_sub(self.elapsed);
        if let Some(boundary) = request.boundary.as_mut().filter(|b| b.stamp == from) {
            (boundary.stamp, boundary.frame) = (to, frame);
            if let Start::Arrangement { loops, .. } = &mut boundary.start {
                *loops |= loop_armed;
            }
        }
    }

    pub(crate) fn reject(&mut self) {
        self.cancel();
        self.rejected = true;
    }

    pub(crate) fn render(
        &mut self,
        main: &mut [[f32; 2]],
        mut cue: Option<&mut [[f32; 2]]>,
        has_tail: bool,
    ) -> Result<(), Box<dyn Any + Send>> {
        main.fill([0.0; 2]);
        if let Some(cue) = &mut cue {
            cue.fill([0.0; 2]);
        }
        let active = self.active.as_mut().expect("rendering an active count-in");
        if active.prefix_done {
            self.cancel();
            return Ok(());
        }
        let frames = main.len() as u64;
        let rendered = catch_unwind(AssertUnwindSafe(|| (active.mixer)(main, cue)));
        active.clock.0.started.store(true, Release);
        self.elapsed += frames;
        self.remaining -= frames;
        if rendered.is_err() {
            self.cancel();
        } else if self.remaining == 0 {
            // A block ending exactly at the punch leaves the pass for the next nonempty block.
            if !has_tail
                && matches!(
                    active.boundary.map(|b| b.start),
                    Some(Start::Arrangement { pass: Some(_), .. })
                )
            {
                active.prefix_done = true;
            } else {
                self.cancel();
            }
        }
        rendered
    }

    pub(crate) fn cancel(&mut self) {
        self.remaining = 0;
        if let Some(request) = self.active.take() {
            self.retire(request);
        }
    }

    pub(crate) fn close(&mut self) {
        self.cancel();
        self.receive();
        while let Some(request) = self.next_waiting(|_| true) {
            self.retire(request);
        }
    }

    fn retire(&mut self, request: Request) {
        // Control budgets one return slot per mixer, including pending and active mixers.
        self.retired
            .write_chunk_uninit(1)
            .expect("reserved count-in retirement slot")
            .fill_from_iter([request]);
    }

    pub(crate) fn report(&mut self) {
        if self.active.is_some() && self.remaining == 0 {
            return;
        }
        let progress = [self.version, self.remaining];
        if progress != self.published_progress {
            self.progress.write(progress);
            self.published_progress = progress;
        }
    }
}
