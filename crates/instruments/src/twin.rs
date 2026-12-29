// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7, Twin and TwinMod.

pub mod authoring;
mod automation;
mod effects;
mod parameters;
mod route_names;
mod sequence;
mod voice;

use std::ops::Range;

use ndms_effects::ProcessContext;
use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::dsp::{Held, Key, Sustain, exp2_fast, expression_coeff, steps, velocity};
use crate::pentad::dsp::{Decimator, STEEP, hash32};
use crate::{AutomationBounds, InstrumentError, VoiceEngine};

use effects::{FxControls, Inserts};
pub(crate) use parameters::REGISTRATION;
use parameters::{
    DESTINATIONS, Global, PART_HEAD, PartParam, ROUTE_START, ROUTES, SIDE, SIDE_HEAD, SideParam,
    Values, part_index, read_state, side_index, stepped,
};
use sequence::{Event as SequenceEvent, Sequence};
use voice::{
    CONTROL, Controls, EnvParams, Lfo, LfoParams, Note, OscParams, VOICES, Voice, VoiceFrame,
};

fn time(value: f32, low: f64, high: f64) -> f32 {
    (low * f64::from(exp2_fast((f64::from(value) * (high / low).log2()) as f32))) as f32
}

fn optional_time(value: f32, low: f64, high: f64) -> f32 {
    if value < 0.002 {
        0.0
    } else {
        time(value, low, high)
    }
}

type MotionValues = [Option<(usize, f32)>; 4];

struct Patch {
    index: usize,
    fixed: [f32; PART_HEAD],
    sides: [[f32; SIDE]; 2],
    routes: Vec<Route>,
    routes_dirty: bool,
}

#[derive(Clone, Copy)]
struct Route {
    source: usize,
    destination: usize,
    depth: [f32; 2],
}

impl Route {
    fn reaches_morph(&self) -> bool {
        self.destination == 1
    }

    fn amount(self, morph: f32, value: f32) -> f32 {
        let [a, b] = self.depth;
        let depth = if morph <= 0.0 {
            a
        } else if morph >= 1.0 {
            b
        } else {
            a + (b - a) * morph
        };
        depth * value
    }
}

/// The matrix's sum for one control interval.
#[derive(Clone, Copy)]
struct Shift {
    morph: f32,
    offsets: [f32; SIDE],
    pitches: [f32; 2],
    vibrato: f32,
    any: bool,
}

impl Default for Shift {
    fn default() -> Self {
        Self {
            morph: 0.0,
            offsets: [0.0; SIDE],
            pitches: [0.0; 2],
            vibrato: 0.0,
            any: false,
        }
    }
}

impl Shift {
    fn add(&mut self, destination: usize, amount: f32) {
        if amount == 0.0 {
            return;
        }
        self.any = true;
        match destination {
            1 => self.morph += amount,
            2 => {
                self.pitches[0] += amount * 24.0;
                self.pitches[1] += amount * 24.0;
            }
            3 => self.pitches[0] += amount * 24.0,
            4 => self.pitches[1] += amount * 24.0,
            5 => self.vibrato += amount,
            index => self.offsets[DESTINATIONS[index - 6].index()] += amount,
        }
    }
}

impl Patch {
    fn new(values: &Values, part: usize) -> Self {
        let start = part_index(part);
        let sides: [[f32; SIDE]; 2] = std::array::from_fn(|side| {
            let start = side_index(part, side);
            values[start..][..SIDE].try_into().unwrap()
        });
        Self {
            index: part,
            fixed: values[start..][..PART_HEAD].try_into().unwrap(),
            sides,
            routes: Vec::with_capacity(ROUTES),
            routes_dirty: true,
        }
    }

    fn refresh_routes(&mut self) {
        if !self.routes_dirty {
            return;
        }
        self.routes_dirty = false;
        self.routes.clear();
        for (idx, pair) in self.fixed[ROUTE_START..].chunks_exact(2).enumerate() {
            let source = steps(pair[0], 63.0);
            let destination = steps(pair[1], 255.0);
            let depth = self
                .sides
                .each_ref()
                .map(|side| (side[SIDE_HEAD + idx] - 0.5) * 2.0);
            if (1..route_names::TWIN_ROUTE_SOURCES.len()).contains(&source)
                && (1..6 + DESTINATIONS.len()).contains(&destination)
                && depth != [0.0; 2]
            {
                self.routes.push(Route {
                    source,
                    destination,
                    depth,
                });
            }
        }
    }

