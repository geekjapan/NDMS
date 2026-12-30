// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota devices/src/effects/shutter/Shutter.cpp and Shutter.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f32::consts::SQRT_2;
use std::f64::consts::PI;

use crate::{DeviceState, EffectError, Frame, MidiKey, ProcessContext, Processor};

use super::{exp_map, parameter_index, parameters, steps};

const TELEMETRY: usize = 24;
const HISTORY: usize = 128;
const PATTERN_SCOPE: usize = TELEMETRY + 3 * HISTORY;
const PUBLIC_SCOPE: usize = PATTERN_SCOPE + 8;
pub(crate) const PATTERN_OUT: usize = 27;
const STEP_ONE: usize = PATTERN_OUT + 1;
const VIEW: usize = STEP_ONE + 32;
const DEFAULTS: [f32; VIEW + 1] = [
    0.457, 0.125, 0.175, 0.588, 0.63, 0.0, 0.5, 0.0, 0.301, 0.548, 0.0, 0.5, 0.0, 1.0, 0.0, 1.0,
    0.0, 0.5, 1.0, 1.0, 0.0, 0.0, 0.5, 0.5, 0.0, 0.0, 0.5, 1.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 1.0,
    0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 0.0,
    1.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0,
];
const NAMES: [&str; STEP_ONE] = [
    "Threshold",
    "Return",
    "Attack",
    "Hold",
    "Release",
    "Floor",
    "Lookahead",
    "Flip",
    "Det HP",
    "Det LP",
    "Listen",
    "Shape",
    "Retrigger",
    "Det Filter",
    "Peak Hold",
    "External Key",
    "Pattern Target",
    "Pattern Rate",
    "Pattern Depth",
    "Pattern Sync",
    "Pattern Smooth",
    "Pattern Swing",
    "Pattern Steps",
    "Pattern Levels",
    "Pattern Retrig",
    "Pattern Gated",
    "Pattern Complexity",
    "Pattern Out",
];

pub(super) fn prepare(
    state: &DeviceState<'_>,
    rate: f64,
) -> Result<Box<dyn Processor>, EffectError> {
    let mut params = parameters(state, DEFAULTS)?;
    params[PATTERN_OUT] = DEFAULTS[PATTERN_OUT];
    let mut delay = Vec::new();
    let delay_len = (rate * 0.006).round() as usize + 2;
    delay
        .try_reserve_exact(delay_len)
        .map_err(|_| EffectError::Invalid("Shutter delay buffer too large".into()))?;
    delay.resize(delay_len, [0.0; 2]);
    Ok(Box::new(Shutter {
        key_source: None,
        params,
        rate,
        bpm: 120.0,
        delay,
        write: 0,
        quiet: 0,
        reduction: 0.0,
        meter: None,
        window: 1.0,
        gate: Gate::default(),
        filter_state: [[0.0; 2]; 2],
        pattern: Pattern::default(),
        midi_trigger: false,
        takes_notes: true,
    }))
}

struct Shutter {
    /// The track that keys the device, for its text.
    key_source: Option<i64>,
    params: [f32; VIEW + 1],
    rate: f64,
    bpm: f64,
    delay: Vec<Frame>,
    write: usize,
    quiet: usize,
    reduction: f32,
    meter: Option<Box<GateMeter>>,
    window: f64,
    gate: Gate,
    filter_state: [[f32; 2]; 2],
    pattern: Pattern,
    midi_trigger: bool,
    takes_notes: bool,
}

struct GateMeter {
    levels: [f32; 3],
    column: [f32; 4],
    history: [[f32; HISTORY]; 4],
    column_samples: usize,
    cursor: usize,
    triggers: [u64; 64],
    trigger_count: usize,
    recent_triggers: usize,
    gain: f32,
    open_ratio: f32,
    peak_reduction: f32,
    bpm: f32,
    external: bool,
    pattern_beats: f32,
}

impl Default for GateMeter {
    fn default() -> Self {
        Self {
            levels: [0.0; 3],
            column: [0.0, 1.0, 0.0, 0.0],
            history: [
                [-120.0; HISTORY],
                [1.0; HISTORY],
                [-120.0; HISTORY],
                [-120.0; HISTORY],
            ],
            column_samples: 0,
            cursor: 0,
            triggers: [0; 64],
            trigger_count: 0,
            recent_triggers: 0,
            gain: 1.0,
            open_ratio: 0.0,
            peak_reduction: 0.0,
            bpm: 120.0,
            external: false,
            pattern_beats: 0.0,
        }
    }
}

