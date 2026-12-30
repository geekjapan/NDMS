// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;
use crate::idle::{SleepGate, replay};

const KEYS: [&str; 27] = [
    "Freq",
    "Res",
    "Type",
    "Slope",
    "Morph",
    "Env Amt",
    "Env Attack",
    "Env Release",
    "Env Hold",
    "LFO Amt",
    "LFO Rate",
    "LFO Wave",
    "LFO Morph",
    "Drive",
    "Dry/Wet",
    "Env On",
    "LFO On",
    "Gain",
    "Circuit",
    "LFO Sync",
    "LFO Stereo",
    "Mod Target",
    "Env Hold Time",
    "Mod Smooth",
    "LFO Offset",
    "LFO Retrig",
    "View",
];
const DIVISION: [f64; 8] = [8., 4., 2., 1., 0.5, 0.25, 0.125, 0.0625];
const CONTROL_FRAMES: usize = 16;

#[allow(clippy::approx_constant)]
const FILTER_PI: f64 = 3.14159265358979;

pub(super) fn prepare(state: &DeviceState<'_>, sr: f64) -> Result<Box<dyn Processor>, EffectError> {
    let mut params = state.parameters([
        0.55, 0.1, 0., 0., 0., 0.5, 0.15, 0.45, 0., 0., 0.4, 0., 0., 0., 1., 1., 1., 0.5, 0., 0.,
        0., 0., 1., 0., 0., 0., 0.,
    ])?;
    for (i, v) in params.iter_mut().enumerate() {
        *v = v.clamp(0., max_param(i));
    }
    Ok(Box::new(AutoFilter {
        key_source: None,
        params,
        sr,
        state: State::default(),
    }))
}

fn max_param(i: usize) -> f32 {
    if i == 26 { 2. } else { 1. }
}

#[derive(Clone, Copy, Default)]
struct Svf {
    ic1: f64,
    ic2: f64,
    coeff: [f64; 4],
}

impl Svf {
    fn taps(&mut self, x: f32) -> [f32; 4] {
        let x = f64::from(x);
        let [a1, a2, a3, k] = self.coeff;
        let v3 = x - self.ic2;
        let bp = a1 * self.ic1 + a2 * v3;
        let lp = self.ic2 + a2 * self.ic1 + a3 * v3;
        self.ic1 = 2. * bp - self.ic1;
        self.ic2 = 2. * lp - self.ic2;
        let hp = x - k * bp - lp;
        [lp as f32, bp as f32, hp as f32, (lp + hp) as f32]
    }
}

struct AutoFilter {
    /// The track that keys the device, for its text.
    key_source: Option<i64>,
    params: [f32; 27],
    sr: f64,
    state: State,
}

#[derive(Default)]
struct State {
    voice: Voice,
    /// The voice where the call began.
    call_start: Voice,
    gate: SleepGate,
    meter: Option<FilterMeter>,
}

#[derive(Clone, Copy, Default)]
struct Voice {
    filters: [[Svf; 2]; 2],
    clock: Clock,
    envelope: f32,
    hold_left: u64,
    onset_active: bool,
    anchor_beat: f64,
    cycle: i64,
    epoch: u64,
    held: f32,
    motion: [f64; 3],
    glided: Option<[f64; 3]>,
    control_left: usize,
    /// Restart the LFO at the next control step of the call.
    retrigger: bool,
    cutoff: [f32; 2],
}

struct FilterMeter {
    wave: crate::observation::WaveWriter<3>,
    peaks: [f32; 2],
    resonance: f32,
    lfo: crate::LfoReadback,
    bpm: f32,
    onset_count: u32,
    holding: bool,
    history_count: usize,
}

