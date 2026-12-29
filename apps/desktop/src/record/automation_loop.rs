// SPDX-License-Identifier: AGPL-3.0-only

use ndms_session::{AutomationBreakpoint as Point, ProjectSession};
use std::ops::Range;

pub(crate) fn bounds(session: &ProjectSession) -> Option<Range<f64>> {
    let transport = &session.document().manifest()["transport"];
    let start = transport["loopStart"].as_f64()?;
    let end = transport["loopEnd"].as_f64()?;
    (transport["loopOn"] == true && start >= 0.0 && start < end && end <= 1e8).then_some(start..end)
}

// A complete lap supersedes the preceding lap. Only the first pass can also
// contain automation before the loop, which later laps must leave intact.
pub(super) struct LoopWrites<T> {
    previous_beat: f64,
    region: Range<f64>,
    lead_in: Option<T>,
    lap: Option<T>,
}

impl<T> LoopWrites<T> {
    pub(super) fn new(session: &ProjectSession, beat: f64) -> Option<Box<Self>> {
        let region = bounds(session)?;
        (beat < region.end).then(|| {
            Box::new(Self {
                previous_beat: beat,
                region,
                lead_in: None,
                lap: None,
            })
        })
    }

    pub(super) fn advance(
        &mut self,
        beat: f64,
        samples: &mut Vec<Point>,
        finish: impl FnOnce(Vec<Point>) -> T,
    ) -> Option<f64> {
        let previous = std::mem::replace(&mut self.previous_beat, beat);
        if beat >= previous || previous > self.region.end || !self.region.contains(&beat) {
            return None;
        }
        let last = *samples.last()?;
        if last.beat > self.region.end {
            return None;
        }
        let mut completed = std::mem::take(samples);
        if last.beat < self.region.end {
            completed.push(Point {
                beat: self.region.end,
                ..last
            });
        }
        if completed[0].beat < self.region.start {
            self.lead_in = Some(finish(completed));
        } else {
            self.lap = Some(finish(completed));
        }
        samples.push(Point {
            beat: self.region.start,
            ..last
        });
        Some(self.region.start)
    }

    pub(super) fn completed(&self) -> impl Iterator<Item = &T> {
        self.lead_in.iter().chain(&self.lap)
    }
}