    fn eval(
        &self,
        morph: f32,
        tempo: f64,
        rate: f64,
        offsets: &[f32; SIDE],
        motion: &MotionValues,
    ) -> Controls {
        use SideParam::*;
        let side = |parameter: SideParam| {
            let index = parameter.index();
            let side_value = |side: usize| {
                let target = side_index(self.index, side) + index;
                motion
                    .iter()
                    .flatten()
                    .find(|&&(index, _)| index == target)
                    .map_or(self.sides[side][index], |&(_, value)| value)
            };
            let a = side_value(0);
            let b = side_value(1);
            let value = if morph <= 0.0 || (stepped(index) && morph < 0.5) {
                a
            } else if morph >= 1.0 || stepped(index) {
                b
            } else {
                a + (b - a) * morph
            };
            (value + offsets[index]).clamp(0.0, 1.0)
        };
        let part = |parameter: PartParam| self.fixed[parameter as usize];
        let oscs = [
            [O1Wave, O1Pw, O1Metal, O1Coarse, O1Fine, O1Level, O1Bal],
            [O2Wave, O2Pw, O2Metal, O2Coarse, O2Fine, O2Level, O2Bal],
        ]
        .map(|params| {
            let [wave, pw, metal, coarse, fine, level, balance] = params.map(side);
            OscParams {
                semitones: steps(coarse, 48.0) as f32 - 24.0 + (fine - 0.5),
                shape: wave,
                duty: 0.05 + 0.9 * pw,
                metal,
                level,
                balance,
            }
        });
        let envs = [
            [
                FEnvA, FEnvD, FEnvS, FEnvR, FEnvVel, FDCurve, FRCurve, FEnvExp,
            ],
            [
                AEnvA, AEnvD, AEnvS, AEnvR, AEnvVel, ADCurve, ARCurve, AEnvExp,
            ],
            [
                MEnvA, MEnvD, MEnvS, MEnvR, MEnvVel, MDCurve, MRCurve, MEnvExp,
            ],
        ]
        .map(|params| {
            let [attack, decay, sustain, release, velocity, dec, rel, exp] = params.map(side);
            EnvParams {
                attack: time(attack, 0.0005, 10.0),
                decay: time(decay, 0.003, 15.0),
                sustain,
                release: time(release, 0.003, 15.0),
                velocity,
                shape: [dec, rel, exp],
                curve: 0.5,
                looping: false,
            }
        });
        let [mut filter_env, mut amp_env, mut mod_env] = envs;
        filter_env.curve = side(FEnvCurve);
        amp_env.curve = side(AEnvCurve);
        mod_env.looping = side(MEnvLoop) >= 0.5;
        let mut lfos = [
            [
                Lfo1Shape, Lfo1Rate, Lfo1Sync, Lfo1Div, Lfo1Mode, Lfo1Retrig, Lfo1Fade, Lfo1Amt,
            ],
            [
                Lfo2Shape, Lfo2Rate, Lfo2Sync, Lfo2Div, Lfo2Mode, Lfo2Retrig, Lfo2Fade, Lfo2Amt,
            ],
            [
                Lfo3Shape, Lfo3Rate, Lfo3Sync, Lfo3Div, Lfo3Mode, Lfo3Retrig, Lfo3Fade, Lfo3Amt,
            ],
        ]
        .map(|params| {
            let [shape, frequency, sync, division, mode, retrig, fade, amount] = params.map(side);
            let beats = [
                32.0,
                16.0,
                8.0,
                4.0,
                2.0,
                1.5,
                1.0,
                0.75,
                2.0 / 3.0,
                0.5,
                1.0 / 3.0,
                0.25,
                1.0 / 6.0,
                0.125,
            ];
            let hz = if sync >= 0.5 && tempo > 1.0 {
                (rate / (tempo * beats[steps(division, 13.0)])) as f32
            } else {
                time(frequency, 0.02, 40.0)
            };
            LfoParams {
                hz,
                amount,
                fade: optional_time(fade, 0.01, 10.0),
                shape: steps(shape, 5.0),
                global: mode >= 0.5,
                retrigger: retrig >= 0.5,
                symmetry: 0.5,
                curve: 1.0,
            }
        });
        lfos[2].symmetry = side(Lfo3Sym).clamp(0.02, 0.98);
        lfos[2].curve = ((side(Lfo3Curve) - 0.5) * 4.0).exp2();
        let cutoff = |value: f32| 4.321_928 + value * 9.965_784;
        let env_amount = |value: f32| (value - 0.5) * 16.0;
        let fm21 = side(Fm21);
        let fm_filter = side(FmFilt);
        let volume = part(PartParam::Vol);
        Controls {
            fx: FxControls {
                enable: part(PartParam::FxOn) >= 0.5,
                modulation: side(ModFxOn) >= 0.5,
                mod_type: steps(side(ModFxType), 3.0),
                delay: side(DlyOn) >= 0.5,
                reverb: side(RevOn) >= 0.5,
                mod_parameters: [side(ModFxRate), side(ModFxDepth), side(ModFxMix)],
                delay_parameters: [
                    side(DlyTime),
                    side(DlySync),
                    side(DlyDiv),
                    side(DlyFb),
                    side(DlyPingPong),
                    side(DlyMix),
                ],
                reverb_parameters: [side(RevSize), side(RevDamp), side(RevMix)],
            },
            oscs,
            lfos,
            sync: side(Sync) >= 0.5,
            osc_two_low: side(O2Lo) >= 0.5,
            fm21: 4.0 * fm21 * fm21,
            fm_filter: 6.0 * fm_filter * fm_filter,
            noise: [side(NoiseLevel), side(NoiseColor), side(NoiseBal)],
            mm: [
                cutoff(side(MmCut)),
                side(MmRes),
                side(MmMode),
                side(MmKey),
                env_amount(side(MmEnv)),
            ],
            ladder: [
                cutoff(side(LdCut)),
                side(LdRes),
                side(LdKey),
                env_amount(side(LdEnv)),
            ],
            ladder_12: side(LdSlope) < 0.5,
            route: side(Route),
            brute: side(Brute),
            drive: side(Drive),
            envs: [filter_env, amp_env, mod_env],
            mod_delay: optional_time(side(MEnvDly), 0.001, 5.0),
            vibrato: side(VibAmt),
            matrix_vibrato: 0.0,
            drift: side(Drift),
            detune: side(UniDetune),
            spread: side(Spread),
            spread_mode: steps(side(SpreadMode), 2.0),
            mode: steps(part(PartParam::VoiceMode), 3.0),
            glide: optional_time(part(PartParam::Glide), 0.005, 5.0),
            glide_legato: part(PartParam::GlideLegato) >= 0.5,
            octave: (steps(part(PartParam::Octave), 4.0) as f32 - 2.0) * 12.0,
            gain: 2.0 * volume * volume,
            pan: (part(PartParam::Pan) - 0.5) * 2.0,
        }
    }

    fn morph(&self, motion: &MotionValues) -> f32 {
        let index = PartParam::Morph as usize;
        motion
            .iter()
            .rev()
            .flatten()
            .find(|&&(target, _)| target == part_index(self.index) + index)
            .map_or(self.fixed[index], |&(_, value)| value)
    }

    /// What the routes from patch-wide sources add to the whole part (`Twin::partModulation`).
    /// Those to Morph go first, at the knob's position. The rest are weighed where that leads.
    fn part_shift(&self, morph: f32, shared: impl Fn(usize) -> Option<f32>) -> Shift {
        let mut shift = Shift::default();
        for route in self.routes.iter().filter(|route| route.reaches_morph()) {
            if let Some(value) = shared(route.source) {
                shift.add(route.destination, route.amount(morph, value));
            }
        }
        let morph = (morph + shift.morph).clamp(0.0, 1.0);
        for route in self.routes.iter().filter(|route| !route.reaches_morph()) {
            if let Some(value) = shared(route.source) {
                shift.add(route.destination, route.amount(morph, value));
            }
        }
        shift
    }

    /// A voice's own routes on top of its part's (`Twin::modulateVoice`). When they take the
    /// voice to another morph, the patch-wide ones are weighed again at that position.
    fn voice_shift(
        &self,
        morph: f32,
        part: &Shift,
        shared: impl Fn(usize) -> Option<f32>,
        own: impl Fn(usize) -> f32,
    ) -> Shift {
        let mut moved = 0.0;
        for route in self.routes.iter().filter(|route| route.reaches_morph()) {
            if shared(route.source).is_none() {
                moved += route.amount(morph, own(route.source));
            }
        }
        let shared_morph = (morph + part.morph).clamp(0.0, 1.0);
        let morph = (morph + part.morph + moved).clamp(0.0, 1.0);
        let apart = morph != shared_morph;
        let mut shift = if apart { Shift::default() } else { *part };
        shift.morph = moved;
        shift.any = moved != 0.0;
        for route in self.routes.iter().filter(|route| !route.reaches_morph()) {
            let value = match shared(route.source) {
                Some(value) if apart => value,
                Some(_) => continue,
                None => own(route.source),
            };
            shift.add(route.destination, route.amount(morph, value));
        }
        shift
    }