impl FilterMeter {
    fn new() -> Self {
        Self {
            wave: crate::observation::WaveWriter::new([2048; 3]),
            peaks: [0.0; 2],
            resonance: 0.0,
            lfo: crate::LfoReadback::default(),
            bpm: 0.0,
            onset_count: 0,
            holding: false,
            history_count: 0,
        }
    }
    fn push(&mut self, frame: [f32; 2], envelope: f32, cutoff: f32, interval: usize) {
        self.wave.push(2, 0.5 * (frame[0] + frame[1]));
        self.history_count += 1;
        if self.history_count == interval {
            self.wave.push(0, envelope);
            self.wave.push(1, cutoff);
            self.history_count = 0;
        }
    }
}

struct Control {
    knobs: [f64; 3],
    envelope_bipolar: f64,
    depth: f64,
    lfo_on: bool,
    morph: f64,
    wave: usize,
    stereo: f64,
    offset: f64,
    smooth: f64,
    step: f64,
    retrig: bool,
    synced: bool,
    division: f64,
    to_freq: bool,
    to_res: bool,
}

/// Values that hold for a whole call.
struct Settings {
    control: Control,
    spb: f64,
    phase_increment: f64,
    attack: f32,
    release: f32,
    hold: Hold,
}

/// How long the envelope keeps its value before it falls (`AutoFilter.cpp:254`).
#[derive(Clone, Copy)]
struct Hold {
    on: bool,
    /// Keeps the value until something louder arrives.
    endless: bool,
    /// Each rise starts this time again, whether or not the hold is on.
    frames: u64,
}

impl Hold {
    fn keeps(self, left: u64) -> bool {
        self.on && (self.endless || left > 0)
    }
}

impl Voice {
    fn set_phase(&mut self, cycles: f64) {
        self.clock.phase = fraction(cycles);
        self.cycle = cycles.floor() as i64;
        self.held = held_value(self.cycle, self.epoch);
    }

    fn advance(&mut self, cycles: f64) {
        let phase = self.clock.phase + cycles;
        self.clock.phase = fraction(phase);
        if phase >= 1. {
            self.cycle = self.cycle.wrapping_add(phase.floor() as i64);
            self.held = held_value(self.cycle, self.epoch);
        }
    }

    fn control(
        &mut self,
        p: &Control,
        beat: f64,
        sr: f64,
        idle: bool,
        meter: Option<&mut FilterMeter>,
    ) {
        if std::mem::take(&mut self.retrigger) {
            self.epoch = self.epoch.wrapping_add(1);
            self.set_phase(0.);
            self.anchor_beat = beat;
        }
        let (cycle, phase) = if p.synced {
            let rel = (beat - if p.retrig { self.anchor_beat } else { 0. }) / p.division;
            let cycle = rel.floor() as i64;
            self.held = held_value(cycle, self.epoch);
            (cycle, fraction(rel))
        } else {
            (self.cycle, self.clock.phase)
        };
        let left = fraction(phase + p.offset);
        let lfo_l = shape(p.wave, p.morph, left, self.held);
        let lfo_r = if p.stereo > 1e-4 {
            shape(p.wave, p.morph, fraction(left + p.stereo), self.held)
        } else {
            lfo_l
        };
        let env = p.envelope_bipolar * f64::from(self.envelope);
        let modulation = [
            env * 6. + p.depth * 4. * lfo_l,
            env * 6. + p.depth * 4. * lfo_r,
            env * 0.8 + p.depth * 0.5 * lfo_l,
        ];
        for (now, target) in self.motion.iter_mut().zip(modulation) {
            *now = target + p.smooth * (*now - target);
        }
        let knobs = self.glided.get_or_insert(p.knobs);
        knobs[0] = settle(knobs[0], p.knobs[0], p.step, 1e-5);
        knobs[1] = settle(knobs[1], p.knobs[1], p.step, 1e-6);
        let res = (knobs[1] + if p.to_res { self.motion[2] } else { 0. }).clamp(0., 1.);
        if let Some(meter) = meter {
            meter.resonance = res as f32;
            meter.lfo = crate::LfoReadback {
                cycle,
                epoch: self.epoch,
                phase: left as f32,
                value: if p.lfo_on { lfo_l as f32 } else { 0.0 },
            };
        }
        let k = 1. / (0.5 + res * 14.5);
        let nyquist = (sr * 0.45).min(20000.);
        for (ch, stages) in self.filters.iter_mut().enumerate() {
            let octaves = knobs[0] + if p.to_freq { self.motion[ch] } else { 0. };
            let hz = octaves.exp2().clamp(20_f64.min(nyquist), nyquist);
            self.cutoff[ch] = ((hz / 30.0).ln() / 600.0_f64.ln()).clamp(0.0, 1.0) as f32;
            if !idle {
                let g = (FILTER_PI * hz / sr).tan();
                let denom = 1. + g * (g + k);
                let coeff = [1. / denom, g / denom, g * g / denom, k];
                stages[0].coeff = coeff;
                stages[1].coeff = coeff;
            }
        }
        self.control_left = CONTROL_FRAMES;
    }

