// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's AutoPan.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::idle::DeviceCall;
use crate::song_clock::{SongClock, rolls};
use crate::{DeviceState, DspPrepareSpec, EffectError, Frame, ProcessContext, Processor};

const DEFAULTS: [f32; 9] = [0.6, 0.7, 0.0, 0.0, 0.5, 1.0, 0.0, 10.0 / 15.0, 0.0];
const DIVISION_NAMES: [&str; 16] = [
    "4/1", "2/1", "1/1", "1/2D", "1/2", "1/2T", "1/4D", "1/4", "1/4T", "1/8D", "1/8", "1/8T",
    "1/16D", "1/16", "1/16T", "1/32",
];
const DIVISIONS: [f64; 16] = [
    16.0,
    8.0,
    4.0,
    3.0,
    2.0,
    4.0 / 3.0,
    1.5,
    1.0,
    2.0 / 3.0,
    0.75,
    0.5,
    1.0 / 3.0,
    0.375,
    0.25,
    1.0 / 6.0,
    0.125,
];

pub(crate) fn prepare(
    _id: &str,
    state: &DeviceState<'_>,
    spec: DspPrepareSpec,
) -> Result<Box<dyn Processor>, EffectError> {
    state.reject_bytes()?;
    let rate = spec.sample_rate;
    Ok(Box::new(AutoPan {
        params: state
            .parameters(DEFAULTS)?
            .map(|value| value.clamp(0.0, 1.0)),
        rate,
        slew: 1.0 - (-1.0 / (0.001 * rate as f32)).exp(),
        position: Position::default(),
        clock: SongClock::default(),
        gains: None,
        restart_pending: false,
        call: DeviceCall::default(),
        silent_lead: None,
        meter: None,
    }))
}

struct AutoPan {
    params: [f32; 9],
    rate: f64,
    slew: f32,
    position: Position,
    clock: SongClock,
    gains: Option<Frame>,
    restart_pending: bool,
    call: DeviceCall,
    /// The position and the beat where the call began, until the call gets sound.
    silent_lead: Option<(Position, f64)>,
    meter: Option<PanMeter>,
}

/// Whole LFO cycles and the phase within the cycle.
#[derive(Clone, Copy, Default)]
struct Position {
    cycle: i64,
    phase: f64,
}

impl Position {
    fn at(cycles: f64) -> Self {
        let whole = cycles.floor();
        Self {
            cycle: whole as i64,
            phase: cycles - whole,
        }
    }

    fn advanced(self, cycles: f64) -> Self {
        let next = Self::at(self.phase + cycles);
        Self {
            cycle: self.cycle.wrapping_add(next.cycle),
            ..next
        }
    }
}

struct Lfo {
    waveform: usize,
    shape: f32,
    sharpness: f32,
    inv_tanh: f32,
    offsets: [f64; 2],
    depth: f32,
    locked: bool,
    span: f64,
    division: f64,
    increment: f64,
    beat_increment: f64,
}

impl Lfo {
    /// Advance one frame. `beat` is the song position when the LFO is locked to it.
    fn tick(&self, position: &mut Position, beat: f64) -> (Position, Frame) {
        let now = if self.locked {
            let spans = (beat / self.span).floor();
            let local = Position::at((beat - spans * self.span) / self.division);
            // The LFO runs on from here when the song stops.
            *position = Position {
                cycle: (spans as i64).wrapping_mul(4096).wrapping_add(local.cycle),
                ..local
            };
            *position
        } else {
            let now = *position;
            *position = now.advanced(self.increment);
            now
        };
        let gains = self.offsets.map(|offset| {
            let at = now.advanced(offset);
            let wave = lfo(
                self.waveform,
                self.shape,
                at.cycle,
                at.phase,
                self.sharpness,
                self.inv_tanh,
            );
            1.0 - self.depth * 0.5 * (1.0 - wave)
        });
        (now, gains)
    }
}

#[derive(Default)]
struct PanMeter {
    peaks: [f32; 3],
    gains: Option<Frame>,
    position: Position,
    timing: [f32; 5],
}

impl PanMeter {
    fn hold(&mut self, peaks: [f32; 3], duration: f32) {
        let fall = 10.0_f32.powf(-duration / 0.3);
        for (prior, peak) in self.peaks.iter_mut().zip(peaks) {
            *prior = peak.max(*prior * fall);
        }
    }
}