fn meter_db(level: f32) -> f32 {
    20.0 * level.max(1e-6).log10()
}

impl GateMeter {
    fn update_openings(&mut self, end: u64, frames_per_bar: f64) {
        self.recent_triggers = self.triggers[..self.trigger_count.min(self.triggers.len())]
            .iter()
            .filter(|&&trigger| trigger <= end && (end - trigger) as f64 <= frames_per_bar)
            .count();
    }

    fn sample(
        &mut self,
        levels: [f32; 3],
        gain: f32,
        detector: f32,
        release: f32,
        column_size: usize,
    ) {
        for (prior, peak) in self.levels.iter_mut().zip(levels) {
            *prior = if peak > *prior {
                peak
            } else {
                peak + release * (*prior - peak)
            };
        }
        self.gain = gain;
        self.column[0] = self.column[0].max(levels[0]);
        self.column[1] = self.column[1].min(gain);
        self.column[2] = self.column[2].max(detector);
        self.column[3] = self.column[3].max(levels[1]);
        self.column_samples += 1;
        if self.column_samples >= column_size {
            self.history[0][self.cursor] = meter_db(self.column[0]);
            self.history[1][self.cursor] = self.column[1];
            self.history[2][self.cursor] = meter_db(self.column[2]);
            self.history[3][self.cursor] = meter_db(self.column[3]);
            self.cursor = (self.cursor + 1) % HISTORY;
            self.column = [0.0, 1.0, 0.0, 0.0];
            self.column_samples = 0;
        }
    }
}

struct Gate {
    detector: f32,
    envelope: f32,
    hold: usize,
    open: bool,
    armed: bool,
}

impl Default for Gate {
    fn default() -> Self {
        Self {
            detector: 0.0,
            envelope: 0.0,
            hold: 0,
            open: false,
            armed: true,
        }
    }
}

struct Pattern {
    phase: f64,
    value: f32,
    next_beat: Option<f64>,
}

impl Default for Pattern {
    fn default() -> Self {
        Self {
            phase: 0.0,
            value: 1.0,
            next_beat: None,
        }
    }
}

struct Filter {
    a1: f32,
    a2: f32,
    a3: f32,
}

impl Filter {
    fn new(hz: f64, rate: f64) -> Self {
        let g = (PI * hz.min(rate * 0.45).max(5.0_f64.min(rate * 0.45)) / rate).tan() as f32;
        let a1 = 1.0 / (1.0 + g * (g + SQRT_2));
        let a2 = g * a1;
        Self { a1, a2, a3: g * a2 }
    }

    fn process(&self, input: f32, [ic1, ic2]: &mut [f32; 2], high: bool) -> f32 {
        let v3 = input - *ic2;
        let v1 = self.a1 * *ic1 + self.a2 * v3;
        let v2 = *ic2 + self.a2 * *ic1 + self.a3 * v3;
        *ic1 = 2.0 * v1 - *ic1;
        *ic2 = 2.0 * v2 - *ic2;
        if high { input - SQRT_2 * v1 - v2 } else { v2 }
    }
}

impl Shutter {
    fn lookahead(&self) -> usize {
        ([0.0, 0.001, 0.005][steps(self.params[6], 2)] * self.rate).round() as usize
    }
}

impl Processor for Shutter {
    fn set_key_source(&mut self, track: Option<i64>) {
        self.key_source = track;
    }

    fn is_idle(&self) -> bool {
        self.quiet > 16_384 + self.delay.len()
    }

