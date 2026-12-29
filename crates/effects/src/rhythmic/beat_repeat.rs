// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota devices/src/effects/beat_repeat/BeatRepeat.cpp and BeatRepeat.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f64::consts::PI;

use crate::idle::QuietFrames;
use crate::{DeviceState, EffectError, Frame, ProcessContext, Processor};

use super::{exp_map, parameter_index, parameters, steps};

const DEFAULTS: [f32; 21] = [
    0.6, 0.0, 0.4, 0.0, 1.0, 0.5, 0.5, 0.0, 0.5, 0.0, 0.0, 0.5, 0.5, 0.5, 1.0, 0.0, 0.0, 0.0, 0.5,
    0.0, 0.0,
];
const NAMES: [&str; 21] = [
    "Interval",
    "Offset",
    "Grid",
    "Variation",
    "Chance",
    "Gate",
    "Pitch",
    "Pitch Decay",
    "Volume",
    "Decay",
    "Filter On",
    "Filter Freq",
    "Filter Width",
    "Mode",
    "Mix",
    "Repeat",
    "Latch",
    "Triplet",
    "Filter Type",
    "Filter Narrow",
    "View",
];
const SEED: u32 = 0x2F6E10A3;

pub(super) fn prepare(
    state: &DeviceState<'_>,
    rate: f64,
) -> Result<Box<dyn Processor>, EffectError> {
    let params = parameters(state, DEFAULTS)?;
    let ring_len = ((rate * 6.0) as usize).next_power_of_two().max(32);
    let mut ring = Vec::new();
    ring.try_reserve_exact(ring_len)
        .map_err(|_| EffectError::Invalid("Beat Repeat capture buffer too large".into()))?;
    ring.resize(ring_len, [0.0; 2]);
    Ok(Box::new(BeatRepeat {
        quiet: QuietFrames::default(),
        params,
        rate,
        ring,
        write: 0,
        interval: None,
        meter_phase: 0.0,
        meter: None,
        burst: None,
        manual: false,
        rng: SEED,
        crossfade: 0.0,
        gate_dry: 0.0,
        filter_state: [[0.0; 2]; 2],
    }))
}

struct BeatRepeat {
    quiet: QuietFrames,
    params: [f32; 21],
    rate: f64,
    ring: Vec<Frame>,
    write: usize,
    interval: Option<f64>,
    meter_phase: f32,
    meter: Option<Box<RepeatMeter>>,
    burst: Option<Burst>,
    manual: bool,
    rng: u32,
    crossfade: f32,
    gate_dry: f32,
    filter_state: [[f64; 2]; 2],
}

struct Burst {
    forced: bool,
    base: usize,
    slice: f64,
    gate: usize,
    elapsed: usize,
    pass: usize,
    phase: f64,
    speed: f64,
    gain: f64,
    filter: Option<RepeatFilter>,
}

struct RepeatFilter {
    hz: f64,
    octaves: f64,
    mode: usize,
    g: f64,
    k: f64,
    a: f64,
}

struct RepeatMeter {
    timelining: bool,
    levels: [f32; 3],
    cells: [[f32; 64]; 3],
    wave: [f32; 128],
    clock: [f32; 8],
    cell: usize,
    wave_column: usize,
    started: usize,
    skipped: usize,
    slice_beats: f32,
    pitch: f32,
    filter: [f32; 2],
}

impl Default for RepeatMeter {
    fn default() -> Self {
        Self {
            timelining: false,
            levels: [0.0; 3],
            cells: [[-120.0; 64], [0.0; 64], [0.0; 64]],
            wave: [0.0; 128],
            clock: [0.0, 8.0, 4.0, 120.0, 1.0, 1.0, 4.0, 0.0],
            cell: usize::MAX,
            wave_column: usize::MAX,
            started: 0,
            skipped: 0,
            slice_beats: 0.25,
            pitch: 0.0,
            filter: [0.0; 2],
        }
    }
}

fn repeat_db(level: f32) -> f32 {
    20.0 * level.max(1e-6).log10()
}