    fn eval_shifted(
        &self,
        morph: f32,
        tempo: f64,
        rate: f64,
        shift: &Shift,
        motion: &MotionValues,
    ) -> Controls {
        let mut controls = self.eval(morph.clamp(0.0, 1.0), tempo, rate, &shift.offsets, motion);
        for (oscillator, pitch) in controls.oscs.iter_mut().zip(shift.pitches) {
            oscillator.semitones += pitch;
        }
        controls.matrix_vibrato = shift.vibrato;
        controls
    }

    fn decay_peak(&self, field: SideParam, bounds: &AutomationBounds, sequence: &Sequence) -> f32 {
        let destination = DESTINATIONS
            .iter()
            .position(|p| p.index() == field.index())
            .unwrap()
            + 6;
        // An automated endpoint can pass through a feedback or size destination
        // even when neither end of its curve names it.
        for (slot, pair) in self.fixed[ROUTE_START..].chunks_exact(2).enumerate() {
            let source = part_index(self.index) + ROUTE_START + 2 * slot;
            let max_source = bounds.get(&source).map_or(pair[0], |v| pair[0].max(v[1]));
            if steps(max_source, 63.) == 0 {
                continue;
            }
            let [lo, hi] = bounds.get(&(source + 1)).copied().unwrap_or([pair[1]; 2]);
            if (steps(lo.min(pair[1]), 255.)..=steps(hi.max(pair[1]), 255.)).contains(&destination)
                && self.sides.iter().enumerate().any(|(side, values)| {
                    let depth = SIDE_HEAD + slot;
                    values[depth] != 0.5
                        || bounds
                            .get(&(side_index(self.index, side) + depth))
                            .is_some_and(|v| *v != [0.5; 2])
                })
            {
                return 1.;
            }
        }
        self.sides
            .iter()
            .enumerate()
            .map(|(side, values)| {
                let index = side_index(self.index, side) + field.index();
                values[field.index()]
                    .max(sequence.motion_peak(index))
                    .max(bounds.get(&index).map_or(0., |range| range[1]))
            })
            .fold(0., f32::max)
    }

    fn possible_inserts(&self, bounds: &AutomationBounds) -> [bool; 5] {
        use SideParam::*;
        let peak = |index, saved: f32| {
            bounds
                .get(&index)
                .map_or(saved, |range| saved.max(range[1]))
        };
        let fx_on = PartParam::FxOn as usize;
        if peak(part_index(self.index) + fx_on, self.fixed[fx_on]) < 0.5 {
            return [false; 5];
        }
        let mut enabled = [false; 5];
        for (side, values) in self.sides.iter().enumerate() {
            let first = side_index(self.index, side);
            let on = |p: SideParam| peak(first + p.index(), values[p.index()]) >= 0.5;
            if on(ModFxOn) {
                if bounds.contains_key(&(first + ModFxType.index())) {
                    enabled[..3].fill(true);
                } else {
                    enabled[steps(values[ModFxType.index()], 3.) % 3] = true;
                }
            }
            enabled[3] |= on(DlyOn);
            enabled[4] |= on(RevOn);
        }
        enabled
    }
}

struct Part {
    patch: Patch,
    held: Held<128>,
    /// The part was rearranged. Its held keys stop counting at the next key or interval.
    keys_leaving: bool,
    global_lfos: [Lfo; 3],
    vibrato: [f32; CONTROL],
    controls: Controls,
    /// Morph and the patch-wide routes as of the last interval the part played in. Upper keeps
    /// its last ones while its notes end after a switch to Single.
    morph: f32,
    shift: Shift,
    /// The wheel, pressure and slide as of the part's last control interval (`PartCtl::exAdd`).
    expression: [f32; 3],
    decimator: [Decimator<12>; 2],
    fx: Inserts,
    held_fx: Option<FxControls>,
}

impl Part {
    fn new(patch: Patch, part: usize, tempo: f64, rate: f64) -> Result<Self, InstrumentError> {
        let fx = Inserts::prepare(rate)?;
        let controls = patch.eval(
            patch.morph(&[None; 4]),
            tempo,
            rate,
            &[0.0; SIDE],
            &[None; 4],
        );
        Ok(Self {
            fx,
            held_fx: None,
            patch,
            held: Held::default(),
            keys_leaving: false,
            global_lfos: std::array::from_fn(|lfo| {
                Lfo::new(hash32(0xa5a5 + (lfo + 3 * part) as u32))
            }),
            vibrato: [0.0; CONTROL],
            controls,
            morph: 0.0,
            shift: Shift::default(),
            expression: [0.0; 3],
            decimator: [Decimator::default(); 2],
        })
    }

    /// Starts over in the voice mode now set, once the part was rearranged.
    fn arrange(&mut self) {
        if std::mem::take(&mut self.keys_leaving) {
            self.held = Held::default();
            self.controls.mode = self.voice_mode();
        }
    }

    /// The voice mode now set. The part takes it over once it is rearranged.
    fn voice_mode(&self) -> usize {
        steps(self.patch.fixed[PartParam::VoiceMode as usize], 3.0)
    }

    fn reset(&mut self, part: usize) {
        self.held = Held::default();
        self.keys_leaving = false;
        self.global_lfos =
            std::array::from_fn(|lfo| Lfo::new(hash32(0xa5a5 + (lfo + 3 * part) as u32)));
        self.decimator = [Decimator::default(); 2];
        self.fx.reset();
        self.held_fx = None;
    }

    fn global_source(
        &self,
        source: usize,
        controls: &Controls,
        pad: [f32; 3],
        wheel: f32,
        mod_wheel: f32,
        sequence: [f32; 2],
    ) -> Option<f32> {
        Some(match source {
            1..=3 => {
                let lfo = source - 1;
                if !controls.lfos[lfo].global {
                    return None;
                }
                self.global_lfos[lfo].value * self.global_lfos[lfo].fade * controls.lfos[lfo].amount
            }
            13 => mod_wheel,
            14 => wheel,
            15 => (pad[0] - 0.5) * 2.0,
            16 => (pad[1] - 0.5) * 2.0,
            17 => pad[2],
            19..=26 => self.patch.fixed[8 + source - 19],
            27..=28 => sequence[source - 27],
            _ => return None,
        })
    }
}

const SILENT_DB: f32 = -180.0;
const BEND_RANGES: [f32; 4] = [2.0, 5.0, 12.0, 24.0];

#[derive(Clone, Copy, PartialEq)]
struct Layout {
    mode: usize,
    cap: usize,
    share: usize,
}

impl Layout {
    fn lower(self) -> usize {
        if self.mode == 0 {
            self.cap
        } else {
            self.share.min(self.cap - 2)
        }
    }
}