    fn device_text(&self, id: i32) -> Option<String> {
        use std::fmt::Write;
        if id != 0 {
            return None;
        }
        let p = self.params;
        let parameter_ms = |value: f64| {
            if value >= 100.0 {
                format!("{value:.0} ms")
            } else if value >= 10.0 {
                format!("{value:.1} ms")
            } else {
                format!("{value:.2} ms")
            }
        };
        let mode = if p[7] >= 0.5 { "Duck" } else { "Gate" };
        let shape = ["linear", "log", "snap"][steps(p[11], 2)];
        let [attack, hold, release] = [
            exp_map(p[2], 0.01, 100.0),
            exp_map(p[3], 0.1, 500.0),
            exp_map(p[4], 1.0, 2000.0),
        ]
        .map(parameter_ms);
        let floor = if p[5] <= 0.001 {
            "-inf".into()
        } else {
            format!("{:.1} dB", -70.0 + p[5] * 70.0)
        };
        let lookahead = [0, 1, 5][steps(p[6], 2)];
        let mut text = format!(
            "{mode} - threshold {:.1} dB - return {:.1} dB - {shape} {attack} / {hold} / {release} - floor {floor} - look {lookahead} ms",
            -70.0 + p[0] * 70.0,
            p[1] * 24.0
        );
        if p[12] >= 0.5 {
            text.push_str(" - retrigger");
        }
        text.push_str(if p[15] >= 0.5 && self.key_source.is_some() {
            " - external key"
        } else {
            " - internal key"
        });
        if p[13] >= 0.5 {
            let frequency = crate::device_text::frequency;
            let _ = write!(
                text,
                " - key filter {}...{}",
                frequency(exp_map(p[8], 20.0, 2000.0)),
                frequency(exp_map(p[9], 200.0, 20000.0))
            );
        } else {
            text.push_str(" - key full-band");
        }
        if p[14] >= 0.5 {
            text.push_str(" - peak hold");
        }
        if p[10] >= 0.5 {
            text.push_str(" - LISTEN (key monitor)");
        }
        let pattern = steps(p[16], 2);
        if pattern > 0 {
            let target = if pattern == 2 {
                "map (Pattern Out)"
            } else if p[25] >= 0.5 {
                "volume (gated)"
            } else {
                "volume"
            };
            let rate = if p[19] >= 0.5 {
                ["1/4", "1/2", "1 bar", "2 bars", "4 bars"]
            } else {
                ["4 Hz", "2 Hz", "1 Hz", "0.5 Hz", "0.25 Hz"]
            }[steps(p[17], 4)];
            let count = [8, 16, 32][steps(p[22], 2)];
            let levels = [4.0, 8.0, 16.0][steps(p[23], 2)];
            let _ = write!(
                text,
                " - PATTERN {target} {rate}, {count} steps x {levels:.0} levels, depth {:.0} %, smooth {:.0} %, swing {:.0} %{} [",
                p[18] * 100.0,
                p[20] * 100.0,
                p[21] * 75.0,
                if p[24] >= 0.5 { ", MIDI retrig" } else { "" }
            );
            for step in &p[STEP_ONE..STEP_ONE + count] {
                let value = (step * levels).round() / levels;
                text.push(if value <= 0.0 {
                    '.'
                } else if value >= 1.0 {
                    '#'
                } else if value >= 0.5 {
                    '+'
                } else {
                    '-'
                });
            }
            text.push(']');
        }
        Some(text)
    }

    fn device_text_observed(
        &self,
        id: i32,
        observer: Option<&crate::EffectObserver>,
    ) -> Option<String> {
        use crate::device_text::{beat_count, scope};
        use std::fmt::Write;
        if id != 1 {
            return self.device_text(id);
        }
        let sc = scope::<416>(observer)?;
        let state =
            ["closed", "attack", "open", "hold", "release"][(sc[5].round() as usize).min(4)];
        let key = if sc[13] > 0.5 { "external" } else { "internal" };
        let mut text = format!(
            "{state} - gain {:.0} % - GR {:.1} dB (peak {:.1} dB) - in {:.1} dB - out {:.1} dB - detector {:.1} dB vs threshold {:.1} dB - open {:.0} % of {} s - {:.0} openings in the last bar ({:.0} since reset) - {key} key {:.1} dB - latency {:.0} smp",
            sc[1] * 100.0,
            sc[2],
            sc[18],
            sc[0],
            sc[6],
            sc[3],
            sc[15],
            sc[7] * 100.0,
            beat_count(sc[20]),
            sc[8],
            sc[9],
            sc[14],
            sc[12]
        );
        if sc[412] > 0.0 {
            let _ = write!(
                text,
                " - pattern step {}/{}, phase {:.2}, value {:.0} %",
                sc[409] as i32 + 1,
                sc[413] as i32,
                sc[408],
                sc[411] * 100.0
            );
        }
        Some(text)
    }

