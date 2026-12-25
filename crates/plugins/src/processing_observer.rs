// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use crate::ProcessingStatus;

#[derive(Clone)]
pub struct ProcessingObserver {
    shared: Arc<Shared>,
}

struct Shared {
    hold: AtomicBool,
    status: AtomicU64,
}

impl ProcessingObserver {
    pub(super) fn new(status: ProcessingStatus) -> Self {
        let observer = Self {
            shared: Arc::new(Shared {
                hold: AtomicBool::new(status.held_by_editor),
                status: AtomicU64::new(0),
            }),
        };
        observer.publish(status);
        observer
    }

    /// Apply the editor hold before the next synchronous render block.
    pub fn set_editor_held(&self, held: bool) {
        self.shared.hold.store(held, Ordering::Release);
    }

    pub fn status(&self) -> ProcessingStatus {
        let packed = self.shared.status.load(Ordering::Acquire);
        ProcessingStatus {
            automatic: packed & 1 != 0,
            held_by_editor: packed & 2 != 0,
            idle: packed & 4 != 0,
            native_blocks: packed >> 3,
        }
    }

    pub(super) fn requested_hold(&self) -> bool {
        self.shared.hold.load(Ordering::Acquire)
    }

    pub(super) fn publish(&self, status: ProcessingStatus) {
        let count = status.native_blocks.min(u64::MAX >> 3);
        let flags = u64::from(status.automatic)
            | u64::from(status.held_by_editor) << 1
            | u64::from(status.idle) << 2;
        self.shared
            .status
            .store(count << 3 | flags, Ordering::Release);
    }
}