    fn detect_onset(&mut self, enabled: bool, meter: Option<&mut FilterMeter>) {
        if !self.onset_active && self.envelope >= 0.063 {
            self.onset_active = true;
            if let Some(meter) = meter {
                meter.onset_count = meter.onset_count.saturating_add(1);
            }
            self.retrigger |= enabled;
        } else if self.onset_active && self.envelope < 0.0316 {
            self.onset_active = false;
        }
    }
}

/// Two digits of kHz, unlike the other effects (AutoFilter.cpp:100-106).
fn frequency(hz: f64) -> String {
    if hz >= 1000.0 {
        format!("{:.2} kHz", hz / 1000.0)
    } else {
        format!("{hz:.0} Hz")
    }
}

impl AutoFilter {
    fn settings(&self, ctx: ProcessContext<'_>) -> Settings {
        let p = self.params.map(f64::from);
        let on = |index: usize| self.params[index] >= 0.5;
        let tempo = ctx.bpm > 0. && ctx.bpm.is_finite();
        let target = selector(self.params[21], 2);
        let smooth_ms = 120. * p[23].powi(2);
        let ballistics = |ms: f64| (-1. / (f64::from(ms as f32) * 0.001 * self.sr)).exp() as f32;
        Settings {
            control: Control {
                knobs: [exp_map(self.params[0], 30., 18000.).log2(), p[1], p[4]],
                envelope_bipolar: if on(15) { (p[5] - 0.5) * 2. } else { 0. },
                depth: if on(16) { p[9] } else { 0. },
                lfo_on: on(16),
                morph: p[12],
                wave: selector(self.params[11], 4),
                stereo: p[20] * 0.5,
                offset: p[24],
                smooth: if smooth_ms < 0.05 {
                    0.
                } else {
                    (-(CONTROL_FRAMES as f64) / (smooth_ms * 0.001 * self.sr)).exp()
                },
                step: 1. - (-(CONTROL_FRAMES as f64) / (0.02 * self.sr)).exp(),
                retrig: on(25),
                // A stopped song holds a synced LFO at the playhead.
                synced: on(19) && tempo && ctx.beat.is_finite(),
                division: DIVISION[selector(self.params[10], 7)],
                to_freq: target != 1,
                to_res: target != 0,
            },
            spb: if tempo { self.sr * 60. / ctx.bpm } else { 0. },
            phase_increment: exp_map(self.params[10], 0.01, 40.) / self.sr,
            attack: ballistics(exp_map(self.params[6], 0.1, 500.)),
            release: ballistics(exp_map(self.params[7], 1., 2000.)),
            hold: Hold {
                on: on(8),
                endless: self.params[22] >= 0.995,
                frames: (400. * p[22] * p[22] * 0.001 * self.sr) as u64,
            },
        }
    }

    fn history_interval(&self) -> usize {
        (self.sr * 0.001).round().max(1.0) as usize
    }

