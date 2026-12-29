// SPDX-License-Identifier: AGPL-3.0-only

#[derive(Default)]
pub(super) struct QuietFrames(usize);

impl QuietFrames {
    pub(super) fn observe(&mut self, count: usize, quiet: bool) {
        self.0 = if quiet {
            self.0.saturating_add(count)
        } else {
            0
        };
    }

    pub(super) fn elapsed(&self, flight: usize) -> bool {
        self.0 > 16_384 + flight
    }
}
