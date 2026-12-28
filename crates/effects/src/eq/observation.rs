// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU32, Ordering},
};

use super::analyzer::{EqSpectrum, POINTS, fft_size};
use crate::{Frame, LayerWaves, observation::WaveWriter};

const HEADER: usize = 16;

pub(super) struct Meter {
    wave: WaveWriter<3>,
    peaks: [f32; 2],
    readback: Arc<Readback>,
}

struct Readback {
    wave: LayerWaves,
    header: [AtomicU32; HEADER],
    config: AtomicU32,
    reset: AtomicU32,
    analysis: Mutex<(EqSpectrum, u32)>,
}

impl Meter {
    pub(super) fn new(rate: f64, latency: usize) -> Self {
        let wave = WaveWriter::new([fft_size(rate); 3]);
        let mut header = [0.0; HEADER];
        header[..2].fill(-120.0);
        header[3] = rate as f32;
        header[6] = latency as f32;
        header[7] = POINTS as f32;
        let readback = Arc::new(Readback {
            wave: wave.readback(),
            header: header.map(|value| AtomicU32::new(value.to_bits())),
            config: AtomicU32::new(0),
            reset: AtomicU32::new(0),
            analysis: Mutex::new((EqSpectrum::new(rate), 0)),
        });
        Self {
            wave,
            peaks: [0.0; 2],
            readback,
        }
    }

    pub(super) fn controls(&self, mode: f32, peak: f32, freeze: f32, speed: f32) {
        let config = mode.round() as u32
            | (u32::from(peak >= 0.5) << 2)
            | (u32::from(freeze >= 0.5) << 3)
            | ((speed.round() as u32) << 4);
        self.readback.config.store(config, Ordering::Release);
    }

    pub(super) fn begin(&mut self) {
        self.wave.begin();
    }

    pub(super) fn sample(&mut self, input: Frame, output: Frame, key: Frame, peak: &mut f32) {
        *peak = peak.max(input[0].abs()).max(input[1].abs());
        for (index, frame) in [input, output, key].into_iter().enumerate() {
            self.wave.push(index, 0.5 * (frame[0] + frame[1]));
        }
    }

    pub(super) fn silence(&mut self, frames: usize) {
        for layer in 0..3 {
            self.wave.push_repeated(layer, 0.0, frames);
        }
    }

    pub(super) fn end(&mut self, peaks: [f32; 2], decay: f32, auto_db: f32, has_key: bool) {
        self.wave.end();
        for ((held, peak), slot) in self.peaks.iter_mut().zip(peaks).zip(&self.readback.header) {
            *held = peak.max(*held * decay);
            slot.store((20.0 * held.max(1e-6).log10()).to_bits(), Ordering::Relaxed);
        }
        self.readback.header[2].store(auto_db.to_bits(), Ordering::Relaxed);
        let has_key = f32::from(u8::from(has_key));
        self.readback.header[9].store(has_key.to_bits(), Ordering::Relaxed);
    }

    pub(super) fn clear(&mut self) {
        self.peaks = [0.0; 2];
        for slot in &self.readback.header[..2] {
            slot.store((-120.0_f32).to_bits(), Ordering::Relaxed);
        }
        self.readback.reset.fetch_add(1, Ordering::Release);
    }

    pub(super) fn reset(&mut self) {
        self.wave.reset();
        self.clear();
        self.readback.header[9].store(0, Ordering::Relaxed);
    }

    pub(super) fn layers(&self) -> LayerWaves {
        let readback = self.readback.clone();
        LayerWaves::from_static(move |layer, output| {
            if layer == -1 {
                readback.read(output)
            } else {
                0
            }
        })
    }
}

impl Readback {
    fn read(&self, output: &mut [f32]) -> usize {
        let count = output.len().min(HEADER);
        for (sample, slot) in output[..count].iter_mut().zip(&self.header) {
            *sample = f32::from_bits(slot.load(Ordering::Relaxed));
        }
        if output.len() <= HEADER {
            return count;
        }
        let Ok(mut analysis) = self.analysis.lock() else {
            return count;
        };
        let (spectrum, reset) = &mut *analysis;
        let latest = self.reset.load(Ordering::Acquire);
        if *reset != latest {
            spectrum.reset();
            *reset = latest;
        }
        let config = self.config.load(Ordering::Acquire);
        let mode = (config & 3) as usize;
        let peak = config & 4 != 0;
        let freeze = config & 8 != 0;
        let has_key = output[9] >= 0.5;
        let speed = [0.35, 1.0, 2.8][((config >> 4) as usize).min(2)];
        let [valid, key] = spectrum.update(&self.wave, mode, peak, freeze, has_key, speed);
        output[5] = u8::from(valid).into();
        output[8] = u8::from(key).into();
        HEADER + spectrum.write(&mut output[HEADER..], mode, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silent_analyzer_input_preserves_all_history_and_time() {
        let rate = 48_000.0;
        let size = fft_size(rate);
        let mut samplewise = Meter::new(rate, 0);
        let mut batched = Meter::new(rate, 0);
        let mut expected = vec![vec![0.0; size]; 3];
        let mut actual = expected.clone();
        let mut end = 0;

        for frames in [0, size / 2, size / 2, size + 7, 23] {
            for meter in [&mut samplewise, &mut batched] {
                meter.begin();
                meter.sample([0.5; 2], [0.25; 2], [-0.125; 2], &mut 0.0);
                meter.end([0.5, 0.25], 0.99, 0.0, true);
                meter.begin();
            }
            for _ in 0..frames {
                samplewise.sample([0.0; 2], [0.0; 2], [0.0; 2], &mut 0.0);
            }
            batched.silence(frames);
            for meter in [&mut samplewise, &mut batched] {
                meter.end([0.0; 2], 0.98, 0.0, false);
            }

            end += frames + 1;
            assert_eq!(
                samplewise.readback.wave.read_aligned(&mut expected),
                Some(end)
            );
            assert_eq!(batched.readback.wave.read_aligned(&mut actual), Some(end));
            assert_eq!(expected, actual);
            let mut previous = [0.0; HEADER];
            let mut current = [0.0; HEADER];
            samplewise.readback.read(&mut previous);
            batched.readback.read(&mut current);
            assert_eq!(previous.map(f32::to_bits), current.map(f32::to_bits));
        }
    }
}