    /// Keep the modulation running while the filters sleep.
    fn sleep(&mut self, frames: usize, beat: f64, settings: &Settings) {
        let interval = self.history_interval();
        let State { voice, meter, .. } = &mut self.state;
        let mut i = 0;
        while i < frames {
            if voice.control_left == 0 {
                let beat = beat + i as f64 / settings.spb;
                voice.control(&settings.control, beat, self.sr, true, meter.as_mut());
            }
            let count = voice.control_left.min(frames - i);
            voice.control_left -= count;
            if let Some(meter) = meter {
                for _ in 0..count {
                    meter.push([0.0; 2], voice.envelope, voice.cutoff[0], interval);
                }
            }
            if !settings.control.synced {
                voice.advance(settings.phase_increment * count as f64);
            }
            i += count;
        }
        self.hold_peaks([0.0; 2], frames);
    }

    fn hold_peaks(&mut self, peaks: [f32; 2], frames: usize) {
        if let Some(meter) = &mut self.state.meter {
            let decay = (-(frames as f64) / (0.3 * self.sr)).exp() as f32;
            for (held, peak) in meter.peaks.iter_mut().zip(peaks) {
                *held = peak.max(*held * decay);
            }
        }
    }

    /// Returns the output peak.
    fn run(&mut self, frames: &mut [Frame], ctx: ProcessContext<'_>, settings: &Settings) -> f32 {
        let [
            _,
            _,
            kind,
            slope,
            morph,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            drive,
            mix,
            _,
            _,
            gain,
            circuit,
            ..,
        ] = self.params;
        let interval = self.history_interval();
        let Settings {
            control,
            attack,
            release,
            hold,
            ..
        } = settings;
        let sc = ctx.sidechain.filter(|sc| sc.frames.len() >= frames.len());
        let sc_gain = sc.map_or(1., |sc| gain_db(sc.gain_db));
        let kind = selector(kind, 3);
        let morph_glide = glide(self.sr, 0.02);
        let output_gain = f64::from(gain_db((gain - 0.5) * 48.));
        let drive_gain = f64::from(1. + drive * drive * 24.);
        let drive_comp = 1. / (1. + drive * 1.5);
        let State { voice, meter, .. } = &mut self.state;
        let mut peaks = [0.0_f32; 2];
        let mut held = false;
        let mut i = 0;
        while i < frames.len() {
            if voice.control_left == 0 {
                let beat = ctx.beat + i as f64 / settings.spb;
                voice.control(control, beat, self.sr, false, meter.as_mut());
            }
            let count = voice.control_left.min(frames.len() - i);
            voice.control_left -= count;
            let morph_now = &mut voice.glided.get_or_insert(control.knobs)[2];
            for (j, frame) in frames[i..i + count].iter_mut().enumerate() {
                let detector =
                    sc.map_or_else(|| peak(*frame), |sc| sc_gain * peak(sc.frames[i + j]));
                if detector > voice.envelope {
                    voice.envelope = detector + attack * (voice.envelope - detector);
                    voice.hold_left = hold.frames;
                } else if hold.keeps(voice.hold_left) {
                    voice.hold_left = voice.hold_left.saturating_sub(1);
                    held = true;
                } else {
                    voice.envelope = detector + release * (voice.envelope - detector);
                }
                voice.envelope = voice.envelope.min(1.);
                if let Some(meter) = meter {
                    meter.push(*frame, voice.envelope, voice.cutoff[0], interval);
                }
                peaks[0] = peaks[0].max(peak(*frame));
                *morph_now = settle(*morph_now, f64::from(morph), morph_glide, 1e-6);
                let morph_now = f64::from(*morph_now as f32);
                for (sample, stages) in frame.iter_mut().zip(&mut voice.filters) {
                    let x = if drive > 0.0001 {
                        tanh_precise((f64::from(*sample) * drive_gain) as f32) * drive_comp
                    } else {
                        *sample
                    };
                    let mut taps = stages[0].taps(x);
                    if slope >= 0.5 {
                        taps = stages[1].taps(taps[kind]);
                    }
                    let mut y = f64::from(taps[kind]) * (1. - morph_now)
                        + f64::from(taps[(kind + 1) & 3]) * morph_now;
                    if circuit >= 0.5 {
                        y = f64::from(tanh_precise((y * 1.3) as f32) / 0.86172);
                    }
                    *sample = ((f64::from(*sample * (1. - mix)) + y * f64::from(mix)) * output_gain)
                        as f32;
                }
                peaks[1] = peaks[1].max(peak(*frame));
            }
            voice.detect_onset(control.retrig, meter.as_mut());
            if !control.synced {
                voice.advance(settings.phase_increment * count as f64);
            }
            i += count;
        }
        if let Some(meter) = meter {
            meter.holding = held;
        }
        self.hold_peaks(peaks, frames.len());
        peaks[1]
    }
}

