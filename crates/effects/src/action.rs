// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{
    Arc, Mutex,
    atomic::{
        AtomicI32, AtomicU32, AtomicUsize,
        Ordering::{Acquire, Relaxed, Release},
    },
};

const ACTION_CAPACITY: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeviceAction {
    pub id: u32,
    pub index: i32,
    pub value: f32,
}

#[derive(Default)]
struct Slot {
    id: AtomicU32,
    index: AtomicI32,
    value: AtomicU32,
}

struct Shared {
    next_write: AtomicUsize,
    next_read: AtomicUsize,
    writer: Mutex<()>,
    slots: [Slot; ACTION_CAPACITY],
    supported: fn(u32, i32) -> bool,
}

/// Which action IDs and indices a device takes.
pub(crate) type ActionFilter = fn(u32, i32) -> bool;

/// A control-thread sender for a specific prepared processor.
#[derive(Clone)]
pub struct ActionSender(Arc<Shared>);

impl ActionSender {
    /// Whether both senders reach the same prepared processor.
    pub fn same_queue(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Enqueues an action if the processor supports it and the queue has space.
    pub fn enqueue(&self, id: i32, index: i32, value: f32) -> bool {
        let Ok(id) = u32::try_from(id) else {
            return false;
        };
        let shared = &self.0;
        if !value.is_finite() || !(shared.supported)(id, index) {
            return false;
        }
        let Ok(_writer) = shared.writer.lock() else {
            return false;
        };
        let write = shared.next_write.load(Relaxed);
        let read = shared.next_read.load(Acquire);
        if write.wrapping_sub(read) >= ACTION_CAPACITY {
            return false;
        }
        let slot = &shared.slots[write % ACTION_CAPACITY];
        slot.id.store(id, Relaxed);
        slot.index.store(index, Relaxed);
        slot.value.store(value.to_bits(), Relaxed);
        shared.next_write.store(write.wrapping_add(1), Release);
        true
    }
}

/// Bounded action channel with a single DSP-side reader.
pub struct ActionQueue(ActionSender);

impl ActionQueue {
    pub fn new(supported: fn(u32, i32) -> bool) -> Self {
        Self(ActionSender(Arc::new(Shared {
            next_write: AtomicUsize::new(0),
            next_read: AtomicUsize::new(0),
            writer: Mutex::new(()),
            slots: std::array::from_fn(|_| Slot::default()),
            supported,
        })))
    }

    pub fn sender(&self) -> &ActionSender {
        &self.0
    }

    pub fn is_pending(&self) -> bool {
        let shared = &self.0.0;
        shared.next_read.load(Relaxed) != shared.next_write.load(Acquire)
    }

    /// Drains the published batch without taking the control thread's writer lock.
    pub fn drain(&mut self, mut receive: impl FnMut(DeviceAction)) {
        let shared = &self.0.0;
        let write = shared.next_write.load(Acquire);
        let mut read = shared.next_read.load(Relaxed);
        while read != write {
            let slot = &shared.slots[read % ACTION_CAPACITY];
            receive(DeviceAction {
                id: slot.id.load(Relaxed),
                index: slot.index.load(Relaxed),
                value: f32::from_bits(slot.value.load(Relaxed)),
            });
            read = read.wrapping_add(1);
        }
        shared.next_read.store(read, Release);
    }
}

pub(crate) fn effect_filter(effect: &str) -> Option<ActionFilter> {
    Some(match effect {
        "chorus" | "flanger" | "phaser" => |id, _| id <= 2,
        "utility" => |id, _| id == 1,
        "delay" | "reverb" | "auto-filter" | "auto-pan" | "beat-repeat" => |id, _| id <= 1,
        "shutter" => |id, index| matches!((id, index), (0, 0) | (1, 0..=2)),
        "auto-shift" => |id, index| id == 0 || (id == 1 && matches!(index, 1 | 2)),
        _ => return None,
    })
}

/// Actions for an effect inside a rack or a Rhythm voice, which graph commands cannot address.
pub(crate) fn nested_filter(effect: &str) -> Option<ActionFilter> {
    Some(match effect {
        "eq" | "vintage" | "crush" | "eq3" | "auto-gain" => |id, _| id == 0,
        "ceiling" => |id, _| id <= 1,
        "lens" => |id, _| id <= 2,
        "strata" => |id, layer| id <= 5 || (id <= 7 && (0..8).contains(&layer)),
        _ => return effect_filter(effect),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_fifo_rejects_invalid_actions_and_wraps() {
        let mut queue = ActionQueue::new(|id, index| id == 0 && index >= 0);
        let tx = queue.sender().clone();
        assert!(!tx.enqueue(-1, 0, 0.0));
        assert!(!tx.enqueue(9, 0, 0.0));
        assert!(!tx.enqueue(0, -1, 0.0));
        assert!(!tx.enqueue(0, 0, f32::NAN));
        for round in 0..4 {
            for index in 0..ACTION_CAPACITY {
                assert!(tx.enqueue(0, index as i32, round as f32));
            }
            assert!(queue.is_pending());
            assert!(!tx.enqueue(0, 0, 0.0));
            let mut actual = 0;
            queue.drain(|action| {
                assert_eq!(
                    action,
                    DeviceAction {
                        id: 0,
                        index: actual,
                        value: round as f32
                    }
                );
                actual += 1;
            });
            assert_eq!(actual, ACTION_CAPACITY as i32);
            assert!(!queue.is_pending());
        }
    }
}
