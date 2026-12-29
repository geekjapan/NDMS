// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from dsp/rt/RenderExecutor.h. Copyright (c) 2026 Nota DAW Team and contributors.

use std::ops::Range;

/// Threads that take over parts of one device while no other track needs them.
///
/// # Safety
/// `run` must call the task exactly once for every index below `count`, and must
/// not return before all of these calls have ended.
pub unsafe trait Helpers: Sync {
    /// The calls may come from any thread and in any order.
    fn run(&self, count: usize, task: &(dyn Fn(usize) + Sync));

    /// An offline render also splits work that is too small for a device callback.
    fn is_offline(&self) -> bool {
        false
    }
}

// SAFETY: every range is halved down to single indexes, and join waits for both halves.
unsafe impl Helpers for rayon_core::ThreadPool {
    fn run(&self, count: usize, task: &(dyn Fn(usize) + Sync)) {
        fn halve(range: Range<usize>, task: &(dyn Fn(usize) + Sync)) {
            if range.len() < 2 {
                range.for_each(task);
                return;
            }
            let mid = range.start + range.len() / 2;
            rayon_core::join(
                || halve(range.start..mid, task),
                || halve(mid..range.end, task),
            );
        }
        self.install(|| halve(0..count, task));
    }

    fn is_offline(&self) -> bool {
        true
    }
}

/// Runs `task(index, item)` for every item.
pub fn for_each<T: Send>(
    helpers: &dyn Helpers,
    items: &mut [T],
    task: impl Fn(usize, &mut T) + Sync,
) {
    for_each_in_groups(helpers, items, items.len(), task);
}

/// Hands the items out in at most `groups` runs of neighbours.
pub(crate) fn for_each_in_groups<T: Send>(
    helpers: &dyn Helpers,
    items: &mut [T],
    groups: usize,
    task: impl Fn(usize, &mut T) + Sync,
) {
    struct Items<T>(*mut T);
    // SAFETY: each index is used by one call, so no two threads share an item.
    unsafe impl<T: Send> Sync for Items<T> {}
    impl<T> Items<T> {
        fn at(&self, index: usize) -> *mut T {
            // SAFETY: the callers below stay under the slice's length.
            unsafe { self.0.add(index) }
        }
    }
    let count = items.len();
    let size = count.div_ceil(groups.max(1)).max(1);
    let items = Items(items.as_mut_ptr());
    helpers.run(count.div_ceil(size), &|group| {
        for index in group * size..((group + 1) * size).min(count) {
            // SAFETY: run gives out every group once and ends before the slice's borrow
            // does. Different groups hold different indexes, all below count.
            task(index, unsafe { &mut *items.at(index) });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_item_is_visited_once_at_its_own_index() {
        let pool = rayon_core::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .unwrap();
        for count in [0, 1, 2, 7, 64] {
            for groups in [1, 3, 8, 64] {
                let mut items = vec![(0, 0); count];
                for_each_in_groups(&pool, &mut items, groups, |index, item| {
                    *item = (item.0 + 1, index);
                });
                let expected: Vec<_> = (0..count).map(|index| (1, index)).collect();
                assert_eq!(items, expected);
            }
        }
    }
}
