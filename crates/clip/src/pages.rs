// SPDX-License-Identifier: AGPL-3.0-only
// Page windows and readonly playback cache behavior adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU64, Ordering, fence},
};

pub const PAGE_FRAMES: usize = 8192;
pub(crate) const CACHE_PAGES: usize = 8;
const WAYS: usize = 4;
const SYNCHRONOUS: u64 = 1 << 63;
const REVERSE: u64 = 1 << 62;
const INDEX_BITS: u64 = (1 << 30) - 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PageWindow {
    pub first: usize,
    pub last: usize,
    pub reverse: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PageRequest {
    pub window: PageWindow,
    pub synchronous: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PageStats {
    pub cache_bytes: u64,
    pub pages_served_async: u64,
    pub pages_served_sync: u64,
    pub rt_underruns: u64,
}

/// Cloneable readback that does not retain decoded pages.
#[derive(Clone, Debug)]
pub struct PageObserver(Arc<PageCounters>);

#[derive(Debug)]
struct PageCounters {
    cache_bytes: AtomicU64,
    sync_fills: AtomicU64,
    async_fills: AtomicU64,
    misses: AtomicU64,
}

impl PageObserver {
    pub fn stats(&self) -> PageStats {
        PageStats {
            cache_bytes: self.0.cache_bytes.load(Ordering::Relaxed),
            pages_served_async: self.0.async_fills.load(Ordering::Relaxed),
            pages_served_sync: self.0.sync_fills.load(Ordering::Relaxed),
            rt_underruns: self.0.misses.load(Ordering::Relaxed),
        }
    }
}

#[derive(Debug)]
struct Page {
    version: AtomicU64,
    identity: AtomicU64,
    stamp: AtomicU64,
    samples: Box<[AtomicU64]>,
}

impl Page {
    fn new() -> Self {
        Self {
            version: AtomicU64::new(0),
            identity: AtomicU64::new(u64::MAX),
            stamp: AtomicU64::new(0),
            samples: (0..PAGE_FRAMES).map(|_| AtomicU64::new(0)).collect(),
        }
    }

    fn read(&self, page: usize, offset: usize) -> Option<[f32; 2]> {
        let version = self.version.load(Ordering::Acquire);
        if version & 1 != 0 || self.identity.load(Ordering::Relaxed) != page as u64 {
            return None;
        }
        let sample = self.samples[offset].load(Ordering::Relaxed);
        // Verify the entire pair against the same publication.
        fence(Ordering::Acquire);
        (version == self.version.load(Ordering::Relaxed)).then(|| {
            [
                f32::from_bits(sample as u32),
                f32::from_bits((sample >> 32) as u32),
            ]
        })
    }
}

/// A single clip's bounded WAV cache. The renderer is the reader and its disk
/// worker is the sole publisher. Neither lookup nor requesting a window blocks.
#[derive(Debug)]
pub struct ClipPages {
    sample_rate: u32,
    frames: usize,
    slots: Box<[Page]>,
    /// Where playback jumps to: the start of a song loop, of a clip loop or of a slot.
    heads: [OnceLock<(usize, Box<[Page]>)>; 2],
    access: AtomicU64,
    request: AtomicU64,
    settled: AtomicU64,
    observer: PageObserver,
}

impl ClipPages {
    pub fn new(sample_rate: u32, frames: usize) -> Self {
        assert!(sample_rate > 0 && frames.div_ceil(PAGE_FRAMES) as u64 <= INDEX_BITS);
        let slots = frames.div_ceil(PAGE_FRAMES).min(CACHE_PAGES);
        Self {
            sample_rate,
            frames,
            slots: (0..slots).map(|_| Page::new()).collect(),
            heads: Default::default(),
            access: AtomicU64::new(1),
            request: AtomicU64::new(0),
            settled: AtomicU64::new(0),
            observer: PageObserver(Arc::new(PageCounters {
                cache_bytes: AtomicU64::new((slots * PAGE_FRAMES * size_of::<AtomicU64>()) as u64),
                sync_fills: AtomicU64::new(0),
                async_fills: AtomicU64::new(0),
                misses: AtomicU64::new(0),
            })),
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn frames(&self) -> usize {
        self.frames
    }

    pub fn observer(&self) -> PageObserver {
        self.observer.clone()
    }

    pub fn keep_head(&self, window: PageWindow) {
        if (window.first..=window.last).all(|page| self.pinned(page).is_some()) {
            return;
        }
        let Some(head) = self.heads.iter().find(|head| head.get().is_none()) else {
            return;
        };
        head.get_or_init(|| {
            let count = window.last - window.first + 1;
            self.observer.0.cache_bytes.fetch_add(
                (count * PAGE_FRAMES * size_of::<AtomicU64>()) as u64,
                Ordering::Relaxed,
            );
            (window.first, (0..count).map(|_| Page::new()).collect())
        });
    }

    fn pinned(&self, page: usize) -> Option<&Page> {
        self.heads
            .iter()
            .filter_map(OnceLock::get)
            .find_map(|(first, head)| head.get(page.checked_sub(*first)?))
    }

    fn candidates(&self, page: usize) -> &[Page] {
        if self.frames.div_ceil(PAGE_FRAMES) <= CACHE_PAGES {
            return &self.slots[page..=page];
        }
        let base = (page % (CACHE_PAGES / WAYS)) * WAYS;
        &self.slots[base..base + WAYS]
    }

    fn slot(&self, page: usize) -> Option<&Page> {
        self.pinned(page).or_else(|| {
            self.candidates(page)
                .iter()
                .find(|slot| slot.identity.load(Ordering::Relaxed) == page as u64)
        })
    }

    fn touch(&self, slot: &Page) {
        let stamp = self.access.fetch_add(1, Ordering::Relaxed);
        slot.stamp.store(stamp, Ordering::Relaxed);
    }

    pub fn resident(&self, page: usize) -> bool {
        page < self.frames.div_ceil(PAGE_FRAMES)
            && self
                .slot(page)
                .and_then(|slot| slot.read(page, 0))
                .is_some()
    }

    pub fn preroll_window(&self, mut window: PageWindow) -> PageWindow {
        let count = window.last - window.first + 1;
        let extra = self
            .slots
            .len()
            .saturating_sub(count)
            .min(3_usize.saturating_sub(count));
        if window.reverse {
            window.first = window.first.saturating_sub(extra);
        } else {
            window.last = (window.last + extra).min(self.frames.div_ceil(PAGE_FRAMES) - 1);
        }
        window
    }

    pub fn request(&self, window: PageWindow, synchronous: bool) {
        self.enqueue(window, synchronous, !synchronous);
    }

    /// Warm a discontinuous span without evicting the other side of a loop.
    pub fn request_exact_async(&self, window: PageWindow) {
        self.enqueue(window, false, false);
    }

    fn enqueue(&self, mut window: PageWindow, synchronous: bool, read_ahead: bool) {
        let pages = self.frames.div_ceil(PAGE_FRAMES);
        if pages == 0 || window.first > window.last || window.last >= pages {
            return;
        }
        // Refresh only the playback span, never speculative pages or worker polls.
        for page in (window.first..=window.last).take(CACHE_PAGES) {
            if let Some(slot) = self.slot(page) {
                self.touch(slot);
            }
        }
        if read_ahead {
            let count = window.last - window.first + 1;
            let space = self.slots.len().saturating_sub(count);
            if window.reverse {
                window.first = window.first.saturating_sub(space.min(4));
            } else {
                window.last = (window.last + space.min(6)).min(pages - 1);
            }
        }
        self.request
            .store(Self::encode(window, synchronous), Ordering::Release);
    }

    fn encode(window: PageWindow, synchronous: bool) -> u64 {
        (window.first as u64 + 1)
            | ((window.last as u64) << 31)
            | if synchronous { SYNCHRONOUS } else { 0 }
            | if window.reverse { REVERSE } else { 0 }
    }

    pub fn requested(&self) -> Option<PageRequest> {
        let word = self.request.load(Ordering::Acquire);
        (word != 0).then(|| PageRequest {
            window: PageWindow {
                first: ((word & INDEX_BITS) - 1) as usize,
                last: ((word >> 31) & INDEX_BITS) as usize,
                reverse: word & REVERSE != 0,
            },
            synchronous: word & SYNCHRONOUS != 0,
        })
    }

    pub fn settled(&self, window: PageWindow) -> bool {
        self.settled.load(Ordering::Acquire) == Self::encode(window, true)
    }

    pub fn settle(&self, request: PageRequest) {
        if request.synchronous && self.requested() == Some(request) {
            self.settled
                .store(Self::encode(request.window, true), Ordering::Release);
        }
    }

    pub fn begin_fill(&self) {
        self.settled.store(0, Ordering::Release);
    }

    pub fn publish(&self, page: usize, frames: &[[f32; 2]], synchronous: bool) {
        let slot = self.slot(page).unwrap_or_else(|| {
            let request = self.requested();
            // Preserve the rest of the window even while filling it in reverse.
            self.candidates(page)
                .iter()
                .min_by_key(|slot| {
                    let id = slot.identity.load(Ordering::Relaxed) as usize;
                    let needed =
                        request.is_some_and(|r| (r.window.first..=r.window.last).contains(&id));
                    (needed, slot.stamp.load(Ordering::Relaxed))
                })
                .expect("a valid WAV page has a cache set")
        });
        slot.version.fetch_add(1, Ordering::AcqRel);
        for (word, &[left, right]) in slot.samples.iter().zip(frames) {
            word.store(
                u64::from(left.to_bits()) | (u64::from(right.to_bits()) << 32),
                Ordering::Relaxed,
            );
        }
        self.touch(slot);
        slot.identity.store(page as u64, Ordering::Relaxed);
        slot.version.fetch_add(1, Ordering::Release);
        let fills = if synchronous {
            &self.observer.0.sync_fills
        } else {
            &self.observer.0.async_fills
        };
        fills.fetch_add(1, Ordering::Relaxed);
    }

    fn read(&self, frame: usize) -> Option<[f32; 2]> {
        if frame >= self.frames {
            return Some([0.0; 2]);
        }
        let page = frame / PAGE_FRAMES;
        self.slot(page)?.read(page, frame % PAGE_FRAMES)
    }

    /// One stored frame, or silence while its page is still on the way.
    pub(crate) fn frame(&self, frame: usize) -> [f32; 2] {
        self.read(frame).unwrap_or_else(|| {
            self.observer.0.misses.fetch_add(1, Ordering::Relaxed);
            [0.0; 2]
        })
    }

    pub(crate) fn interpolate(&self, source: f64) -> [f32; 2] {
        self.interpolate_with_limit(source, i64::MAX)
    }

    pub(crate) fn interpolate_with_limit(&self, source: f64, last: i64) -> [f32; 2] {
        let frame = source.floor() as usize;
        let fraction = source - frame as f64;
        match (
            self.read(frame),
            self.read(frame.saturating_add(1).min(last as usize)),
        ) {
            (Some(left), Some(right)) => std::array::from_fn(|ch| {
                (f64::from(left[ch]) + f64::from(right[ch] - left[ch]) * fraction) as f32
            }),
            _ => {
                self.observer.0.misses.fetch_add(1, Ordering::Relaxed);
                [0.0; 2]
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demand_keeps_a_hot_page_across_colliding_prefetches() {
        let cache = ClipPages::new(48_000, 40 * PAGE_FRAMES);
        for page in [0, 8, 16, 24] {
            cache.publish(page, &[[page as f32 + 1.0; 2]; 2], true);
        }
        cache.request(
            PageWindow {
                first: 0,
                last: 0,
                reverse: false,
            },
            false,
        );
        cache.request_exact_async(PageWindow {
            first: 32,
            last: 32,
            reverse: false,
        });
        cache.publish(32, &[[33.0; 2]; 2], false);

        for page in [0, 16, 24, 32] {
            let frame = (page * PAGE_FRAMES) as f64;
            assert_eq!(cache.interpolate(frame), [page as f32 + 1.0; 2]);
        }
        assert!(!cache.resident(8));
        assert_eq!(cache.observer().stats().rt_underruns, 0);
    }
}
