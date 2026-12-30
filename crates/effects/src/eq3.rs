// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's Eq3.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::fast_math::{db_to_linear, exp2, log2};
use crate::{
    DeviceState, DspPrepareSpec, EffectError, Frame, Fused, LayerWaves, ProcessContext, Processor,
    ScopeLayout, observation::WaveWriter,
};
use std::f64::consts::{PI, SQRT_2};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU32, Ordering},
};

use crate::eq::analyzer::{Analyzer, POINTS, fft_size};

const DEFAULTS: [f32; 12] = [
    0.8, 0.8, 0.8, 0.0, 0.0, 0.0, 0.4363, 0.4491, 0.0, 0.5, 1.0, 0.0,
];

pub(crate) fn prepare(
    _id: &str,
    state: &DeviceState<'_>,
    spec: DspPrepareSpec,
) -> Result<Box<dyn Processor>, EffectError> {
    let mut params = state
        .parameters(DEFAULTS)?
        .map(|value| value.clamp(0.0, 1.0));
    if state.params.len() <= 10 {
        params[10] = 0.0;
    }
    let rate = spec.sample_rate;
    Ok(Box::new(Eq3 {
        params,
        rate,
        smooth: (1.0 - (-1.0 / (0.005 * rate)).exp()) as f32,
        bands: None,
        sections: Default::default(),
        quiet_frames: 0,
        meter: None,
    }))
}

#[derive(Clone, Copy, Default)]
struct Section {
    first: f64,
    second: f64,
}

#[derive(Clone, Copy)]
struct Coefficients {
    a1: f64,
    a2: f64,
    a3: f64,
    damping: f64,
}

impl Coefficients {
    fn new(rate: f64, frequency: f64, damping: f64) -> Self {
        let g = (PI * frequency / rate).tan();
        let a1 = 1.0 / (1.0 + g * (g + damping));
        Self {
            a1,
            a2: g * a1,
            a3: g * g * a1,
            damping,
        }
    }
}

impl Section {
    fn run(&mut self, input: f64, coef: Coefficients) -> [f64; 2] {
        let v3 = input - self.second;
        let v1 = coef.a1 * self.first + coef.a2 * v3;
        let low = self.second + coef.a2 * self.first + coef.a3 * v3;
        self.first = 2.0 * v1 - self.first;
        self.second = 2.0 * low - self.second;
        [low, input - coef.damping * v1 - low]
    }
}

fn cascade(mut input: f64, state: &mut [Section; 4], coeffs: &[Coefficients], pick: usize) -> f64 {
    for (section, coef) in state.iter_mut().zip(coeffs) {
        input = section.run(input, *coef)[pick];
    }
    input
}

struct Eq3 {
    params: [f32; 12],
    rate: f64,
    smooth: f32,
    bands: Option<[f32; 3]>,
    sections: [[[Section; 4]; 6]; 2],
    quiet_frames: usize,
    meter: Option<Meter>,
}

const HEADER: usize = 16;

fn db(peak: f32) -> f32 {
    20.0 * peak.max(1e-6).log10()
}

struct Meter {
    wave: WaveWriter<1>,
    levels: [f32; 5],
    view: Arc<Readback>,
}

struct Readback {
    wave: LayerWaves,
    header: [AtomicU32; HEADER],
    reset: AtomicU32,
    spectrum: Mutex<Spectrum>,
}

struct Spectrum {
    analyzer: Analyzer,
    samples: [Vec<f32>; 1],
    reset: u32,
}

impl Readback {
    fn read(&self, output: &mut [f32]) -> usize {
        let first = output.len().min(HEADER);
        for (sample, value) in output[..first].iter_mut().zip(&self.header) {
            *sample = f32::from_bits(value.load(Ordering::Relaxed));
        }
        if output.len() <= HEADER {
            return first;
        }
        let Ok(mut spectrum) = self.spectrum.lock() else {
            return first;
        };
        let Spectrum {
            analyzer,
            samples,
            reset,
        } = &mut *spectrum;
        let current = self.reset.load(Ordering::Acquire);
        if current != *reset {
            analyzer.reset();
            *reset = current;
        }
        if let Some(cursor) = self.wave.read_aligned(samples) {
            analyzer.analyze(
                &samples[0],
                cursor,
                false,
                1.0,
                crate::observation::clock::meter_now(),
            );
        }
        output[7] = f32::from(u8::from(analyzer.valid()));
        let length = (output.len() - HEADER).min(POINTS);
        output[HEADER..][..length].copy_from_slice(&analyzer.curve()[..length]);
        HEADER + length
    }
}

