// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

// Monolith oscillator, contour, and ladder behavior from Nota ea4778c2.

use std::f32::consts::FRAC_PI_2;
use std::f64::consts::TAU;

use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::dsp::{
    Adsr, Envelope, Stage, exp_map, note_frequency, phase_wrap, pitch_ratio, poly_blep, rate,
    steps, xorshift32,
};
use crate::scope::IDLE_ENVELOPE_PAIR;
use crate::{InstrumentError, Parameter, Registration, SynthScope, VoiceEngine, decode_params};

const UNISON: usize = 7;
const MIX_PAN_SCALE: f32 = 70_711.0 / 100_000.0;
const RANDOM_SEED: u32 = 0x0123_4567;

macro_rules! parameters {
    ($($field:ident: $default:expr, $units:literal;)*) => {
        const PARAMETERS: [Parameter; 58] = [$(
            Parameter { id: stringify!($field), default: $default, units: $units }
        ),*];

        struct Params { $($field: f32),* }
        impl Params {
            const CONTROLS: [fn(&mut Params) -> &mut f32; PARAMETERS.len()] =
                [$(|p| &mut p.$field),*];

            fn read(values: [f32; 58]) -> Self {
                let [$($field),*] = values;
                Self { $($field),* }
            }
        }
    };
}

parameters! {
    tune: 0.5, "±2.5 semitones";
    glide: 0.0, "0.002–10 s";
    glideon: 0.0, "normalized";
    modmix: 0.0, "normalized";
    oscmodon: 0.0, "normalized";
    filtmodon: 0.0, "normalized";
    osc3kbd: 1.0, "normalized";
    drift: 0.15, "normalized";
    legato: 0.0, "normalized";
    decayon: 0.0, "normalized";
    // Nota exposes the A-440 switch for state and automation but never mixes a tone.
    a440: 0.0, "normalized";
    bendrange: 0.0, "2–12 semitones";
    priority: 1.0, "low, high, last";
    unison: 0.0, "1–7 voices";
    unidetune: 0.3, "0–50 cents";
    volume: 0.8, "normalized";
    basscomp: 0.0, "normalized";
    velvca: 0.0, "normalized";
    velvcf: 0.0, "normalized";
    bend: 0.5, "normalized";
    modwheel: 0.0, "normalized";
    o1range: 0.6, "normalized";
    o1wave: 0.4, "normalized";
    o2range: 0.6, "normalized";
    o2tune: 0.5, "normalized";
    o2wave: 0.4, "normalized";
    o3range: 0.6, "normalized";
    o3tune: 0.5, "normalized";
    o3wave: 0.4, "normalized";
    mix1lvl: 0.85, "normalized";
    mix1on: 1.0, "normalized";
    mix2lvl: 0.6, "normalized";
    mix2on: 0.0, "normalized";
    mix3lvl: 0.5, "normalized";
    mix3on: 0.0, "normalized";
    noiselvl: 0.3, "normalized";
    noiseon: 0.0, "normalized";
    noisetype: 0.0, "normalized";
    extlvl: 0.0, "normalized";
    exton: 0.0, "normalized";
    feedback: 0.0, "normalized";
    cutoff: 0.5, "16–20000 Hz";
    emph: 0.15, "normalized";
    contour: 0.5, "0–6 octaves";
    kbd1: 0.0, "normalized";
    kbd2: 0.0, "normalized";
    fattack: 0.04, "0.001–10 s";
    fdecay: 0.4, "0.004–20 s";
    fsustain: 0.3, "normalized";
    aattack: 0.02, "0.001–10 s";
    adecay: 0.5, "0.004–20 s";
    asustain: 0.85, "normalized";
    fdcurve: 0.5, "normalized";
    frcurve: 0.5, "normalized";
    fenvexp: 0.0, "normalized";
    adcurve: 0.5, "normalized";
    arcurve: 0.5, "normalized";
    aenvexp: 0.0, "normalized";
}

pub(crate) const REGISTRATION: Registration = Registration {
    category: "instrument",
    kind: 13,
    slug: "monolith",
    parameters: &PARAMETERS,
};

#[derive(Default)]
struct Ladder {
    poles: [f64; 4],
    coefficient: f64,
    resonance: f64,
}

impl Ladder {
    fn set(&mut self, cutoff: f64, resonance: f64, doubled_rate: f64) {
        let pole = (cutoff * 1.35).min(doubled_rate * 0.45);
        self.coefficient = (1.0 - (-TAU * pole / doubled_rate).exp()).min(0.995);
        self.resonance = resonance;
    }

