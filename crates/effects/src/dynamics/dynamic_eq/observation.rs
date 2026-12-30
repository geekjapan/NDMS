// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU32, Ordering},
};

use crate::{
    Frame, LayerWaves,
    eq::analyzer::{EqSpectrum, POINTS, fft_size},
    observation::WaveWriter,
};

use super::{BANDS, Band, level_db};

const HEADER: usize = 32;
const LEGACY: usize = 96;

pub(super) struct Meter {
    pub(super) levels: [f64; BANDS],
    pub(super) peaks: [f32; 2],
    wave: WaveWriter<3>,
    readback: Arc<Readback>,
}

struct Readback {
    wave: LayerWaves,
    header: [AtomicU32; HEADER],
    analysis: Mutex<Analysis>,
    controls: AtomicU32,
    reset: AtomicU32,
}

struct Analysis {
    spectrum: EqSpectrum,
    reset: u32,
}

impl Meter {
    pub(super) fn new(rate: f64, latency: usize) -> Self {
        let fft = fft_size(rate);
        let wave = WaveWriter::new([fft; 3]);
        let mut header = [0.0; HEADER];
        header[8..16].fill(-120.0);
        header[16] = rate as f32;
        header[19..21].fill(-120.0);
        header[23] = latency as f32;
        let readback = Arc::new(Readback {
            wave: wave.readback(),
            header: header.map(|value| AtomicU32::new(value.to_bits())),
            analysis: Mutex::new(Analysis {
                spectrum: EqSpectrum::new(rate),
                reset: 0,
            }),
            controls: AtomicU32::new(0),
            reset: AtomicU32::new(0),
        });
        Self {
            levels: [-120.0; BANDS],
            peaks: [0.0; 2],
            wave,
            readback,
        }
    }

    pub(super) fn begin(&mut self) {
        self.wave.begin();
    }

    pub(super) fn sample(&mut self, input: Frame, output: Frame, key: Frame, block: &mut [f32; 2]) {
        for (i, frame) in [input, output, key].into_iter().enumerate() {
            self.wave.push(i, (frame[0] + frame[1]) * 0.5);
            if let Some(peak) = block.get_mut(i) {
                *peak = peak.max(frame[0].abs()).max(frame[1].abs());
            }
        }
    }

    pub(super) fn publish(&mut self, bands: &[Band; BANDS], latency: usize, has_key: bool) {
        self.wave.end();
        let store = |slot: usize, value: f32| {
            self.readback.header[slot].store(value.to_bits(), Ordering::Relaxed);
        };
        for (index, (band, level)) in bands.iter().zip(self.levels).enumerate() {
            store(
                index,
                if band.config.active {
                    band.reduction as f32
                } else {
                    0.0
                },
            );
            store(index + BANDS, level as f32);
        }
        store(19, level_db(f64::from(self.peaks[0])).max(-120.0) as f32);
        store(20, level_db(f64::from(self.peaks[1])).max(-120.0) as f32);
        store(21, u8::from(has_key).into());
        store(23, latency as f32);
    }

    pub(super) fn set_controls(&self, params: &[f32; super::COUNT]) {
        let flags = params[125].round() as u32
            | (u32::from(params[127] >= 0.5) << 2)
            | (u32::from(params[129] >= 0.5) << 3)
            | ((params[136].round() as u32) << 4);
        self.readback.controls.store(flags, Ordering::Release);
    }

    /// The peaks and the spectrum start again. The bands keep their levels
    /// (DynamicEq.cpp:176-186).
    pub(super) fn clear(&mut self) {
        self.wave.reset();
        self.begin();
        self.peaks.fill(0.0);
        for slot in &self.readback.header[19..21] {
            slot.store((-120.0_f32).to_bits(), Ordering::Relaxed);
        }
        self.readback.reset.fetch_add(1, Ordering::Release);
    }

    pub(super) fn reset(&mut self) {
        self.levels.fill(-120.0);
        self.clear();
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
        let extended = output.len() > HEADER + LEGACY;
        if count > 22 {
            output[22] = if extended { POINTS } else { LEGACY } as f32;
        }
        if output.len() <= HEADER {
            return count;
        }

        let Ok(mut analysis) = self.analysis.lock() else {
            return count;
        };
        let Analysis { spectrum, reset } = &mut *analysis;
        let current = self.reset.load(Ordering::Acquire);
        if current != *reset {
            spectrum.reset();
            *reset = current;
        }
        let controls = self.controls.load(Ordering::Acquire);
        let mode = (controls & 3) as usize;
        let peak = controls & 4 != 0;
        let freeze = controls & 8 != 0;
        let has_key = output[21] >= 0.5;
        let speed = [0.35, 1.0, 2.8][((controls >> 4) as usize).min(2)];
        let [valid, key_valid] = spectrum.update(&self.wave, mode, peak, freeze, has_key, speed);
        output[18] = u8::from(valid).into();
        output[24] = u8::from(key_valid).into();
        HEADER + spectrum.write(&mut output[HEADER..], mode, (!extended).then_some(LEGACY))
    }
}