impl Meter {
    fn clear(&mut self) {
        self.levels = [0.0; 5];
        for level in &self.view.header[..5] {
            level.store((-120.0_f32).to_bits(), Ordering::Relaxed);
        }
        self.view.reset.fetch_add(1, Ordering::Release);
    }
}

/// Format the authored EQ-3 controls without initializing an audio processor.
pub fn eq3_summary(p: &[f32; 12]) -> String {
    use std::fmt::Write;
    let hz = |value: f64| {
        if value >= 1000.0 {
            format!("{:.1} kHz", value / 1000.0)
        } else {
            format!("{value:.0} Hz")
        }
    };
    let frequency = |low: f64, high: f32, value: f32| low * f64::from(exp2(value * log2(high)));
    let stages = if p[8] >= 0.5 { 8 } else { 4 };
    let mut text = format!(
        "LR{stages} {} dB/oct - low/mid {} - mid/high {}",
        stages * 6,
        hz(frequency(50.0, 40.0, p[6])),
        hz(frequency(500.0, 36.0, p[7]))
    );
    let isolator = p[10] >= 0.5;
    let offset = if isolator { 24.0 } else { 15.0 };
    for (band, name) in ["low", "mid", "high"].into_iter().enumerate() {
        if p[3 + band] >= 0.5 {
            let _ = write!(text, " | {name} kill");
        } else {
            let _ = write!(text, " | {name} {:+.1} dB", 30.0 * p[band] - offset);
        }
    }
    let law = if isolator {
        "isolator -24..+6 dB"
    } else {
        "classic +-15 dB"
    };
    let _ = write!(
        text,
        " | range {law} | output {:+.1} dB",
        (p[9] - 0.5) * 48.0
    );
    text
}

impl Processor for Eq3 {
    fn is_idle(&self) -> bool {
        self.quiet_frames > 16_384
    }

    fn reset(&mut self) {
        self.bands = None;
        self.sections = Default::default();
        self.quiet_frames = 0;
        if let Some(meter) = &mut self.meter {
            meter.wave.reset();
            meter.clear();
        }
    }

    fn scope_layout(&self) -> Option<ScopeLayout> {
        Some(ScopeLayout::Deferred)
    }

    fn scope_cpu_index(&self) -> Option<usize> {
        Some(6)
    }

    fn swap_prepared_observation(&mut self, previous: &mut dyn Processor) -> bool {
        crate::swap_meter(self, previous, |effect| &mut effect.meter).is_some()
    }

    fn enable_scope_sampling(&mut self) {
        self.meter.get_or_insert_with(|| {
            let fft = fft_size(self.rate);
            let wave = WaveWriter::new([fft]);
            let mut header = [0.0; HEADER];
            header[..5].fill(-120.0);
            header[5] = self.rate as f32;
            header[11..14].fill(1.0);
            header[14] = POINTS as f32;
            let view = Arc::new(Readback {
                wave: wave.readback(),
                header: header.map(|value| AtomicU32::new(value.to_bits())),
                reset: AtomicU32::new(0),
                spectrum: Mutex::new(Spectrum {
                    analyzer: Analyzer::new(self.rate),
                    samples: [vec![0.0; fft]],
                    reset: 0,
                }),
            });
            Meter {
                wave,
                levels: [0.0; 5],
                view,
            }
        });
    }

    fn observed_layers(&self) -> Option<LayerWaves> {
        let view = Arc::clone(&self.meter.as_ref()?.view);
        Some(LayerWaves::from_static(move |layer, output| {
            if layer == -1 { view.read(output) } else { 0 }
        }))
    }

    fn device_action(&mut self, id: u32, _index: i32, _value: f32) -> bool {
        if id != 0 {
            return false;
        }
        if let Some(meter) = &mut self.meter {
            meter.clear();
        }
        true
    }

    fn parameter_count(&self) -> u32 {
        DEFAULTS.len() as u32
    }

    fn device_text(&self, id: i32) -> Option<String> {
        (id == 0).then(|| eq3_summary(&self.params))
    }

    fn device_text_observed(
        &self,
        id: i32,
        observer: Option<&crate::EffectObserver>,
    ) -> Option<String> {
        use crate::device_text::{frequency, level, peak_db, scope};
        use std::fmt::Write;
        if id != 1 {
            return self.device_text(id);
        }
        let sc = scope::<16>(observer)?;
        let mut text = format!("in {} dBFS - out {} dBFS", level(sc[0]), level(sc[1]));
        for (index, name) in ["low", "mid", "high"].into_iter().enumerate() {
            let _ = write!(
                text,
                " | {name} {} dBFS (gain now {} dB)",
                level(sc[2 + index]),
                level(peak_db(sc[11 + index]))
            );
        }
        let _ = write!(
            text,
            " | crossovers {} / {} | CPU {:.2} %",
            frequency(f64::from(sc[9])),
            frequency(f64::from(sc[10])),
            sc[6] * 100.0
        );
        Some(text)
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        self.params[index as usize] = value.clamp(0.0, 1.0);
        self.quiet_frames = 0;
    }