pub fn orbit_lfo_preview(
    params: &[f32],
    live: Option<crate::LfoReadback>,
    left: &mut [f32],
    right: &mut [f32],
) -> Option<f32> {
    let &[_, amount, wave, shape, stereo, mix, ..] = params else {
        return None;
    };
    if left.len() < 2 || left.len() != right.len() {
        return None;
    }
    let cycle = live.map_or(0, |live| live.cycle);
    let offset = cycle.rem_euclid(2);
    let base = cycle - offset;
    let wave = (wave * 4.0).round() as usize;
    let sharpness = 1.0 + shape * 12.0;
    let inv_tanh = 1.0 / tanh_precise(sharpness);
    let intervals = (left.len() - 1) as f64;
    let gain = |position: f64| {
        let whole = position.floor();
        let value = lfo(
            wave,
            shape,
            base.wrapping_add(whole as i64),
            position - whole,
            sharpness,
            inv_tanh,
        );
        1.0 - mix * amount * 0.5 * (1.0 - value)
    };
    for (index, (l, r)) in left.iter_mut().zip(right).enumerate() {
        let position = 2.0 * index as f64 / intervals;
        *l = gain(position);
        *r = gain(position + f64::from(stereo));
    }
    Some(offset as f32 + live.map_or(0.0, |live| live.phase))
}

fn pan(left: f32, right: f32) -> f32 {
    (right - left) / (right + left).max(0.001)
}