impl BeatRepeat {
    fn random(&mut self) -> f32 {
        self.rng = self.rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.rng >> 8) as f32 / 16_777_216.0
    }

    fn start_burst(&mut self, interval: f64, spb: f64, forced: bool) {
        let grid = steps(self.params[2], 5);
        let triplet = grid >= 4 || self.params[17] >= 0.5;
        let grid = if grid >= 4 { grid - 3 } else { grid };
        let mut beats = [1.0, 0.5, 0.25, 0.125][grid] * if triplet { 2.0 / 3.0 } else { 1.0 };
        let variation = steps(self.params[3], 6) as i32;
        if variation > 0 {
            let displacement =
                (self.random() * (2 * variation + 1) as f32).floor() as i32 - variation;
            beats = (beats * 2.0_f64.powi(-displacement)).clamp(1.0 / 16.0, 2.0);
        }
        let slice = (beats * spb).clamp(16.0, (self.ring.len() - 5) as f64);
        let gate = (steps(self.params[5], 16) as f64 / 16.0 * interval * spb).max(slice) as usize;
        if let Some(meter) = &mut self.meter {
            meter.started = meter.started.saturating_add(1);
            meter.slice_beats = (slice / spb) as f32;
            meter.pitch = 0.0;
            meter.filter = [0.0; 2];
        }
        self.burst = Some(Burst {
            forced,
            base: self.write,
            slice,
            gate,
            elapsed: 0,
            pass: 1,
            phase: 0.0,
            speed: 1.0,
            gain: 1.0,
            filter: None,
        });
    }
}

impl Burst {
    fn advance_pass(&mut self, params: &[f32; 21], rate: f64) {
        self.pass += 1;
        let repeats = (self.pass - 2) as f64;
        let base = (f64::from(params[6]) - 0.5) * 24.0;
        let pitch = base - f64::from(params[7]) * 6.0 * repeats;
        self.speed = 2.0_f64.powf(pitch / 12.0);
        self.gain = (1.0 - f64::from(params[9]) * 0.55).powf((self.pass - 1) as f64);
        self.filter = (params[10] >= 0.5).then(|| {
            let mut octaves = 0.5 + f64::from(params[12]) * 3.0;
            let mut hz = exp_map(params[11], 50.0, 18000.0);
            if params[19] >= 0.5 {
                octaves *= 0.75_f64.powf(repeats);
                hz *= 2.0_f64.powf((pitch - base) / 12.0);
            }
            let width = 2.0_f64.powf(octaves.max(0.2));
            let mode = steps(params[18], 2);
            let q = width.sqrt() / (width - 1.0);
            let q = if mode == 1 { q } else { q.max(0.5) };
            let g = (PI * hz.clamp(20.0, 20000.0).min(rate * 0.45) / rate).tan();
            let k = 1.0 / q;
            RepeatFilter {
                hz,
                octaves: octaves.max(0.2),
                mode,
                g,
                k,
                a: 1.0 / (1.0 + g * (g + k)),
            }
        });
    }
}

impl RepeatFilter {
    fn run(&self, input: f32, [ic1, ic2]: &mut [f64; 2]) -> f32 {
        let v3 = f64::from(input) - *ic2;
        let v1 = self.a * *ic1 + self.a * self.g * v3;
        let v2 = *ic2 + self.g * v1;
        *ic1 = 2.0 * v1 - *ic1;
        *ic2 = 2.0 * v2 - *ic2;
        match self.mode {
            0 => v2 as f32,
            1 => (self.k * v1) as f32,
            _ => (f64::from(input) - self.k * v1 - v2) as f32,
        }
    }
}

impl Processor for BeatRepeat {
    fn is_idle(&self) -> bool {
        self.quiet.elapsed(0)
    }