    fn tick(&mut self, input: f64, bass_compensation: bool) -> f64 {
        let resonance = self.resonance;
        let saturate = |value: f64| value.clamp(-4.0, 4.0).tanh();
        for _ in 0..2 {
            let mut signal = saturate(input - resonance * 4.2 * saturate(self.poles[3]));
            for pole in &mut self.poles {
                *pole += self.coefficient * (signal - saturate(*pole));
                signal = saturate(*pole);
            }
        }
        self.poles[3] * (1.0 + resonance * 0.7)
            + if bass_compensation {
                input * resonance * 0.2
            } else {
                0.0
            }
    }
}

struct Voice {
    held: [u8; 128],
    held_count: usize,
    pedal_channels: u16,
    deferred: [bool; 128],
    sounding: Option<u8>,
    velocity: f32,
    target: f64,
    frequency: f64,
    last_frequency: f64,
    amp: Envelope,
    filter: Envelope,
    phase: [[f64; UNISON]; 2],
    phase3: f64,
    pink: f32,
    drift: [f64; 3],
    drift_target: [f64; 3],
    drift_phase: f64,
    random: u32,
    ladder: Ladder,
    feedback: f32,
    control_count: usize,
    asleep: bool,
}

impl Default for Voice {
    fn default() -> Self {
        Self {
            held: [0; 128],
            held_count: 0,
            pedal_channels: 0,
            deferred: [false; 128],
            sounding: None,
            velocity: 0.0,
            target: 0.0,
            frequency: 0.0,
            last_frequency: 0.0,
            amp: Envelope::default(),
            filter: Envelope::default(),
            phase: [[0.0; UNISON]; 2],
            phase3: 0.0,
            pink: 0.0,
            drift: [0.0; 3],
            drift_target: [0.0; 3],
            drift_phase: 0.0,
            random: RANDOM_SEED,
            ladder: Ladder::default(),
            feedback: 0.0,
            control_count: 0,
            asleep: false,
        }
    }
}

impl Voice {
    fn select(&self, priority: usize) -> Option<u8> {
        let notes = &self.held[..self.held_count];
        match priority {
            0 => notes.iter().min(),
            1 => notes.iter().max(),
            _ => notes.last(),
        }
        .copied()
    }

    fn trigger(&mut self) {
        self.amp.start();
        self.filter.start();
    }
}

pub(crate) struct Monolith {
    params: Params,
    sample_rate: f64,
    amp: Adsr,
    filter: Adsr,
    voice: Voice,
    envelope_trace: [f32; 4],
    bend: f32,
    mod_wheel: f32,
}

impl Monolith {
    fn clear_notes(&mut self) {
        self.voice.asleep = false;
        self.voice.held_count = 0;
        self.voice.sounding = None;
        self.voice.amp = Envelope::default();
        self.voice.filter = Envelope::default();
        self.voice.pedal_channels = 0;
        self.voice.deferred.fill(false);
        self.envelope_trace = IDLE_ENVELOPE_PAIR;
    }

    pub(crate) fn prepare(
        _doc: &ProjectDocument,
        _instrument: &Value,
        state: Option<&[u8]>,
        sample_rate: f64,
    ) -> Result<Self, InstrumentError> {
        let mut values = PARAMETERS.map(|parameter| parameter.default);
        if let Some(bytes) = state {
            decode_params(bytes, &mut values, true)?;
        }
        let params = Params::read(values);
        Ok(Self {
            amp: params.amp(sample_rate),
            filter: params.filter(sample_rate),
            bend: params.bend,
            mod_wheel: params.modwheel,
            voice: Voice::default(),
            envelope_trace: IDLE_ENVELOPE_PAIR,
            params,
            sample_rate,
        })
    }

    fn note_on(&mut self, pitch: u8, velocity: f32) {
        let v = &mut self.voice;
        v.asleep = false;
        v.deferred[usize::from(pitch)] = false;
        let fresh = v.held_count == 0;
        let repeat = v.held[..v.held_count].contains(&pitch);
        if !repeat {
            v.held[v.held_count] = pitch;
            v.held_count += 1;
        }
        let Some(selected) = v.select(steps(self.params.priority, 2.0)) else {
            return;
        };
        let idle = v.amp.stage == Stage::Off;
        let changed = v.sounding != Some(selected) || idle;
        let glide = self.params.glideon > 0.5;
        let legato = self.params.legato > 0.5;
        v.sounding = Some(selected);
        v.target = note_frequency(selected);
        v.velocity = velocity;
        if idle {
            v.frequency = if glide && v.last_frequency > 0.0 {
                v.last_frequency
            } else {
                v.target
            };
        } else if (fresh || changed) && !glide {
            v.frequency = v.target;
        }
        if idle || fresh || (!legato && (changed || (repeat && selected == pitch))) {
            v.trigger();
        }
        v.last_frequency = v.target;
    }