impl Processor for AutoPan {
    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::Truncated(32))
    }

    fn enable_scope_sampling(&mut self) {
        self.meter.get_or_insert_with(PanMeter::default);
    }

    fn scope_cpu_index(&self) -> Option<usize> {
        Some(20)
    }

    fn observed_scope(&self, output: &mut [f32]) {
        let Some(meter) = &self.meter else { return };
        let [left, right] = meter.gains.unwrap_or([1.0; 2]);
        let [rate, bpm, playing, locked, bar] = meter.timing;
        let Position {
            cycle,
            phase: fraction,
        } = meter.position;
        let base = cycle - cycle.rem_euclid(2);
        let amount = self.params[1] * self.params[5];
        let wave = (self.params[2] * 4.0).round() as usize;
        let shape = self.params[3];
        let shape_gain = 1.0 + shape * 12.0;
        let inv_tanh = 1.0 / tanh_precise(shape_gain);
        let stereo_phase = f64::from(self.params[4]);
        let mut limits = [1.0_f32, -1.0_f32];
        for i in 0..128 {
            let at = i as f64 / 64.0;
            let gains = [at, at + stereo_phase].map(|at| {
                let whole = at.floor();
                let wave = lfo(
                    wave,
                    shape,
                    base.wrapping_add(whole as i64),
                    at - whole,
                    shape_gain,
                    inv_tanh,
                );
                1.0 - amount * 0.5 * (1.0 - wave)
            });
            let position = pan(gains[0], gains[1]);
            limits[0] = limits[0].min(position);
            limits[1] = limits[1].max(position);
        }
        let peaks = meter.peaks.map(|peak| 20.0 * peak.max(1e-6).log10());
        output[..12].copy_from_slice(&[
            peaks[0],
            peaks[1],
            peaks[2],
            left,
            right,
            pan(left, right),
            (cycle - base) as f32 + fraction as f32,
            rate,
            bpm,
            playing,
            locked,
            self.rate as f32,
        ]);
        for (i, sample) in output[12..16].iter_mut().enumerate() {
            *sample = hash_bipolar(base.wrapping_add(i as i64 - 1));
        }
        output[16..24].copy_from_slice(&[
            limits[0],
            limits[1],
            DIVISIONS[(self.params[7] * 15.0).round() as usize] as f32,
            bar,
            0.0,
            f32::from(u8::from(peaks[0] > -70.0)),
            1.0 - amount,
            cycle as f32,
        ]);
    }

    fn device_text_observed(
        &self,
        id: i32,
        observer: Option<&crate::EffectObserver>,
    ) -> Option<String> {
        match id {
            0 => {
                let p = self.params;
                let waveform = (p[2] * 4.0).round() as usize;
                let name = ["Sine", "Triangle", "Saw", "Square", "S&H"][waveform];
                let rate = if p[6] >= 0.5 {
                    format!("sync {}", DIVISION_NAMES[(p[7] * 15.0).round() as usize])
                } else {
                    format!("{:.2} Hz", 0.01 * 4000.0_f64.powf(f64::from(p[0])))
                };
                let shape = if waveform == 4 { "glide" } else { "shape" };
                let phase = p[4] * 360.0;
                let mode = if phase <= 15.0 || phase >= 345.0 {
                    "tremolo"
                } else if (phase - 180.0).abs() <= 15.0 {
                    "auto-pan"
                } else {
                    "offset pan"
                };
                Some(format!(
                    "{name} - {rate} - {shape} {:.0} % - phase {phase:.0} deg ({mode}) - amount {:.0} % - mix {:.0} %",
                    p[3] * 100.0,
                    p[1] * 100.0,
                    p[5] * 100.0
                ))
            }
            1 => {
                let scope = if observer.is_some() {
                    crate::device_text::scope::<32>(observer)?
                } else if self.meter.is_some() {
                    let mut scope = [0.0; 32];
                    self.observed_scope(&mut scope);
                    scope
                } else {
                    return None;
                };
                let level = |value: f32| {
                    if value <= -119.0 {
                        "-inf".into()
                    } else {
                        format!("{value:.1}")
                    }
                };
                let gain = |value: f32| {
                    if value < 0.001 {
                        "-inf".into()
                    } else {
                        format!("{:.1}", 20.0 * value.log10())
                    }
                };
                let lock = if scope[10] > 0.5 {
                    " locked to the song"
                } else if self.params[6] >= 0.5 {
                    " free-running at the synced rate"
                } else {
                    ""
                };
                let transport = if scope[9] > 0.5 { "playing" } else { "stopped" };
                Some(format!(
                    "LFO {:.2} Hz (period {:.0} ms){lock} - window phase {:.2} of 2 cycles - gain L {} dB, R {} dB - pan {:+.0} % (swing {:+.0} .. {:+.0} %) - floor {} dB - in {} dBFS - out L {}, R {} dBFS - {:.1} BPM, bar {} beats - transport {transport} - CPU {:.2} %",
                    scope[7],
                    1000.0 / scope[7].max(1e-3),
                    scope[6],
                    gain(scope[3]),
                    gain(scope[4]),
                    scope[5] * 100.0,
                    scope[16] * 100.0,
                    scope[17] * 100.0,
                    gain(scope[22]),
                    level(scope[0]),
                    level(scope[1]),
                    level(scope[2]),
                    scope[8],
                    scope[19],
                    scope[20] * 100.0,
                ))
            }
            _ => None,
        }
    }

    fn observed_lfo(&self) -> Option<crate::LfoReadback> {
        let Position { cycle, phase } = self.meter.as_ref()?.position;
        Some(crate::LfoReadback {
            cycle,
            phase: phase as f32,
            ..crate::LfoReadback::default()
        })
    }

    fn observed_gain(&self) -> f32 {
        self.meter
            .as_ref()
            .and_then(|meter| meter.gains)
            .or(self.gains)
            .map_or(0.5, |[left, right]| 0.5 + 0.5 * (right - left))
    }

    fn reset(&mut self) {
        self.position = Position::default();
        self.clock = SongClock::default();
        self.gains = None;
        self.restart_pending = false;
        self.call = DeviceCall::default();
        self.silent_lead = None;
        if let Some(meter) = &mut self.meter {
            *meter = PanMeter::default();
        }
    }

    fn parameter_count(&self) -> u32 {
        DEFAULTS.len() as u32
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        self.params[index as usize] = value.clamp(0.0, 1.0);
    }

    fn device_action(&mut self, id: u32, _index: i32, _value: f32) -> bool {
        match id {
            0 => self.restart_pending = true,
            1 => {
                if let Some(meter) = &mut self.meter {
                    meter.peaks = [0.; 3];
                }
            }
            _ => return false,
        }
        true
    }

    fn set_ramp_frames(&mut self, frames: usize) {
        self.call.announce(frames);
    }

    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        if frames.is_empty() {
            return;
        }
        let [
            rate,
            amount,
            waveform,
            shape,
            phase,
            mix,
            sync,
            division,
            _view,
        ] = self.params;
        let division = DIVISIONS[(division * 15.0).round() as usize];
        let bar = context.beats_per_bar.clamp(0.5, 64.0);
        let sharpness = 1.0 + shape * 12.0;
        let sync = sync >= 0.5;
        let (samples_per_beat, jump) = self.clock.update(context, self.rate, frames.len());
        let locked = sync && samples_per_beat > 0.0 && rolls(context);
        // 120 BPM until the song says otherwise.
        let samples_per_beat = if samples_per_beat > 0.0 {
            samples_per_beat
        } else {
            self.rate * 0.5
        };
        let lfo = Lfo {
            waveform: (waveform * 4.0).round() as usize,
            shape,
            sharpness,
            inv_tanh: 1.0 / tanh_precise(sharpness),
            offsets: [0.0, f64::from(phase)],
            depth: mix * amount,
            locked,
            span: bar * (division / bar - 1e-9).ceil().max(1.0),
            division,
            increment: if sync {
                self.rate / (samples_per_beat * division)
            } else {
                0.01 * 4000.0_f64.powf(f64::from(rate))
            } / self.rate,
            beat_increment: 1.0 / samples_per_beat,
        };
        if std::mem::take(&mut self.restart_pending) {
            self.position = Position::default();
        } else if let Some(samples) = jump.filter(|_| !locked) {
            self.position = Position::at(samples * lfo.increment);
        }
        if let Some(meter) = &mut self.meter {
            meter.timing = [
                (lfo.increment * self.rate) as f32,
                context.bpm as f32,
                f32::from(u8::from(context.playing)),
                f32::from(u8::from(locked)),
                bar as f32,
            ];
        }
        let silent = crate::quiet_audio(frames);
        self.call.enter(frames.len());
        if self.call.starts() {
            self.silent_lead = silent.then_some((self.position, context.beat));
        }
        if !silent && let Some((position, beat)) = self.silent_lead.take() {
            // The gains move from the start of a call that has sound, as in Nota.
            self.position = position;
            for offset in 0..self.call.offset() {
                let beat = beat + offset as f64 * lfo.beat_increment;
                let (_, target) = lfo.tick(&mut self.position, beat);
                follow(&mut self.gains, target, self.slew);
            }
        }
        if let Some((position, _)) = self.silent_lead {
            if !locked {
                let frames = self.call.offset() + frames.len();
                self.position = position.advanced(lfo.increment * frames as f64);
            }
            if let Some(meter) = &mut self.meter {
                if !locked {
                    meter.position = self.position;
                }
                meter.hold([0.0; 3], frames.len() as f32 / self.rate as f32);
            }
            if self.call.ends() {
                self.gains = None;
            }
            return;
        }

        let mut peaks = [0.0_f32; 3];
        let count = frames.len();
        for (offset, frame) in frames.iter_mut().enumerate() {
            let beat = context.beat + offset as f64 * lfo.beat_increment;
            let (position, target) = lfo.tick(&mut self.position, beat);
            let gains = follow(&mut self.gains, target, self.slew);
            let dry = *frame;
            *frame = [dry[0] * gains[0], dry[1] * gains[1]];
            if let Some(meter) = &mut self.meter {
                peaks[0] = peaks[0].max(dry[0].abs()).max(dry[1].abs());
                peaks[1] = peaks[1].max(frame[0].abs());
                peaks[2] = peaks[2].max(frame[1].abs());
                meter.position = position;
            }
        }
        if let Some(meter) = &mut self.meter {
            if !locked {
                meter.position = self.position;
            }
            meter.gains = self.gains;
            meter.hold(peaks, count as f32 / self.rate as f32);
        }
    }
}