    fn device_text(&self, id: i32) -> Option<String> {
        use std::fmt::Write;
        if id != 0 {
            return None;
        }
        let p = self.params;
        let mode = ["Mix", "Insert", "Gate"][steps(p[13], 2)];
        let interval = ["1/8", "1/4", "1/2", "1 bar", "2 bars", "4 bars"][steps(p[0], 5)];
        let grid = steps(p[2], 5);
        let name = ["1/4", "1/8", "1/16", "1/32"][if grid >= 4 { grid - 3 } else { grid }];
        let tuplet = if grid >= 4 || p[17] >= 0.5 { "T" } else { "" };
        let mut text = format!(
            "{mode} - every {interval} - grid {name}{tuplet} - offset {}/16 - gate {}/16 - chance {:.0} %",
            steps(p[1], 16) % 16,
            steps(p[5], 16),
            p[4] * 100.0
        );
        let variation = steps(p[3], 6);
        if variation > 0 {
            let _ = write!(text, " - variation +/-{variation} steps");
        }
        let _ = write!(text, " - pitch {:+.0} st", (f64::from(p[6]) - 0.5) * 24.0);
        if p[7] > 0.001 {
            let _ = write!(text, " (-{:.1} st per repeat)", p[7] * 6.0);
        }
        let _ = write!(
            text,
            " - decay {:.0} % - volume {:+.1} dB",
            p[9] * 100.0,
            (p[8] - 0.5) * 24.0
        );
        if p[10] >= 0.5 {
            let kind = ["LP", "BP", "HP"][steps(p[18], 2)];
            let frequency = crate::device_text::frequency(exp_map(p[11], 50.0, 18000.0));
            let narrowing = if p[19] >= 0.5 { ", narrowing" } else { "" };
            let _ = write!(
                text,
                " - {kind} filter {frequency}, {:.1} oct{narrowing}",
                0.5 + p[12] * 3.0
            );
        }
        let _ = write!(text, " - mix {:.0} %", p[14] * 100.0);
        if p[15] >= 0.5 {
            text.push_str(" - REPEAT held");
        }
        if p[16] >= 0.5 {
            text.push_str(" - latch");
        }
        Some(text)
    }

    fn device_text_observed(
        &self,
        id: i32,
        observer: Option<&crate::EffectObserver>,
    ) -> Option<String> {
        use crate::device_text::{frequency, scope};
        if id != 1 {
            return self.device_text(id);
        }
        let sc = scope::<32>(observer)?;
        let state = ["idle", "capturing", "repeating"][(sc[3].round() as usize).min(2)];
        let passes = if sc[5] > 0.5 {
            (sc[5] as i32).to_string()
        } else {
            "held".into()
        };
        let transport = if sc[24] > 0.5 { "playing" } else { "stopped" };
        let beats = if sc[10].abs() >= 1.0 {
            format!("{:.2}", sc[10])
        } else {
            format!("{:.3}", sc[10])
        };
        let beats = beats.trim_end_matches('0').trim_end_matches('.');
        Some(format!(
            "{state} - pass {} of {passes} - slice {:.0} ms ({beats} beats) - repeat gain {:.2} - pitch {:+.1} st - filter {} {:.1} oct - in {:.1} dB - repeat {:.1} dB - out {:.1} dB - bar {:.0} beat {:.2} - {:.0} bursts, {:.0} skipped since reset - {transport}",
            sc[4] as i32,
            sc[11],
            sc[19],
            sc[20],
            frequency(f64::from(sc[21])),
            sc[22],
            sc[0],
            sc[1],
            sc[2],
            sc[13],
            sc[14],
            sc[23],
            sc[29]
        ))
    }

    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        let silent = crate::quiet_audio(frames);
        let bar = if context.beats_per_bar.is_finite() && context.beats_per_bar > 0.0 {
            context.beats_per_bar
        } else {
            4.0
        };
        let interval = [0.5, 1.0, 2.0, bar, 2.0 * bar, 4.0 * bar][steps(self.params[0], 5)];
        let offset = (steps(self.params[1], 16) % 16) as f64 / 16.0 * interval;
        let chance = self.params[4];
        let mode = steps(self.params[13], 2);
        let mix = self.params[14];
        let hold = self.params[15] >= 0.5;
        let volume = 10.0_f32.powf((self.params[8] - 0.5) * 24.0 / 20.0);
        let crossfade_step = (1.0 / (0.003 * self.rate).max(1.0)) as f32;
        let fade = (0.0015 * self.rate).max(8.0);
        let spb = self.rate * 60.0 / context.bpm.max(1.0);
        let mask = self.ring.len() - 1;
        let meter_release = (-1.0 / (0.080 * self.rate)).exp() as f32;
        if let Some(meter) = &mut self.meter {
            meter.timelining = context.playing;
            meter.clock[1] = (2.0 * interval) as f32;
            meter.clock[2] = interval as f32;
            meter.clock[3] = context.bpm as f32;
            meter.clock[6] = bar as f32;
        }

