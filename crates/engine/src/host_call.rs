//! The calls Nota makes into devices and instruments.
//!
//! Nota ea4778c2 passes one start beat and one mean tempo per call
//! (RenderBlockLoop.cpp 581–595, RenderGraphExecutor.cpp 151, AutomationRender.h 52–57).
//! NDMS renders a call in smaller spans, so every span reads the clock of the whole call.

use ndms_transport::TempoMap;

const CHANGE_TOLERANCE: f64 = 1e-8;

/// Song frames `start..end` that Nota renders in one call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HostCall {
    pub start: u64,
    pub end: u64,
}

impl HostCall {
    /// The part of this segment around `frame`. A tempo lane divides it at its points.
    pub(crate) fn around(self, lane: Option<(&TempoMap, f64)>, frame: u64, frames: usize) -> Self {
        let mut call = Self {
            start: self.start.min(frame),
            end: self.end.max(frame.saturating_add(frames as u64)),
        };
        let Some((tempo, rate)) = lane else {
            return call;
        };
        loop {
            let beat = tempo.playback_beat_at_sample(call.start as f64, rate) + CHANGE_TOLERANCE;
            let Some(change) = tempo.next_change_beat(beat) else {
                return call;
            };
            let until = tempo.playback_sample_at(change, rate) - call.start as f64;
            if until <= 0.5 || until >= (call.end - call.start) as f64 {
                return call;
            }
            let next = call.start + until.ceil() as u64;
            if next > frame {
                return Self { end: next, ..call };
            }
            call.start = next;
        }
    }

    /// Frames from `frame` to the end of the call.
    pub(crate) fn left(self, frame: u64) -> usize {
        usize::try_from(self.end.saturating_sub(frame)).unwrap_or(usize::MAX)
    }

    /// The beat at the start of the call and the samples in a beat, which hold for all of it.
    pub(crate) fn line(self, tempo: &TempoMap, rate: f64) -> (f64, f64) {
        if !tempo.has_tempo_lane() {
            let samples_per_beat = 60.0 * rate / tempo.bpm_at(0.0);
            let start = self.start as f64 + tempo.sample_phase();
            return (start / samples_per_beat, samples_per_beat);
        }
        let first = tempo.playback_beat_at_sample(self.start as f64, rate);
        let last = tempo.playback_beat_at_sample(self.end as f64, rate);
        let samples_per_beat = if last > first {
            (self.end - self.start) as f64 / (last - first)
        } else {
            60.0 * rate / tempo.bpm_at(first)
        };
        (first, samples_per_beat)
    }

    /// The beat at `frame` and the tempo, both on the straight line through the call.
    pub(crate) fn clock(self, tempo: &TempoMap, rate: f64, frame: u64) -> (f64, f64) {
        if !tempo.has_tempo_lane() {
            let beat = tempo.frame_to_beat(frame, rate);
            return (beat, tempo.bpm_at(beat));
        }
        let (first, samples_per_beat) = self.line(tempo, rate);
        (
            first + (frame - self.start) as f64 / samples_per_beat,
            60.0 * rate / samples_per_beat,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_transport::TempoPoint;

    fn map(points: &[(f64, f64)]) -> TempoMap {
        let points: Vec<_> = points
            .iter()
            .map(|&(beat, bpm)| TempoPoint {
                beat,
                bpm,
                curve: 0.0,
            })
            .collect();
        let mut tempo = TempoMap::from_points(&points).unwrap();
        tempo.prepare_playback();
        tempo
    }

    #[test]
    fn a_lane_point_divides_the_segment() {
        let tempo = map(&[(0., 120.), (1., 120.), (1., 60.), (2., 60.), (2., 240.)]);
        let segment = HostCall {
            start: 0,
            end: 80_000,
        };
        let at = |frame| segment.around(Some((&tempo, 48_000.)), frame, 1);
        let range = |start, end| HostCall { start, end };
        assert_eq!(at(0), range(0, 24_000));
        assert_eq!(at(23_999), range(0, 24_000));
        assert_eq!(at(24_000), range(24_000, 72_000));
        assert_eq!(at(79_999), range(72_000, 80_000));
        assert_eq!(segment.around(None, 24_000, 1), segment);
    }

    #[test]
    fn a_ramp_reads_the_mean_tempo_of_the_call() {
        let tempo = map(&[(0., 60.), (4., 180.)]);
        let call = HostCall {
            start: 0,
            end: 8192,
        };
        let end = tempo.playback_beat_at_sample(8192., 48_000.);
        let (beat, bpm) = call.clock(&tempo, 48_000., 4096);
        assert!((beat - end / 2.).abs() < 1e-12);
        assert!((bpm - end / 8192. * 48_000. * 60.).abs() < 1e-6);
        assert!(beat > tempo.playback_beat_at_sample(4096., 48_000.));
    }
}