    fn device_action(&mut self, id: u32, index: i32, value: f32) -> bool {
        if value != 0.0 {
            return false;
        }
        match (id, index) {
            (0, 0) => {
                if let Some(meter) = &mut self.meter {
                    **meter = GateMeter {
                        bpm: meter.bpm,
                        external: meter.external,
                        gain: meter.gain,
                        ..GateMeter::default()
                    };
                }
            }
            (1, 0..=2) => {
                self.window = [0.25, 1.0, 4.0][index as usize];
                if let Some(meter) = &mut self.meter {
                    meter.history = GateMeter::default().history;
                    meter.column = [0.0, 1.0, 0.0, 0.0];
                    meter.cursor = 0;
                    meter.column_samples = 0;
                }
            }
            _ => return false,
        }
        self.quiet = 0;
        true
    }

    fn set_midi_key(&mut self, key: MidiKey) {
        if let MidiKey::Trigger(trigger) = key {
            self.midi_trigger = trigger;
        }
    }

    fn begin_call(&mut self) {
        // wantsMidiKey, Shutter.h 150-160.
        self.takes_notes = steps(self.params[16], 2) != 0 && self.params[24] >= 0.5;
    }

    fn disconnect_midi_key(&mut self) {
        self.midi_trigger = false;
    }

    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        self.reduction = 0.0;
        let p = &self.params;
        let threshold_db = -70.0 + p[0] * 70.0;
        let threshold = db_gain(threshold_db);
        let hysteresis = db_gain(threshold_db - p[1] * 24.0);
        let attack = exp_map(p[2], 0.01, 100.0) as f32;
        let hold = exp_map(p[3], 0.1, 500.0) as f32;
        let release = exp_map(p[4], 1.0, 2000.0) as f32;
        let floor = if p[5] <= 0.001 {
            0.0
        } else {
            db_gain(-70.0 + p[5] * 70.0)
        };
        let lookahead = self.lookahead();
        let flip = p[7] >= 0.5;
        let listen = p[10] >= 0.5;
        let shape = steps(p[11], 2);
        let trigger = p[12] >= 0.5;
        let filtered = p[13] >= 0.5;
        let detector_attack = pole(0.05, self.rate);
        let detector_release = pole(if p[14] >= 0.5 { 40.0 } else { 3.0 }, self.rate);
        let envelope_attack = pole(attack, self.rate);
        let envelope_release = pole(release, self.rate);
        let attack_step = (1.0 / (f64::from(attack) * 0.001 * self.rate).max(1.0)) as f32;
        let release_step = (1.0 / (f64::from(release) * 0.001 * self.rate).max(1.0)) as f32;
        let hold = (f64::from(hold) * 0.001 * self.rate).round() as usize;
        let hp = Filter::new(exp_map(p[8], 20.0, 2000.0), self.rate);
        let lp = Filter::new(exp_map(p[9], 200.0, 20000.0), self.rate);

        let sidechain = context
            .sidechain
            .filter(|key| p[15] >= 0.5 && key.frames.len() >= frames.len());
        let sidechain_gain = sidechain.map_or(1.0, |key| db_gain(key.gain_db));

