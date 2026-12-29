// SPDX-License-Identifier: AGPL-3.0-only
// Pool sizing adapted from Nota's RenderGraphWaves and RenderBlockLoop.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::time::Duration;

const HOLD: f64 = 2.0;
const MAX_HOLD: f64 = 32.0;
const PROBE: f64 = 0.5;

#[derive(Default)]
pub(super) struct Timing {
    pub work: Duration,
    pub peak: Duration,
    pub phase: Duration,
    pub lanes: usize,
}

impl Timing {
    pub fn task(&mut self, duration: Duration) {
        self.work += duration;
        self.peak = self.peak.max(duration);
    }
}

enum Mode {
    Solo { misses: u8, probe: f64 },
    Assisted { left: f64 },
}

// Costs are fractions of audio time. Conversion tails and loop splits can
// change the number of frames between consecutive observations.
pub(super) struct Schedule {
    mode: Mode,
    hold: f64,
    serial: f64,
    solo: f64,
    assisted: f64,
    peak: f64,
    size: f64,
    late_share: f64,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            mode: Mode::Solo {
                misses: 0,
                probe: 0.0,
            },
            hold: HOLD,
            serial: 0.0,
            solo: 0.0,
            assisted: 0.0,
            peak: 0.0,
            size: 0.0,
            late_share: 0.0,
        }
    }
}

impl Schedule {
    // With n tasks per lane, a depth d needs n/d round trips and can
    // leave d tasks on a slow lane. Balance the two without a time cutoff.
    pub fn queue_depth(jobs: usize, helpers: usize) -> usize {
        (jobs / (helpers + 1)).isqrt()
    }

    pub fn serial_time(&self, period: Duration) -> Duration {
        period.mul_f64(self.serial.min(1.0))
    }

    pub fn helpers(&self, available: usize, jobs: usize) -> usize {
        if matches!(self.mode, Mode::Solo { .. }) || jobs < 2 || available == 0 {
            return 0;
        }
        let target = 0.5 * (1.0 - self.serial).max(0.25);
        let work = self.size.max(self.solo);
        let peak = self.peak.min(work);
        let lanes = jobs.min(available + 1);
        if peak >= target || (jobs == lanes && self.assisted > jobs as f64 * target * 0.5) {
            return lanes - 1;
        }
        let threads = (work / target).max((work - peak) / (target - peak));
        (threads.ceil() as usize).clamp(2, lanes) - 1
    }

    pub fn observe(&mut self, period: f64, total: Duration, timing: &Timing) {
        if period <= 0.0 || timing.phase.is_zero() {
            return;
        }
        let work = timing.work.as_secs_f64() / period;
        let phase = timing.phase.as_secs_f64() / period;
        let serial = total.saturating_sub(timing.phase).as_secs_f64() / period;
        let room = (1.0 - self.serial).max(0.25);
        self.peak += (timing.peak.as_secs_f64() / period - self.peak) / 16.0;
        self.serial += (serial - self.serial) / 16.0;

        match &mut self.mode {
            Mode::Solo { misses, probe } => {
                self.solo += (work.min(1.25 * room) - self.solo) / 16.0;
                *misses = if work > room { *misses + 1 } else { 0 };
                let near = self.solo >= 0.9 * room;
                let failed_probe = *probe > 0.0 && (*misses >= 2 || (*misses > 0 && near));
                if failed_probe || *misses >= 4 || (*misses >= 3 && near) || self.solo > room {
                    if failed_probe {
                        self.hold = (2.0 * self.hold).min(MAX_HOLD);
                    }
                    self.mode = Mode::Assisted { left: self.hold };
                    self.assisted = self.solo.max(work.min(4.0 * room));
                    self.size = self.assisted;
                    self.late_share = 0.0;
                } else if *probe > 0.0 {
                    *probe -= period;
                    if *probe <= 0.0 {
                        self.hold = HOLD;
                    }
                }
            }
            Mode::Assisted { left } => {
                self.assisted += (work - self.assisted) / 16.0;
                let overrun = serial + phase > 1.0 && phase > room && serial < 1.0;
                self.late_share += (f64::from(overrun) - self.late_share) / 32.0;
                let ceiling = self.assisted.max(self.solo);
                let lanes = timing.lanes.max(2) as f64;
                if self.late_share > 0.05 {
                    self.size = (1.25 * self.size.max(self.solo)).min(ceiling);
                    self.late_share = 0.0;
                } else if phase * lanes / (lanes - 1.0) < 0.5 * room {
                    self.size -= (self.size - self.solo.min(self.assisted)).max(0.0) / 64.0;
                } else if !overrun && self.late_share < 0.025 {
                    self.size -= (self.size - ceiling).max(0.0) / 16.0;
                }
                *left -= period;
                if *left <= 0.0 {
                    if self.assisted <= 1.15 * room {
                        self.mode = Mode::Solo {
                            probe: PROBE,
                            misses: 0,
                        };
                        self.solo = self.assisted.min(0.85 * room);
                    } else {
                        *left = self.hold;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(schedule: &mut Schedule, work: u64, peak: u64, phase: u64, serial: u64) {
        let ms = Duration::from_millis;
        let mut timing = Timing {
            phase: ms(phase),
            lanes: 4,
            ..Timing::default()
        };
        for _ in 0..work / peak {
            timing.task(ms(peak));
        }
        schedule.observe(0.125, ms(phase + serial), &timing);
    }

    #[test]
    fn size_uses_available_time_peak_and_width_and_ignores_isolated_spikes() {
        let mut schedule = Schedule::default();
        for _ in 0..8 {
            sample(&mut schedule, 400, 50, 400, 0);
            sample(&mut schedule, 8, 1, 8, 0);
            assert_eq!(schedule.helpers(8, 12), 0);
        }
        for _ in 0..4 {
            sample(&mut schedule, 144, 12, 144, 0);
        }
        assert_eq!(schedule.helpers(8, 12), 2);
        assert_eq!(schedule.helpers(8, 2), 1);
        assert_eq!(schedule.helpers(0, 12), 0);
        assert_eq!(schedule.helpers(8, 1), 0);
        for _ in 0..16 {
            sample(&mut schedule, 160, 80, 80, 40);
        }
        assert_eq!(schedule.helpers(8, 12), 8);
        assert_eq!(schedule.helpers(3, 12), 3);
    }

    #[test]
    fn solo_probe_backs_off_when_load_returns_and_eventually_releases_helpers() {
        let mut schedule = Schedule::default();
        for _ in 0..4 {
            sample(&mut schedule, 160, 20, 160, 0);
        }
        for periods in [16, 32] {
            for _ in 0..periods {
                assert!(schedule.helpers(3, 8) > 0);
                sample(&mut schedule, 8, 1, 8, 0);
            }
            assert_eq!(schedule.helpers(3, 8), 0);
            for _ in 0..2 {
                sample(&mut schedule, 160, 20, 160, 0);
            }
        }
        for _ in 0..72 {
            sample(&mut schedule, 8, 1, 8, 0);
        }
        assert_eq!(schedule.helpers(3, 8), 0);
    }
}
