// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota Ceiling's level and loudness measurements.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{Biquad, PI, TruePeak, TruePeakCoeffs};
use crate::{Frame, LayerWaves, observation::WaveWriter};

pub(super) const HEADER: usize = 40;
const LEVELS: usize = 64;
const LOUD: usize = 120;
const BINS: usize = 800;
pub(super) const LENGTHS: &[usize] = &[
    LEVELS, LEVELS, LEVELS, LEVELS, LEVELS, LEVELS, LEVELS, LOUD, LOUD, LOUD,
];

pub(super) struct Sample {
    pub(super) input: Frame,
    pub(super) limited: Frame,
    pub(super) reduction: f32,
    pub(super) ceiling: f32,
    pub(super) clipped: bool,
    pub(super) release: f32,
}

pub(super) struct Meter {
    wave: WaveWriter<10>,
    peaks: [f32; 3],
    peak_hold: [f32; 3],
    gr_hold: f32,
    clips: u32,
    clip_hold: usize,
    clip_duration: usize,
    true_peak: [TruePeak; 2],
    levels: [[f32; 7]; LEVELS],
    cursor: usize,
    level: Cell,
    cell_width: usize,
    loud: Loudness,
    rate: f64,
}

#[derive(Default)]
struct Cell {
    input: f32,
    output: f32,
    reduction: f32,
    gr_sum: f64,
    clipped: bool,
    over: usize,
    release_sum: f64,
    samples: usize,
}

impl Meter {
    pub(super) fn new(rate: f64) -> Self {
        let mut meter = Self {
            wave: WaveWriter::new([
                LEVELS, LEVELS, LEVELS, LEVELS, LEVELS, LEVELS, LEVELS, LOUD, LOUD, LOUD,
            ]),
            peaks: [0.0; 3],
            peak_hold: [0.0; 3],
            gr_hold: 0.0,
            clips: 0,
            clip_hold: 0,
            clip_duration: (rate * 0.02).round().max(1.0) as usize,
            true_peak: [TruePeak::default(); 2],
            levels: [[0.0; 7]; LEVELS],
            cursor: 0,
            level: Cell::default(),
            cell_width: (rate / 16.0).round().max(1.0) as usize,
            loud: Loudness::new(rate),
            rate,
        };
        meter.reset();
        meter
    }

    pub(super) fn reset(&mut self) {
        self.clear_levels();
        self.loud.reset();
        self.true_peak = [TruePeak::default(); 2];
        self.wave.fill([
            -120.0, -120.0, 0.0, 0.0, 0.0, 0.0, 0.0, -120.0, -120.0, -120.0,
        ]);
    }