impl Processor for AutoFilter {
    fn set_key_source(&mut self, track: Option<i64>) {
        self.key_source = track;
    }

    fn is_idle(&self) -> bool {
        self.state.gate.is_asleep()
    }

    fn device_text(&self, id: i32) -> Option<String> {
        use std::fmt::Write;
        if id != 0 {
            return None;
        }
        let p = self.params;
        let kind = ["LP", "BP", "HP", "Notch"][selector(p[2], 3)];
        let slope = if p[3] >= 0.5 { 24 } else { 12 };
        let circuit = if p[18] >= 0.5 { " analog" } else { "" };
        let hz = frequency(exp_map(p[0], 30.0, 18_000.0));
        let mut text = format!(
            "{kind} {slope} dB/oct{circuit} - {hz} - Q {:.2}",
            0.5 + f64::from(p[1]) * 14.5
        );
        let target = ["Freq", "Reso", "Freq+Reso"][selector(p[21], 2)];
        if p[15] >= 0.5 && (p[5] - 0.5).abs() > 0.004 {
            let hold = if p[8] < 0.5 {
                String::new()
            } else if p[22] >= 0.995 {
                ", hold inf".into()
            } else {
                format!(", hold {:.0} ms", 400.0 * p[22] * p[22])
            };
            let _ = write!(
                text,
                " - ENV -> {target} {:+.0} % ({:.1} / {:.1} ms{hold})",
                (p[5] - 0.5) * 200.0,
                exp_map(p[6], 0.1, 500.0),
                exp_map(p[7], 1.0, 2000.0)
            );
        }
        if p[16] >= 0.5 && p[9] > 0.004 {
            let wave = ["Sine", "Tri", "Saw", "Square", "S&H"][selector(p[11], 4)];
            let rate = if p[19] >= 0.5 {
                ["2/1", "1/1", "1/2", "1/4", "1/8", "1/16", "1/32", "1/64"][selector(p[10], 7)]
                    .to_owned()
            } else {
                format!("{:.2} Hz", exp_map(p[10], 0.01, 40.0))
            };
            let retrigger = if p[25] >= 0.5 { " retrig" } else { "" };
            let _ = write!(
                text,
                " - LFO {wave} {rate} -> {target} {:.0} %{retrigger}",
                p[9] * 100.0
            );
        }
        if p[13] > 0.004 {
            let _ = write!(text, " - drive {:.0} %", p[13] * 100.0);
        }
        let _ = write!(text, " - mix {:.0} %", p[14] * 100.0);
        if self.key_source.is_some() {
            text.push_str(" - sidechain key");
        }
        Some(text)
    }