pub(crate) struct Twin {
    parts: [Part; 2],
    voices: [Voice; VOICES],
    last_key: Option<u8>,
    sustain: Sustain,
    sequence: Sequence,
    quiet_frames: usize,
    upper_quiet_frames: Option<usize>,
    layout: Layout,
    pending: automation::Pending,
    split: u8,
    pad: [f32; 3],
    bend_range: f32,
    wheel: f32,
    mod_wheel: f32,
    pressure: f32,
    slide: f32,
    samples_per_beat: f64,
    rate: f64,
    oversampling: usize,
    fade_length: usize,
    expression_coefficient: f32,
    order: u64,
    clock: usize,
    initialized: bool,
    playing: bool,
    transport_frame: f64,
    /// Loudest sample of either part after its effects, in the last block that played.
    peak_db: f32,
    /// Counts published patterns, so a card knows when to read them again.
    pattern_revision: u32,
}

impl Twin {
    pub(crate) fn prepare(
        _doc: &ProjectDocument,
        _instrument: &Value,
        state: Option<&[u8]>,
        sample_rate: f64,
    ) -> Result<Self, InstrumentError> {
        let (values, patterns) = read_state(state)?;
        let saved_patterns = match state {
            Some(bytes) => parameters::layout(bytes)?.patterns.is_some(),
            None => false,
        };
        let global = |i: Global| values[i as usize];
        let sequence = Sequence::new(&values, patterns);
        let layout = Layout {
            mode: steps(global(Global::GMode), 2.0),
            cap: 4 + steps(global(Global::GVoices), 8.0),
            share: 2 + 2 * steps(global(Global::GShare), 4.0),
        };
        let rate = sample_rate;
        let samples_per_beat = rate * 0.5;
        let parts = [
            Part::new(Patch::new(&values, 0), 0, samples_per_beat, rate)?,
            Part::new(Patch::new(&values, 1), 1, samples_per_beat, rate)?,
        ];
        let voices = std::array::from_fn(|index| {
            Voice::new(
                index,
                parts[usize::from(layout.mode != 0 && index >= layout.lower())].controls,
            )
        });
        Ok(Self {
            parts,
            voices,
            last_key: None,
            sustain: Sustain::default(),
            sequence,
            quiet_frames: 0,
            upper_quiet_frames: None,
            layout,
            pending: automation::Pending::default(),
            split: steps(global(Global::GSplitKey), 127.0) as u8,
            pad: [
                global(Global::GPadX),
                global(Global::GPadY),
                global(Global::GPadZ),
            ],
            bend_range: BEND_RANGES[steps(global(Global::GBendRange), 3.0)],
            wheel: 0.0,
            mod_wheel: 0.0,
            pressure: 0.0,
            slide: 0.0,
            samples_per_beat,
            rate,
            oversampling: if rate >= 88000.0 { 1 } else { 2 },
            fade_length: ((rate * 0.004) as usize).max(1),
            expression_coefficient: expression_coeff(rate),
            order: 0,
            clock: 0,
            initialized: false,
            playing: false,
            transport_frame: 0.0,
            peak_db: SILENT_DB,
            // Nota publishes the empty set when it builds the instrument, then the saved one.
            pattern_revision: 1 + u32::from(saved_patterns),
        })
    }

    fn slice(&self, part: usize) -> Range<usize> {
        if part == 0 {
            0..self.layout.lower()
        } else {
            self.layout.lower()..self.layout.cap
        }
    }

    fn global_expression(&self) -> [f32; 3] {
        [self.wheel * self.bend_range, self.pressure, self.slide]
    }

    fn start(&mut self, index: usize, note: Note) {
        let part = note.part;
        let first = self
            .voices
            .iter()
            .enumerate()
            .all(|(other, voice)| other == index || voice.part != part || !voice.gate);
        let controls = self.parts[part].controls;
        if first {
            for (lfo, params) in self.parts[part].global_lfos.iter_mut().zip(controls.lfos) {
                if params.global && params.retrigger {
                    lfo.phase = 0.0;
                }
                if params.global && params.fade > 0.0 {
                    lfo.fade = 0.0;
                }
            }
        }
        self.order = self.order.wrapping_add(1);
        let expression = self.parts[part].expression;
        self.voices[index].start(index, note, self.order, controls, self.rate, expression);
    }

    /// All notes off, and a start or jump with nothing sounding (`Twin::resetAll`). The mod
    /// wheel, the playing pattern and the current controls stay.
    fn silence(&mut self) {
        self.commit_controls();
        let lower = self.layout.lower();
        let split = self.layout.mode != 0;
        self.voices = std::array::from_fn(|i| {
            Voice::new(i, self.parts[usize::from(split && i >= lower)].controls)
        });
        self.parts[0].reset(0);
        self.parts[1].reset(1);
        self.sustain = Sustain::default();
        self.sequence.silence();
        self.quiet_frames = 0;
        self.upper_quiet_frames = None;
        self.wheel = 0.0;
        self.pressure = 0.0;
        self.slide = 0.0;
        self.clock = 0;
        self.order = 0;
    }

    fn silent_hangover(&self, delay_on: bool) -> usize {
        16384
            + if delay_on {
                (self.rate * 2.5) as usize
            } else {
                0
            }
    }

    /// Lets the part's notes go at the next control interval (`Twin::updateControl`). A note
    /// that starts before then belongs to the new arrangement and stays, and so does a note
    /// still waiting for its voice. In the mono modes no key would end that one, and Single has
    /// no Upper part (Twin.cpp:367-374), so there it goes.
    fn release_part(&mut self, part: usize) {
        self.parts[part].keys_leaving = true;
        let stays = self.parts[part].voice_mode() == 0 && (part == 0 || self.layout.mode != 0);
        for voice in &mut self.voices {
            if !stays && voice.pending.is_some_and(|note| note.part == part) {
                voice.pending = None;
            }
            voice.leaving |= voice.gate && voice.part == part;
        }
    }

    fn set_layout(&mut self, layout: Layout) {
        if self.layout == layout {
            return;
        }
        self.layout = layout;
        self.release_part(0);
        self.release_part(1);
        if self
            .voices
            .iter()
            .any(|voice| voice.active && voice.part == 1)
        {
            self.upper_quiet_frames = Some(0);
        }
    }

    fn place_note(&mut self, index: usize, note: Note, steal: bool) {
        let voice = &mut self.voices[index];
        voice.part = note.part;
        voice.leaving = false;
        if steal {
            voice.pending = Some(note);
            voice.fade = self.fade_length;
            voice.gate = false;
        } else {
            self.start(index, note);
        }
    }