fn follow(gains: &mut Option<Frame>, target: Frame, slew: f32) -> Frame {
    let gains = gains.get_or_insert(target);
    for (gain, target) in gains.iter_mut().zip(target) {
        *gain += slew * (target - *gain);
    }
    *gains
}

fn hash_bipolar(cycle: i64) -> f32 {
    let mut hash = (cycle as u32).wrapping_mul(0x9e37_79b9) ^ 0x0053_a9c1;
    hash = (hash ^ (hash >> 16)).wrapping_mul(0x7feb_352d);
    hash = (hash ^ (hash >> 15)).wrapping_mul(0x846c_a68b);
    ((hash ^ (hash >> 16)) >> 8) as f32 / 8_388_608.0 - 1.0
}

fn lfo(wave: usize, shape: f32, cycle: i64, phase: f64, sharpness: f32, inv_tanh: f32) -> f32 {
    let value = match wave {
        1 => (4.0 * (phase - 0.5).abs() - 1.0) as f32,
        2 => (2.0 * phase - 1.0) as f32,
        3 => return if phase < 0.5 { 1.0 } else { -1.0 },
        4 => {
            let t = if shape > 1.0e-3 {
                (phase / f64::from(shape)).min(1.0) as f32
            } else {
                1.0
            };
            let start = hash_bipolar(cycle.wrapping_sub(1));
            return start + (hash_bipolar(cycle) - start) * t * t * (3.0 - 2.0 * t);
        }
        _ => {
            let phase = phase as f32 - 0.5;
            let square = phase * phase;
            -phase
                * (6.279_744 + square * (-41.136_84 + square * (78.333_17 - 57.133_476 * square)))
        }
    };
    if shape <= 1.0e-3 {
        return value;
    }
    value * (1.0 - shape) + shape * tanh_precise(sharpness * value) * inv_tanh
}

fn tanh_precise(value: f32) -> f32 {
    if value.abs() >= 4.2 {
        return value.signum();
    }
    let square = value * value;
    value * (135_135.0 + square * (17_325.0 + square * (378.0 + square)))
        / (135_135.0 + square * (62_370.0 + square * (3150.0 + 28.0 * square)))
}
