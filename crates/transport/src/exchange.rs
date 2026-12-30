// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{
    Mutex, PoisonError,
    atomic::{AtomicU8, Ordering},
};

/// Set on the shared index while its snapshot has not been read.
const FRESH: u8 = 4;

/// Hands the newest complete snapshot from one writer to its readers.
///
/// The writer, the readers and `shared` each own one of the three snapshots. An exchange of
/// indices hands over a complete one, so neither side waits for the other to finish copying.
/// A snapshot is made of atomics, which the owner of its index stores and loads relaxed.
pub struct Exchange<T> {
    snapshots: [T; 3],
    writing: AtomicU8,
    shared: AtomicU8,
    /// Serializes the readers. The writer never takes this lock.
    reading: Mutex<u8>,
}

impl<T> Exchange<T> {
    pub const fn new(snapshots: [T; 3]) -> Self {
        Self {
            snapshots,
            writing: AtomicU8::new(0),
            shared: AtomicU8::new(1),
            reading: Mutex::new(2),
        }
    }

    /// Fills a snapshot that no reader has and makes it the newest. It can hold older values, so
    /// `fill` stores all that a reader looks at. One thread publishes at a time.
    pub fn publish(&self, fill: impl FnOnce(&T)) {
        let writing = self.writing.load(Ordering::Relaxed);
        fill(&self.snapshots[usize::from(writing)]);
        let returned = self.shared.swap(writing | FRESH, Ordering::AcqRel);
        self.writing.store(returned & !FRESH, Ordering::Relaxed);
    }

    /// Reads the newest complete snapshot, even while the writer fills the next one.
    pub fn read<R>(&self, read: impl FnOnce(&T) -> R) -> R {
        let mut reading = self.reading.lock().unwrap_or_else(PoisonError::into_inner);
        if self.shared.load(Ordering::Relaxed) & FRESH != 0 {
            *reading = self.shared.swap(*reading, Ordering::AcqRel) & !FRESH;
        }
        read(&self.snapshots[usize::from(*reading)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU32};

    #[test]
    fn every_read_is_whole_and_never_older_than_the_last_one() {
        type Block = [AtomicU32; 64];
        let block = || std::array::from_fn(|_| AtomicU32::new(0));
        let exchange: Exchange<Block> = Exchange::new([block(), block(), block()]);
        let done = AtomicBool::new(false);
        let read = || {
            exchange.read(|block| {
                let first = block[0].load(Ordering::Relaxed);
                let whole = block.iter().all(|v| v.load(Ordering::Relaxed) == first);
                (first, whole)
            })
        };
        let last = std::thread::scope(|threads| {
            let writer = threads.spawn(|| {
                let mut value = 0;
                while !done.load(Ordering::Relaxed) {
                    value += 1;
                    exchange.publish(|block| {
                        block.iter().for_each(|v| v.store(value, Ordering::Relaxed));
                    });
                }
                value
            });
            let mut newest = 0;
            let failure = (0..20_000).find_map(|_| {
                let (value, whole) = read();
                let good = whole && value >= newest;
                newest = value;
                (!good).then_some((value, whole))
            });
            done.store(true, Ordering::Relaxed);
            let last = writer.join().unwrap();
            assert_eq!(failure, None);
            last
        });
        assert_eq!(read(), (last, true));
        assert_eq!(read(), (last, true), "the last value stays");
    }
}
