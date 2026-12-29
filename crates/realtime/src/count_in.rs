// SPDX-License-Identifier: AGPL-3.0-only

use std::any::Any;
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use ndms_engine::TrackMap;
use rtrb::{Consumer, Producer, RingBuffer};

use crate::{GraphStamp, Mailbox, SessionRequestId};

const CAPACITY: usize = 4;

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

#[derive(Clone, Copy)]
pub(crate) enum Start {
    Arrangement(Option<(GraphStamp, SessionRequestId)>),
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
}

pub(crate) struct Audio {
    pending: Consumer<Request>,
    /// Requests whose transport intent is not visible yet, oldest first and without gaps.
    waiting: [Option<Request>; CAPACITY],
    retired: Producer<Request>,
    active: Option<Request>,
    version: u64,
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
        },
        Audio {
            pending: pending_in,
            waiting: [const { None }; CAPACITY],
            retired: retired_out,
            active: None,
            version: 0,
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
        mixer: Box<CountInMixer>,
        boundary: Option<Boundary>,
    ) -> Result<(), CountInError> {
        self.reclaim();
        if self.outstanding == CAPACITY {
            return Err(CountInError::Full);
        }
        self.pending
            .write_chunk_uninit(1)
            .expect("reserved count-in request slot")
            .fill_from_iter([Request {
                version,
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
    pub(crate) fn sync(&mut self, version: u64, frames: u64, enabled: bool) {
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
                self.remaining = frames;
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
        self.remaining -= frames;
        if rendered.is_err() {
            self.cancel();
        } else if self.remaining == 0 {
            // A block ending exactly at the punch leaves the pass for the next nonempty block.
            if !has_tail
                && matches!(
                    active.boundary.map(|b| b.start),
                    Some(Start::Arrangement(Some(_)))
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