    fn note_off(&mut self, pitch: u8) {
        let v = &mut self.voice;
        v.asleep = false;
        if let Some(index) = v.held[..v.held_count]
            .iter()
            .position(|&held| held == pitch)
        {
            v.held.copy_within(index + 1..v.held_count, index);
            v.held_count -= 1;
        }
        if let Some(selected) = v.select(steps(self.params.priority, 2.0)) {
            if v.sounding != Some(selected) {
                v.sounding = Some(selected);
                v.target = note_frequency(selected);
                if self.params.glideon <= 0.5 {
                    v.frequency = v.target;
                }
                if self.params.legato <= 0.5 {
                    v.trigger();
                }
                v.last_frequency = v.target;
            }
        } else {
            v.amp.release();
            v.filter.release();
        }
    }
}

impl Params {
    fn contour(&self, sample_rate: f64, [a, d, s, dc, rc, exp]: [f32; 6]) -> Adsr {
        let attack = rate(a, 0.001, 10.0, sample_rate);
        let decay = rate(d, 0.004, 20.0, sample_rate);
        let exp = if exp >= 0.5 { 0.6 } else { 0.0 };
        Adsr {
            attack,
            decay,
            sustain: s,
            release: if self.decayon > 0.5 {
                decay
            } else {
                (1.0 / (0.004 * sample_rate)) as f32
            },
            bends: [
                exp,
                ((dc - 0.5) * 2.0 + exp).clamp(-1.0, 1.0),
                ((rc - 0.5) * 2.0 + exp).clamp(-1.0, 1.0),
            ],
        }
    }
    fn amp(&self, sr: f64) -> Adsr {
        self.contour(
            sr,
            [
                self.aattack,
                self.adecay,
                self.asustain,
                self.adcurve,
                self.arcurve,
                self.aenvexp,
            ],
        )
    }
    fn filter(&self, sr: f64) -> Adsr {
        self.contour(
            sr,
            [
                self.fattack,
                self.fdecay,
                self.fsustain,
                self.fdcurve,
                self.frcurve,
                self.fenvexp,
            ],
        )
    }
}

impl VoiceEngine for Monolith {
    fn can_restart_release(&self, index: usize, bounds: &crate::AutomationBounds) -> bool {
        crate::dsp::can_restart_release(
            index,
            bounds,
            56,
            [self.params.arcurve, self.params.aenvexp],
        )
    }

    fn set_automated_parameter(&mut self, index: usize, value: f32) {
        let Some(control) = Params::CONTROLS.get(index) else {
            return;
        };
        *control(&mut self.params) = value;
        match index {
            19 => self.bend = value,
            20 => self.mod_wheel = value,
            9 => {
                self.filter = self.params.filter(self.sample_rate);
                self.amp = self.params.amp(self.sample_rate);
            }
            46..=48 | 52..=54 => self.filter = self.params.filter(self.sample_rate),
            49..=51 | 55..=57 => self.amp = self.params.amp(self.sample_rate),
            _ => {}
        }
    }

    fn synth_scope(&self) -> Option<SynthScope> {
        Some(SynthScope::EnvelopePair(self.envelope_trace))
    }

    fn needs_stopped_idle_render(&self) -> bool {
        !self.voice.asleep
    }

    fn active_voices(&self) -> Option<usize> {
        Some(usize::from(self.voice.amp.stage != Stage::Off))
    }

    fn held_notes(&self, output: &mut [u8]) -> usize {
        crate::copy_held(&self.voice.held[..self.voice.held_count], output)
    }