    fn process(&mut self, frames: &mut [Frame], _context: ProcessContext<'_>) {
        let silent = frames.iter().flatten().all(|value| value.abs() <= 1.0e-5);
        if silent && self.is_idle() {
            return;
        }
        let nyquist_limit = 20_000.0_f64.min(self.rate * 0.45);
        let high = (500.0 * f64::from(exp2(self.params[7] * log2(36.0)))).min(nyquist_limit);
        let low = (50.0 * f64::from(exp2(self.params[6] * log2(40.0)))).min(high * 0.98);
        let lr8 = self.params[8] >= 0.5;
        let damping = if lr8 {
            &[
                1.847_759_065,
                0.765_366_864_7,
                1.847_759_065,
                0.765_366_864_7,
            ][..]
        } else {
            &[SQRT_2; 2][..]
        };
        let coefficients = [low, high].map(|frequency| {
            std::array::from_fn::<Coefficients, 4, _>(|i| {
                Coefficients::new(self.rate, frequency, damping[i % damping.len()])
            })
        });
        let low_coeffs = &coefficients[0][..damping.len()];
        let high_coeffs = &coefficients[1][..damping.len()];
        let isolator = self.params[10] >= 0.5;
        let target = [0, 1, 2].map(|band| {
            let knob = self.params[band];
            if self.params[band + 3] >= 0.5 {
                0.0
            } else if isolator {
                db_to_linear(knob.fma(30.0, -24.0))
            } else {
                db_to_linear((knob - 0.5) * 30.0)
            }
        });
        let bands = self.bands.get_or_insert(target);
        let output_gain = f64::from(db_to_linear((self.params[9] - 0.5) * 48.0));
        let mut peak = 0.0_f32;
        let mut levels = [0.0_f32; 5];
        if let Some(meter) = &mut self.meter {
            meter.wave.begin();
        }
        for frame in frames.iter_mut() {
            for (gain, target) in bands.iter_mut().zip(target) {
                *gain = (target - *gain).fma(self.smooth, *gain);
            }
            for (channel, sample) in frame.iter_mut().enumerate() {
                if self.meter.is_some() {
                    levels[0] = levels[0].max(sample.abs());
                }
                let sections = &mut self.sections[channel];
                let low = cascade(f64::from(*sample), &mut sections[0], low_coeffs, 0);
                let rest = cascade(f64::from(*sample), &mut sections[1], low_coeffs, 1);
                let mid = cascade(rest, &mut sections[2], high_coeffs, 0);
                let high = cascade(rest, &mut sections[3], high_coeffs, 1);
                let low = cascade(low, &mut sections[4], high_coeffs, 0)
                    + cascade(low, &mut sections[5], high_coeffs, 1);
                let shaped = [
                    f64::from(bands[0]) * low,
                    f64::from(bands[1]) * mid,
                    f64::from(bands[2]) * high,
                ];
                *sample = (output_gain * (shaped[0] + shaped[1] + shaped[2])) as f32;
                if self.meter.is_some() {
                    for (level, sample) in levels[2..].iter_mut().zip(shaped) {
                        *level = level.max(sample.abs() as f32);
                    }
                }
                peak = peak.max(sample.abs());
            }
            if let Some(meter) = &mut self.meter {
                meter.wave.push(0, 0.5 * (frame[0] + frame[1]));
            }
        }
        if let Some(meter) = &mut self.meter {
            meter.wave.end();
            levels[1] = peak;
            let fall = (-(frames.len() as f64) / (0.3 * self.rate)).exp() as f32;
            for ((hold, level), slot) in meter.levels.iter_mut().zip(levels).zip(&meter.view.header)
            {
                *hold = level.max(*hold * fall);
                slot.store(db(*hold).to_bits(), Ordering::Relaxed);
            }
            for (slot, value) in meter.view.header[9..14].iter().zip([
                low as f32,
                high as f32,
                bands[0],
                bands[1],
                bands[2],
            ]) {
                slot.store(value.to_bits(), Ordering::Relaxed);
            }
        }
        self.quiet_frames = if silent && peak <= 1.0e-5 {
            self.quiet_frames.saturating_add(frames.len())
        } else {
            0
        };
    }
}