    fn device_text_observed(
        &self,
        id: i32,
        observer: Option<&crate::EffectObserver>,
    ) -> Option<String> {
        use crate::device_text::{peak_db, scope};
        if id != 1 {
            return self.device_text(id);
        }
        let sc = scope::<16>(observer)?;
        let hz = exp_map(sc[0], 30.0, 18_000.0);
        let midi = 69.0 + 12.0 * (hz / 440.0).log2();
        let note = midi.round() as i32;
        let name = [
            "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
        ][note.rem_euclid(12) as usize];
        let hold = if sc[12] > 0.5 { " (held)" } else { "" };
        Some(format!(
            "cutoff {} ({name}{} {:+.0} ct) - reso {:.0} % - env {:.1} dB{hold} - lfo {:+.2} phase {:.0} deg - onsets {:.0}",
            frequency(hz),
            note / 12 - 1,
            (midi - f64::from(note)) * 100.0,
            sc[2] * 100.0,
            peak_db(sc[3]),
            sc[4],
            sc[5].max(0.0) * 360.0,
            sc[11]
        ))
    }

    fn set_ramp_frames(&mut self, frames: usize) {
        self.state.gate.call.announce(frames);
    }

    fn skip_silence(&mut self, frames: usize) {
        self.state.gate.skip(frames);
    }

    fn process(&mut self, frames: &mut [Frame], ctx: ProcessContext<'_>) {
        if frames.is_empty() {
            return;
        }
        let remaining = self.state.gate.enter(frames.len());
        let settings = self.settings(ctx);
        let voice = &mut self.state.voice;
        if self.state.gate.call.starts() {
            voice.retrigger = std::mem::take(&mut voice.clock.restart_requested);
        }
        if let (_, Some(samples)) = voice.clock.song.update(ctx, self.sr, frames.len()) {
            voice.control_left = 0;
            voice.epoch = 0;
            voice.retrigger |= settings.control.retrig;
            if !settings.control.retrig && !settings.control.synced {
                voice.set_phase(settings.phase_increment * samples);
            }
        }
        if self.state.gate.call.starts() {
            self.state.call_start = *voice;
        }
        if let Some(meter) = &mut self.state.meter {
            meter.wave.begin();
            if settings.spb > 0. {
                meter.bpm = ctx.bpm as f32;
            }
        }
        let silent_input = silent(frames);
        let silent_key = ctx.sidechain.is_none_or(|key| {
            key.frames.len() < frames.len() || silent(&key.frames[..frames.len()])
        });
        if silent_input && silent_key && self.state.gate.sleeps() {
            if self.state.gate.call.starts() {
                // The whole call sees the envelope of its end.
                let held = settings.hold.keeps(voice.hold_left);
                if !held {
                    let fall = f64::from(settings.release).powf(remaining as f64);
                    voice.envelope = (f64::from(voice.envelope) * fall) as f32;
                } else if !settings.hold.endless {
                    voice.hold_left = voice.hold_left.saturating_sub(remaining as u64);
                }
                if let Some(meter) = &mut self.state.meter {
                    meter.holding = held;
                }
                voice.detect_onset(settings.control.retrig, self.state.meter.as_mut());
            }
            self.sleep(frames.len(), ctx.beat, &settings);
            self.state.gate.sleep();
        } else {
            let slept = self.state.gate.wake();
            if slept > 0 {
                let meter = self.state.meter.take();
                let song = self.state.voice.clock.song;
                self.state.voice = self.state.call_start;
                self.state.voice.clock.song = song;
                replay(slept, remaining, ctx, |silence, context, left| {
                    let beat = ctx.beat - (left - remaining) as f64 / settings.spb;
                    self.run(silence, ProcessContext { beat, ..context }, &settings);
                });
                self.state.meter = meter;
            }
            let output_peak = self.run(frames, ctx, &settings);
            self.state.gate.observe(silent_input && output_peak <= 1e-5);
        }
        if let Some(meter) = &mut self.state.meter {
            meter.wave.end();
        }
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::History {
            header: 16,
            lengths: &[2048; 3],
        })
    }

    fn swap_prepared_observation(&mut self, previous: &mut dyn Processor) -> bool {
        crate::swap_meter(self, previous, |effect| &mut effect.state.meter).is_some()
    }

    fn enable_scope_sampling(&mut self) {
        self.state.meter.get_or_insert_with(FilterMeter::new);
    }

    fn observed_layers(&self) -> Option<crate::LayerWaves> {
        Some(self.state.meter.as_ref()?.wave.readback())
    }

    fn scope_cpu_index(&self) -> Option<usize> {
        Some(8)
    }

    fn observed_scope(&self, output: &mut [f32]) {
        let Some(meter) = &self.state.meter else {
            return;
        };
        let [left, right] = self.state.voice.cutoff;
        output.copy_from_slice(&[
            left,
            right,
            meter.resonance,
            self.state.voice.envelope,
            meter.lfo.value,
            meter.lfo.phase.max(0.0),
            meter.peaks[0],
            meter.peaks[1],
            0.0,
            self.sr as f32,
            meter.bpm,
            meter.onset_count as f32,
            f32::from(u8::from(meter.holding)),
            2048.0,
            1.0,
            0.0,
        ]);
    }

    fn observed_lfo(&self) -> Option<crate::LfoReadback> {
        Some(self.state.meter.as_ref()?.lfo)
    }

    fn observed_gain(&self) -> f32 {
        self.state.voice.cutoff[0]
    }

    fn reset(&mut self) {
        let mut meter = self.state.meter.take();
        if let Some(meter) = &mut meter {
            meter.wave.reset();
            meter.peaks = [0.0; 2];
            meter.resonance = 0.0;
            meter.lfo = crate::LfoReadback::default();
            meter.bpm = 0.0;
            meter.onset_count = 0;
            meter.holding = false;
            meter.history_count = 0;
        }
        self.state = State {
            meter,
            ..State::default()
        };
    }

    fn device_action(&mut self, id: u32, _: i32, _: f32) -> bool {
        match id {
            0 => self.state.voice.clock.restart_requested = true,
            1 => {
                self.state.voice.envelope = 0.;
                self.state.voice.hold_left = 0;
            }
            _ => return false,
        }
        true
    }

    fn parameter_count(&self) -> u32 {
        KEYS.len() as u32
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        parameter_index(&KEYS, key)
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        if let Some(param) = self.params.get_mut(index as usize)
            && value.is_finite()
        {
            *param = value.clamp(0., max_param(index as usize));
            self.state.gate.stay_awake();
        }
    }
}

