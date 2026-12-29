// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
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
}

impl WorkerBudget {
    pub(super) fn new() -> Self {
        Self {
            origin: Instant::now(),
            start_ns: 0.into(),
            period_ns: 0.into(),
            spent_ns: 0.into(),
        }
    }
}

impl HostedClock {
    pub(crate) fn begin_span(&self, frames: usize) {
        let budget = &self.budget;
        let period = Duration::from_secs_f64(frames as f64 / self.rate);
        budget
            .start_ns
            .store(budget.origin.elapsed().as_nanos() as u64, Relaxed);
        budget.period_ns.store(period.as_nanos() as u64, Relaxed);
        budget.spent_ns.store(0, Relaxed);
    }

    pub(super) fn take_wet(&self, effect: &mut PluginEffect) -> Option<AudioBlock> {
        let budget = &self.budget;
        let now = Instant::now();
        let began = budget.origin + Duration::from_nanos(budget.start_ns.load(Relaxed));
        let period = Duration::from_nanos(budget.period_ns.load(Relaxed));
        let spent = Duration::from_nanos(budget.spent_ns.load(Relaxed));
        let left = worker_time_left(period, now.saturating_duration_since(began), spent);
        // A stalled worker must not claim the whole span in a single tile.
        let tile = Duration::from_secs_f64(BLOCK_FRAMES as f64 / self.rate);
        let wet = effect.take_previous_wet_until(now + left.min(tile / 2));
        budget
            .spent_ns
            .store((spent + now.elapsed()).as_nanos() as u64, Relaxed);
        wet
    }
}