    fn event(&mut self, event: &MidiEvent) {
        match event.kind.with_normalized_controller() {
            MidiEventKind::NoteOn {
                pitch, velocity: v, ..
            } if pitch < 128 && v > 0.0 => {
                self.note_on(pitch, v);
            }
            MidiEventKind::NoteOff { pitch, .. }
            | MidiEventKind::NoteOn {
                pitch,
                velocity: 0.0,
                ..
            } if pitch < 128 => {
                if self.voice.pedal_channels != 0 {
                    self.voice.deferred[usize::from(pitch)] = true;
                } else {
                    self.note_off(pitch);
                }
            }
            MidiEventKind::Controller {
                controller: 1,
                value,
                ..
            } => {
                self.voice.asleep = false;
                self.mod_wheel = value;
            }
            MidiEventKind::Controller {
                controller: 64,
                value,
                ..
            } => {
                let mask = 1 << event.channel.min(15);
                if value >= 0.5 {
                    self.voice.pedal_channels |= mask;
                } else {
                    self.voice.pedal_channels &= !mask;
                    if self.voice.pedal_channels == 0 {
                        let deferred = std::mem::replace(&mut self.voice.deferred, [false; 128]);
                        for (pitch, released) in deferred.into_iter().enumerate() {
                            if released {
                                self.note_off(pitch as u8);
                            }
                        }
                    }
                }
            }
            MidiEventKind::Controller {
                controller: 128,
                value,
                ..
            } => self.bend = 0.5 + value * 0.5,
            MidiEventKind::AllNotesOff => self.clear_notes(),
            _ => {}
        }
    }