        let pattern_target = steps(p[16], 2);
        let pattern = pattern_target != 0;
        let pattern_rate = steps(p[17], 4);
        let depth = p[18];
        let synced = p[19] >= 0.5;
        let retrigger = p[24] >= 0.5;
        let playing = context.playing && context.beat.is_finite();
        let locked = synced && !retrigger && playing;
        let smooth = p[20] * 0.5;
        let swing = p[21] * 0.75 * 0.5;
        let step_count = [8, 16, 32][steps(p[22], 2)];
        let levels = [4.0, 8.0, 16.0][steps(p[23], 2)];
        let gated = p[25] >= 0.5;
        let mut step_values = [0.0; 32];
        for (i, step) in step_values[..step_count].iter_mut().enumerate() {
            *step = (p[STEP_ONE + i] * levels).round() / levels;
        }
        let bar = if context.beats_per_bar.is_finite() && context.beats_per_bar > 0.0 {
            context.beats_per_bar
        } else {
            4.0
        };
        let beats = [1.0, 2.0, bar, 2.0 * bar, 4.0 * bar][pattern_rate];
        // The engine supplies the transport span's effective tempo, including ramps.
        if context.bpm.is_finite() && context.bpm > 1.0 && context.bpm < self.rate * 60.0 {
            self.bpm = context.bpm;
        }
        let spb = self.rate * 60.0 / self.bpm;
        let phase_increment = if synced {
            1.0 / (beats * spb).max(1.0)
        } else {
            [4.0, 2.0, 1.0, 0.5, 0.25][pattern_rate] / self.rate
        };
        let pattern_pole = pole(1.0, self.rate);
        if pattern
            && playing
            && !locked
            && self
                .pattern
                .next_beat
                .is_none_or(|beat| (context.beat - beat).abs() * spb > 2.0)
        {
            let cycles = (context.beat * spb - lookahead as f64) * phase_increment;
            self.pattern.phase = cycles - cycles.floor();
        }
        if std::mem::take(&mut self.midi_trigger) && self.takes_notes && pattern && retrigger {
            self.pattern.phase = 0.0;
        }
        self.pattern.next_beat = playing.then_some(context.beat + frames.len() as f64 / spb);
        let output_beat = context.beat - lookahead as f64 / spb;
        let meter_release = pole(80.0, self.rate);
        let ratio_release = pole((self.window * 1000.0) as f32, self.rate);
        let column_size = (self.window * self.rate / HISTORY as f64).round().max(1.0) as usize;
        if let Some(meter) = &mut self.meter {
            meter.bpm = self.bpm as f32;
            meter.external = sidechain.is_some();
            meter.pattern_beats = if synced { beats as f32 } else { 0.0 };
        }

        let silent =
            is_silent(frames) && sidechain.is_none_or(|key| is_silent(&key.frames[..frames.len()]));
        if silent && self.is_idle() {
            if let Some(meter) = &mut self.meter {
                meter.update_openings(
                    context.start_frame.saturating_add(frames.len() as u64),
                    bar * spb,
                );
                for _ in 0..frames.len() {
                    meter.sample(
                        [0.0; 3],
                        meter.gain,
                        self.gate.detector,
                        meter_release,
                        column_size,
                    );
                    meter.open_ratio *= ratio_release;
                }
            }
            if pattern {
                if locked {
                    let cycles =
                        (output_beat + frames.len().saturating_sub(1) as f64 / spb) / beats;
                    self.pattern.phase = cycles - cycles.floor();
                } else {
                    self.pattern.phase += phase_increment * frames.len() as f64;
                    self.pattern.phase -= self.pattern.phase.floor();
                }
            }
            self.gate.detector *= f64::from(detector_release).powf(frames.len() as f64) as f32;
            self.gate.envelope = if shape == 1 {
                self.gate.envelope * f64::from(envelope_release).powf(frames.len() as f64) as f32
            } else {
                (self.gate.envelope - release_step * frames.len() as f32).max(0.0)
            };
            return;
        }

