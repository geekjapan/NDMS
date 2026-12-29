// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use ndms_plugins::{AudioBlock, BLOCK_FRAMES, PluginEffect};

use super::HostedClock;
use crate::parallel::realtime::attached::worker_time_left;

// All processors share this clock, including those nested in racks. Only the
// render thread updates it. A mixer split does not restart the time allowance.
pub(super) struct WorkerBudget {
    origin: Instant,
    start_ns: AtomicU64,
    period_ns: AtomicU64,
    spent_ns: AtomicU64,
    serial_ns: AtomicU64,
    remaining: AtomicUsize,
}

impl WorkerBudget {
    pub(super) fn new() -> Self {
        Self {
            origin: Instant::now(),
            start_ns: 0.into(),
            period_ns: 0.into(),
            spent_ns: 0.into(),
            serial_ns: 0.into(),
            remaining: 0.into(),
        }
    }

    fn elapsed(&self, now: Instant) -> Duration {
        let began = self.origin + Duration::from_nanos(self.start_ns.load(Relaxed));
        now.saturating_duration_since(began)
    }

    fn left(&self, elapsed: Duration) -> Duration {
        worker_time_left(
            Duration::from_nanos(self.period_ns.load(Relaxed)),
            Duration::from_nanos(self.serial_ns.load(Relaxed)),
            elapsed,
            Duration::from_nanos(self.spent_ns.load(Relaxed)),
        )
    }

    fn finish(&self, elapsed: Duration) {
        let spent = self.spent_ns.load(Relaxed);
        if spent > 0 {
            // RenderBlockLoop::adjustPoolSizing smooths only work outside the parallel phase.
            let serial = (elapsed.as_nanos() as u64).saturating_sub(spent);
            let old = self.serial_ns.load(Relaxed);
            self.serial_ns.store(old - old / 16 + serial / 16, Relaxed);
        }
    }
}

// The last conversion span accounts for the whole callback, including early returns.
// The renderer retains the clock, so dropping this reference cannot free it.
pub(crate) struct LastSpan(Arc<HostedClock>);

impl Drop for LastSpan {
    fn drop(&mut self) {
        let budget = &self.0.budget;
        budget.finish(budget.elapsed(Instant::now()));
    }
}

impl HostedClock {
    pub(crate) fn begin_callback(&self, frames: usize) {
        let budget = &self.budget;
        let period = Duration::from_secs_f64(frames as f64 / self.rate);
        budget
            .start_ns
            .store(budget.origin.elapsed().as_nanos() as u64, Relaxed);
        budget.period_ns.store(period.as_nanos() as u64, Relaxed);
        budget.spent_ns.store(0, Relaxed);
        budget.remaining.store(frames, Relaxed);
    }

    pub(crate) fn begin_span(self: &Arc<Self>, frames: usize) -> Option<LastSpan> {
        if self.budget.remaining.load(Relaxed) < frames {
            // Direct planar renders are already a whole callback.
            self.begin_callback(frames);
        }
        let left = self.budget.remaining.load(Relaxed) - frames;
        self.budget.remaining.store(left, Relaxed);
        (left == 0).then(|| LastSpan(self.clone()))
    }

    pub(super) fn take_wet(&self, effect: &mut PluginEffect) -> Option<AudioBlock> {
        let budget = &self.budget;
        let now = Instant::now();
        let left = budget.left(budget.elapsed(now));
        // A stalled worker must not claim the whole span in a single tile.
        let tile = Duration::from_secs_f64(BLOCK_FRAMES as f64 / self.rate);
        let wet = effect.take_previous_wet_until(now + left.min(tile / 2));
        budget
            .spent_ns
            .fetch_add(now.elapsed().as_nanos() as u64, Relaxed);
        wet
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_project::ProjectDocument;

    #[test]
    fn conversion_spans_share_one_deadline_and_new_callbacks_start_fresh() {
        let clock = Arc::new(HostedClock::prepare(&ProjectDocument::new(), 48_000.0).unwrap());
        let budget = &clock.budget;
        let us = Duration::from_micros;
        clock.begin_callback(129);
        assert!(clock.begin_span(128).is_none());
        budget.spent_ns.store(500_000, Relaxed);
        let tail = clock.begin_span(1).unwrap();
        assert_eq!(budget.left(us(600)), Duration::from_nanos(843_750));
        assert_eq!(budget.left(us(2688)), Duration::ZERO);
        drop(tail);

        // A short planar callback gets exactly its own allowance.
        let short = clock.begin_span(3).unwrap();
        assert!(budget.left(Duration::ZERO) <= Duration::from_nanos(31_250));
        assert_eq!(budget.left(us(63)), Duration::ZERO);
        drop(short);

        // An interrupted conversion cannot carry unused time into the next device callback.
        clock.begin_callback(511);
        assert!(clock.begin_span(128).is_none());
        clock.begin_callback(1);
        let _next = clock.begin_span(1).unwrap();
        assert_eq!(budget.left(us(21)), Duration::ZERO);
    }

    #[test]
    fn serial_estimate_excludes_the_worker_phase() {
        let budget = WorkerBudget::new();
        budget.spent_ns.store(200_000, Relaxed);
        budget.finish(Duration::from_micros(600));
        budget.period_ns.store(1_000_000, Relaxed);
        budget.spent_ns.store(0, Relaxed);
        assert_eq!(budget.left(Duration::ZERO), Duration::from_nanos(487_500));
    }
}
