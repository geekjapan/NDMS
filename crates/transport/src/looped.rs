// SPDX-License-Identifier: AGPL-3.0-only

use std::ops::Range;

use crate::TempoMap;

/// The song's tempo on a clock that runs on while the song loops, as a Session slot counts its
/// beats (Nota ea4778c2 RenderSessionAndMonitor.cpp 222-247).
#[derive(Clone, Debug)]
pub struct LoopedTempo {
    map: TempoMap,
    rate: u32,
    region: Option<Region>,
}

#[derive(Clone, Copy, Debug)]
struct Region {
    beats: [f64; 2],
    samples: [f64; 2],
}

impl Region {
    fn beats(&self) -> f64 {
        self.beats[1] - self.beats[0]
    }

    fn samples(&self) -> f64 {
        self.samples[1] - self.samples[0]
    }

    /// The first frame of a lap. The song wraps between two frames when its loop is not a whole
    /// number of them long.
    fn seam(&self, lap: u64) -> u64 {
        (self.samples[1] + lap as f64 * self.samples()).round() as u64
    }
}

impl LoopedTempo {
    /// The clock equals the song's position on frame `from`. A playhead past the loop runs on.
    pub fn new(map: TempoMap, rate: u32, song_loop: Option<[f64; 2]>, from: u64) -> Self {
        let region = song_loop
            .map(|beats| Region {
                beats,
                samples: beats.map(|beat| map.sample_at(beat, rate)),
            })
            .filter(|region| region.samples() >= 1.0 && region.seam(0) >= from);
        Self { map, rate, region }
    }

    pub fn map(&self) -> &TempoMap {
        &self.map
    }

    /// The loop, when it matters for the tempo that plays on a frame.
    fn varied(&self) -> Option<&Region> {
        self.region.as_ref().filter(|_| self.map.has_tempo_lane())
    }

    /// The beats of the laps before `frame`, and the song's beat on it.
    fn position(&self, frame: u64) -> (f64, f64) {
        let sample = frame as f64;
        let Some(region) = self.varied().filter(|region| sample >= region.samples[1]) else {
            return (0.0, self.map.frame_to_beat(frame, self.rate));
        };
        let past = sample - region.samples[1];
        let laps = (past / region.samples()).floor();
        let into = region.samples[0] + past - laps * region.samples();
        (
            (laps + 1.0) * region.beats(),
            self.map.beat_at_sample(into, self.rate),
        )
    }

    pub fn beat(&self, frame: u64) -> f64 {
        let (laps, beat) = self.position(frame);
        laps + beat
    }

    /// The tempo that the song plays on a frame.
    pub fn bpm(&self, frame: u64) -> f64 {
        self.map.clock_bpm(self.position(frame).1)
    }

    pub fn frame(&self, beat: f64) -> u64 {
        let Some(region) = self.varied().filter(|region| beat > region.beats[1]) else {
            return self.map.beat_to_frame(beat, self.rate);
        };
        let past = beat - region.beats[1];
        let laps = (past / region.beats()).floor();
        let into = region.beats[0] + past - laps * region.beats();
        let sample = region.samples[1] + laps * region.samples() - region.samples[0]
            + self.map.sample_at(into, self.rate);
        sample.round() as u64
    }