    fn note_on(&mut self, key: Key, velocity: f32) {
        if key.pitch > 127 {
            return;
        }
        self.last_key = Some(key.pitch);
        self.quiet_frames = 0;
        if !self.initialized {
            self.update();
        }
        if self
            .sequence
            .press(key, velocity, self.playing, self.samples_per_beat)
        {
            return;
        }
        let parts = match self.layout.mode {
            1 => 0..2,
            2 if key.pitch >= self.split => 1..2,
            _ => 0..1,
        };
        for part in parts {
            let slice = self.slice(part);
            self.parts[part].arrange();
            let held = self.parts[part].held.last().is_some();
            self.parts[part].held.push(key, true);
            let ctl = self.parts[part].controls;
            let glide = ctl.glide > 0.0 && (!ctl.glide_legato || held);
            let mut note = Note {
                part,
                key,
                velocity,
                stack: 0,
                stack_len: 1,
                glide,
                expressions: [None; 3],
                sequence: false,
            };
            if ctl.mode == 0 {
                let same = slice.clone().find(|&i| {
                    let voice = &self.voices[i];
                    voice.gate
                        && voice.part == part
                        && !voice.sequence
                        && voice.note.pitch == key.pitch
                        && voice.pending.is_none()
                });
                self.allocate(note, same);
                continue;
            }
            let length = if ctl.mode == 3 { slice.len() } else { 1 };
            note.stack_len = length;
            for stack in 0..length {
                let index = slice.start + stack;
                if !held || ctl.mode == 1 {
                    note.stack = stack;
                    self.place_note(index, note, false);
                } else {
                    let voice = &mut self.voices[index];
                    if let Some(pending) = &mut voice.pending {
                        pending.key = key;
                        pending.glide = glide;
                    } else {
                        voice.tune(key, glide);
                    }
                }
            }
        }
    }

    fn allocate(&mut self, note: Note, same: Option<usize>) {
        let slice = self.slice(note.part);
        let index = same
            .or_else(|| {
                slice
                    .clone()
                    .filter(|&i| self.voices[i].pending.is_none())
                    .min_by_key(|&i| {
                        (
                            self.voices[i].active,
                            self.voices[i].gate,
                            self.voices[i].order,
                        )
                    })
            })
            .unwrap_or(slice.start);
        let steal =
            same.is_none() && (self.voices[index].gate || self.voices[index].pending.is_some());
        self.place_note(index, note, steal);
    }

    fn sequence_events(&mut self, now: f64) {
        let sequence = &mut self.sequence;
        let mut events = [None; 64];
        let count = sequence.service(now, self.samples_per_beat, self.playing, &mut events);
        let target = sequence.target;
        let parts = match (self.layout.mode, target) {
            (0, _) | (_, 0) => 0..1,
            (_, 1) => 1..2,
            _ => 0..2,
        };
        for event in events[..count].iter().flatten() {
            match *event {
                SequenceEvent::On(pitch, velocity, held) => {
                    let key = Key {
                        id: u64::MAX - u64::from(pitch),
                        pitch,
                        channel: 0,
                    };
                    for part in parts.clone() {
                        let mut note = Note {
                            part,
                            key,
                            velocity,
                            stack: 0,
                            stack_len: 1,
                            glide: false,
                            expressions: [None; 3],
                            sequence: true,
                        };
                        let slice = self.slice(part);
                        let controls = self.parts[part].controls;
                        if controls.mode == 0 {
                            self.allocate(note, None);
                            continue;
                        }
                        let length = if controls.mode == 3 { slice.len() } else { 1 };
                        let legato = held > 1 && controls.mode != 1;
                        note.stack_len = length;
                        note.glide = controls.glide > 0.0;
                        for stack in 0..length {
                            let index = slice.start + stack;
                            if legato && self.voices[index].gate && self.voices[index].part == part
                            {
                                self.voices[index].tune(key, note.glide);
                                self.voices[index].sequence = true;
                            } else {
                                note.stack = stack;
                                self.place_note(index, note, false);
                            }
                        }
                    }
                }
                SequenceEvent::Off(pitch) => {
                    for voice in &mut self.voices {
                        if voice.gate && voice.sequence && voice.note.pitch == pitch {
                            voice.release(0.0);
                        }
                        if voice
                            .pending
                            .is_some_and(|note| note.sequence && note.key.pitch == pitch)
                        {
                            voice.pending = None;
                        }
                    }
                }
            }
        }
    }

    fn note_off(&mut self, key: Key, velocity: f32) {
        if key.pitch > 127 {
            return;
        }
        if self.sequence.release(key) {
            return;
        }
        for part in 0..2 {
            let slice = self.slice(part);
            let held = self.parts[part].held.remove(key);
            let ctl = self.parts[part].controls;
            if ctl.mode == 0 {
                // A note that waited through a new share can sound outside the part's slice.
                for voice in self.voices.iter_mut().filter(|voice| voice.part == part) {
                    if voice.gate && !voice.sequence && voice.note == key {
                        voice.release(velocity);
                    }
                    if voice
                        .pending
                        .is_some_and(|note| !note.sequence && note.key == key)
                    {
                        voice.pending = None;
                    }
                }
            } else if held {
                let fallback = self.parts[part].held.last();
                for voice in &mut self.voices[slice.clone()] {
                    if let Some(note) = &mut voice.pending
                        && !note.sequence
                        && note.key == key
                    {
                        if let Some(key) = fallback {
                            note.key = key;
                        } else {
                            voice.pending = None;
                        }
                    }
                }
                // The last key still held takes the voices back, also from the sequencer.
                let stack = if ctl.mode == 3 { slice.len() } else { 1 };
                for voice in &mut self.voices[slice][..stack] {
                    match fallback {
                        Some(key) if voice.active => voice.tune(key, ctl.glide > 0.0),
                        None if voice.gate && !voice.sequence => voice.release(velocity),
                        _ => {}
                    }
                }
            }
        }
    }

    fn release_key(&mut self, key: Key, velocity: f32) {
        if self.sustain.defer(key) {
            for voice in &mut self.voices {
                if voice.gate && !voice.sequence && voice.note == key {
                    voice.release_velocity = velocity;
                }
            }
        } else {
            self.note_off(key, velocity);
        }
    }

    fn express(&mut self, pitch: u8, key: Option<u64>, dimension: ExpressionDimension, value: f32) {
        for voice in &mut self.voices {
            let global = self.parts[voice.part].expression;
            // A note the sequencer plays has no key of its own. It follows any key of its pitch.
            let matches = |note: Key, sequence: bool| {
                note.pitch == pitch && (sequence || key.is_none_or(|id| note.id == id))
            };
            if voice.gate && voice.pending.is_none() && matches(voice.note, voice.sequence) {
                voice.expr.set(dimension, value, global);
            }
            if let Some(note) = &mut voice.pending
                && matches(note.key, note.sequence)
            {
                let index = match dimension {
                    ExpressionDimension::Pitch => 0,
                    ExpressionDimension::Pressure => 1,
                    ExpressionDimension::Timbre => 2,
                };
                note.expressions[index] = Some(value);
            }
        }
    }