        let mut peak = 0.0_f32;
        for (i, frame) in frames.iter_mut().enumerate() {
            if pattern {
                if locked {
                    let cycles = (output_beat + i as f64 / spb) / beats;
                    self.pattern.phase = cycles - cycles.floor();
                }
                let value = pattern_value(
                    &step_values[..step_count],
                    (self.pattern.phase * step_count as f64) as f32,
                    smooth,
                    swing,
                );
                self.pattern.value = value + pattern_pole * (self.pattern.value - value);
                if !locked {
                    self.pattern.phase += phase_increment;
                    self.pattern.phase -= self.pattern.phase.floor();
                }
            }
            let mut key = sidechain.map_or(0.5 * (frame[0] + frame[1]), |key| {
                0.5 * (key.frames[i][0] * sidechain_gain + key.frames[i][1] * sidechain_gain)
            });
            let input_peak = frame[0].abs().max(frame[1].abs());
            let raw_key = sidechain.map_or(input_peak, |key| {
                let [left, right] = key.frames[i].map(|sample| (sample * sidechain_gain).abs());
                left.max(right)
            });
            if filtered {
                key = hp.process(key, &mut self.filter_state[0], true);
                key = lp.process(key, &mut self.filter_state[1], false);
            }
            let detector = key.abs();
            let gate = &mut self.gate;
            let was_open = gate.open;
            let detector_pole = if detector > gate.detector {
                detector_attack
            } else {
                detector_release
            };
            gate.detector = detector + detector_pole * (gate.detector - detector);
            let above = gate.detector > threshold;
            let below = gate.detector < hysteresis;
            if trigger {
                if above && gate.armed {
                    gate.open = true;
                    gate.hold = hold;
                    gate.armed = false;
                }
                if below {
                    gate.armed = true;
                }
                if gate.open {
                    gate.open = gate.hold > 0;
                    gate.hold = gate.hold.saturating_sub(1);
                }
            } else {
                gate.armed = true;
                if above {
                    gate.open = true;
                    gate.hold = hold;
                } else if below {
                    gate.open &= gate.hold > 0;
                    gate.hold = gate.hold.saturating_sub(1);
                }
            }
            let target = if gate.open { 1.0 } else { 0.0 };
            let opening = target > gate.envelope;
            gate.envelope = if shape == 1 {
                target
                    + if opening {
                        envelope_attack
                    } else {
                        envelope_release
                    } * (gate.envelope - target)
            } else if opening {
                (gate.envelope + attack_step).min(target)
            } else {
                (gate.envelope - release_step).max(target)
            };
            let envelope = if shape == 2 {
                let closed = 1.0 - gate.envelope;
                1.0 - closed * closed * closed
            } else {
                gate.envelope
            };
            let mut gain = if flip {
                1.0 - (1.0 - floor) * envelope
            } else {
                floor + (1.0 - floor) * envelope
            };
            if pattern_target == 1 {
                let pattern_gain = 1.0 - depth * (1.0 - self.pattern.value);
                gain = if gated {
                    gain * pattern_gain
                } else {
                    pattern_gain
                };
            }

            if gain < 0.999 {
                self.reduction = self.reduction.max(-20.0 * gain.max(1e-5).log10());
            }
            self.delay[self.write] = *frame;
            let read = (self.write + self.delay.len() - lookahead) % self.delay.len();
            self.write = (self.write + 1) % self.delay.len();
            *frame = if listen {
                [key; 2]
            } else {
                self.delay[read].map(|sample| sample * gain)
            };
            let out_peak = frame[0].abs().max(frame[1].abs());
            peak = peak.max(out_peak);
            if let Some(meter) = &mut self.meter {
                if gate.open && !was_open {
                    meter.triggers[meter.trigger_count % 64] =
                        context.start_frame.saturating_add(i as u64);
                    meter.trigger_count = meter.trigger_count.saturating_add(1);
                }
                let engaged = f32::from(u8::from(gate.envelope > 0.5));
                meter.open_ratio = engaged + ratio_release * (meter.open_ratio - engaged);
                meter.sample(
                    [input_peak, out_peak, raw_key],
                    gain,
                    gate.detector,
                    meter_release,
                    column_size,
                );
            }
        }
        self.params[PATTERN_OUT] = if pattern {
            1.0 - depth * (1.0 - self.pattern.value)
        } else {
            1.0
        };
        if let Some(meter) = &mut self.meter {
            let end = context.start_frame.saturating_add(frames.len() as u64);
            meter.update_openings(end, bar * spb);
            meter.peak_reduction = meter.peak_reduction.max(self.reduction);
        }
        if silent
            && peak <= 1.0e-5
            && !self.gate.open
            && self.gate.envelope <= 1.0e-4
            && self.gate.detector <= hysteresis
        {
            self.quiet = self.quiet.saturating_add(frames.len());
        } else {
            self.quiet = 0;
        }
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::DesktopTail {
            size: PUBLIC_SCOPE + HISTORY,
            public: PUBLIC_SCOPE,
        })
    }

    fn enable_scope_sampling(&mut self) {
        self.meter.get_or_insert_with(Box::<GateMeter>::default);
    }

    fn scope_cpu_index(&self) -> Option<usize> {
        Some(11)
    }

    fn observed_scope(&self, output: &mut [f32]) {
        let Some(meter) = &self.meter else { return };
        let p = self.params;
        let threshold = -70.0 + p[0] * 70.0;
        let close = threshold - p[1] * 24.0;
        let detector = meter_db(self.gate.detector);
        let state = if self.gate.open {
            if self.gate.envelope < 0.99 {
                1.0
            } else if p[12] >= 0.5 || detector < close {
                3.0
            } else {
                2.0
            }
        } else if self.gate.envelope > 0.01 {
            4.0
        } else {
            0.0
        };
        output[..TELEMETRY].copy_from_slice(&[
            meter_db(meter.levels[0]),
            meter.gain,
            self.reduction,
            detector,
            f32::from(u8::from(self.gate.open)),
            state,
            meter_db(meter.levels[1]),
            meter.open_ratio,
            meter.recent_triggers as f32,
            meter.trigger_count as f32,
            self.rate as f32,
            0.0,
            self.lookahead() as f32,
            f32::from(u8::from(meter.external)),
            meter_db(meter.levels[2]),
            threshold,
            close,
            if p[5] <= 0.001 {
                -120.0
            } else {
                -70.0 + 70.0 * p[5]
            },
            meter.peak_reduction,
            meter.bpm,
            self.window as f32,
            HISTORY as f32,
            self.gate.envelope,
            0.0,
        ]);
        for (output, history) in output[TELEMETRY..PATTERN_SCOPE]
            .chunks_exact_mut(HISTORY)
            .zip(&meter.history)
        {
            for (i, sample) in output.iter_mut().enumerate() {
                *sample = history[(meter.cursor + i) % HISTORY];
            }
        }
        let target = steps(p[16], 2);
        let count = [8, 16, 32][steps(p[22], 2)];
        let phase = self.pattern.phase as f32;
        let value = p[PATTERN_OUT];
        let (step, _) = pattern_cell(phase * count as f32, count, p[21] * 0.375);
        output[PATTERN_SCOPE..PUBLIC_SCOPE].copy_from_slice(&[
            phase,
            step as f32,
            if target == 1 { value } else { 1.0 },
            value,
            target as f32,
            count as f32,
            meter.pattern_beats,
            0.0,
        ]);
        for (i, sample) in output[PUBLIC_SCOPE..].iter_mut().enumerate() {
            *sample = meter.history[3][(meter.cursor + i) % HISTORY];
        }
    }

    fn observed_gain(&self) -> f32 {
        self.reduction
    }

    fn reset(&mut self) {
        self.reduction = 0.0;
        if let Some(meter) = &mut self.meter {
            **meter = GateMeter::default();
        }
        self.delay.fill([0.0; 2]);
        self.write = 0;
        self.quiet = 0;
        self.gate = Gate::default();
        self.filter_state = [[0.0; 2]; 2];
        self.pattern = Pattern::default();
        self.params[PATTERN_OUT] = DEFAULTS[PATTERN_OUT];
        self.midi_trigger = false;
    }

    fn latency_frames(&self) -> usize {
        self.lookahead()
    }

    fn tail_frames(&self) -> u64 {
        self.delay.len() as u64
    }

    fn parameter_count(&self) -> u32 {
        DEFAULTS.len() as u32
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        if key.eq_ignore_ascii_case("View") {
            return Some(VIEW as u32);
        }
        if let Some(step) = key
            .strip_prefix("Step ")
            .or_else(|| key.strip_prefix("step "))
            && let Ok(step) = step.parse::<u32>()
            && (1..=32).contains(&step)
        {
            return Some(STEP_ONE as u32 + step - 1);
        }
        parameter_index(&NAMES, key)
    }

    fn cv_output(&self, index: u32) -> Option<f32> {
        (index as usize == PATTERN_OUT).then_some(self.params[PATTERN_OUT])
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        if let Some(parameter) = self.params.get_mut(index as usize) {
            *parameter = value.clamp(0.0, 1.0);
            self.quiet = 0;
        }
    }
}

fn is_silent(frames: &[Frame]) -> bool {
    frames.iter().flatten().all(|sample| sample.abs() <= 1.0e-5)
}

fn pole(ms: f32, rate: f64) -> f32 {
    (-1.0 / (f64::from(ms.max(0.01)) * 0.001 * rate)).exp() as f32
}

fn db_gain(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

fn pattern_cell(position: f32, count: usize, swing: f32) -> (usize, f32) {
    let mut index = (position as usize).min(count - 1);
    let mut elapsed = position - index as f32;
    if index % 2 == 1 {
        if elapsed < swing {
            index -= 1;
            elapsed += 1.0;
        } else {
            elapsed -= swing;
        }
    }
    (index, elapsed)
}

fn pattern_value(values: &[f32], position: f32, smooth: f32, swing: f32) -> f32 {
    let (index, elapsed) = pattern_cell(position, values.len(), swing);
    let current = values[index];
    if smooth <= 1.0e-4 || elapsed >= smooth {
        return current;
    }
    let previous = values[(index + values.len() - 1) % values.len()];
    previous + (current - previous) * (elapsed / smooth)
}