    /// The laps that `frames` play, each with the song position of its first frame.
    pub fn laps(&self, frames: Range<u64>) -> Vec<(Range<u64>, u64)> {
        let mut laps = Vec::new();
        let (mut start, mut position) = (frames.start, frames.start);
        if let Some(region) = &self.region {
            let first = region.samples[0].round() as u64;
            for lap in 0.. {
                let seam = region.seam(lap);
                if seam >= frames.end {
                    break;
                }
                if seam > start {
                    laps.push((start..seam, position));
                }
                (start, position) = (seam.max(start), first);
            }
        }
        if start < frames.end {
            laps.push((start..frames.end, position));
        }
        laps
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TempoPoint;

    const RATE: u32 = 48_000;

    /// 120 BPM up to beat 6 and 60 BPM from there.
    fn stepped() -> TempoMap {
        let points = [(0.0, 120.0), (6.0, 120.0), (6.0, 60.0)].map(|(beat, bpm)| TempoPoint {
            beat,
            bpm,
            curve: 0.0,
        });
        TempoMap::from_points(&points).unwrap()
    }

    #[test]
    fn beats_run_on_at_the_tempo_of_each_lap() {
        // Beats 4 to 8 last 2 beats of 24,000 frames and 2 of 48,000.
        let tempo = LoopedTempo::new(stepped(), RATE, Some([4.0, 8.0]), 96_000);
        let lap = 144_000;
        for (frame, beat) in [
            (96_000, 4.0),
            (144_000, 6.0),
            (96_000 + lap, 8.0),
            (96_000 + lap + 24_000, 9.0),
            (96_000 + lap + 96_000, 11.0),
            (96_000 + 5 * lap, 24.0),
        ] {
            assert!((tempo.beat(frame) - beat).abs() < 1e-9, "{frame}");
            assert_eq!(tempo.frame(beat), frame);
        }
        assert_eq!(tempo.bpm(96_000 + lap + 24_000), 120.0);
        assert_eq!(tempo.bpm(96_000 + lap + 96_000), 60.0);
        assert_eq!(
            tempo.laps(120_000..400_000),
            [
                (120_000..240_000, 120_000),
                (240_000..384_000, 96_000),
                (384_000..400_000, 96_000)
            ]
        );
        // A take that starts on the seam has its first lap from the loop start.
        assert_eq!(tempo.laps(240_000..250_000), [(240_000..250_000, 96_000)]);
    }

    #[test]
    fn a_song_without_a_loop_or_past_it_runs_on() {
        for (song_loop, from) in [
            (None, 0),
            (Some([4.0, 8.0]), 240_001),
            (Some([4.0, 4.0]), 0),
        ] {
            let tempo = LoopedTempo::new(stepped(), RATE, song_loop, from);
            let map = stepped();
            for frame in [from, 300_000, 900_000] {
                assert_eq!(tempo.beat(frame), map.frame_to_beat(frame, RATE));
            }
            assert_eq!(tempo.laps(from..900_000), [(from..900_000, from)]);
        }
    }

    /// Transport.h 111 and Transport.cpp 17 divide by the tempo of the clock's table, which
    /// differs from the lane's value along a curve.
    #[test]
    fn the_tempo_on_a_curve_is_the_one_that_the_clock_plays() {
        let points = [(0.0, 120.0), (8.0, 60.0)].map(|(beat, bpm)| TempoPoint {
            beat,
            bpm,
            curve: 0.5,
        });
        let map = TempoMap::from_points(&points).unwrap();
        let from = map.beat_to_frame(4.0, RATE);
        let tempo = LoopedTempo::new(map.clone(), RATE, Some([4.0, 8.0]), from);
        let lap = map.sample_at(8.0, RATE) - map.sample_at(4.0, RATE);
        let mut differs = false;
        for beat in [4.3, 5.1, 6.6, 7.9] {
            let frame = (map.sample_at(beat, RATE) + 3.0 * lap).round() as u64;
            // The nearest frame may lie half a frame away from the beat.
            assert!((tempo.beat(frame) - beat - 12.0).abs() < 1e-4, "{beat}");
            assert_eq!(tempo.frame(beat + 12.0), frame, "{beat}");
            assert!(
                (tempo.bpm(frame) - map.clock_bpm(beat)).abs() < 1e-9,
                "{beat}"
            );
            differs |= (map.clock_bpm(beat) - map.bpm_at(beat)).abs() > 1e-6;
        }
        assert!(differs, "the curve has to tell the two tempos apart");
    }
}