    fn update(&mut self) {
        self.initialized = true;
        self.parts.iter_mut().for_each(Part::arrange);
        for voice in &mut self.voices {
            if std::mem::take(&mut voice.leaving) && voice.gate {
                voice.release(voice.release_velocity);
            }
        }
        let rate = self.rate;
        let tempo = self.samples_per_beat;
        let (mut pad, wheel, mod_wheel) = (self.pad, self.wheel, self.mod_wheel);
        let motion = self.sequence.overrides(self.transport_frame, self.playing);
        let sequence_values = [f32::from(self.sequence.gate), self.sequence.step_value];
        for &(target, value) in motion.iter().flatten() {
            let target = target.wrapping_sub(Global::GPadX as usize);
            if target < pad.len() {
                pad[target] = value;
            }
        }
        let expression = self.global_expression();
        let playing_parts = if self.layout.mode == 0 { 1 } else { 2 };
        for (part_index, part) in self.parts.iter_mut().enumerate() {
            let plays = part_index < playing_parts;
            if plays {
                part.patch.refresh_routes();
                part.expression = expression;
                part.morph = part.patch.morph(&motion);
                let base = part
                    .patch
                    .eval(part.morph, tempo, rate, &[0.0; SIDE], &motion);
                part.shift = part.patch.part_shift(part.morph, |source| {
                    part.global_source(source, &base, pad, wheel, mod_wheel, sequence_values)
                });
                part.controls = if part.shift.any {
                    let morph = part.morph + part.shift.morph;
                    part.patch
                        .eval_shifted(morph, tempo, rate, &part.shift, &motion)
                } else {
                    base
                };
                for (index, (lfo, params)) in part
                    .global_lfos
                    .iter_mut()
                    .zip(part.controls.lfos)
                    .enumerate()
                {
                    lfo.fade_shared(rate, params);
                    if params.global && index > 0 {
                        lfo.step(rate, CONTROL, params);
                    }
                }
            }
            let mut newest: Option<&Voice> = None;
            for voice in self
                .voices
                .iter_mut()
                .filter(|voice| voice.active && voice.part == part_index)
            {
                // Without values of its own a voice follows the part's of this interval.
                let current = if voice.own.is_some() {
                    voice.controls
                } else {
                    part.controls
                };
                for lfo in 1..3 {
                    let params = current.lfos[lfo];
                    if !params.global {
                        voice.lfos[lfo].step(rate, CONTROL, params);
                    }
                    voice.lfos[lfo].fade_in(CONTROL);
                }
                let shift = part.patch.voice_shift(
                    part.morph,
                    &part.shift,
                    |source| {
                        let controls = &part.controls;
                        part.global_source(source, controls, pad, wheel, mod_wheel, sequence_values)
                    },
                    |source| match source {
                        1..=3 => {
                            let lfo = &voice.lfos[source - 1];
                            lfo.value * lfo.fade * current.lfos[source - 1].amount
                        }
                        4 => voice.envs[0].level,
                        5 => voice.envs[1].level,
                        6 => {
                            let velocity = current.envs[2].velocity;
                            voice.envs[2].level * (1.0 - velocity * (1.0 - voice.velocity))
                        }
                        7 => voice.velocity,
                        8 => voice.release_velocity,
                        9 => ((f32::from(voice.note.pitch) - 60.0) / 60.0).clamp(-1.0, 1.0),
                        10 => voice.expr.pressure(),
                        11 => voice.expr.slide(),
                        12 => (voice.expr.bend() as f32 / 24.0).clamp(-1.0, 1.0),
                        18 => voice.random,
                        _ => 0.0,
                    },
                );
                voice.morph_shift = shift.morph;
                voice.own = shift.any.then_some(part.expression);
                let controls = if shift.any {
                    let morph = part.morph + part.shift.morph + shift.morph;
                    part.patch.eval_shifted(morph, tempo, rate, &shift, &motion)
                } else {
                    part.controls
                };
                voice.configure(controls, rate, false);
                if voice.own.is_some() && newest.is_none_or(|other| voice.order > other.order) {
                    newest = Some(voice);
                }
            }
            if !plays {
                continue;
            }
            // A per-note route to an insert follows the newest note that has values of its own.
            // The insert keeps them once every note is gone, through its echo or reverb tail.
            let mut fx = part.controls.fx;
            if fx.enable {
                let per_note = |route: &&Route| {
                    route.destination >= 6
                        && match route.source {
                            1..=3 => !part.controls.lfos[route.source - 1].global,
                            source => matches!(source, 4..=12 | 18),
                        }
                };
                let held = newest.map(|voice| voice.controls.fx).or(part.held_fx);
                let mut routed = false;
                if let Some(voice_fx) = held {
                    for route in part.patch.routes.iter().filter(per_note) {
                        routed |= fx.hold(DESTINATIONS[route.destination - 6], voice_fx);
                    }
                }
                part.held_fx = held.filter(|_| routed);
            }
            part.fx.update(fx);
            let params = part.controls.lfos[0];
            if params.global {
                for value in &mut part.vibrato {
                    *value = part.global_lfos[0].step(rate, 1, params);
                }
            }
        }
    }
}

pub(super) fn lfo_preview(
    state: Option<&[u8]>,
    [part, side, lfo]: [usize; 3],
    playback: Option<crate::LfoPlayback>,
    output: &mut [f32],
) -> Result<usize, InstrumentError> {
    use SideParam::*;
    if part >= 2 || side >= 2 || lfo >= 3 || output.is_empty() {
        return Ok(0);
    }
    let (values, _) = parameters::read_state(state)?;
    let value = |parameter: SideParam| values[side_index(part, side) + parameter.index()];
    let shape = steps(value([Lfo1Shape, Lfo2Shape, Lfo3Shape][lfo]), 5.0);
    let (symmetry, curve) = if lfo == 2 {
        (
            value(Lfo3Sym).clamp(0.02, 0.98),
            ((value(Lfo3Curve) - 0.5) * 4.0).exp2(),
        )
    } else {
        (0.5, 1.0)
    };
    let params = LfoParams {
        hz: 1.0,
        shape,
        symmetry,
        curve,
        amount: 0.0,
        fade: 0.0,
        global: false,
        retrigger: false,
    };
    let mut preview = Lfo::new(hash32(0xa5a5 + (lfo + 3 * part) as u32));
    if let Some(playback) = playback.filter(|position| position.phase >= 0.0) {
        preview.restore_endpoints(playback);
    } else {
        preview.step(1.0, 1, params);
    }
    let count = output.len();
    for (index, sample) in output.iter_mut().enumerate() {
        preview.phase = index as f64 / count as f64;
        *sample = preview.step(1.0, 0, params);
    }
    Ok(count)
}

