// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's EngineRecordingInputs.cpp at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::{collections::VecDeque, f64::consts::PI, sync::OnceLock};

use super::Frame;

const ZERO_CROSSINGS: usize = 20;
const POINTS_PER_CROSSING: usize = 256;
const TABLE_END: usize = ZERO_CROSSINGS * POINTS_PER_CROSSING;
const MAX_HALF: usize = 160;

pub(super) struct Resampler {
    ratio: f64,
    half: usize,
    table_scale: f64,
    position: f64,
    fill_average: Option<f64>,
}

impl Resampler {
    pub(super) fn new(ratio: f64) -> Self {
        let cutoff = ratio
            .recip()
            .clamp(ZERO_CROSSINGS as f64 / MAX_HALF as f64, 1.0);
        Self {
            ratio,
            half: ((ZERO_CROSSINGS as f64 / cutoff).ceil() as usize).min(MAX_HALF),
            table_scale: cutoff * POINTS_PER_CROSSING as f64,
            position: 0.0,
            fill_average: None,
        }
    }

    pub(super) fn ratio(&self) -> f64 {
        self.ratio
    }

    pub(super) fn history(&self) -> usize {
        self.position as usize
    }

    pub(super) fn discard_front(&mut self, count: usize) {
        if count > self.history() {
            self.position = 0.0;
            self.fill_average = None;
        } else {
            self.position -= count as f64;
        }
    }

    pub(super) fn read(
        &mut self,
        queue: &mut VecDeque<Frame>,
        output: &mut [Frame],
        rate: f64,
        block: usize,
    ) {
        let need = (output.len() as f64 * self.ratio).ceil() + self.half as f64 + 1.0;
        let block = block as f64;
        let target_fill = need + block;
        let mut queued = queue.len() as f64 - self.position;
        if queued > need + 4.0 * block + 256.0 {
            let stale = (queued - target_fill) as usize;
            queue.drain(..stale);
            queued -= stale as f64;
            self.fill_average = Some(queued);
        }
        if self.fill_average.is_none() && queued < target_fill {
            return;
        }

        // The deadband keeps callback-sized queue fluctuations from modulating pitch.
        let average = self.fill_average.get_or_insert(queued);
        *average += (queued - *average) * (output.len() as f64 / (0.5 * rate)).min(1.0);
        let error = *average - (need + 1.5 * block);
        let band = 0.5 * block;
        let excess = error - error.clamp(-band, band);
        let correction = (excess / (2.0 * self.ratio * rate)).clamp(-0.002, 0.002);
        let step = self.ratio * (1.0 + correction);

        let table = sinc_table();
        for target in output {
            let center = self.history();
            if center.saturating_add(self.half) >= queue.len() {
                self.fill_average = None;
                break;
            }
            let fraction = self.position.fract();
            let mut sum = [0.0; 2];
            let mut weight = 0.0;
            for tap in 1 - self.half as isize..=self.half as isize {
                let lookup =
                    ((tap as f64 - fraction).abs() * self.table_scale).min(TABLE_END as f64);
                let index = lookup as usize;
                let mix = lookup.fract() as f32;
                let coefficient = table[index] + (table[index + 1] - table[index]) * mix;
                weight += coefficient;
                if let Some(source) = center.checked_add_signed(tap) {
                    let [left, right] = queue[source];
                    sum[0] += coefficient * left;
                    sum[1] += coefficient * right;
                }
            }
            if weight != 0.0 {
                *target = sum.map(|sample| sample / weight);
            }
            self.position += step;
        }

        let consumed = self.history().saturating_sub(self.half - 1);
        let consumed = consumed.min(queue.len().saturating_sub(self.half));
        queue.drain(..consumed);
        self.position -= consumed as f64;
    }
}

fn sinc_table() -> &'static [f32; TABLE_END + 2] {
    static TABLE: OnceLock<[f32; TABLE_END + 2]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let beta = 7.0;
        let window_scale = bessel_i0(beta);
        let mut table = [0.0; TABLE_END + 2];
        for (index, value) in table[..TABLE_END].iter_mut().enumerate() {
            let x = index as f64 / POINTS_PER_CROSSING as f64;
            let r = x / ZERO_CROSSINGS as f64;
            let angle = PI * x;
            let sinc = if index == 0 { 1.0 } else { angle.sin() / angle };
            *value = (sinc * bessel_i0(beta * (1.0 - r * r).sqrt()) / window_scale) as f32;
        }
        table
    })
}

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    for k in 1..64 {
        let scaled = x / (2.0 * f64::from(k));
        term *= scaled * scaled;
        sum += term;
        if term <= 1e-12 * sum {
            break;
        }
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retains_a_stereo_window_between_reads_and_rebuilds_after_underrun() {
        let mut resampler = Resampler::new(2.0);
        let sample = [0.25, -0.5];
        let mut queue = VecDeque::from(vec![sample; 360]);
        let mut output = [[0.0; 2]; 100];

        resampler.read(&mut queue, &mut output, 48_000.0, 64);
        assert_eq!(resampler.history(), resampler.half - 1);
        assert!(queue.len() < 360);
        assert_eq!(output[50], sample);

        output.fill([0.0; 2]);
        resampler.read(&mut queue, &mut output, 48_000.0, 64);
        assert!(resampler.fill_average.is_none());
        assert_eq!(output[0], sample);
        assert_eq!(output[99], [0.0; 2]);

        output.fill([0.0; 2]);
        resampler.read(&mut queue, &mut output, 48_000.0, 64);
        assert_eq!(output, [[0.0; 2]; 100]);

        queue.extend([sample; 300]);
        resampler.read(&mut queue, &mut output, 48_000.0, 64);
        assert_eq!(output, [sample; 100]);
    }
}