    fn clear_levels(&mut self) {
        self.peaks = [0.0; 3];
        self.peak_hold = [0.0; 3];
        self.gr_hold = 0.0;
        self.clips = 0;
        self.clip_hold = 0;
        self.level = Cell::default();
        self.levels.fill([-120.0, -120.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        self.cursor = 0;
    }

    pub(super) fn clear(&mut self, integrated: bool) {
        self.clear_levels();
        self.wave.begin();
        for _ in 0..LEVELS {
            for (index, value) in self.levels[0].into_iter().enumerate() {
                self.wave.push(index, value);
            }
        }
        if integrated {
            self.loud.clear_measurement();
            for _ in 0..LOUD {
                for index in 7..10 {
                    self.wave.push(index, -120.0);
                }
            }
        }
        self.wave.end();
    }

    pub(super) fn begin(&mut self) {
        self.wave.begin();
        self.peaks = [0.0; 3];
    }

    pub(super) fn end(&mut self, reduction: f32) {
        self.wave.end();
        self.gr_hold = self.gr_hold.max(reduction);
        for (held, peak) in self.peak_hold.iter_mut().zip(self.peaks) {
            *held = held.max(peak);
        }
    }

    pub(super) fn sample(&mut self, sample: Sample, true_peak: &TruePeakCoeffs) {
        let Sample {
            input,
            limited,
            reduction,
            ceiling,
            clipped,
            release,
        } = sample;
        let in_peak = input[0].abs().max(input[1].abs());
        let out_peak = limited[0].abs().max(limited[1].abs());
        let tp = self.true_peak[0]
            .detect(limited[0], true_peak)
            .max(self.true_peak[1].detect(limited[1], true_peak));
        for (block, peak) in self.peaks.iter_mut().zip([in_peak, out_peak, tp]) {
            *block = block.max(peak);
        }

        if clipped {
            if self.clip_hold == 0 {
                self.clips = self.clips.saturating_add(1);
            }
            self.clip_hold = self.clip_duration;
            self.level.clipped = true;
        } else {
            self.clip_hold = self.clip_hold.saturating_sub(1);
        }
        let cell = &mut self.level;
        cell.input = cell.input.max(in_peak);
        cell.output = cell.output.max(out_peak);
        cell.reduction = cell.reduction.max(reduction);
        cell.gr_sum += f64::from(reduction);
        cell.over += usize::from(in_peak > ceiling);
        cell.release_sum += f64::from(release);
        cell.samples += 1;
        if cell.samples == self.cell_width {
            let length = cell.samples as f64;
            let complete = [
                db(cell.input),
                db(cell.output),
                cell.reduction,
                f32::from(u8::from(cell.clipped)),
                cell.over as f32 / length as f32,
                (cell.release_sum / length) as f32,
                (cell.gr_sum / length) as f32,
            ];
            self.levels[self.cursor] = complete;
            self.cursor = (self.cursor + 1) % LEVELS;
            for (index, value) in complete.into_iter().enumerate() {
                self.wave.push(index, value);
            }
            *cell = Cell::default();
        }
        if let Some(loudness) = self.loud.sample(limited) {
            for (index, value) in loudness.into_iter().enumerate() {
                self.wave.push(index + 7, value);
            }
        }
    }

    pub(super) fn write(
        &self,
        output: &mut [f32],
        release: f32,
        delta: bool,
        reduction: f32,
        latency: usize,
    ) {
        output.fill(0.0);
        let loud = &self.loud;
        output[..13].copy_from_slice(&[
            db(self.peaks[0]),
            db(self.peaks[1]),
            reduction,
            loud.current[0],
            loud.current[1],
            loud.current[2],
            db(self.peaks[2]),
            db(self.peak_hold[0]),
            db(self.peak_hold[1]),
            self.gr_hold,
            db(self.peak_hold[2]),
            loud.range,
            if loud.current[2] > -119.0 && db(self.peak_hold[2]) > -119.0 {
                db(self.peak_hold[2]) - loud.current[2]
            } else {
                0.0
            },
        ]);
        let [mut over, mut gr_sum, mut gr_max, mut rel_max] = [0.0_f32; 4];
        let [mut in_peak, mut out_peak] = [-120.0_f32; 2];
        let mut rel_min = f32::INFINITY;
        let [mut cells, mut active] = [0; 2];
        for &[input, out, reduction, _, over_part, release, avg] in &self.levels {
            if input <= -119.0 && release <= 0.0 {
                continue;
            }
            cells += 1;
            over += over_part;
            in_peak = in_peak.max(input);
            out_peak = out_peak.max(out);
            gr_max = gr_max.max(reduction);
            if input > -70.0 {
                gr_sum += avg;
                active += 1;
            }
            if reduction > 0.1 && release > 0.0 {
                rel_min = rel_min.min(release);
                rel_max = rel_max.max(release);
            }
        }
        if rel_max <= 0.0 {
            rel_min = release;
            rel_max = release;
        }
        output[13..33].copy_from_slice(&[
            over / cells.max(1) as f32,
            gr_sum / active.max(1) as f32,
            gr_max,
            release,
            rel_min,
            rel_max,
            self.clips as f32,
            self.rate as f32,
            0.0,
            latency as f32,
            in_peak,
            out_peak,
            LEVELS as f32,
            LOUD as f32,
            4.0,
            60.0,
            f32::from(u8::from(delta)),
            loud.measured,
            loud.maxima[0],
            loud.maxima[1],
        ]);
    }

    pub(super) fn history(&self) -> LayerWaves {
        self.wave.readback()
    }
}

fn db(peak: f32) -> f32 {
    20.0 * peak.max(1e-6).log10()
}
fn lufs(energy: f64) -> f32 {
    if energy > 1e-10 {
        (-0.691 + 10.0 * energy.log10()) as f32
    } else {
        -120.0
    }
}
fn bin(loudness: f32) -> usize {
    ((loudness + 70.0) * 10.0).clamp(0.0, (BINS - 1) as f32) as usize
}

struct Loudness {
    rate: f64,
    coefficients: [Biquad; 2],
    filters: [[[f32; 2]; 2]; 2],
    ring: Vec<f32>,
    short: f64,
    momentary: f64,
    window: usize,
    cursor: usize,
    samples: u64,
    hop: usize,
    hop_frames: usize,
    hop_in_cell: usize,
    integrated: [[f64; 2]; BINS],
    lra: [f64; BINS],
    weights: [f64; BINS],
    current: [f32; 3],
    maxima: [f32; 2],
    measured: f32,
    range: f32,
}

impl Loudness {
    fn new(rate: f64) -> Self {
        let shelf = (PI * 1681.974450955533 / rate).tan();
        let sq = shelf * shelf;
        let q = shelf / 0.7071752369554196;
        let gain = 10.0_f64.powf(3.999843853973347 / 20.0);
        let b = gain.powf(0.4996667741545416) * q;
        let norm = (1.0 + q + sq).recip();
        let shelf = Biquad {
            b: [
                (gain + b + sq) * norm,
                2.0 * (sq - gain) * norm,
                (gain - b + sq) * norm,
            ]
            .map(|v| v as f32),
            a: [2.0 * (sq - 1.0) * norm, (1.0 - q + sq) * norm].map(|v| v as f32),
        };
        let k = (PI * 38.13547087602444 / rate).tan();
        let q = k / 0.5003270373238773;
        let sq = k * k;
        let norm = (1.0 + q + sq).recip();
        let pass = Biquad {
            b: [norm, -2.0 * norm, norm].map(|v| v as f32),
            a: [2.0 * (sq - 1.0) * norm, (1.0 - q + sq) * norm].map(|v| v as f32),
        };
        Self {
            rate,
            coefficients: [shelf, pass],
            filters: Default::default(),
            ring: vec![0.0; (rate * 3.0).round().max(1.0) as usize],
            short: 0.0,
            momentary: 0.0,
            window: (rate * 0.4).round().max(1.0) as usize,
            cursor: 0,
            samples: 0,
            hop: 0,
            hop_frames: (rate * 0.1).round().max(1.0) as usize,
            hop_in_cell: 0,
            integrated: [[0.0; 2]; BINS],
            lra: [0.0; BINS],
            weights: std::array::from_fn(|i| {
                10.0_f64.powf((-70.0 + (i as f64 + 0.5) * 0.1) / 10.0)
            }),
            current: [-120.0; 3],
            maxima: [-120.0; 2],
            measured: 0.0,
            range: 0.0,
        }
    }

    fn reset(&mut self) {
        self.filters = Default::default();
        self.clear_measurement();
    }

    fn clear_measurement(&mut self) {
        self.integrated.fill([0.0; 2]);
        self.lra.fill(0.0);
        self.ring.fill(0.0);
        self.short = 0.0;
        self.momentary = 0.0;
        self.cursor = 0;
        self.samples = 0;
        self.hop = 0;
        self.hop_in_cell = 0;
        self.current.fill(-120.0);
        self.maxima.fill(-120.0);
        self.measured = 0.0;
        self.range = 0.0;
    }

    fn sample(&mut self, frame: Frame) -> Option<[f32; 3]> {
        let energy = frame
            .into_iter()
            .zip(&mut self.filters)
            .map(|(value, state)| {
                let value = self.coefficients[0].tick(&mut state[0], value);
                self.coefficients[1].tick(&mut state[1], value).powi(2)
            })
            .sum::<f32>();
        self.short += f64::from(energy - self.ring[self.cursor]);
        self.ring[self.cursor] = energy;
        let tail = (self.cursor + self.ring.len() - self.window) % self.ring.len();
        self.momentary += f64::from(energy - self.ring[tail]);
        self.cursor = (self.cursor + 1) % self.ring.len();
        self.samples = self.samples.saturating_add(1);
        self.hop += 1;
        if self.hop != self.hop_frames {
            return None;
        }
        self.hop = 0;
        self.update();
        self.hop_in_cell += 1;
        if self.hop_in_cell == 5 {
            self.hop_in_cell = 0;
            Some(self.current)
        } else {
            None
        }
    }

    fn update(&mut self) {
        let momentary = self.momentary / self.window as f64;
        let short_ready = self.samples >= self.ring.len() as u64;
        let [mut m, mut s] = [-120.0; 2];
        if self.samples >= self.window as u64 {
            m = lufs(momentary);
            s = lufs(self.short / self.samples.min(self.ring.len() as u64) as f64);
        }
        self.current[0] = m;
        self.current[1] = s;
        self.maxima[0] = self.maxima[0].max(m);
        if short_ready {
            self.maxima[1] = self.maxima[1].max(s);
        }
        if m > -70.0 {
            let record = &mut self.integrated[bin(m)];
            record[0] += momentary;
            record[1] += 1.0;
            let sum = |from| {
                self.integrated[from..]
                    .iter()
                    .fold([0.0; 2], |[a, b], &[value, count]| [a + value, b + count])
            };
            let [energy, count] = sum(0);
            let threshold = bin(lufs(energy / count) - 10.0 + 0.099_999);
            let [energy, count] = sum(threshold);
            if count >= 1.0 {
                self.current[2] = lufs(energy / count);
            }
            self.measured = (self.samples as f64 / self.rate) as f32;
        }
        if short_ready && s > -70.0 {
            self.lra[bin(s)] += 1.0;
            let count = self.lra.iter().sum::<f64>();
            if count < 2.0 {
                return;
            }
            let energy = self
                .lra
                .iter()
                .zip(self.weights)
                .map(|(count, weight)| count * weight)
                .sum::<f64>();
            let threshold = bin((10.0 * (energy / count).log10() - 20.0) as f32 + 0.099_999);
            let count = self.lra[threshold..].iter().sum::<f64>();
            if count < 2.0 {
                return;
            }
            let mut total = 0.0;
            let mut low = None;
            for (index, count_in_bin) in self.lra.iter().enumerate().skip(threshold) {
                total += count_in_bin;
                if total >= 0.1 * count {
                    low.get_or_insert(index);
                }
                if total >= 0.95 * count {
                    if let Some(low) = low {
                        self.range = (index - low) as f32 * 0.1;
                    }
                    break;
                }
            }
        }
    }
}