    fn render(&mut self, output: &mut [[f32; 2]]) {
        let p = &self.params;
        let v = &mut self.voice;
        if v.asleep {
            return;
        }
        let sr = self.sample_rate;
        let pitch = pitch_ratio((f64::from(p.tune) - 0.5) * 5.0)
            * pitch_ratio(
                (f64::from(self.bend) - 0.5) * 2.0 * (2.0 + f64::from(p.bendrange) * 10.0),
            );
        let wave = [p.o1wave, p.o2wave, p.o3wave].map(|w| steps(w, 5.0));
        let [rm1, rm2, rm3] = [p.o1range, p.o2range, p.o3range]
            .map(|r| [0.0625, 0.25, 0.5, 1.0, 2.0, 4.0][steps(r, 5.0)]);
        let det2 = pitch_ratio((f64::from(p.o2tune) - 0.5) * 14.0);
        let det3 = pitch_ratio((f64::from(p.o3tune) - 0.5) * 14.0);
        let [l1, l2, l3, noise_level, ext_level] = [
            (p.mix1lvl, p.mix1on),
            (p.mix2lvl, p.mix2on),
            (p.mix3lvl, p.mix3on),
            (p.noiselvl, p.noiseon),
            (p.extlvl, p.exton),
        ]
        .map(|(level, enabled)| if enabled > 0.5 { level } else { 0.0 });
        let feedback = p.feedback + ext_level * 0.5;
        let mod_mix = f64::from(p.modmix);
        let cutoff = exp_map(p.cutoff, 16.0, 20_000.0);
        let key_amount = (f64::from(p.kbd1 > 0.5) + 2.0 * f64::from(p.kbd2 > 0.5)) / 3.0;
        let glide = if p.glideon > 0.5 && p.glide > 0.001 {
            1.0 - (-1.0 / (exp_map(p.glide, 0.002, 10.0) * sr)).exp()
        } else {
            1.0
        };
        let count = 1 + steps(p.unison, (UNISON - 1) as f32);
        let spread = p.unidetune;
        let detunes: [(f64, f32, f32); UNISON] = std::array::from_fn(|u| {
            let position = if count > 1 {
                2.0 * u as f64 / (count - 1) as f64 - 1.0
            } else {
                0.0
            };
            let pan = (0.5 + 0.5 * position as f32 * spread) * FRAC_PI_2;
            (
                (f64::from(spread) * 50.0 * position / 1_200.0).exp2(),
                pan.cos(),
                pan.sin(),
            )
        });
        let mix_gain = (count as f32).sqrt().recip();
        let drift_depth = f64::from(p.drift) * 0.012;

        for frame in output {
            v.amp.tick_tracked(&self.amp);
            v.filter.tick_tracked(&self.filter);
            // Monolith tracks the knobs through sustain, even after decay has ended.
            if v.amp.stage == Stage::Sustain {
                v.amp.level = self.amp.sustain;
            }
            if v.filter.stage == Stage::Sustain {
                v.filter.level = self.filter.sustain;
            }
            v.drift_phase += 0.7 / sr;
            if v.drift_phase >= 1.0 {
                v.drift_phase -= 1.0;
                for target in &mut v.drift_target {
                    *target = f64::from(xorshift32(&mut v.random) * 2.0 - 1.0);
                }
            }
            for (drift, target) in v.drift.iter_mut().zip(v.drift_target) {
                *drift += 0.0006 * (target - *drift);
            }
            v.frequency += (v.target - v.frequency) * glide;
            let white = xorshift32(&mut v.random) * 2.0 - 1.0;
            v.pink += 0.03 * (white - v.pink);
            let noise = if p.noisetype > 0.5 {
                v.pink * 2.2
            } else {
                white
            };
            let note = v.frequency * pitch;
            let f3 = (if p.osc3kbd > 0.5 { note } else { 13.75 }) * rm3 * det3;
            let osc3 = oscillator(
                &mut v.phase3,
                wave[2],
                f3 * (v.drift[2] * drift_depth).exp2() / sr,
                true,
            );
            let modulation =
                (osc3 * (1.0 - mod_mix) + f64::from(noise) * mod_mix) * f64::from(self.mod_wheel);
            let osc_mod = if p.oscmodon > 0.5 {
                (modulation * 0.5).exp2()
            } else {
                1.0
            };
            let f1 = note * rm1 * osc_mod * (v.drift[0] * drift_depth).exp2() / sr;
            let f2 = note * rm2 * det2 * osc_mod * (v.drift[1] * drift_depth).exp2() / sr;
            let (mut left, mut right) = (0.0, 0.0);
            for (u, &(detune, pan_l, pan_r)) in detunes[..count].iter().enumerate() {
                let s1 = if l1 > 0.0 {
                    oscillator(&mut v.phase[0][u], wave[0], f1 * detune, false)
                } else {
                    0.0
                };
                let s2 = if l2 > 0.0 {
                    oscillator(&mut v.phase[1][u], wave[1], f2 * detune, false)
                } else {
                    0.0
                };
                let mut signal = (s1 * f64::from(l1) + s2 * f64::from(l2)) as f32;
                if u == 0 {
                    signal += (osc3 * f64::from(l3) + f64::from(noise * noise_level)) as f32;
                }
                left += signal * pan_l;
                right += signal * pan_r;
            }
            let mix = (left * MIX_PAN_SCALE + right * MIX_PAN_SCALE) * mix_gain;
            let mix = (mix + v.feedback * feedback * 0.9) * (1.0 + feedback * 2.0);
            let mix = f64::from(mix.tanh());
            if v.control_count == 0 {
                let key = v
                    .sounding
                    .map_or(0.0, |pitch| (f64::from(pitch) - 60.0) / 12.0);
                let vel = 1.0 - p.velvcf + p.velvcf * v.velocity;
                let filt_mod = if p.filtmodon > 0.5 {
                    modulation * 2.0
                } else {
                    0.0
                };
                let octaves =
                    f64::from(p.contour) * 6.0 * (f64::from(v.filter.level) * f64::from(vel))
                        + key_amount * key
                        + filt_mod;
                v.ladder.set(
                    (cutoff * octaves.exp2()).min(sr * 0.48).max(16.0),
                    f64::from(p.emph),
                    sr * 2.0,
                );
                v.control_count = 15;
            }
            v.control_count -= 1;
            let filtered = v.ladder.tick(mix, p.basscomp > 0.5);
            let amp = v.amp.level * (1.0 - p.velvca + p.velvca * v.velocity);
            v.feedback = filtered as f32 * amp;
            let sample = v.feedback * p.volume;
            frame[0] += sample;
            frame[1] += sample;
        }
        // The native zero-hangover gate freezes the ladder control clock on silence.
        v.asleep = v.amp.stage == Stage::Off && v.held_count == 0;
        let [filter_stage, filter_progress] = v.filter.trace(self.filter.sustain);
        let [amp_stage, amp_progress] = v.amp.trace(self.amp.sustain);
        self.envelope_trace = [filter_stage, filter_progress, amp_stage, amp_progress];
    }

    fn release_for_playback_seek(&mut self) {
        self.clear_notes();
        self.bend = self.params.bend;
    }

    fn reset(&mut self) {
        self.voice = Voice::default();
        self.envelope_trace = IDLE_ENVELOPE_PAIR;
        self.bend = self.params.bend;
        self.mod_wheel = self.params.modwheel;
    }

    fn tail_frames(&self) -> u64 {
        self.amp.tail_frames()
    }
}

fn oscillator(phase: &mut f64, waveform: usize, step: f64, third: bool) -> f64 {
    let t = *phase;
    *phase = phase_wrap(t + step);
    let tri = 4.0 * (t - 0.5).abs() - 1.0;
    let saw = || 2.0 * t - 1.0 - poly_blep(t, step);
    match waveform {
        0 => tri,
        1 if third => -saw(),
        1 => 0.55 * (tri + saw()),
        2 => saw(),
        _ => {
            let duty = [0.5, 0.30, 0.12][waveform - 3];
            let base = if t < duty { 1.0 } else { -1.0 };
            base + poly_blep(t, step) - poly_blep((t - duty).rem_euclid(1.0), step)
        }
    }
}