        for (i, frame) in frames.iter_mut().enumerate() {
            let input = *frame;
            self.ring[self.write] = input;
            let beat = context.beat + i as f64 / spb;
            let relative = (beat - offset) / interval;
            let index = relative.floor();
            if relative.is_finite() {
                self.meter_phase = (relative - index) as f32;
            }
            if context.playing {
                if self.interval.is_some_and(|previous| index > previous) && !hold {
                    if chance > 0.0 && self.random() < chance {
                        self.start_burst(interval, spb, false);
                    } else if let Some(meter) = &mut self.meter {
                        meter.skipped = meter.skipped.saturating_add(1);
                    }
                }
                self.interval = Some(index);
            } else {
                self.interval = None;
                if self.burst.as_ref().is_some_and(|burst| !burst.forced) {
                    self.burst = None;
                }
            }

            if std::mem::take(&mut self.manual) {
                self.start_burst(interval, spb, false);
            }

            if hold {
                if self.burst.is_none() {
                    self.start_burst(interval, spb, true);
                }
                if let Some(burst) = &mut self.burst {
                    burst.forced = true;
                }
            } else if self.burst.as_ref().is_some_and(|burst| burst.forced) {
                self.burst = None;
            }

            let mut wet = [0.0; 2];
            let mut repeating = false;
            if let Some(burst) = &mut self.burst {
                if burst.pass == 1 {
                    if burst.elapsed + 1 >= burst.slice as usize {
                        burst.advance_pass(&self.params, self.rate);
                    }
                } else {
                    repeating = true;
                    let position = burst.base as f64 + burst.phase;
                    let first = position as usize & mask;
                    let second = (first + 1) & mask;
                    let fraction = position.fract();
                    let edge = (burst.phase / fade)
                        .min((burst.slice - burst.phase) / fade)
                        .clamp(0.0, 1.0);
                    let gain = (burst.gain * edge) as f32 * volume;
                    for (channel, output) in wet.iter_mut().enumerate() {
                        let sample = (f64::from(self.ring[first][channel]) * (1.0 - fraction)
                            + f64::from(self.ring[second][channel]) * fraction)
                            as f32;
                        *output = burst.filter.as_ref().map_or(sample, |filter| {
                            filter.run(sample, &mut self.filter_state[channel])
                        }) * gain;
                    }
                    burst.phase += burst.speed;
                    if burst.phase >= burst.slice {
                        burst.phase -= burst.slice;
                        burst.advance_pass(&self.params, self.rate);
                    }
                }
                if !burst.forced {
                    burst.elapsed += 1;
                    if burst.elapsed >= burst.gate {
                        self.burst = None;
                    }
                } else if burst.pass == 1 {
                    burst.elapsed += 1;
                }
            }
            self.crossfade = fade_toward(self.crossfade, repeating, crossfade_step);
            let dry_gain = match mode {
                0 => 1.0,
                1 => 1.0 - self.crossfade,
                _ => {
                    let capturing = self.burst.as_ref().is_some_and(|burst| burst.pass == 1);
                    self.gate_dry = fade_toward(self.gate_dry, capturing, crossfade_step);
                    self.gate_dry
                }
            };
            for (dry, wet) in frame.iter_mut().zip(wet) {
                *dry = *dry * (1.0 - mix) + (*dry * dry_gain + wet) * mix;
            }
            if let Some(meter) = &mut self.meter {
                let signal = |frame: Frame| frame[0].abs().max(frame[1].abs());
                let input = signal(input);
                for (previous, value) in
                    meter
                        .levels
                        .iter_mut()
                        .zip([input, signal(wet), signal(*frame)])
                {
                    *previous = if value > *previous {
                        value
                    } else {
                        value + meter_release * (*previous - value)
                    };
                }
                if let Some(burst) = &self.burst {
                    meter.pitch = (12.0 * burst.speed.log2()) as f32;
                    meter.filter = burst
                        .filter
                        .as_ref()
                        .map_or([0.0; 2], |filter| [filter.hz as f32, filter.octaves as f32]);
                }
                if meter.timelining && beat >= 0.0 {
                    let phase = (beat / (2.0 * interval)).fract();
                    let cell = (phase * 64.0) as usize;
                    let col = ((beat / interval).fract() * 128.0) as usize;
                    let kind = match self.burst.as_ref() {
                        None => 0.0,
                        Some(burst) if burst.pass == 1 => 1.0,
                        Some(_) => 2.0,
                    };
                    let gain = self.burst.as_ref().map_or(0.0, |burst| burst.gain as f32);
                    let cells = &mut meter.cells;
                    if cell != meter.cell {
                        cells[0][cell] = -120.0;
                        cells[1][cell] = 0.0;
                        meter.cell = cell;
                    }
                    cells[0][cell] = cells[0][cell].max(repeat_db(input));
                    cells[1][cell] = cells[1][cell].max(kind);
                    cells[2][cell] = gain;
                    if col != meter.wave_column {
                        meter.wave[col] = 0.0;
                        meter.wave_column = col;
                    }
                    meter.wave[col] = meter.wave[col].max(input);
                    meter.clock[0] = phase as f32;
                    meter.clock[4] = (beat / bar).floor() as f32 + 1.0;
                    meter.clock[5] = (beat % bar) as f32 + 1.0;
                }
            }
            self.write = (self.write + 1) & mask;
        }
        self.quiet.observe(
            frames.len(),
            silent && !context.playing && self.burst.is_none(),
        );
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::Truncated(352))
    }

    fn enable_scope_sampling(&mut self) {
        self.meter.get_or_insert_with(Box::<RepeatMeter>::default);
    }

    fn scope_cpu_index(&self) -> Option<usize> {
        Some(16)
    }

    fn observed_scope(&self, output: &mut [f32]) {
        let Some(meter) = &self.meter else { return };
        let [phase, window, interval, bpm, bar, beat, beats_per_bar, _] = meter.clock;
        let (state, pass, passes, forced, gain) =
            self.burst
                .as_ref()
                .map_or((0.0, 0.0, 0.0, 0.0, 0.0), |burst| {
                    (
                        if burst.pass == 1 { 1.0 } else { 2.0 },
                        burst.pass as f32,
                        if burst.forced {
                            0.0
                        } else {
                            (burst.gate as f64 / burst.slice).ceil() as f32
                        },
                        f32::from(u8::from(burst.forced)),
                        if burst.pass == 1 {
                            0.0
                        } else {
                            burst.gain as f32 * 10.0_f32.powf((self.params[8] - 0.5) * 24.0 / 20.0)
                        },
                    )
                });
        let [input, repeat, out] = meter.levels.map(repeat_db);
        output[..30].copy_from_slice(&[
            input,
            repeat,
            out,
            state,
            pass,
            passes,
            self.meter_phase,
            phase,
            window,
            interval,
            meter.slice_beats,
            meter.slice_beats * 60000.0 / bpm.max(1.0),
            bpm,
            bar,
            beat,
            self.rate as f32,
            0.0,
            0.0,
            forced,
            gain,
            meter.pitch,
            meter.filter[0],
            meter.filter[1],
            meter.started as f32,
            f32::from(u8::from(meter.timelining)),
            beats_per_bar,
            beats_per_bar,
            64.0,
            128.0,
            meter.skipped as f32,
        ]);
        for (out, cells) in output[32..224].chunks_exact_mut(64).zip(&meter.cells) {
            out.copy_from_slice(cells);
        }
        output[224..].copy_from_slice(&meter.wave);
    }

    fn observed_gain(&self) -> f32 {
        self.meter_phase
    }

    fn reset(&mut self) {
        self.quiet = QuietFrames::default();
        self.ring.fill([0.0; 2]);
        self.write = 0;
        self.interval = None;
        self.meter_phase = 0.0;
        if let Some(meter) = &mut self.meter {
            **meter = RepeatMeter::default();
        }
        self.burst = None;
        self.manual = false;
        self.rng = SEED;
        self.crossfade = 0.0;
        self.gate_dry = 0.0;
        self.filter_state = [[0.0; 2]; 2];
    }

    fn device_action(&mut self, id: u32, _index: i32, _value: f32) -> bool {
        match id {
            0 => {
                if let Some(meter) = &mut self.meter {
                    **meter = RepeatMeter::default();
                }
                self.burst = None;
                self.crossfade = 0.0;
                self.filter_state = [[0.0; 2]; 2];
            }
            1 => self.manual = true,
            _ => return false,
        }
        self.quiet = QuietFrames::default();
        true
    }

    fn tail_frames(&self) -> u64 {
        self.burst.as_ref().map_or(0, |burst| {
            if burst.forced {
                self.ring.len() as u64
            } else {
                (burst.gate - burst.elapsed) as u64
            }
        })
    }

    fn parameter_count(&self) -> u32 {
        DEFAULTS.len() as u32
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        parameter_index(&NAMES, key)
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        self.params[index as usize] = value.clamp(0.0, 1.0);
        self.quiet = QuietFrames::default();
    }
}

fn fade_toward(value: f32, active: bool, step: f32) -> f32 {
    if active {
        (value + step).min(1.0)
    } else {
        (value - step).max(0.0)
    }
}