pub(super) fn mod_fx_preview(
    state: Option<&[u8]>,
    part: usize,
    side: usize,
    output: &mut [[f32; 3]],
) -> Result<usize, InstrumentError> {
    use SideParam::*;
    if part >= 2 || side >= 2 || output.len() < 2 {
        return Ok(0);
    }
    let (values, _) = parameters::read_state(state)?;
    let value = |parameter: SideParam| values[side_index(part, side) + parameter.index()];
    let kind = steps(value(ModFxType), 3.0);
    let depth = f64::from(value(ModFxDepth));
    let cycles = 1.0 + 4.0 * f64::from(value(ModFxRate));
    let voices = if kind == 3 { 3 } else { 1 };
    let denominator = (output.len() - 1) as f64;
    for (index, frame) in output.iter_mut().enumerate() {
        let phase = cycles * index as f64 / denominator;
        *frame = [0.0; 3];
        for (voice, sample) in frame[..voices].iter_mut().enumerate() {
            let modulation = if kind == 1 {
                let p = phase.fract();
                if p < 0.25 {
                    4.0 * p
                } else if p < 0.75 {
                    2.0 - 4.0 * p
                } else {
                    4.0 * p - 4.0
                }
            } else {
                (std::f64::consts::TAU * (phase + voice as f64 / 3.0)).sin()
            };
            *sample = (depth * modulation) as f32;
        }
    }
    Ok(voices)
}

impl VoiceEngine for Twin {
    fn editor_actions_survive_seek(&self) -> bool {
        true
    }

    fn action_filter(&self) -> Option<fn(u32, i32) -> bool> {
        Some(|id, _| id == 14)
    }

    fn apply_action(&mut self, action: ndms_effects::DeviceAction) {
        if action.id == 14 {
            self.sequence.arm_motion_record(action.index);
        }
    }

    fn set_live_parameter(&mut self, index: usize, value: f32) {
        self.apply_control(index, value, false);
    }

    fn set_automated_parameter(&mut self, index: usize, value: f32) {
        self.apply_control(index, value, true);
    }

    /// The values Nota's card draws (`Twin::publishTelemetry`).
    fn synth_scope(&self) -> Option<crate::SynthScope> {
        let mut scope = [0.0; 38];
        scope[..3].copy_from_slice(&self.sequence.scope());
        scope[3] = self.pattern_revision as f32;
        scope[24] = -1.0;
        scope[25] = self.last_key.map_or(-1.0, f32::from);
        let newest = |part: usize| {
            self.voices
                .iter()
                .filter(|voice| voice.active && voice.part == part)
                .max_by_key(|voice| voice.order)
        };
        // The knob with what the matrix adds, not a motion lane's value. Upper reports it in
        // Single too, where its routes stand still.
        let morph = |part: &Part| {
            let knob = part.patch.fixed[PartParam::Morph as usize];
            (knob + part.shift.morph).clamp(0.0, 1.0)
        };
        for (index, part) in self.parts.iter().enumerate() {
            scope[4 + index] = self
                .voices
                .iter()
                .filter(|voice| voice.active && voice.part == index)
                .count() as f32;
            scope[6 + index] = morph(part);
            let newest = newest(index);
            for env in 0..3 {
                let at = 26 + index * 6 + env * 2;
                scope[at..at + 2]
                    .copy_from_slice(&newest.map_or([4.0, 0.0], |voice| voice.envs[env].scope()));
            }
        }
        for (slot, voice) in scope[8..20].iter_mut().zip(&self.voices) {
            *slot = if voice.active {
                (morph(&self.parts[voice.part]) + voice.morph_shift).clamp(0.0, 1.0)
            } else {
                -1.0
            };
        }
        // Lower's LFO when it is shared, else the newest voice of either part.
        let voice = [newest(0), newest(1)]
            .into_iter()
            .flatten()
            .max_by_key(|voice| voice.order);
        for lfo in 0..3 {
            let lower = &self.parts[0];
            scope[20 + lfo] = if lower.controls.lfos[lfo].global {
                lower.global_lfos[lfo].phase as f32
            } else {
                voice.map_or(0.0, |voice| voice.lfos[lfo].phase as f32)
            };
        }
        scope[23] = self.peak_db;
        Some(crate::SynthScope::Twin(scope))
    }

    fn is_twin(&self) -> bool {
        true
    }

    fn supports_lfo_preview(&self) -> bool {
        true
    }

    fn lfo_playback(&self, part: usize, lfo: usize) -> Option<crate::LfoPlayback> {
        let part_state = self.parts.get(part)?;
        let params = part_state.controls.lfos.get(lfo)?;
        if params.global {
            return Some(part_state.global_lfos[lfo].playback());
        }
        self.voices
            .iter()
            .filter(|voice| voice.active && voice.part == part)
            .max_by_key(|voice| voice.order)
            .map(|voice| voice.lfos[lfo].playback())
    }

    fn active_voices(&self) -> Option<usize> {
        Some(self.voices.iter().filter(|voice| voice.active).count())
    }

    fn held_notes(&self, output: &mut [u8]) -> usize {
        let mut bits = self
            .parts
            .iter()
            .flat_map(|part| part.held.keys())
            .fold(0u128, |bits, key| bits | (1u128 << key.pitch));
        let mut count = 0;
        for slot in output {
            if bits == 0 {
                break;
            }
            *slot = bits.trailing_zeros() as u8;
            bits &= bits - 1;
            count += 1;
        }
        count
    }

