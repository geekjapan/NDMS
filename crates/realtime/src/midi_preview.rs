// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use ndms_engine::{MidiPreview, Renderer};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::GraphStamp;

const CAPACITY: usize = 3;

struct Request {
    version: u64,
    stamp: GraphStamp,
    schedule: MidiPreview,
}

#[derive(Default)]
struct Shared {
    wanted: AtomicU64,
    rejected: AtomicU64,
}

pub(super) struct Control {
    pending: Producer<Request>,
    retired: Consumer<Request>,
    outstanding: usize,
    version: u64,
    shared: Arc<Shared>,
}

pub(super) struct Audio {
    pending: Consumer<Request>,
    retired: Producer<Request>,
    original: Option<Request>,
    shared: Arc<Shared>,
}

pub(super) fn connect() -> (Control, Audio) {
    let (pending_out, pending_in) = RingBuffer::new(CAPACITY);
    let (retired_out, retired_in) = RingBuffer::new(CAPACITY);
    let shared = Arc::new(Shared::default());
    (
        Control {
            pending: pending_out,
            retired: retired_in,
            outstanding: 0,
            version: 0,
            shared: Arc::clone(&shared),
        },
        Audio {
            pending: pending_in,
            retired: retired_out,
            original: None,
            shared,
        },
    )
}

impl Control {
    pub(super) fn submit(&mut self, stamp: GraphStamp, schedule: MidiPreview) -> bool {
        self.reclaim();
        if self.outstanding == CAPACITY {
            return false;
        }
        self.version = (self.version.wrapping_add(1)) | 1;
        self.pending
            .push(Request {
                version: self.version,
                stamp,
                schedule,
            })
            .expect("an outstanding request reserves both queue slots");
        self.outstanding += 1;
        self.shared.wanted.store(self.version, Ordering::Release);
        true
    }

    pub(super) fn cancel(&mut self) {
        self.version = self.version.wrapping_add(self.version & 1);
        self.shared.wanted.store(self.version, Ordering::Release);
    }

    pub(super) fn wanted(&self) -> bool {
        self.version & 1 == 1
    }

    pub(super) fn rejected(&self) -> bool {
        let wanted = self.shared.wanted.load(Ordering::Acquire);
        wanted & 1 == 1 && self.shared.rejected.load(Ordering::Acquire) == wanted
    }

    pub(super) fn reclaim(&mut self) {
        while self.retired.pop().is_ok() {
            self.outstanding -= 1;
        }
    }
}

impl Audio {
    pub(super) fn original_schedule(&self) -> Option<&MidiPreview> {
        self.original.as_ref().map(|original| &original.schedule)
    }

    pub(super) fn restore(&mut self, renderer: &mut Renderer) {
        if let Some(original) = &mut self.original {
            assert!(renderer.swap_midi_preview(&mut original.schedule));
            let original = self.original.take().expect("active preview");
            self.retire(original);
        }
    }

    /// Whether sync has something to install or restore.
    pub(super) fn has_change(&self, available: bool) -> bool {
        self.pending.slots() > 0
            || self.original.is_some()
                && (!available || self.shared.wanted.load(Ordering::Acquire) & 1 == 0)
    }

    pub(super) fn sync(&mut self, stamp: GraphStamp, renderer: &mut Renderer, available: bool) {
        let count = self.pending.slots();
        let wanted = self.shared.wanted.load(Ordering::Acquire);
        if !available || wanted & 1 == 0 {
            if !available && let Some(original) = &self.original {
                self.shared
                    .rejected
                    .store(original.version, Ordering::Release);
            }
            self.restore(renderer);
        }
        for _ in 0..count {
            let candidate = self.pending.peek().expect("counted preview request");
            // The producer publishes the version after pushing into the queue.
            if candidate.version > wanted {
                break;
            }
            let candidate = self.pending.pop().expect("counted preview request");
            if candidate.stamp == stamp && candidate.version == wanted {
                if available {
                    self.install(candidate, renderer);
                } else {
                    self.reject(candidate);
                }
            } else {
                self.retire(candidate);
            }
        }
    }

    fn install(&mut self, mut candidate: Request, renderer: &mut Renderer) {
        if self
            .original
            .as_ref()
            .is_some_and(|original| !candidate.schedule.replaces(&original.schedule))
        {
            self.restore(renderer);
        }
        if renderer.swap_midi_preview(&mut candidate.schedule) {
            if let Some(original) = &mut self.original {
                original.version = candidate.version;
            } else {
                self.original = Some(candidate);
                return;
            }
        } else {
            self.restore(renderer);
            self.reject(candidate);
            return;
        }
        self.retire(candidate);
    }

    fn reject(&mut self, request: Request) {
        self.shared
            .rejected
            .store(request.version, Ordering::Release);
        self.retire(request);
    }

    fn retire(&mut self, request: Request) {
        self.retired
            .push(request)
            .expect("an outstanding request reserves its retirement slot");
    }
}