fn settle(now: f64, target: f64, step: f64, epsilon: f64) -> f64 {
    let next = now + (target - now) * step;
    if (next - target).abs() < epsilon {
        target
    } else {
        next
    }
}

pub fn shape(wave: usize, morph: f64, phase: f64, held: f32) -> f64 {
    match wave {
        0 => (2. * FILTER_PI * phase).sin(),
        1 => 4. * (phase - 0.5).abs() - 1.,
        2 => 2. * phase - 1.,
        3 if phase < 0.5 + morph * 0.49 => 1.,
        3 => -1.,
        _ => f64::from(held),
    }
}

pub fn held_value(cycle: i64, epoch: u64) -> f32 {
    let mut z = (cycle as u64)
        .wrapping_mul(0x9E3779B97F4A7C15)
        .wrapping_add(epoch)
        .wrapping_add(0x632BE59BD9B4E019);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
    z ^= z >> 31;
    ((z >> 40) as f64 / 8388608. - 1.) as f32
}

fn gain_db(db: f32) -> f32 {
    let x = (db * (0.166096404744_f64 as f32)).clamp(-60., 60.);
    let floor = x.floor();
    let f = x - floor;
    let p = 1.
        + f * (std::f32::consts::LN_2
            + f * (0.240_226_5
                + f * (0.05550411 + f * (0.00961813 + f * (0.00133336 + f * 0.00015404)))));
    p * f32::from_bits(((floor as i32 + 127) as u32) << 23)
}

fn tanh_precise(x: f32) -> f32 {
    if x.abs() >= 4.2 {
        return x.signum();
    }
    let x2 = x * x;
    x * (135135. + x2 * (17325. + x2 * (378. + x2)))
        / (135135. + x2 * (62370. + x2 * (3150. + 28. * x2)))
}