    fn event(&mut self, event: &MidiEvent) {
        self.commit_controls();
        let key = |id, pitch| Key {
            id,
            pitch,
            channel: event.channel,
        };
        match event.kind.with_normalized_controller() {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: value,
            } if value > 0.0 => {
                let key = key(note_id, pitch);
                self.sustain.forget(key);
                self.note_on(key, value);
            }
            MidiEventKind::NoteOff {
                note_id,
                pitch,
                velocity: value,
            } => {
                self.release_key(key(note_id, pitch), velocity(value));
            }
            MidiEventKind::NoteOn { note_id, pitch, .. } => {
                self.release_key(key(note_id, pitch), 0.0);
            }
            MidiEventKind::Controller {
                controller: 64,
                value,
                ..
            } => {
                self.sustain.pedal(event.channel, value);
                while let Some(key) = self.sustain.release_next() {
                    let release_velocity = self
                        .voices
                        .iter()
                        .find(|voice| voice.gate && !voice.sequence && voice.note == key)
                        .map_or(0.0, |voice| voice.release_velocity);
                    self.note_off(key, release_velocity);
                }
            }
            MidiEventKind::Controller {
                controller: 1,
                value,
                ..
            } => self.mod_wheel = value,
            MidiEventKind::Controller {
                controller: 74,
                value,
                ..
            } => self.slide = value - 0.5,
            MidiEventKind::Controller {
                controller: 128,
                value,
                ..
            } => self.wheel = value,
            MidiEventKind::Controller {
                controller: 129,
                value,
                ..
            } => self.pressure = value,
            MidiEventKind::PolyPressure { pitch, value } => {
                self.express(pitch, None, ExpressionDimension::Pressure, velocity(value))
            }
            MidiEventKind::Expression {
                note_id,
                pitch,
                dimension,
                value,
            } => self.express(pitch, Some(note_id), dimension, value),
            MidiEventKind::AllNotesOff => self.silence(),
            _ => {}
        }
    }

    fn render(&mut self, output: &mut [[f32; 2]]) {
        self.commit_controls();
        let hang =
            self.silent_hangover(self.parts.iter().any(|part| part.controls.fx.enabled()[3]));
        if self.quiet_frames > hang && !self.sequence.needs_service(self.playing) {
            self.transport_frame += output.len() as f64;
            return;
        }
        let voice_frame = VoiceFrame {
            rate: self.rate,
            oversampling: self.oversampling,
            expression_coeff: self.expression_coefficient,
            mod_wheel: self.mod_wheel,
        };
        // The loudest part, so two that cancel each other still count as sounding.
        let mut peak = 0.0_f32;
        let mut cursor = 0;
        while cursor < output.len() {
            let parts = if self.layout.mode == 0 && self.upper_quiet_frames.is_none() {
                1
            } else {
                2
            };
            if self.clock == 0 {
                self.update();
            }
            let count = (CONTROL - self.clock).min(output.len() - cursor);
            let mut part_buffers = [[[0.0; 2]; CONTROL]; 2];
            for frame in 0..count {
                if self.sequence.needs_service(self.playing) {
                    self.sequence_events(self.transport_frame + frame as f64);
                }
                let mut mix = [[[0.0; 2]; 2]; 2];
                // A smaller cap limits new notes only. Released slots still render their tails.
                for index in 0..VOICES {
                    if !self.voices[index].active {
                        continue;
                    }
                    let fade = if self.voices[index].fade > 0 {
                        self.voices[index].fade -= 1;
                        if self.voices[index].fade == 0 {
                            if let Some(note) = self.voices[index].pending.take() {
                                let voice = &mut self.voices[index];
                                voice.envs.iter_mut().for_each(|env| env.level = 0.0);
                                self.start(index, note);
                            } else {
                                self.voices[index].active = false;
                                self.voices[index].gate = false;
                                self.voices[index].envs =
                                    std::array::from_fn(|_| voice::Env::default());
                                continue;
                            }
                        }
                        if self.voices[index].fade == 0 {
                            1.0
                        } else {
                            self.voices[index].fade as f32 * (1.0 / self.fade_length as f32)
                        }
                    } else {
                        1.0
                    };

                    let part = self.voices[index].part;
                    let lfo = self.parts[part].vibrato[self.clock];
                    let expression = self.voices[index]
                        .own
                        .unwrap_or(self.parts[part].expression);
                    let signal = self.voices[index].tick(voice_frame, expression, fade, lfo);
                    for (sum, signal) in mix[part].iter_mut().zip(signal) {
                        sum[0] += signal[0];
                        sum[1] += signal[1];
                    }
                }
                for (part, part_buffer) in part_buffers.iter_mut().enumerate().take(parts) {
                    for (channel, output) in part_buffer[frame].iter_mut().enumerate() {
                        let signal = if self.oversampling == 2 {
                            self.parts[part].decimator[channel].tick(
                                mix[part][0][channel],
                                mix[part][1][channel],
                                &STEEP,
                            )
                        } else {
                            mix[part][0][channel]
                        };
                        *output = signal * 0.353;
                    }
                }

                self.clock = (self.clock + 1) % CONTROL;
            }
            let context = ProcessContext {
                start_frame: self.transport_frame as u64,
                beat: f64::NAN, // Twin's internal modulators are free running.
                bpm: self.rate * 60.0 / self.samples_per_beat,
                playing: false,
                beats_per_bar: 4.0,
                sidechain: None,
            };
            let destination = &mut output[cursor..cursor + count];
            for (part, buffer) in self.parts.iter_mut().zip(&mut part_buffers).take(parts) {
                part.fx.process(&mut buffer[..count], context);
                for (output, sample) in destination.iter_mut().zip(&buffer[..count]) {
                    output[0] += sample[0];
                    output[1] += sample[1];
                    peak = peak.max(sample[0].abs()).max(sample[1].abs());
                }
            }
            if parts == 2 {
                let sounding = self
                    .voices
                    .iter()
                    .any(|voice| voice.active && voice.part == 1)
                    || part_buffers[1][..count]
                        .iter()
                        .flatten()
                        .any(|sample| sample.abs() > 1e-5);
                let hang = self.silent_hangover(self.parts[1].controls.fx.enabled()[3]);
                self.upper_quiet_frames = if sounding {
                    Some(0)
                } else {
                    self.upper_quiet_frames
                        .map(|quiet| quiet.saturating_add(count))
                        .filter(|&quiet| quiet <= hang)
                };
            }
            cursor += count;
            self.transport_frame += count as f64;
        }
        if !self.sequence.needs_service(self.playing)
            && !self.voices.iter().any(|voice| voice.active)
            && peak <= 1e-5
        {
            self.quiet_frames = self.quiet_frames.saturating_add(output.len());
        } else {
            self.quiet_frames = 0;
        }
        self.peak_db = if peak > 1e-9 {
            20.0 * peak.log10()
        } else {
            SILENT_DB
        };
    }

    fn reset(&mut self) {
        self.silence();
        self.sequence.reset();
        self.mod_wheel = 0.0;
        self.initialized = false;
    }

    fn tail_frames(&self) -> u64 {
        self.tail_frames_with_automation(&AutomationBounds::new())
    }

    fn tail_frames_with_automation(&self, bounds: &AutomationBounds) -> u64 {
        // A release routed through the matrix can reach the full 15 s mapping.
        ((self.rate * 24.0).ceil() as u64).saturating_add(
            self.parts
                .iter()
                .map(|part| {
                    let enabled = part.patch.possible_inserts(bounds);
                    let decay = [SideParam::DlyFb, SideParam::RevSize];
                    let peaks = std::array::from_fn(|i| {
                        if enabled[i + 3] {
                            part.patch.decay_peak(decay[i], bounds, &self.sequence)
                        } else {
                            0.
                        }
                    });
                    part.fx.tail_frames(enabled, peaks)
                })
                .max()
                .unwrap_or(0),
        )
    }

    fn set_samples_per_beat(&mut self, samples_per_beat: f64) {
        if samples_per_beat.is_finite() && samples_per_beat > 0.0 {
            self.samples_per_beat = samples_per_beat;
        }
    }

    fn set_transport(&mut self, beat: f64, samples_per_beat: f64, playing: bool) {
        self.set_samples_per_beat(samples_per_beat);
        if !beat.is_finite() {
            return;
        }
        let frame = (beat * self.samples_per_beat).round();
        let jumped = playing && self.playing && (frame - self.transport_frame).abs() > 2.0;
        if (jumped || (playing && !self.playing)) && self.voices.iter().all(|voice| !voice.active) {
            self.silence();
        }
        self.sequence.transport(self.playing, playing, jumped);
        self.transport_frame = frame;
        self.playing = playing;
    }
}
